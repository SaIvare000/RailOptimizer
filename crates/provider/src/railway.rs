//! Adapter between the native 12306 client and RailOptimizer's snapshot model.
mod web;
mod wire;
use super::{Group, OfferProvider, ProviderError, Request};
use chrono::{Duration as Days, NaiveDate, Utc};
use railopt_core::{Offer, Snapshot, Trip};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};
use web::WebConnector;
pub use wire::Sample;
use wire::{BoardSpec, TicketData, observations, sample};

const SOURCE: &str = "12306-web";

#[derive(Debug)]
pub enum LiveError {
    Input,
    Restricted(Duration),
    Interrupted,
    Transport,
    Http(u16),
    Protocol(&'static str),
}

impl std::fmt::Display for LiveError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Input => write!(out, "日期或车站电报码无效，或快照包含重复电报码"),
            Self::Restricted(delay) => {
                write!(out, "数据源返回访问限制，冷却 {} 秒", delay.as_secs())
            }
            Self::Interrupted => write!(out, "查询已取消或超过时限"),
            Self::Transport => write!(out, "无法建立 12306 HTTPS 连接或读取响应"),
            Self::Http(status) => write!(out, "12306 网页返回 HTTP {status}"),
            Self::Protocol(stage) => write!(out, "12306 返回格式不可用（{stage}）"),
        }
    }
}

impl std::error::Error for LiveError {}

pub struct Railway {
    web: WebConnector,
    trips: BTreeMap<(String, NaiveDate), Trip>,
    stations: BTreeMap<String, String>,
    recent: Mutex<BTreeMap<(NaiveDate, String, String), Sample>>,
}

fn validate_spec(date: NaiveDate, from: &str, to: &str) -> Result<(), LiveError> {
    let china_today = (Utc::now() + Days::hours(8)).date_naive();
    let valid_code = |code: &str| code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase());
    if from == to
        || !valid_code(from)
        || !valid_code(to)
        || date < china_today
        || date > china_today + Days::days(14)
    {
        return Err(LiveError::Input);
    }
    Ok(())
}

impl Railway {
    pub fn new(snapshot: Option<&Snapshot>) -> Result<Self, LiveError> {
        let mut stations = BTreeMap::new();
        let mut codes = BTreeSet::new();
        let mut trips = BTreeMap::new();
        if let Some(snapshot) = snapshot {
            if snapshot.simulated {
                return Err(LiveError::Input);
            }
            for station in &snapshot.stations {
                if !codes.insert(&station.code) {
                    return Err(LiveError::Input);
                }
                stations.insert(station.id.clone(), station.code.clone());
            }
            for trip in &snapshot.trips {
                trips.insert((trip.trip_id.clone(), trip.service_date), trip.clone());
            }
        }
        Ok(Self {
            web: WebConnector::new()?,
            stations,
            trips,
            recent: Mutex::default(),
        })
    }

    pub fn requests_sent(&self) -> usize {
        self.web.requests_sent()
    }

