use super::{App, network_status, problem};
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::{Days, NaiveDate, NaiveTime};
use railopt_core::Query;
use railopt_journey::{MAX_WAYPOINTS, acquire, china_today, demo, last_bookable_day, solve};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Form {
    token: String,
    date: NaiveDate,
    from: String,
    to: String,
    via: Vec<String>,
    people: u32,
    max_transfers: u8,
    max_segments: u8,
    min_transfer: i64,
    max_price_fen: Option<i64>,
    depart_from: NaiveTime,
    depart_to: NaiveTime,
    arrive_to: Option<NaiveTime>,
    arrive_next_day: bool,
    seat_classes: BTreeSet<String>,
    allow_standing: bool,
    demo: bool,
}
#[derive(Deserialize)]
pub(super) struct Cancel {
    token: String,
}

fn valid_code(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())
}
impl Form {
    fn query(&self) -> Result<Query, String> {
        if self.token.is_empty() || self.token.len() > 80 || self.via.len() > MAX_WAYPOINTS {
            return Err("最多支持四个必经站。".into());
        }
        let mut q = if self.demo {
            railopt_data::demo_query()
        } else {
            let mut unique = BTreeSet::new();
            if self.date < china_today()
                || self.date > last_bookable_day()
                || [self.from.as_str(), self.to.as_str()]
                    .into_iter()
                    .chain(self.via.iter().map(String::as_str))
                    .any(|code| !valid_code(code) || !unique.insert(code))
            {
                return Err("请选择有效日期，起点、终点和各必经站必须互不相同。".into());
            }
            let minute = |date: NaiveDate, time: NaiveTime| {
                date.and_time(time).and_utc().timestamp() / 60 - 480
            };
            let end = self.date + Days::new(u64::from(self.arrive_next_day));
            Query {
                from: self.from.clone(),
                to: self.to.clone(),
                depart_from: minute(self.date, self.depart_from),
                depart_to: minute(self.date, self.depart_to),
                arrive_from: minute(self.date, NaiveTime::MIN),
                arrive_to: minute(
                    end,
                    self.arrive_to
                        .unwrap_or(NaiveTime::from_hms_opt(23, 59, 0).unwrap()),
                ),
                ..Query::default()
            }
        };
        q.people = self.people;
        q.max_transfers = self.max_transfers;
        q.max_segments = self.max_segments;
        q.min_transfer = self.min_transfer;
        q.max_price_fen = self.max_price_fen;
        q.seat_classes.clone_from(&self.seat_classes);
        q.allow_standing = self.allow_standing;
        q.validate()?;
        Ok(q)
    }
}

pub(super) async fn run(
    State(app): State<App>,
    input: Result<Json<Form>, JsonRejection>,
) -> Response {
    let Ok(Json(form)) = input else {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "请检查日期、途径站和搜索条件。",
        );
    };
    let q = match form.query() {
        Ok(q) => q,
        Err(e) => return problem(StatusCode::BAD_REQUEST, "invalid_input", e),
    };
    let Ok(permit) = app.permit.clone().try_acquire_owned() else {
        return problem(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "上一笔查询仍在运行。",
        );
    };
    let flag = Arc::new(AtomicBool::new(false));
    *app.active.lock().unwrap() = Some((form.token.clone(), flag.clone()));
    let active = app.active.clone();
    let answer = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let solver_error = |e| (StatusCode::UNPROCESSABLE_ENTITY, "solver", e);
        let answer = if form.demo {
            let (snapshot, via) = demo();
            solve(snapshot, &q, &via, None, &flag).map_err(solver_error)
        } else {
            acquire(
                &app.railway,
                form.date,
                &q,
                &form.via,
                &[],
                form.arrive_next_day,
                &flag,
            )
            .map_err(|e| (network_status(&e), "acquisition", e.to_string()))
            .and_then(|(snapshot, network)| {
                solve(snapshot, &q, &form.via, Some(network), &flag).map_err(solver_error)
            })
        };
        *active.lock().unwrap() = None;
        answer
    })
    .await;
    match answer {
        Ok(Ok(result)) => Json(result).into_response(),
        Ok(Err((status, code, detail))) => problem(status, code, detail),
        Err(_) => problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "solver",
            "行程优化任务失败。",
        ),
    }
}

pub(super) async fn cancel(State(app): State<App>, Json(req): Json<Cancel>) -> Json<Value> {
    let mut cancelled = false;
    if let Some((key, flag)) = app.active.lock().unwrap().as_ref()
        && key == &req.token
    {
        flag.store(true, Ordering::Relaxed);
        cancelled = true;
    }
    Json(json!({"cancelled":cancelled}))
}
