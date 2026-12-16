mod portable;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query as Params, State, rejection::JsonRejection},
    http::StatusCode,
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use railopt_core::*;
use railopt_provider::{Cache, OfferProvider, OfficialUnavailable, Railway, Verifier};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;
use tokio_stream::{StreamExt, wrappers::ReceiverStream};
use tower_http::services::ServeDir;

type ApiResult = Result<Json<Value>, ApiError>;
type Jobs = Mutex<HashMap<String, Arc<Job>>>;
const TTL: Duration = Duration::from_secs(600);

#[derive(Clone)]
struct App {
    idx: Arc<Index>,
    demo: bool,
    verifier: Arc<Verifier<Box<dyn OfferProvider>>>,
    jobs: Arc<Jobs>,
    serial: Arc<AtomicU64>,
    workers: Arc<tokio::sync::Semaphore>,
}

struct Job {
    started: Instant,
    cancel: AtomicBool,
    updates: watch::Sender<Value>,
    output: Mutex<Option<SearchResult>>,
}

struct ApiError(StatusCode, &'static str, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"code":self.1,"message":self.2}))).into_response()
    }
}

fn invalid(message: String) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, "invalid_input", message)
}

fn internal(_: impl std::fmt::Display) -> ApiError {
    ApiError(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "服务内部错误".into(),
    )
}

fn body<T>(json: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    json.map(|Json(body)| body)
        .map_err(|error| invalid(error.body_text()))
}

impl App {
    fn clock(&self) -> i64 {
        if self.idx.snapshot.simulated {
            self.idx.snapshot.observed_at
        } else {
            chrono::Utc::now().timestamp()
        }
    }

    fn job(&self, id: &str) -> Result<Arc<Job>, ApiError> {
        self.jobs
            .lock()
            .map_err(internal)?
            .get(id)
            .filter(|job| job.started.elapsed() < TTL)
            .cloned()
            .ok_or_else(|| {
                ApiError(
                    StatusCode::NOT_FOUND,
                    "job_missing",
                    "查询已过期或不存在".into(),
                )
            })
    }

    fn validate(&self, q: &Query) -> Result<(), ApiError> {
        q.validate().map_err(invalid)?;
        let from = self.idx.places(&q.from);
        let to = self.idx.places(&q.to);
        if from.is_empty() || to.is_empty() || from.iter().any(|i| to.contains(i)) {
            return Err(invalid("请选择有效且范围不重叠的车站或城市".into()));
        }
        Ok(())
    }

    fn launch(&self, q: Query) -> Result<(String, Arc<Job>), ApiError> {
        self.validate(&q)?;
        let permit = self.workers.clone().try_acquire_owned().map_err(|_| {
            ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "busy",
                "查询任务已满，请稍后重试".into(),
            )
        })?;
        let clock = self.clock();
        let serial = self.serial.fetch_add(1, Ordering::Relaxed);
        let id = format!(
            "{:x}-{serial:x}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        );
        let (updates, _) = watch::channel(json!({"stage":"queued"}));
        let job = Arc::new(Job {
            started: Instant::now(),
            cancel: AtomicBool::new(false),
            updates,
            output: Mutex::new(None),
        });
        {
            let mut jobs = self.jobs.lock().map_err(internal)?;
            jobs.retain(|_, job| job.started.elapsed() < TTL);
            if jobs.len() >= 64
                && let Some(oldest) = jobs
                    .iter()
                    .filter(|(_, j)| {
                        matches!(j.updates.borrow()["stage"].as_str(), Some("done" | "error"))
                    })
                    .min_by_key(|(_, j)| j.started)
                    .map(|(id, _)| id.clone())
            {
                jobs.remove(&oldest);
            }
            jobs.insert(id.clone(), job.clone());
        }
        let task = job.clone();
        let task_id = id.clone();
        let app = self.clone();
        tokio::spawn(async move {
            let worker = task.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                app.verifier
                    .run(&app.idx, &q, clock, &worker.cancel, |value| {
                        worker.updates.send_replace(value);
                    })
            })
            .await;
            match outcome {
                Ok(Ok(result)) => {
                    let mut slot = task
                        .output
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    *slot = Some(result);
                    task.updates
                        .send_replace(json!({"stage":"done","job_id":task_id}));
                }
                _ => {
                    eprintln!("railopt search worker failed");
                    task.updates
                        .send_replace(json!({"stage":"error","message":"查询执行失败"}));
                }
            }
        });
        Ok((id, job))
    }
}

