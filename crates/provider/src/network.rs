use crate::{LiveError, Railway, Sample, StationName};
use chrono::{Days, NaiveDate, Utc};
use railopt_core::{Offer, Snapshot, Station, Stop, Trip};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

const MAX_GROUPS: usize = 12;
type Hub = (&'static str, &'static str, f64, f64);
pub const STATIONS: &[Hub] = &[
    ("VNP", "北京南", 116.38, 39.87),
    ("TJP", "天津", 117.21, 39.14),
    ("SJP", "石家庄", 114.48, 38.02),
    ("ZAF", "郑州东", 113.78, 34.76),
    ("WHN", "武汉", 114.42, 30.61),
    ("CWQ", "长沙南", 113.06, 28.15),
    ("IZQ", "广州南", 113.27, 22.99),
    ("IOQ", "深圳北", 114.03, 22.61),
    ("AOH", "上海虹桥", 121.33, 31.20),
    ("NKH", "南京南", 118.80, 31.97),
    ("HGH", "杭州东", 120.21, 30.29),
    ("NXG", "南昌西", 115.79, 28.63),
    ("JGK", "济南西", 116.90, 36.67),
];

pub struct TripRequest<'a> {
    pub date: NaiveDate,
    pub from: &'a str,
    pub to: &'a str,
    pub via: &'a [String],
    pub catalog: &'a [StationName],
    pub next_day: bool,
    pub allow_optional_stops: bool,
}
#[derive(Serialize)]
pub struct Checked {
    date: NaiveDate,
    from: String,
    to: String,
    rows: usize,
    other_stations: usize,
    invalid_rows: usize,
}
#[derive(Serialize)]
pub struct NetworkReport {
    pub via: Vec<String>,
    pub segments: Vec<Checked>,
    pub failures: Vec<String>,
    pub conflicting_trips: usize,
    pub stop: &'static str,
    pub network_ms: f64,
    pub http_requests: usize,
}

type Group = (NaiveDate, String, String);
fn jobs_for(request: &TripRequest<'_>) -> (Vec<Group>, Vec<String>) {
    let TripRequest {
        date,
        from,
        to,
        via,
        catalog,
        next_day,
        allow_optional_stops,
    } = *request;
    let mut jobs = Vec::new();
    let next = date + Days::new(1);
    let push = |jobs: &mut Vec<Group>, day, a: &str, b: &str| jobs.push((day, a.into(), b.into()));
    if !via.is_empty() {
        let route: Vec<_> = std::iter::once(from)
            .chain(via.iter().map(String::as_str))
            .chain(std::iter::once(to))
            .collect();
        for pair in route.windows(2) {
            push(&mut jobs, date, pair[0], pair[1]);
        }
        // Search long tickets only after the constituent stops can have independent station evidence.
        push(&mut jobs, date, from, to);
        if next_day {
            for pair in route[1..].windows(2) {
                push(&mut jobs, next, pair[0], pair[1]);
            }
        }
        for span in (2..route.len() - 1).rev() {
            for endpoints in route.windows(span + 1) {
                push(&mut jobs, date, endpoints[0], endpoints[span]);
            }
        }
        (jobs, via.to_vec())
    } else {
        push(&mut jobs, date, from, to);
        let hubs = if allow_optional_stops {
            suggested(from, to, catalog)
        } else {
            Vec::new()
        };
        for hub in &hubs {
            push(&mut jobs, date, from, hub);
            push(&mut jobs, date, hub, to);
            if next_day {
                push(&mut jobs, next, hub, to);
            }
        }
        (jobs, hubs)
    }
}
fn route_anchor(code: &str, catalog: &[StationName]) -> Option<&'static Hub> {
    STATIONS
        .iter()
        .find(|station| station.0 == code)
        .or_else(|| {
            let city = &catalog.iter().find(|station| station.code == code)?.city;
            if city.is_empty() {
                return None;
            }
            STATIONS.iter().find(|hub| {
                catalog
                    .iter()
                    .any(|station| station.code == hub.0 && station.city == *city)
            })
        })
}

fn distance(a: &Hub, b: &Hub) -> f64 {
    ((a.2 - b.2) * 0.85).hypot(a.3 - b.3)
}