    pub fn state(&self) -> &'static str {
        self.web.state()
    }

    fn tickets(
        &self,
        spec: &BoardSpec<'_>,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<(TicketData, i64), LiveError> {
        validate_spec(spec.date, spec.from, spec.to)?;
        self.web.tickets(spec, deadline, cancel)
    }

    /// Read the public station selector without issuing any ticket query.
    pub fn station_catalog(
        &self,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Vec<crate::StationName>, LiveError> {
        self.web.station_catalog(deadline, cancel)
    }

    /// One explicitly selected station pair and boarding date. No network fan-out.
    pub fn import_direct(
        &self,
        date: NaiveDate,
        from: &str,
        to: &str,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Snapshot, LiveError> {
        Ok(self
            .direct_sample(date, from, to, deadline, cancel)?
            .snapshot)
    }

    /// Only the interactive planner opts in to reuse. Direct imports always fetch.
    pub fn recent_sample(&self, date: NaiveDate, from: &str, to: &str) -> Option<Sample> {
        validate_spec(date, from, to).ok()?;
        let cache = self.recent.lock().ok()?;
        let sample = cache.get(&(date, from.into(), to.into()))?;
        fresh(sample, Utc::now().timestamp()).then(|| sample.clone())
    }

    pub fn direct_sample(
        &self,
        date: NaiveDate,
        from: &str,
        to: &str,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Sample, LiveError> {
        let spec = BoardSpec { date, from, to };
        let (data, observed_at) = self.tickets(&spec, deadline, cancel)?;
        let result = sample(&spec, data, observed_at);
        if let Ok(mut cache) = self.recent.lock() {
            cache.retain(|_, entry| fresh(entry, observed_at));
            let key = (date, from.into(), to.into());
            if fresh(&result, observed_at) {
                cache.insert(key, result.clone());
            } else {
                cache.remove(&key);
            }
        }
        Ok(result)
    }
}

// Leave room for the 18 s verification window. Never extend the original quote expiry.
fn fresh(sample: &Sample, now: i64) -> bool {
    let snapshot = &sample.snapshot;
    (0..30).contains(&(now - snapshot.observed_at))
        && sample.diagnostics.invalid_rows == 0
        && !snapshot.offers.is_empty()
        && snapshot
            .offers
            .iter()
            .all(|offer| offer.expires_at > now + 18)
}

#[cfg(test)]
fn direct_snapshot(
    spec: &BoardSpec<'_>,
    data: TicketData,
    observed_at: i64,
) -> Result<Snapshot, LiveError> {
    Ok(sample(spec, data, observed_at).snapshot)
}

impl OfferProvider for Railway {
    fn source(&self) -> &str {
        SOURCE
    }
    fn live_clock(&self) -> bool {
        true
    }
    fn requests_sent(&self) -> usize {
        self.requests_sent()
    }
    fn state(&self) -> &'static str {
        self.state()
    }

    fn lookup(&self, request: Request<'_>) -> Result<Vec<Offer>, ProviderError> {
        let Group {
            from,
            to,
            boarding_date,
        } = request.group;
        let Some(from_code) = self.stations.get(from) else {
            return Ok(Vec::new());
        };
        let Some(to_code) = self.stations.get(to) else {
            return Ok(Vec::new());
        };
        let date = NaiveDate::parse_from_str(boarding_date, "%Y-%m-%d")
            .map_err(|_| ProviderError::Unavailable)?;
        let spec = BoardSpec {
            date,
            from: from_code,
            to: to_code,
        };
        if validate_spec(date, from_code, to_code).is_err() {
            return Ok(Vec::new());
        }
        let (data, now) = self
            .tickets(&spec, request.deadline, request.cancel)
            .map_err(|err| match err {
                LiveError::Restricted(wait) => ProviderError::Restricted(wait),
                LiveError::Interrupted => ProviderError::Interrupted,
                _ => ProviderError::Unavailable,
            })?;
        let (rows, _) = observations(&data, &spec);
        Ok(request
            .keys
            .iter()
            .filter_map(|key| {
                let trip = self.trips.get(&(key.trip_id.clone(), key.service_date))?;
                let board = trip.stops.get(key.board_seq)?;
                let alight = trip.stops.get(key.alight_seq)?;
                if board.station_id != *from || alight.station_id != *to {
                    return None;
                }
                let mut matches = rows.iter().filter(|row| {
                    row.id == key.trip_id
                        && row.train_no == trip.train_no
                        && row.service_date == key.service_date
                        && row.board_minute == board.dep_abs
                        && row.arrival_minute == alight.arr_abs
                });
                let row = matches.next()?;
                if matches.next().is_some() {
                    return None;
                }
                row.quote(key.clone(), now)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{web::advertised_route, wire::ObservedTrip};
    use chrono::NaiveTime;
    use railopt_core::{OfferKey, Stock, local_time};
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    fn tomorrow() -> NaiveDate {
        (Utc::now() + Days::hours(8) + Days::days(1)).date_naive()
    }

    fn raw(date: NaiveDate, stock: &str, price: &str) -> String {
        let service = (date - Days::days(1)).format("%Y%m%d").to_string();
        let mut fields = vec![""; 56];
        for (i, value) in [
            (2, "24000G000010"),
            (3, "G1"),
            (6, "VNP"),
            (7, "AOH"),
            (8, "23:50"),
            (9, "00:35"),
            (10, "00:45"),
            (11, "Y"),
            (13, service.as_str()),
            (30, stock),
            (39, price),
        ] {
            fields[i] = value;
        }
        fields.join("|")
    }

    fn response(body: &str, status: &str, extra: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
            body.len()
        )
    }

    fn server(responses: Vec<String>) -> (Railway, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut railway = Railway::new(None).unwrap();
        railway
            .web
            .set_test_origin(format!("http://{address}").parse().unwrap());
        let task = std::thread::spawn(move || {
            responses
                .iter()
                .map(|response| {
                    let (mut conn, _) = listener.accept().unwrap();
                    conn.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                    let mut reader = BufReader::new(&mut conn);
                    let mut request = String::new();
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                        request.push_str(&line);
                        line.clear();
                    }
                    conn.write_all(response.as_bytes()).unwrap();
                    request
                })
                .collect()
        });
        (railway, task)
    }

    #[test]
    fn advertised_route_is_same_origin_and_read_only() {
        assert_eq!(
            advertised_route("var CLeftTicketUrl = 'leftTicket/queryG';").as_deref(),
            Some("/otn/leftTicket/queryG")
        );
        for html in [
            "var CLeftTicketUrl = '//evil.test/leftTicket/query';",
            "var CLeftTicketUrl = 'leftTicket/query?other';",
            "var CLeftTicketUrl = 'login';",
            "var CLeftTicketUrl = 'leftTicket/query%2F';",
        ] {
            assert!(advertised_route(html).is_none());
        }
    }

    #[test]
    fn anonymous_session_reads_one_od_and_keeps_boarding_date_distinct() {
        let date = tomorrow();
        let body = json!({"status":true,"httpstatus":200,"data":{
            "result":[raw(date, "有", "O012340006")], "map":{"VNP":"北京南","AOH":"上海虹桥"}
        }})
        .to_string();
        let (railway, observed) = server(vec![
            response(
                "var CLeftTicketUrl = 'leftTicket/queryG';",
                "200 OK",
                "Set-Cookie: anonymous=test; Path=/\r\n",
            ),
            response(&body, "200 OK", ""),
        ]);
        let snapshot = railway
            .import_direct(
                date,
                "VNP",
                "AOH",
                Instant::now() + Duration::from_secs(5),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(!snapshot.simulated);
        assert_eq!(snapshot.trips.len(), 1);
        let trip = &snapshot.trips[0];
        assert_eq!(trip.service_date, date - Days::days(1));
        assert!(local_time(trip.stops[0].dep_abs).starts_with(&format!("{date}T23:50")));
        assert!(
            local_time(trip.stops[1].arr_abs)
                .starts_with(&format!("{}T00:35", date + Days::days(1)))
        );
        assert!(matches!(snapshot.offers[0].stock, Stock::AtLeast(1)));
        assert_eq!(snapshot.offers[0].price_fen, Some(12340));
        assert_eq!(railway.requests_sent(), 2);
        assert_eq!(railway.state(), "reachable");
        let cached = railway.recent_sample(date, "VNP", "AOH").unwrap();
        assert_eq!(cached.snapshot.observed_at, snapshot.observed_at);
        assert!(fresh(&cached, snapshot.observed_at + 29));
        assert!(!fresh(&cached, snapshot.observed_at + 30));
        assert!(!fresh(&cached, snapshot.observed_at - 1));
        assert!(railway.recent_sample(date, "AOH", "VNP").is_none());
        assert!(
            railway
                .recent_sample(date + Days::days(1), "VNP", "AOH")
                .is_none()
        );
        assert_eq!(railway.requests_sent(), 2);
        let requests = observed.join().unwrap();
        assert!(requests[0].starts_with("GET /otn/leftTicket/init "));
        assert!(requests[1].starts_with("GET /otn/leftTicket/queryG?"));
        assert!(requests[1].contains(&format!("leftTicketDTO.train_date={date}")));
        assert!(requests[1].contains("purpose_codes=ADULT"));
        assert!(requests[1].contains("cookie: anonymous=test"));

        let idx = railopt_core::Index::new(snapshot).unwrap();
        let dep = trip_minute(date, "23:50");
        let mut query = railopt_core::Query {
            from: "VNP".into(),
            to: "AOH".into(),
            depart_from: dep,
            depart_to: dep,
            arrive_from: dep,
            arrive_to: dep + 200,
            ..Default::default()
        };
        let solve = |query: &railopt_core::Query| {
            railopt_core::search(
                &idx,
                query,
                railopt_core::Run {
                    engine: railopt_core::Engine::Rounds,
                    as_of: idx.snapshot.observed_at,
                    overlay: &BTreeMap::new(),
                    deadline: Instant::now() + Duration::from_secs(2),
                    cancel: &AtomicBool::new(false),
                },
            )
            .unwrap()
        };
        assert_eq!(solve(&query).itineraries.len(), 1);
        query.people = 2;
        let result = solve(&query);
        assert!(result.itineraries.is_empty());
        assert_eq!(result.pending.len(), 1);
    }

    fn trip_minute(date: NaiveDate, time: &str) -> i64 {
        date.and_time(NaiveTime::parse_from_str(time, "%H:%M").unwrap())
            .and_utc()
            .timestamp()
            / 60
            - 480
    }

    #[test]
    fn native_transport_keeps_its_origin_and_stops_on_redirect() {
        let default = Railway::new(None).unwrap();
        assert_eq!(default.web.test_origin().as_str(), "https://kyfw.12306.cn/");
        assert_eq!(default.requests_sent(), 0);
        let (railway, requests) = server(vec![response(
            "",
            "302 Found",
            "Location: /otn/other-service\r\n",
        )]);
        let result = railway.direct_sample(
            tomorrow(),
            "VNP",
            "AOH",
            Instant::now() + Duration::from_secs(3),
            &AtomicBool::new(false),
        );
        assert!(matches!(result, Err(LiveError::Http(302))));
        assert_eq!(railway.requests_sent(), 1);
        assert_eq!(requests.join().unwrap().len(), 1);
    }

    #[test]
    fn restricted_response_never_triggers_fallback() {
        let (railway, requests) = server(vec![response(
            "",
            "429 Too Many Requests",
            "Retry-After: 75\r\n",
        )]);
        for _ in 0..2 {
            let result = railway.import_direct(
                tomorrow(),
                "VNP",
                "AOH",
                Instant::now() + Duration::from_secs(3),
                &AtomicBool::new(false),
            );
            assert!(matches!(result, Err(LiveError::Restricted(wait)) if wait.as_secs() >= 74));
        }
        assert_eq!(requests.join().unwrap().len(), 1);
        assert_eq!(railway.requests_sent(), 1);
        assert_eq!(railway.state(), "restricted");
    }

    #[test]
    fn live_verifier_matches_exact_timetable_and_advances_quote_clock() {
        let date = tomorrow();
        let spec = BoardSpec {
            date,
            from: "VNP",
            to: "AOH",
        };
        let records = vec![raw(date, "3", "O012340006")];
        let mut snapshot = direct_snapshot(
            &spec,
            TicketData {
                result: records.clone(),
                map: BTreeMap::new(),
            },
            Utc::now().timestamp() - 500,
        )
        .unwrap();
        let mut wrong = snapshot.trips[0].clone();
        wrong.trip_id = "incorrect-instance".into();
        snapshot.trips.push(wrong);
        let idx = railopt_core::Index::new(snapshot).unwrap();
        let body = json!({"status":true,"httpstatus":200,"data":{"result":records}}).to_string();
        let (mock, requests) = server(vec![
            response("var CLeftTicketUrl = 'leftTicket/queryG';", "200 OK", ""),
            response(&body, "200 OK", ""),
        ]);
        let mut railway = Railway::new(Some(&idx.snapshot)).unwrap();
        railway.web.set_test_origin(mock.web.test_origin());
        let verifier = crate::Verifier::new(railway, crate::Cache::memory().unwrap());
        let dep = trip_minute(date, "23:50");
        let q = railopt_core::Query {
            from: "VNP".into(),
            to: "AOH".into(),
            depart_from: dep,
            depart_to: dep,
            arrive_from: dep,
            arrive_to: dep + 60,
            people: 2,
            ..Default::default()
        };
        let last = idx.snapshot.observed_at;
        let cancel = AtomicBool::new(false);
        let result = verifier.run(&idx, &q, last, &cancel, |_| {}).unwrap();
        assert_eq!(result.stats.provider_requests, 1);
        assert_eq!(result.itineraries.len(), 1);
        assert_eq!(result.itineraries[0].legs[0].key.trip_id, "24000G000010");
        assert_eq!(result.itineraries[0].total_price_fen, Some(24680));
        assert!(result.itineraries[0].legs[0].observed_at.unwrap() > last);
        assert_eq!(result.pending.len(), 1);
        assert!(!result.coverage.pareto_certified);
        assert_eq!(requests.join().unwrap().len(), 2);

        let result = verifier
            .run(
                &idx,
                &railopt_core::Query {
                    budget_requests: 0,
                    ..q
                },
                last,
                &cancel,
                |_| {},
            )
            .unwrap();
        assert_eq!(result.stats.cache_hits, 1);
        assert_eq!(result.itineraries.len(), 1);
    }

    #[test]
    fn ambiguous_or_unavailable_values_are_preserved() {
        let date = tomorrow();
        let spec = BoardSpec {
            date,
            from: "VNP",
            to: "AOH",
        };
        for (inventory, price, expected_fare, expected) in [
            ("无", "O012340006", Some(12340), "unavailable"),
            ("--", "O012340006", Some(12340), "unknown"),
            ("候补", "O012340006", Some(12340), "unavailable"),
            ("3", "O012340006O014550005", None, "available"),
            ("3", "invalid", None, "available"),
        ] {
            let raw = raw(date, inventory, price);
            let row = ObservedTrip::decode(&raw, &spec).unwrap();
            let quote = row
                .quote(
                    OfferKey {
                        trip_id: "id".into(),
                        service_date: date,
                        board_seq: 0,
                        alight_seq: 1,
                        seat_class: "second".into(),
                    },
                    1,
                )
                .unwrap();
            assert_eq!(quote.price_fen, expected_fare);
            assert_eq!(serde_json::to_value(quote.stock).unwrap()["kind"], expected);
        }
    }
}