#[derive(Deserialize)]
struct StationQuery {
    #[serde(default)]
    q: String,
}

async fn stations(State(app): State<App>, Params(params): Params<StationQuery>) -> ApiResult {
    let needle = params.q.trim().to_lowercase();
    if needle.chars().count() > 100 {
        return Err(invalid("车站搜索词过长".into()));
    }
    let mut cities = HashMap::new();
    let mut rows = Vec::new();
    for s in &app.idx.snapshot.stations {
        if [s.name.as_str(), s.city.as_str(), s.code.as_str()]
            .iter()
            .any(|text| text.to_lowercase().contains(&needle))
        {
            cities.entry(&s.city_id).or_insert(s);
            rows.push(
                json!({"id":s.id,"name":s.name,"city":s.city,"code":s.code,"kind":"station"}),
            );
        }
    }
    let mut city_rows: Vec<_> = cities.values()
        .map(|s| json!({"id":format!("city:{}",s.city_id),"name":s.city,"city":s.city,"kind":"city"}))
        .collect();
    city_rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    city_rows.extend(rows);
    city_rows.truncate(100);
    Ok(Json(Value::Array(city_rows)))
}

async fn health(State(app): State<App>) -> Json<Value> {
    let demo = railopt_data::demo_query();
    let snapshot = &app.idx.snapshot;
    let suggested = if snapshot.source == "12306-web" && snapshot.stations.len() == 2 {
        let mut departures = snapshot.trips.iter().map(|trip| trip.stops[0].dep_abs);
        let mut arrivals = snapshot
            .trips
            .iter()
            .filter_map(|trip| trip.stops.last().map(|stop| stop.arr_abs));
        departures
            .next()
            .zip(arrivals.next())
            .map(|(depart, arrive)| {
                let (depart_from, depart_to) =
                    departures.fold((depart, depart), |(low, high), t| (low.min(t), high.max(t)));
                let (arrive_from, arrive_to) =
                    arrivals.fold((arrive, arrive), |(low, high), t| (low.min(t), high.max(t)));
                Query {
                    from: snapshot.stations[0].id.clone(),
                    to: snapshot.stations[1].id.clone(),
                    depart_from,
                    depart_to,
                    arrive_from,
                    arrive_to,
                    ..Query::default()
                }
            })
    } else {
        None
    };
    Json(json!({
        "ok":true,"snapshot":app.idx.snapshot.version,"source":app.idx.snapshot.source,
        "simulated":app.idx.snapshot.simulated,"observed_at":app.idx.snapshot.observed_at,
        "provider":{"live":app.verifier.provider.enabled(),"state":app.verifier.provider.state(),
            "requests_sent":app.verifier.provider.requests_sent()},
        "demo_query":app.demo.then_some(demo),"suggested_query":suggested,
        "station_count":app.idx.snapshot.stations.len(),"trip_count":app.idx.snapshot.trips.len(),
    }))
}

fn search_body(payload: Result<Json<Value>, JsonRejection>) -> Result<Query, ApiError> {
    let value = body(payload)?;
    for field in [
        "from",
        "to",
        "depart_from",
        "depart_to",
        "arrive_from",
        "arrive_to",
    ] {
        if value.get(field).is_none() {
            return Err(invalid(format!("缺少搜索字段 {field}")));
        }
    }
    serde_json::from_value(value).map_err(|error| invalid(error.to_string()))
}

async fn search_sync(
    State(app): State<App>,
    payload: Result<Json<Value>, JsonRejection>,
) -> ApiResult {
    let (id, job) = app.launch(search_body(payload)?)?;
    let mut updates = job.updates.subscribe();
    updates
        .wait_for(|value| matches!(value["stage"].as_str(), Some("done" | "error")))
        .await
        .map_err(internal)?;
    job_result(&job, &id)
}

async fn search_async(
    State(app): State<App>,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (id, _) = app.launch(search_body(payload)?)?;
    Ok((StatusCode::ACCEPTED, Json(json!({"job_id":id}))))
}

fn job_result(job: &Job, id: &str) -> ApiResult {
    let output = job.output.lock().map_err(internal)?;
    let result = output.as_ref().ok_or_else(|| {
        if job.updates.borrow()["stage"] == "error" {
            internal("worker error")
        } else {
            ApiError(StatusCode::CONFLICT, "in_progress", "查询仍在执行".into())
        }
    })?;
    Ok(Json(json!({"job_id":id,"result":result})))
}

