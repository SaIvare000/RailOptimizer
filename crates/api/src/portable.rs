mod optimize;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use chrono::NaiveDate;
use railopt_provider::{LiveError, Railway, STATIONS};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

type Active = Arc<Mutex<Option<(String, Arc<AtomicBool>)>>>;
#[derive(Clone)]
struct App {
    railway: Arc<Railway>,
    permit: Arc<Semaphore>,
    active: Active,
}
#[derive(Deserialize)]
struct Direct {
    date: NaiveDate,
    from: String,
    to: String,
}

async fn localhost(request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if host
        .and_then(|h| h.strip_prefix("127.0.0.1:"))
        .and_then(|p| p.parse::<u16>().ok())
        .is_none()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'".parse().unwrap());
    response
}

fn problem(status: StatusCode, code: &str, message: impl ToString) -> Response {
    (
        status,
        Json(json!({"code":code,"message":message.to_string()})),
    )
        .into_response()
}

fn network_status(error: &LiveError) -> StatusCode {
    match error {
        LiveError::Input => StatusCode::BAD_REQUEST,
        LiveError::Restricted(_) => StatusCode::TOO_MANY_REQUESTS,
        LiveError::Interrupted => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::BAD_GATEWAY,
    }
}

async fn direct(State(app): State<App>, Json(form): Json<Direct>) -> Response {
    let Ok(permit) = app.permit.clone().try_acquire_owned() else {
        return problem(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "上一笔查询仍在运行。",
        );
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        app.railway.direct_sample(
            form.date,
            &form.from,
            &form.to,
            Instant::now() + Duration::from_secs(12),
            &AtomicBool::new(false),
        )
    })
    .await
    {
        Ok(Ok(sample)) => Json(sample).into_response(),
        Ok(Err(error)) => problem(network_status(&error), "acquisition", error),
        Err(_) => problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "查询执行失败。",
        ),
    }
}
async fn status(State(app): State<App>) -> Json<Value> {
    Json(
        json!({"mode":"12306-optimizer","provider":{"state":app.railway.state(),"requests_sent":app.railway.requests_sent()}}),
    )
}
async fn stations() -> Json<Value> {
    Json(
        json!({"stations":STATIONS.iter().map(|row| json!({"code":row.0,"name":row.1})).collect::<Vec<_>>() }),
    )
}
pub fn selected() -> bool {
    cfg!(feature = "portable") || std::env::args_os().any(|arg| arg == OsStr::new("--portable"))
}
pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let app = App {
        railway: Arc::new(Railway::new(None)?),
        permit: Arc::new(Semaphore::new(1)),
        active: Arc::new(Mutex::new(None)),
    };
    let routes = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("portable/optimizer.html")) }),
        )
        .route(
            "/direct",
            get(|| async { Html(include_str!("portable/index.html")) }),
        )
        .route(
            "/portable.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("portable/style.css"),
                )
            }),
        )
        .route(
            "/portable.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("portable/app.js"),
                )
            }),
        )
        .route(
            "/optimizer.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("portable/optimizer.js"),
                )
            }),
        )
        .route("/health", get(status))
        .route("/v1/12306/direct", post(direct))
        .route("/v1/optimize", post(optimize::run))
        .route("/v1/optimize/cancel", post(optimize::cancel))
        .route("/v1/optimize/stations", get(stations))
        .layer(DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn(localhost))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    println!("RailOptimizer 12306: {url}");
    if !std::env::args_os().any(|arg| arg == OsStr::new("--no-open")) {
        #[cfg(windows)]
        let _ = std::process::Command::new("explorer.exe").arg(&url).spawn();
        #[cfg(not(windows))]
        let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    }
    axum::serve(listener, routes).await?;
    Ok(())
}
