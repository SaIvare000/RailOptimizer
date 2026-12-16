use chrono::NaiveDate;
use railopt_core::*;
use std::{
    collections::BTreeMap,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

type Service<'a> = (&'a str, &'a [(&'a str, i64)], i64);

fn fixture(services: &[Service<'_>]) -> Index {
    let service_date = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
    let stations = ["O", "B", "C", "D"]
        .into_iter()
        .map(|x| Station {
            id: x.into(),
            code: x.into(),
            city_id: x.into(),
            city: x.into(),
            name: x.into(),
        })
        .collect();
    let mut trips = Vec::new();
    let mut offers = Vec::new();
    for &(name, route, fare) in services {
        let stops = route
            .iter()
            .enumerate()
            .map(|(seq, &(station, t))| Stop {
                station_id: station.into(),
                seq,
                arr_abs: t,
                dep_abs: t,
            })
            .collect();
        trips.push(Trip {
            trip_id: name.into(),
            train_no: name.into(),
            service_date,
            kind: "G".into(),
            seats: vec!["second".into()],
            cancelled: false,
            stops,
        });
        offers.push(Offer {
            key: OfferKey {
                trip_id: name.into(),
                service_date,
                board_seq: 0,
                alight_seq: route.len() - 1,
                seat_class: "second".into(),
            },
            stock: Stock::Available(4),
            observed_at: 10,
            expires_at: 400,
            price_fen: Some(fare),
            source: "test".into(),
        });
    }
    Index::new_observed(Snapshot {
        version: "test".into(),
        source: "test".into(),
        simulated: true,
        observed_at: 10,
        stations,
        trips,
        offers,
        transfers: vec![],
    })
    .unwrap()
}
fn q() -> Query {
    Query {
        from: "O".into(),
        to: "D".into(),
        depart_from: 990,
        depart_to: 1050,
        arrive_from: 1000,
        arrive_to: 1200,
        max_segments: 4,
        max_transfers: 4,
        ..Query::default()
    }
}
fn execute(idx: &Index, query: &Query, via: &[&str], engine: Engine) -> SearchResult {
    search_via(
        idx,
        query,
        &via.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
        Run {
            engine,
            as_of: 15,
            deadline: Instant::now() + Duration::from_secs(2),
            cancel: &AtomicBool::new(false),
            overlay: &BTreeMap::new(),
        },
    )
    .unwrap()
}

#[test]
fn through_ticket_counts_all_stops_in_order_without_changing_trains() {
    let idx = fixture(&[
        ("bypass", &[("O", 1000), ("D", 1030)], 100),
        (
            "correct",
            &[("O", 1000), ("B", 1020), ("C", 1040), ("D", 1060)],
            600,
        ),
        (
            "reverse",
            &[("O", 1000), ("C", 1010), ("B", 1020), ("D", 1050)],
            400,
        ),
    ]);
    let q = Query {
        max_segments: 1,
        max_transfers: 0,
        ..q()
    };
    for engine in [Engine::Rounds, Engine::Oracle, Engine::Dijkstra] {
        let result = execute(&idx, &q, &["B", "C"], engine);
        assert_eq!(result.itineraries.len(), 1);
        assert_eq!(result.itineraries[0].legs[0].train_no, "correct");
        assert_eq!(result.itineraries[0].objectives[2], 0);
        let reverse = execute(&idx, &q, &["C", "B"], engine);
        assert_eq!(reverse.itineraries.len(), 1);
        assert_eq!(reverse.itineraries[0].legs[0].train_no, "reverse");
    }
}

#[test]
fn multiple_transfers_still_obey_count_and_total_budget() {
    let idx = fixture(&[
        ("one", &[("O", 1000), ("B", 1030)], 1000),
        ("two", &[("B", 1050), ("C", 1080)], 2000),
        ("three", &[("C", 1100), ("D", 1130)], 3000),
        ("skip", &[("O", 1000), ("C", 1050)], 1000),
    ]);
    let query = q();
    let r = execute(&idx, &query, &["B", "C"], Engine::Rounds);
    assert_eq!(r.itineraries.len(), 1);
    assert_eq!(r.itineraries[0].objectives[2], 2);
    assert_eq!(r.itineraries[0].total_price_fen, Some(6000));
    assert!(
        execute(
            &idx,
            &Query {
                max_transfers: 1,
                ..query.clone()
            },
            &["B", "C"],
            Engine::Rounds
        )
        .itineraries
        .is_empty()
    );
    assert!(
        execute(
            &idx,
            &Query {
                max_price_fen: Some(5999),
                ..query
            },
            &["B", "C"],
            Engine::Rounds
        )
        .itineraries
        .is_empty()
    );
}