fn suggested(from: &str, to: &str, catalog: &[StationName]) -> Vec<String> {
    let origin = route_anchor(from, catalog);
    let destination = route_anchor(to, catalog);
    let candidates = || STATIONS.iter().filter(|hub| hub.0 != from && hub.0 != to);
    if let (Some(a), Some(b)) = (origin, destination) {
        let direct = distance(a, b);
        let mut nearby: Vec<_> = candidates()
            .filter_map(|hub| {
                let (x, y) = (distance(a, hub), distance(hub, b));
                (x + y < direct * 1.25 && x.max(y) < direct * 0.95)
                    .then_some((x + y + 0.2 * (x - y).abs(), hub.0))
            })
            .collect();
        nearby.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)));
        if !nearby.is_empty() {
            return nearby
                .into_iter()
                .take(2)
                .map(|(_, code)| code.into())
                .collect();
        }
    }
    // The directory contains names and cities rather than coordinates. A known
    // endpoint can still contribute a nearby hub when the other has no anchor.
    let mut hubs = Vec::new();
    for anchor in [origin, destination].into_iter().flatten() {
        if let Some((_, code)) = candidates()
            .filter(|hub| hub.0 != anchor.0 && !hubs.iter().any(|code| code == hub.0))
            .map(|hub| (distance(anchor, hub), hub.0))
            .filter(|(distance, _)| *distance <= 2.5)
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)))
        {
            hubs.push(code.to_owned());
        }
    }
    hubs
}

impl Railway {
    pub fn acquire(
        &self,
        request: TripRequest<'_>,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<(Snapshot, NetworkReport), LiveError> {
        let started = Instant::now();
        let sent = self.requests_sent();
        let (mut jobs, via) = jobs_for(&request);
        let last = (Utc::now() + chrono::Duration::hours(8)).date_naive() + Days::new(14);
        jobs.retain(|(day, _, _)| *day <= last);
        let expected = jobs.len();
        let mut report = NetworkReport {
            via,
            segments: Vec::new(),
            failures: Vec::new(),
            conflicting_trips: 0,
            stop: "bounded",
            network_ms: 0.0,
            http_requests: 0,
        };
        let mut parts = Vec::new();
        for (date, from, to) in jobs.into_iter().take(MAX_GROUPS) {
            if cancel.load(Ordering::Relaxed) {
                report.stop = "cancelled";
                break;
            }
            if Instant::now() >= deadline {
                report.stop = "timeout";
                break;
            }
            match self.direct_sample(date, &from, &to, deadline, cancel) {
                Ok(sample) => {
                    report.segments.push(Checked {
                        date,
                        from,
                        to,
                        rows: sample.snapshot.trips.len(),
                        other_stations: sample.diagnostics.other_stations,
                        invalid_rows: sample.diagnostics.invalid_rows,
                    });
                    parts.push(sample);
                }
                Err(error) if parts.is_empty() => return Err(error),
                Err(error) => {
                    report
                        .failures
                        .push(format!("{date} {from} → {to} · {error}"));
                    report.stop = match error {
                        LiveError::Interrupted if cancel.load(Ordering::Relaxed) => "cancelled",
                        LiveError::Interrupted => "timeout",
                        LiveError::Restricted(_) => "restricted",
                        _ => "source_unavailable",
                    };
                    break;
                }
            }
        }
        if parts.is_empty() {
            return Err(LiveError::Interrupted);
        }
        if expected > MAX_GROUPS && report.stop == "bounded" {
            report.stop = "request_budget";
        }
        report.http_requests = self.requests_sent().saturating_sub(sent);
        report.network_ms = started.elapsed().as_secs_f64() * 1000.;
        let required = [request.from, request.to]
            .into_iter()
            .chain(request.via.iter().map(String::as_str));
        let (snapshot, conflicts) = assemble_observed(parts, required);
        report.conflicting_trips = conflicts;
        Ok((snapshot, report))
    }
}

