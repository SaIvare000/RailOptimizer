use railopt_core::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn run(idx: &Index, query: &Query, engine: Engine) -> SearchResult {
    search(
        idx,
        query,
        Run {
            engine,
            as_of: idx.snapshot.observed_at,
            deadline: Instant::now() + Duration::from_secs(10),
            cancel: &AtomicBool::new(false),
            overlay: &BTreeMap::new(),
        },
    )
    .unwrap()
}

fn vectors(result: &SearchResult) -> BTreeSet<Vector> {
    result.itineraries.iter().map(|i| i.objectives).collect()
}

fn check_constraints(idx: &Index, q: &Query, itinerary: &Itinerary) {
    use chrono::DateTime;
    let minute = |time: &str| DateTime::parse_from_rfc3339(time).unwrap().timestamp() / 60;
    let legs = &itinerary.legs;
    let start = minute(&legs[0].depart);
    let end = minute(&legs.last().unwrap().arrive);
    assert!((q.depart_from..=q.depart_to).contains(&start));
    assert!((q.arrive_from..=q.arrive_to).contains(&end));
    let from = |place: &str, station: &str| {
        idx.snapshot.stations.iter().any(|s| {
            s.id == station && (s.id == place || place.strip_prefix("city:") == Some(&s.city_id))
        })
    };
    assert!(from(&q.from, &legs[0].from));
    assert!(from(&q.to, &legs.last().unwrap().to));
    assert_eq!(itinerary.objectives[0], end - start);
    assert!(legs.len() <= usize::from(q.max_segments));
    let mut price = 0;
    let mut downgrade = 0;
    let mut transfers = 0;
    let mut changes = 0;
    let wanted = idx
        .snapshot
        .trips
        .iter()
        .filter(|t| !t.cancelled)
        .flat_map(|t| &t.seats)
        .filter(|seat| {
            (q.seat_classes.is_empty() || q.seat_classes.contains(*seat))
                && (q.allow_standing || *seat != "standing")
        })
        .map(|seat| q.preferences.seat_rank.get(seat).copied().unwrap_or(3))
        .min()
        .unwrap_or(0);
    for (i, leg) in legs.iter().enumerate() {
        assert_eq!(leg.people, q.people);
        assert_eq!(leg.status, Status::Verified);
        let offer = idx
            .snapshot
            .offers
            .iter()
            .find(|o| o.key == leg.key)
            .unwrap();
        let trip = idx
            .snapshot
            .trips
            .iter()
            .find(|t| t.trip_id == leg.key.trip_id && t.service_date == leg.key.service_date)
            .unwrap();
        assert!(
            !trip.cancelled && (q.train_kinds.is_empty() || q.train_kinds.contains(&trip.kind))
        );
        assert!(q.seat_classes.is_empty() || q.seat_classes.contains(&leg.key.seat_class));
        assert!(q.allow_standing || leg.key.seat_class != "standing");
        assert!(matches!(offer.stock, Stock::Available(count) if count >= q.people));
        assert!(
            offer.observed_at <= idx.snapshot.observed_at
                && offer.expires_at > idx.snapshot.observed_at
        );
        price += offer.price_fen.unwrap() * i64::from(q.people);
        assert_eq!(trip.stops[leg.key.board_seq].station_id, leg.from);
        assert_eq!(trip.stops[leg.key.alight_seq].station_id, leg.to);
        let rank = q
            .preferences
            .seat_rank
            .get(&leg.key.seat_class)
            .copied()
            .unwrap_or(3);
        if rank > wanted {
            downgrade += minute(&leg.arrive) - minute(&leg.depart);
        }
        if let Some(prev) = i.checked_sub(1).map(|p| &legs[p]) {
            if prev.key.trip_id == leg.key.trip_id && prev.key.service_date == leg.key.service_date
            {
                changes += 1;
                assert_eq!(prev.key.alight_seq, leg.key.board_seq);
                assert!(leg.possible_seat_change && leg.transfer_buffer.is_none());
            } else {
                transfers += 1;
                let mut minimum = q.min_transfer;
                if let Some(transfer) = &leg.cross_station {
                    assert!(q.allow_cross_station);
                    assert_eq!(transfer.from, prev.to);
                    assert_eq!(transfer.to, leg.from);
                    minimum += transfer.min_duration;
                    price += transfer.cost_fen * i64::from(q.people);
                } else {
                    assert_eq!(prev.to, leg.from);
                }
                let buffer = minute(&leg.depart) - minute(&prev.arrive) - minimum;
                assert!(buffer >= 0);
                assert_eq!(leg.transfer_buffer, Some(buffer));
            }
        }
    }
    assert!(q.max_price_fen.is_none_or(|budget| price <= budget));
    assert!(
        q.preferences
            .max_downgrade_minutes
            .is_none_or(|maximum| downgrade <= maximum)
    );
    assert!(transfers <= i64::from(q.max_transfers));
    assert_eq!(itinerary.total_price_fen, Some(price));
    assert_eq!(itinerary.objectives[2], transfers);
    assert_eq!(itinerary.objectives[7], changes);
}