async fn result(State(app): State<App>, Path(id): Path<String>) -> ApiResult {
    let job = app.job(&id)?;
    job_result(&job, &id)
}

async fn cancel(State(app): State<App>, Path(id): Path<String>) -> ApiResult {
    let job = app.job(&id)?;
    job.cancel.store(true, Ordering::Relaxed);
    Ok(Json(json!({"job_id":id,"cancellation_requested":true})))
}

async fn events(State(app): State<App>, Path(id): Path<String>) -> Result<Response, ApiError> {
    let job = app.job(&id)?;
    let mut updates = job.updates.subscribe();
    let (sender, receiver) = tokio::sync::mpsc::channel(2);
    tokio::spawn(async move {
        loop {
            let value = updates.borrow_and_update().clone();
            let terminal = matches!(value["stage"].as_str(), Some("done" | "error"));
            if sender.send(value).await.is_err() || terminal {
                break;
            }
            tokio::select! {
                result = updates.changed() => if result.is_err() { break },
                _ = sender.closed() => break,
            }
        }
    });
    let stream = ReceiverStream::new(receiver)
        .map(|value| Ok::<_, Infallible>(Event::default().data(value.to_string())));
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

#[derive(Deserialize)]
struct Rerank {
    job_id: String,
    weights: Weights,
}

async fn rerank_cached(
    State(app): State<App>,
    payload: Result<Json<Rerank>, JsonRejection>,
) -> ApiResult {
    let request = body(payload)?;
    validate_weights(&request.weights).map_err(invalid)?;
    let job = app.job(&request.job_id)?;
    let output = job.output.lock().map_err(internal)?;
    let result = output
        .as_ref()
        .ok_or_else(|| ApiError(StatusCode::CONFLICT, "in_progress", "查询仍在执行".into()))?;
    let mut verified = result.itineraries.clone();
    let now = app.clock();
    if verified
        .iter()
        .flat_map(|itinerary| &itinerary.legs)
        .any(|leg| leg.expires_at.is_some_and(|expiry| expiry <= now))
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "quotes_expired",
            "已验证报价已过期，请重新搜索".into(),
        ));
    }
    rerank(&mut verified, &request.weights);
    Ok(Json(
        json!({"scope":"cached_verified_only","snapshot":result.coverage.snapshot,
        "as_of":result.coverage.as_of,"itineraries":verified}),
    ))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if portable::selected() {
        return portable::run().await;
    }
    let imported = std::env::var_os("RAILOPT_SNAPSHOT");
    let demo = imported.is_none();
    let idx = match imported {
        Some(file) => railopt_data::load(&PathBuf::from(file))?,
        None => railopt_data::demo(),
    };
    let cache = match std::env::var_os("RAILOPT_SQLITE") {
        Some(file) => Cache::open(&PathBuf::from(file))?,
        None => Cache::memory()?,
    };
    let provider: Box<dyn OfferProvider> = match std::env::var("RAILOPT_PROVIDER").as_deref() {
        Ok("12306") => Box::new(Railway::new(Some(&idx.snapshot))?),
        Ok("offline") | Err(std::env::VarError::NotPresent) => Box::new(OfficialUnavailable),
        _ => return Err("RAILOPT_PROVIDER 支持 offline 或 12306".into()),
    };
    let app = App {
        idx: Arc::new(idx),
        demo,
        verifier: Arc::new(Verifier::new(provider, cache)),
        jobs: Arc::new(Mutex::new(HashMap::new())),
        serial: Arc::new(AtomicU64::new(1)),
        workers: Arc::new(tokio::sync::Semaphore::new(4)),
    };
    let web = std::env::var("RAILOPT_WEB").unwrap_or_else(|_| "web/dist".into());
    let router = Router::new()
        .route("/health", get(health))
        .route("/v1/stations", get(stations))
        .route("/v1/search", post(search_sync))
        .route("/v1/jobs", post(search_async))
        .route("/v1/jobs/{id}", get(result).delete(cancel))
        .route("/v1/jobs/{id}/events", get(events))
        .route("/v1/rerank", post(rerank_cached))
        .layer(DefaultBodyLimit::max(32 * 1024))
        .fallback_service(ServeDir::new(web))
        .with_state(app);
    let addr: SocketAddr = std::env::var("RAILOPT_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8080".into())
        .parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("RailOptimizer http://{}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}