struct Slice {
    trip: Trip,
    positions: Option<(u16, u16)>,
    offers: Vec<Offer>,
}
/// Join independently observed intervals without inventing links or quotes.
pub fn assemble_observed<'a>(
    parts: impl IntoIterator<Item = Sample>,
    required: impl IntoIterator<Item = &'a str>,
) -> (Snapshot, usize) {
    let mut stations = BTreeMap::<String, Station>::new();
    let mut instances = BTreeMap::<_, Vec<Slice>>::new();
    let mut observed = 0;
    for part in parts {
        let s = part.snapshot;
        observed = observed.max(s.observed_at);
        for station in s.stations {
            let previous = stations
                .entry(station.id.clone())
                .or_insert_with(|| station.clone());
            if previous.name == previous.id && station.id != station.name {
                *previous = station;
            }
        }
        let mut quotes = BTreeMap::<_, Vec<_>>::new();
        for offer in s.offers {
            quotes
                .entry((offer.key.trip_id.clone(), offer.key.service_date))
                .or_default()
                .push(offer);
        }
        for trip in s.trips {
            let key = (trip.trip_id.clone(), trip.service_date);
            instances.entry(key.clone()).or_default().push(Slice {
                trip,
                positions: part.positions.get(&key).copied(),
                offers: quotes.remove(&key).unwrap_or_default(),
            });
        }
    }
    for code in required {
        stations.entry(code.into()).or_insert_with(|| {
            let name = STATIONS
                .iter()
                .find(|row| row.0 == code)
                .map_or(code, |row| row.1);
            Station {
                id: code.into(),
                code: code.into(),
                city_id: code.into(),
                name: name.into(),
                city: name.into(),
            }
        });
    }
    let (mut trips, mut offers) = (Vec::new(), Vec::new());
    let mut conflicts = 0;
    for slices in instances.into_values() {
        if slices.len() > 1 {
            if let Some((trip, quotes)) = merge(&slices) {
                trips.push(trip);
                offers.extend(quotes);
                continue;
            }
            conflicts += 1;
        }
        let best = slices
            .into_iter()
            .max_by_key(|s| s.trip.stops[1].arr_abs - s.trip.stops[0].dep_abs)
            .unwrap();
        trips.push(best.trip);
        offers.extend(best.offers);
    }
    (
        Snapshot {
            version: format!("live-window-{observed}"),
            source: "12306-web".into(),
            simulated: false,
            observed_at: observed,
            stations: stations.into_values().collect(),
            trips,
            offers,
            transfers: Vec::new(),
        },
        conflicts,
    )
}
#[derive(Default)]
struct Event {
    station: String,
    arr: Option<i64>,
    dep: Option<i64>,
}