#[test]
fn oracle_matches_all_objective_vectors_on_1200_networks() {
    let weights = [
        DEFAULT_WEIGHTS,
        [0.; DIM],
        [1., 0., 0., 0., 0., 0., 0., 0., 0., 0.],
        [0., 1., 0., 0., 0., 0., 0., 0., 0., 0.],
        [0.2, 1., 2., 1., 1., 3., 1., 1., 0.5, 2.],
    ];
    let mut feasible = 0;
    for seed in 1..=1200 {
        let (snapshot, mut query) = railopt_data::synth(
            seed,
            4 + seed as usize % 3,
            5 + seed as usize % 4,
            4,
            seed % 4 == 0,
        );
        if seed % 11 == 0 {
            query.train_kinds.insert("G".into());
        }
        if seed % 13 == 0 {
            query.seat_classes.insert("second".into());
        }
        let idx = Index::new(snapshot).unwrap();
        let oracle = run(&idx, &query, Engine::Oracle);
        let optimized = run(&idx, &query, Engine::Rounds);
        assert_eq!(
            oracle.coverage.pareto_certified, optimized.coverage.pareto_certified,
            "seed {seed}"
        );
        assert_eq!(
            oracle.coverage.weighted_certified, optimized.coverage.weighted_certified,
            "seed {seed}"
        );
        assert_eq!(vectors(&oracle), vectors(&optimized), "seed {seed}");
        assert_eq!(
            vectors(&oracle),
            vectors(&run(&idx, &query, Engine::LabelSetting)),
            "seed {seed}"
        );
        feasible += optimized.itineraries.len();
        for option in &optimized.itineraries {
            check_constraints(&idx, &query, option);
        }
        for (i, weights) in weights.iter().enumerate() {
            let best = |r: &SearchResult| {
                r.itineraries
                    .iter()
                    .map(|o| score(&o.objectives, weights))
                    .min_by(f64::total_cmp)
            };
            assert_eq!(best(&oracle), best(&optimized), "seed {seed}");
            if i == seed as usize % 5 {
                query.preferences.weights = *weights;
                let dijkstra = run(&idx, &query, Engine::Dijkstra);
                assert_eq!(best(&oracle), best(&dijkstra), "Dijkstra seed {seed}");
            }
        }
    }
    assert!(feasible > 500);
    eprintln!("1200 seeds, {feasible} independently checked Pareto itineraries");
}

#[test]
fn frozen_demo_covers_split_inventory_timing_and_cross_station() {
    let idx = railopt_data::demo();
    let mut query = railopt_data::demo_query();
    query.people = 2;
    let r = run(&idx, &query, Engine::Rounds);
    let split = r
        .itineraries
        .iter()
        .find(|i| i.legs.iter().all(|l| l.train_no == "G905"))
        .unwrap();
    assert_eq!(split.total_price_fen, Some(79000));
    assert_eq!(split.legs[1].key.seat_class, "first");
    assert!(split.legs[1].possible_seat_change);
    assert_eq!(split.objectives[2], 0);
    assert!(r.pending.iter().any(|p| p.status == Status::Expired));
    assert!(
        r.pending
            .iter()
            .any(|p| p.status == Status::Unknown && p.total_price_fen.is_none())
    );
    assert!(!r.coverage.pareto_certified);

    query.from = "GZB".into();
    query.to = "WUH".into();
    query.min_transfer = 25;
    let r = run(&idx, &query, Engine::Rounds);
    assert!(
        r.itineraries
            .iter()
            .any(|p| p.legs.len() == 2 && p.legs[1].transfer_buffer == Some(0))
    );
    query.min_transfer = 26;
    assert!(run(&idx, &query, Engine::Rounds).itineraries.is_empty());

    query.to = "HKO".into();
    assert!(run(&idx, &query, Engine::Rounds).itineraries.is_empty());
    query.allow_cross_station = true;
    let r = run(&idx, &query, Engine::Rounds);
    assert_eq!(r.itineraries[0].total_price_fen, Some(59800));
    assert_eq!(r.itineraries[0].legs[1].transfer_buffer, Some(9));
    query.max_price_fen = Some(59799);
    assert!(run(&idx, &query, Engine::Rounds).itineraries.is_empty());
}

