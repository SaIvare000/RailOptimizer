//! An observer for the first-party ticket page and its declared read-only query URL.
use super::{
    LiveError,
    wire::{BoardSpec, TicketData, decode_reply},
};
use crate::stations::{StationName, decode_station_catalog};
use chrono::Utc;
use reqwest::{Client, StatusCode, Url, redirect};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const ORIGIN: &str = "https://kyfw.12306.cn";
const STATION_LIST: &str = "/otn/resources/js/framework/station_name.js";
const PAGE: &str = "/otn/leftTicket/init";
const QUERY: &str = "/otn/leftTicket/query";
const MAX_BYTES: usize = 2_097_152;
const MIN_SPACING: Duration = Duration::from_secs(1);
const ROUTE_AGE: Duration = Duration::from_secs(300);
const MIN_BACKOFF: Duration = Duration::from_secs(60);

struct Endpoint {
    url: Url,
    read_at: Instant,
}

#[derive(Default)]
enum Backoff {
    #[default]
    Ready,
    WaitUntil(Instant),
    Blocked,
}

impl Backoff {
    fn remaining(&self) -> Option<Duration> {
        match self {
            Self::Ready => None,
            Self::WaitUntil(until) => until.checked_duration_since(Instant::now()),
            Self::Blocked => Some(Duration::MAX),
        }
    }
}

struct State {
    endpoint: Option<Endpoint>,
    previous_start: Option<Instant>,
    backoff: Backoff,
    label: &'static str,
}

pub(super) struct WebConnector {
    client: Client,
    origin: Url,
    executor: Option<tokio::runtime::Runtime>,
    state: Mutex<State>,
    sent: AtomicUsize,
}

struct Window<'a> {
    deadline: Instant,
    cancelled: &'a AtomicBool,
}

impl Window<'_> {
    fn check(&self) -> Result<(), LiveError> {
        if self.cancelled.load(Ordering::Relaxed) || Instant::now() >= self.deadline {
            Err(LiveError::Interrupted)
        } else {
            Ok(())
        }
    }

    async fn cancelled(&self) {
        while !self.cancelled.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

pub(super) fn advertised_route(html: &str) -> Option<String> {
    const VAR: &str = "var CLeftTicketUrl";
    let (_, assignment) = html.split_once(VAR)?;
    let literal = assignment.trim_start().strip_prefix('=')?.trim_start();
    let quote = literal.as_bytes().first().copied()?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let (text, _) = literal[1..].split_once(char::from(quote))?;
    let relative = text
        .trim_start_matches('/')
        .strip_prefix("otn/")
        .unwrap_or(text);
    let suffix = relative.strip_prefix("leftTicket/query")?;
    if !suffix.is_empty() && !(suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_alphabetic()) {
        return None;
    }
    Some(format!("{QUERY}{suffix}"))
}

fn query_url(endpoint: &Url, spec: &BoardSpec<'_>) -> Url {
    let mut url = endpoint.clone();
    let date = spec.date.to_string();
    url.query_pairs_mut().extend_pairs([
        ("leftTicketDTO.train_date", date.as_str()),
        ("leftTicketDTO.from_station", spec.from),
        ("leftTicketDTO.to_station", spec.to),
        ("purpose_codes", "ADULT"),
    ]);
    url
}

fn backoff(headers: &reqwest::header::HeaderMap) -> Duration {
    let advised = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|delay| {
            if let Ok(seconds) = delay.parse::<u64>() {
                Some(Duration::from_secs(seconds))
            } else {
                let time = chrono::DateTime::parse_from_rfc2822(delay).ok()?;
                (time.timestamp() - Utc::now().timestamp())
                    .try_into()
                    .ok()
                    .map(Duration::from_secs)
            }
        })
        .unwrap_or(MIN_BACKOFF);
    advised.max(MIN_BACKOFF)
}