fn merge(slices: &[Slice]) -> Option<(Trip, Vec<Offer>)> {
    let mut events = BTreeMap::<u16, Event>::new();
    let mut seats = BTreeSet::new();
    let first = &slices[0].trip;
    for slice in slices {
        if first.train_no != slice.trip.train_no {
            return None;
        }
        let (a, b) = slice.positions?;
        for (index, pos) in [(0, a), (1, b)] {
            let stop = &slice.trip.stops[index];
            let event = events.entry(pos).or_default();
            if !event.station.is_empty() && event.station != stop.station_id {
                return None;
            }
            event.station.clone_from(&stop.station_id);
            let (old, new) = if index == 0 {
                (&mut event.dep, stop.dep_abs)
            } else {
                (&mut event.arr, stop.arr_abs)
            };
            if old.is_some_and(|v| v != new) {
                return None;
            }
            *old = Some(new);
        }
        seats.extend(slice.trip.seats.iter().cloned());
    }
    let mut indices = BTreeMap::new();
    let mut stops = Vec::<Stop>::new();
    for (pos, event) in events {
        let arr = event.arr.or(event.dep)?;
        let dep = event.dep.or(event.arr)?;
        if arr > dep || stops.last().is_some_and(|stop| stop.dep_abs >= arr) {
            return None;
        }
        let seq = stops.len();
        indices.insert(pos, seq);
        stops.push(Stop {
            station_id: event.station,
            seq,
            arr_abs: arr,
            dep_abs: dep,
        });
    }
    let mut offers = BTreeMap::new();
    for slice in slices {
        let (a, b) = slice.positions?;
        for mut offer in slice.offers.iter().cloned() {
            offer.key.board_seq = indices[&a];
            offer.key.alight_seq = indices[&b];
            let known = offers
                .entry(offer.key.clone())
                .or_insert_with(|| offer.clone());
            if offer.observed_at > known.observed_at {
                *known = offer;
            }
        }
    }
    Some((
        Trip {
            stops,
            seats: seats.into_iter().collect(),
            ..first.clone()
        },
        offers.into_values().collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_preserves_only_paid_intervals_and_the_ordered_stop_evidence() {
        use railopt_core::{OfferKey, Stock};
        let date = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let slice = |codes: (&str, &str), positions: (u16, u16), times: (i64, i64), fare: i64| {
            let seats = vec!["second".into()];
            let stops = [codes.0, codes.1]
                .into_iter()
                .zip([times.0, times.1])
                .enumerate()
                .map(|(seq, (code, t))| Stop {
                    station_id: code.into(),
                    seq,
                    arr_abs: t,
                    dep_abs: t,
                })
                .collect();
            let trip = Trip {
                trip_id: "G1".into(),
                service_date: date,
                train_no: "G1".into(),
                kind: "G".into(),
                seats,
                cancelled: false,
                stops,
            };
            let offer = Offer {
                key: OfferKey {
                    trip_id: "G1".into(),
                    service_date: date,
                    board_seq: 0,
                    alight_seq: 1,
                    seat_class: "second".into(),
                },
                stock: Stock::Available(2),
                price_fen: Some(fare),
                observed_at: 1,
                expires_at: 10,
                source: "test".into(),
            };
            Slice {
                trip,
                positions: Some(positions),
                offers: vec![offer],
            }
        };
        let parts = [
            slice(("VNP", "NKH"), (1, 4), (1000, 1020), 800),
            slice(("NKH", "HGH"), (4, 6), (1025, 1040), 900),
            slice(("HGH", "AOH"), (6, 8), (1043, 1060), 700),
            slice(("VNP", "AOH"), (1, 8), (1000, 1060), 1700),
        ];
        let (trip, offers) = merge(&parts).unwrap();
        assert_eq!(
            trip.stops
                .iter()
                .map(|s| s.station_id.as_str())
                .collect::<Vec<_>>(),
            ["VNP", "NKH", "HGH", "AOH"]
        );
        assert_eq!(offers.len(), 4);
        assert!(
            offers.iter().any(|o| o.key.board_seq == 0
                && o.key.alight_seq == 3
                && o.price_fen == Some(1700))
        );
        assert!(
            !offers
                .iter()
                .any(|o| o.key.board_seq == 0 && o.key.alight_seq == 2)
        );
    }

    #[test]
    fn adjacent_groups_precede_optional_long_tickets_and_respect_input_order() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let via = vec!["NKH".into(), "HGH".into()];
        let q = TripRequest {
            date,
            from: "VNP",
            to: "AOH",
            via: &via,
            catalog: &[],
            next_day: true,
            allow_optional_stops: false,
        };
        let (requests, actual) = jobs_for(&q);
        assert_eq!(actual, via);
        let pairs: Vec<_> = requests[..3]
            .iter()
            .map(|(day, a, b)| (*day, a.as_str(), b.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (date, "VNP", "NKH"),
                (date, "NKH", "HGH"),
                (date, "HGH", "AOH")
            ]
        );
        assert!(requests.contains(&(date + Days::new(1), "HGH".into(), "AOH".into())));
        let distinct: BTreeSet<_> = requests.iter().collect();
        assert_eq!(distinct.len(), requests.len());
    }

    #[test]
    fn missing_destination_anchor_still_tries_guangzhou_south() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let q = TripRequest {
            date,
            from: "IOQ",
            to: "FBZ",
            via: &[],
            catalog: &[],
            next_day: false,
            allow_optional_stops: true,
        };
        let (jobs, hubs) = jobs_for(&q);
        assert_eq!(hubs, ["IZQ"]);
        assert_eq!(
            jobs,
            [
                (date, "IOQ".into(), "FBZ".into()),
                (date, "IOQ".into(), "IZQ".into()),
                (date, "IZQ".into(), "FBZ".into()),
            ]
        );
        assert_eq!(suggested("FBZ", "IOQ", &[]), ["IZQ"]);
        assert_eq!(
            jobs_for(&TripRequest {
                allow_optional_stops: false,
                ..q
            })
            .0
            .len(),
            1
        );
    }

    #[test]
    fn station_catalog_can_supply_a_city_anchor_for_an_unmapped_station() {
        let station = |code: &str, name: &str, city: &str| StationName {
            code: code.into(),
            name: name.into(),
            city: city.into(),
            pinyin: String::new(),
            initials: String::new(),
            aliases: Vec::new(),
        };
        let catalog = [
            station("SZQ", "深圳", "深圳"),
            station("IOQ", "深圳北", "深圳"),
            station("FBZ", "防城港北", "防城港"),
        ];
        assert!(suggested("SZQ", "FBZ", &[]).is_empty());
        assert_eq!(suggested("SZQ", "FBZ", &catalog), ["IZQ"]);
    }
}