#[test]
fn service_day_is_not_boarding_day_and_cancelled_or_namesake_are_distinct() {
    let idx = railopt_data::demo();
    let mut q = railopt_data::demo_query();
    q.from = "YYE".into();
    q.to = "WUH".into();
    q.depart_from += 1000;
    q.depart_to += 1200;
    q.arrive_from += 1000;
    q.arrive_to += 1000;
    let result = run(&idx, &q, Engine::Rounds);
    let leg = &result.itineraries[0].legs[0];
    assert_eq!(leg.key.service_date.to_string(), "2026-12-08");
    assert!(leg.depart.starts_with("2026-12-09"));
    assert_eq!(leg.train_no, "K315");
    q.depart_from += 1440;
    q.depart_to += 1440;
    q.arrive_from += 1440;
    q.arrive_to += 1440;
    let next = run(&idx, &q, Engine::Rounds);
    assert!(next.itineraries.is_empty());
    assert!(
        next.pending
            .iter()
            .all(|p| p.legs[0].key.service_date.to_string() == "2026-12-09")
    );
    let mut q = railopt_data::demo_query();
    q.from = "GZN".into();
    assert!(run(&idx, &q, Engine::Rounds).itineraries.is_empty());
    q.from = "GZS".into();
    assert!(
        run(&idx, &q, Engine::Rounds)
            .itineraries
            .iter()
            .flat_map(|p| &p.legs)
            .all(|leg| leg.key.trip_id != "cancelled")
    );
}

#[test]
fn status_respects_interruption_and_scope() {
    let idx = railopt_data::demo();
    let query = railopt_data::demo_query();
    for (cancel, deadline, expected) in [
        (true, Instant::now(), Termination::Cancelled),
        (false, Instant::now(), Termination::Timeout),
    ] {
        let r = search(
            &idx,
            &query,
            Run {
                engine: Engine::Rounds,
                as_of: idx.snapshot.observed_at,
                deadline,
                cancel: &AtomicBool::new(cancel),
                overlay: &BTreeMap::new(),
            },
        )
        .unwrap();
        assert_eq!(r.termination, expected);
        assert!(!r.coverage.pareto_certified);
    }
    let mut q = query;
    q.mode = Mode::Fast;
    let r = run(&idx, &q, Engine::Rounds);
    assert!(r.coverage.approximate && !r.coverage.weighted_certified);
}

#[test]
fn raptor_earliest_arrival_matches_arrival_only_under_its_assumptions() {
    for seed in 1..=80 {
        let (snapshot, mut q) = railopt_data::synth(seed, 12, 32, 5, true);
        q.max_transfers = 2;
        q.max_segments = 3;
        q.preferences.weights = [0., 0., 0., 0., 0., 0., 0., 0., 1., 0.];
        let idx = Index::new(snapshot).unwrap();
        let result = run(&idx, &q, Engine::Dijkstra);
        let earliest = result
            .itineraries
            .first()
            .map(|p| p.objectives[8] + q.depart_from);
        assert_eq!(raptor_arrival(&idx, &q).unwrap(), earliest, "seed {seed}");
    }
}

#[test]
fn late_boarding_and_overtaking_preserve_the_fastest_connection() {
    let mut snapshot = railopt_data::demo().snapshot;
    let feeder = snapshot
        .trips
        .iter()
        .find(|trip| trip.trip_id == "feeder")
        .unwrap()
        .clone();
    let quotes: Vec<_> = snapshot
        .offers
        .iter()
        .filter(|quote| quote.key.trip_id == "feeder")
        .cloned()
        .collect();
    for (id, dep_offset, arr_offset) in [("later", 45, 8), ("overtaker", 60, 5)] {
        let mut trip = feeder.clone();
        trip.trip_id = id.into();
        trip.stops[0].arr_abs += dep_offset;
        trip.stops[0].dep_abs += dep_offset;
        trip.stops[1].arr_abs += arr_offset;
        trip.stops[1].dep_abs += arr_offset;
        snapshot.trips.push(trip);
        snapshot
            .offers
            .extend(quotes.iter().cloned().map(|mut offer| {
                offer.key.trip_id = id.into();
                offer
            }));
    }
    let idx = Index::new(snapshot).unwrap();
    let mut q = railopt_data::demo_query();
    q.from = "GZB".into();
    q.to = "WUH".into();
    q.max_segments = 2;
    let exact = run(&idx, &q, Engine::Rounds);
    let fastest = exact
        .itineraries
        .iter()
        .min_by_key(|i| i.objectives[0])
        .unwrap();
    assert_eq!(fastest.legs[0].key.trip_id, "overtaker");
    assert_eq!(fastest.objectives[0], 222);
    assert!(
        exact
            .itineraries
            .iter()
            .any(|i| i.legs[0].key.trip_id == "feeder")
    );
    assert_eq!(vectors(&exact), vectors(&run(&idx, &q, Engine::Oracle)));
}
