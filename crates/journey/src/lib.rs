//! Shared snapshot-to-itinerary workflow for the terminal and HTTP entry points.
mod timetable;
mod timetable_journey;
use chrono::{Days, NaiveDate, Utc};
use railopt_core::{Engine, Index, Query, Run, SearchResult, Snapshot, Termination, search_via};
use railopt_provider::{LiveError, NetworkReport, Railway, STATIONS, StationName, TripRequest};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
pub use timetable::Goal;
pub use timetable_journey::{
    TimetableReport, search_timetable, search_timetable_with_preview, search_timetable_with_updates,
};

pub const MAX_WAYPOINTS: usize = 4;

pub fn china_today() -> NaiveDate {
    (Utc::now() + chrono::Duration::hours(8)).date_naive()
}

pub fn last_bookable_day() -> NaiveDate {
    china_today() + Days::new(14)
}

pub fn acquire(
    railway: &Railway,
    date: NaiveDate,
    query: &Query,
    via: &[String],
    catalog: &[StationName],
    next_day: bool,
    cancel: &AtomicBool,
) -> Result<(Snapshot, NetworkReport), LiveError> {
    railway.acquire(
        TripRequest {
            date,
            from: &query.from,
            to: &query.to,
            via,
            catalog,
            next_day,
            allow_optional_stops: query.max_segments > 1,
        },
        Instant::now() + Duration::from_secs(18),
        cancel,
    )
}

#[derive(Serialize)]
pub struct Answer {
    pub from_name: String,
    pub to_name: String,
    pub required: Vec<String>,
    pub automatic_hubs: Vec<String>,
    pub result: SearchResult,
    pub acquisition: Option<NetworkReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timetable: Option<TimetableReport>,
}

pub fn solve(
    snapshot: Snapshot,
    q: &Query,
    via: &[String],
    acquisition: Option<NetworkReport>,
    cancel: &AtomicBool,
) -> Result<Answer, String> {
    let demo = snapshot.simulated;
    let idx = if demo {
        Index::new(snapshot)?
    } else {
        Index::new_observed(snapshot)?
    };
    let name = |code: &str| {
        idx.snapshot
            .stations
            .iter()
            .find_map(|station| {
                if station.id == code {
                    Some(station.name.clone())
                } else if code.strip_prefix("city:") == Some(&station.city_id) {
                    Some(station.city.clone())
                } else {
                    None
                }
            })
            .or_else(|| {
                STATIONS
                    .iter()
                    .find(|row| row.0 == code)
                    .map(|row| row.1.into())
            })
            .unwrap_or_else(|| code.into())
    };
    let as_of = if demo {
        idx.snapshot.observed_at
    } else {
        Utc::now().timestamp()
    };
    let mut result = search_via(
        &idx,
        q,
        via,
        Run {
            engine: Engine::Rounds,
            as_of,
            deadline: Instant::now() + Duration::from_secs(4),
            cancel,
            overlay: &BTreeMap::new(),
        },
    )?;
    if let Some(network) = &acquisition {
        result.stats.network_ms = network.network_ms;
        result.stats.provider_requests = network.http_requests;
        if result.termination == Termination::Complete {
            result.termination = match network.stop {
                "timeout" => Termination::Timeout,
                "cancelled" => Termination::Cancelled,
                "request_budget" => Termination::RequestBudget,
                "source_unavailable" | "restricted" => Termination::SourceUnavailable,
                _ => Termination::SnapshotIncomplete,
            };
        }
        result.coverage.pareto_certified = false;
        result.coverage.weighted_certified = false;
    }
    Ok(Answer {
        from_name: name(&q.from),
        to_name: name(&q.to),
        required: via.iter().map(|code| name(code)).collect(),
        automatic_hubs: acquisition
            .as_ref()
            .filter(|_| via.is_empty())
            .map_or_else(Vec::new, |network| {
                network.via.iter().map(|code| name(code)).collect()
            }),
        result,
        acquisition,
        timetable: None,
    })
}

pub fn demo_date() -> NaiveDate {
    let minute = railopt_data::demo_query().depart_from;
    chrono::DateTime::from_timestamp(minute * 60 + 8 * 3600, 0)
        .expect("built-in demo date is valid")
        .date_naive()
}

pub fn demo() -> (Snapshot, Vec<String>) {
    let mut snapshot = railopt_data::demo().snapshot;
    let midpoint = railopt_core::Station {
        id: "HNY".into(),
        code: "HNY".into(),
        city_id: "hengyang".into(),
        name: "衡阳东".into(),
        city: "衡阳".into(),
    };
    snapshot.stations.push(midpoint);
    for trip in &mut snapshot.trips {
        if trip.train_no != "G905" {
            continue;
        }
        let mut stop = trip.stops[1].clone();
        stop.station_id = "HNY".into();
        stop.seq = 1;
        stop.arr_abs -= 30;
        stop.dep_abs -= 30;
        trip.stops.insert(1, stop);
        for (seq, stop) in trip.stops.iter_mut().enumerate() {
            stop.seq = seq;
        }
        for offer in &mut snapshot.offers {
            if offer.key.trip_id == trip.trip_id && offer.key.service_date == trip.service_date {
                if offer.key.board_seq >= 1 {
                    offer.key.board_seq += 1;
                }
                if offer.key.alight_seq >= 1 {
                    offer.key.alight_seq += 1;
                }
            }
        }
    }
    (snapshot, vec!["HNY".into(), "CSS".into()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_shows_two_ordered_stops_and_does_not_offer_a_bypass() {
        let (snapshot, via) = demo();
        let query = railopt_data::demo_query();
        let r = solve(snapshot, &query, &via, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.required, ["衡阳东", "长沙南"]);
        assert!(!r.result.itineraries.is_empty());
        assert!(
            r.result
                .itineraries
                .iter()
                .flat_map(|p| &p.legs)
                .all(|leg| leg.train_no != "G901")
        );
    }
}