impl WebConnector {
    pub(super) fn new() -> Result<Self, LiveError> {
        let origin = Url::parse(ORIGIN).expect("fixed 12306 origin");
        let client = Client::builder()
            .user_agent("RailOpt/0.1 native read-only")
            .cookie_store(true)
            .redirect(redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(9))
            .build()
            .map_err(|_| LiveError::Transport)?;
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| LiveError::Transport)?;
        Ok(Self {
            client,
            origin,
            executor: Some(executor),
            sent: AtomicUsize::new(0),
            state: Mutex::new(State {
                endpoint: None,
                previous_start: None,
                backoff: Backoff::Ready,
                label: "configured",
            }),
        })
    }

    #[cfg(test)]
    pub(super) fn test_origin(&self) -> Url {
        self.origin.clone()
    }

    #[cfg(test)]
    pub(super) fn set_test_origin(&mut self, origin: Url) {
        assert_eq!(origin.host_str(), Some("127.0.0.1"));
        self.origin = origin;
    }

    pub(super) fn requests_sent(&self) -> usize {
        self.sent.load(Ordering::Relaxed)
    }

    pub(super) fn state(&self) -> &'static str {
        self.state
            .try_lock()
            .map_or("querying", |state| state.label)
    }

    async fn download(
        &self,
        state: &mut State,
        url: Url,
        window: &Window<'_>,
    ) -> Result<Vec<u8>, LiveError> {
        window.check()?;
        let delay = state.previous_start.map_or(Duration::ZERO, |last| {
            MIN_SPACING.saturating_sub(last.elapsed())
        });
        let fetch = async {
            if delay != Duration::ZERO {
                tokio::time::sleep(delay).await;
            }
            window.check()?;
            state.previous_start = Some(Instant::now());
            self.sent.fetch_add(1, Ordering::Relaxed);
            let mut response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|_| LiveError::Transport)?;
            match response.status() {
                StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                    return Err(LiveError::Restricted(backoff(response.headers())));
                }
                status if !status.is_success() => return Err(LiveError::Http(status.as_u16())),
                _ => {}
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| LiveError::Transport)? {
                if chunk.len() > MAX_BYTES - bytes.len() {
                    return Err(LiveError::Protocol("响应超过大小限制"));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(bytes)
        };
        tokio::select! {
            biased;
            _ = window.cancelled() => Err(LiveError::Interrupted),
            result = tokio::time::timeout(window.deadline.saturating_duration_since(Instant::now()), fetch) => {
                result.unwrap_or(Err(LiveError::Interrupted))
            }
        }
    }

    async fn resolve(&self, state: &mut State, window: &Window<'_>) -> Result<Url, LiveError> {
        if let Some(endpoint) = &state.endpoint
            && endpoint.read_at.elapsed() <= ROUTE_AGE
        {
            return Ok(endpoint.url.clone());
        }
        let page = self.origin.join(PAGE).expect("fixed page path");
        let bytes = self.download(state, page, window).await?;
        let html = std::str::from_utf8(&bytes).map_err(|_| LiveError::Protocol("查询页面编码"))?;
        let path = advertised_route(html).ok_or(LiveError::Protocol("未公布余票查询路径"))?;
        let url = self.origin.join(&path).expect("checked query path");
        state.endpoint = Some(Endpoint {
            url: url.clone(),
            read_at: Instant::now(),
        });
        Ok(url)
    }

    pub(super) fn station_catalog(
        &self,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Vec<StationName>, LiveError> {
        let mut state = self.state.lock().map_err(|_| LiveError::Transport)?;
        let window = Window {
            deadline,
            cancelled: cancel,
        };
        Self::check_request(&state, &window)?;
        let url = self
            .origin
            .join(STATION_LIST)
            .expect("fixed station list path");
        let result = self
            .executor
            .as_ref()
            .expect("live runtime")
            .block_on(self.download(&mut state, url, &window))
            .and_then(|bytes| decode_station_catalog(&bytes));
        // This static resource shares rate limits but does not report ticket-service health.
        Self::record_restriction(&mut state, &result);
        result
    }

    fn check_request(state: &State, window: &Window<'_>) -> Result<(), LiveError> {
        window.check()?;
        if let Some(wait) = state.backoff.remaining() {
            return Err(LiveError::Restricted(wait));
        }
        Ok(())
    }

    fn record_restriction<T>(state: &mut State, result: &Result<T, LiveError>) {
        if let Err(LiveError::Restricted(wait)) = result {
            state.backoff = Instant::now()
                .checked_add(*wait)
                .map_or(Backoff::Blocked, Backoff::WaitUntil);
            state.endpoint = None;
            state.label = "restricted";
        }
    }

    pub(super) fn tickets(
        &self,
        spec: &BoardSpec<'_>,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<(TicketData, i64), LiveError> {
        let mut state = self.state.lock().map_err(|_| LiveError::Transport)?;
        let window = Window {
            deadline,
            cancelled: cancel,
        };
        Self::check_request(&state, &window)?;
        let result = self
            .executor
            .as_ref()
            .expect("live runtime")
            .block_on(async {
                let url = query_url(&self.resolve(&mut state, &window).await?, spec);
                let bytes = self.download(&mut state, url, &window).await?;
                Ok((decode_reply(&bytes)?, Utc::now().timestamp()))
            });
        Self::record_restriction(&mut state, &result);
        state.label = match &result {
            Ok(_) => "reachable",
            Err(LiveError::Restricted(_)) => "restricted",
            Err(LiveError::Interrupted) => "interrupted",
            Err(_) => {
                state.endpoint = None;
                "source_unavailable"
            }
        };
        result
    }
}

impl Drop for WebConnector {
    fn drop(&mut self) {
        if let Some(executor) = self.executor.take() {
            executor.shutdown_background();
        }
    }
}
