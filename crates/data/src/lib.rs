pub mod gtfs;
use railopt_core::*;
use std::path::Path;

pub const FIXTURE_JSON: &str = include_str!("../../../fixtures/demo.json");
pub const QUERY_JSON: &str = include_str!("../../../fixtures/query.json");

pub fn load(path: &Path) -> Result<Index, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    decode(&bytes)
}

pub fn decode(bytes: &[u8]) -> Result<Index, String> {
    let snapshot = serde_json::from_slice(bytes).map_err(|e| format!("快照 JSON 无效：{e}"))?;
    Index::new(snapshot)
}

pub fn demo() -> Index {
    decode(FIXTURE_JSON.as_bytes()).expect("built-in demo fixture is valid")
}

pub fn demo_query() -> Query {
    serde_json::from_str(QUERY_JSON).expect("built-in demo query is valid")
}

/// Deterministic xorshift64 generator. All input intervals are materialized explicitly.
pub struct Seed(u64);
impl Seed {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn pick(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

pub fn synth(
    seed: u64,
    stations: usize,
    trips: usize,
    stop_limit: usize,
    complete: bool,
) -> (Snapshot, Query) {
    assert!(stations >= 2 && stop_limit >= 2);
    let mut rng = Seed::new(seed);
    let demo = demo();
    let base = demo_query().depart_from;
    let as_of = demo.snapshot.observed_at;
    let date = demo.snapshot.trips[0].service_date;
    let mut snapshot = Snapshot {
        version: format!("synth-{seed}-{stations}-{trips}-{stop_limit}-{complete}"),
        source: "RailOpt 合成网络".into(),
        simulated: true,
        observed_at: as_of,
        stations: (0..stations)
            .map(|i| Station {
                id: format!("s{i}"),
                city_id: format!("c{}", i / 2),
                city: format!("城市{}", i / 2),
                name: format!("车站{}", i % 7),
                code: format!("S{i}"),
            })
            .collect(),
        trips: Vec::new(),
        offers: Vec::new(),
        transfers: Vec::new(),
    };
    for from in (0..stations - 1).step_by(2) {
        snapshot.transfers.push(Transfer {
            from: format!("s{from}"),
            to: format!("s{}", from + 1),
            min_duration: 12,
            cost_fen: 300,
            source: "合成测试".into(),
        });
    }
    for i in 0..trips {
        let size = 2 + rng.pick((stop_limit.min(stations) - 1) as u64) as usize;
        let max_start = if complete { 440 } else { 180 };
        let start = base + rng.pick(max_start) as i64;
        let mut route = Vec::new();
        while route.len() < size {
            let station = rng.pick(stations as u64) as usize;
            if !route.contains(&station) {
                route.push(station);
            }
        }
        if i % 3 == 0 && (stations <= 100 || i < 90) {
            route.retain(|&s| s != 0 && s != stations - 1);
            route.insert(0, 0);
            route.truncate(size - 1);
            route.push(stations - 1);
        }
        let mut minute = start;
        let stops: Vec<_> = route
            .into_iter()
            .enumerate()
            .map(|(seq, station)| {
                minute += 4 + rng.pick(70) as i64;
                Stop {
                    station_id: format!("s{station}"),
                    seq,
                    arr_abs: minute,
                    dep_abs: minute + 2,
                }
            })
            .collect();
        let mut seats = vec!["second".to_string(), "first".to_string()];
        if !complete {
            seats.push("standing".into());
        }
        let trip = Trip {
            trip_id: format!("t{i}"),
            service_date: date,
            train_no: format!("G{i}"),
            kind: if i % 3 == 0 { "G" } else { "D" }.into(),
            seats,
            cancelled: !complete && rng.pick(17) == 0,
            stops,
        };
        for board in 0..trip.stops.len() {
            for alight in board + 1..trip.stops.len() {
                for seat in &trip.seats {
                    let state = if complete { 0 } else { rng.pick(12) };
                    if state == 3 {
                        continue;
                    }
                    snapshot.offers.push(Offer {
                        key: OfferKey {
                            trip_id: trip.trip_id.clone(),
                            service_date: date,
                            board_seq: board,
                            alight_seq: alight,
                            seat_class: seat.clone(),
                        },
                        stock: match state {
                            1 => Stock::Unavailable,
                            2 => Stock::Unknown,
                            _ => {
                                Stock::Available(if complete { 12 } else { 1 + rng.pick(4) as u32 })
                            }
                        },
                        price_fen: (state != 4).then(|| 300 + 50 * rng.pick(250) as i64),
                        observed_at: as_of - 600,
                        expires_at: as_of + if state == 5 { 0 } else { 3600 },
                        source: "合成测试".into(),
                    });
                }
            }
        }
        snapshot.trips.push(trip);
    }
    let query = Query {
        from: "s0".into(),
        to: format!("s{}", stations - 1),
        depart_from: base,
        depart_to: base + 520,
        arrive_from: base
            + if !complete && seed.is_multiple_of(7) {
                150
            } else {
                0
            },
        arrive_to: base + 975,
        max_price_fen: (!complete && seed.is_multiple_of(3)).then_some(12000),
        max_segments: (2 + rng.pick(3)) as u8,
        max_transfers: rng.pick(3) as u8,
        min_transfer: rng.pick(16) as i64,
        allow_standing: !complete && seed.is_multiple_of(3),
        allow_cross_station: !complete && seed.is_multiple_of(2),
        people: if complete { 1 } else { 1 + rng.pick(3) as u32 },
        deadline_ms: 30000,
        preferences: Preferences {
            max_downgrade_minutes: (!complete && seed.is_multiple_of(4)).then_some(50),
            preferred_departure: (!complete && seed.is_multiple_of(5)).then_some(base + 140),
            ..Preferences::default()
        },
        ..Query::default()
    };
    (snapshot, query)
}
