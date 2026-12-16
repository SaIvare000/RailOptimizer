use railopt_core::*;
use railopt_provider::{Cache, Replay, Verifier};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const WARMUPS: usize = 12;
const RUNS: usize = 120;
const SEED: u64 = 20261208;

#[derive(Default)]
struct Sample {
    ms: f64,
    labels: u64,
    pruned: u64,
    candidates: u64,
    requests: usize,
    hits: usize,
    misses: usize,
    timeout: bool,
    network_ms: f64,
    count: usize,
}

impl From<SearchResult> for Sample {
    fn from(result: SearchResult) -> Self {
        Self {
            labels: result.stats.labels_generated,
            pruned: result.stats.labels_pruned,
            candidates: result.stats.candidate_count,
            requests: result.stats.provider_requests,
            hits: result.stats.cache_hits,
            misses: result.stats.cache_misses,
            timeout: result.termination == Termination::Timeout,
            network_ms: result.stats.network_ms,
            count: result.itineraries.len(),
            ..Self::default()
        }
    }
}

fn run(index: &Index, query: &Query, engine: Engine) -> SearchResult {
    let cancel = AtomicBool::new(false);
    search(
        index,
        query,
        Run {
            engine,
            as_of: index.snapshot.observed_at,
            overlay: &BTreeMap::new(),
            cancel: &cancel,
            deadline: Instant::now() + Duration::from_millis(query.deadline_ms),
        },
    )
    .unwrap()
}

fn peak_rss() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn measure(
    name: &str,
    dataset: Value,
    csv: &mut String,
    mut run: impl FnMut(usize) -> Sample,
) -> Value {
    for sample in 0..WARMUPS {
        std::hint::black_box(run(sample));
    }
    let mut samples = Vec::new();
    for sample in 0..RUNS {
        let start = Instant::now();
        let mut value = std::hint::black_box(run(sample));
        value.ms = start.elapsed().as_secs_f64() * 1000.;
        use std::fmt::Write;
        writeln!(
            csv,
            "{name},{sample},{:.6},{},{},{},{},{},{},{},{:.6},{}",
            value.ms,
            value.labels,
            value.pruned,
            value.candidates,
            value.requests,
            value.hits,
            value.misses,
            value.timeout,
            value.network_ms,
            value.count
        )
        .unwrap();
        samples.push(value);
    }
    let mut times: Vec<_> = samples.iter().map(|s| s.ms).collect();
    times.sort_by(f64::total_cmp);
    let percentile = |p: f64| times[((p * times.len() as f64).ceil() as usize).saturating_sub(1)];
    let mean = |field: fn(&Sample) -> f64| samples.iter().map(field).sum::<f64>() / RUNS as f64;
    let requests: usize = samples.iter().map(|s| s.requests).sum();
    let hits: usize = samples.iter().map(|s| s.hits).sum();
    let misses: usize = samples.iter().map(|s| s.misses).sum();
    let result = json!({ "scenario":name,"dataset":dataset,"samples":RUNS,"warmups":WARMUPS,
        "p50_ms":percentile(0.50),"p95_ms":percentile(0.95),"p99_ms":percentile(0.99),
        "process_peak_rss_kib_so_far":peak_rss(),"labels_mean":mean(|s| s.labels as f64),
        "pruned_mean":mean(|s| s.pruned as f64),"candidate_mean":mean(|s| s.candidates as f64),
        "verified_options_mean":mean(|s| s.count as f64),
        "requests_total":requests,"cache_hits_total":hits,
        "cache_misses_total":misses,
        "cache_hit_rate":(misses + hits > 0).then(|| hits as f64 / (misses + hits) as f64),
        "timeouts":samples.iter().filter(|s| s.timeout).count(),"network_ms_mean":mean(|s| s.network_ms),
    });
    eprintln!("{name} p95 {:.3} ms", percentile(0.95));
    result
}

fn size(idx: &Index, cache: &str) -> Value {
    json!({"version":idx.snapshot.version,"stations":idx.snapshot.stations.len(),"trips":idx.snapshot.trips.len(),
        "offers":idx.snapshot.offers.len(),"max_stops":idx.snapshot.trips.iter().map(|t| t.stops.len()).max(),
        "max_seats":idx.snapshot.trips.iter().map(|t| t.seats.len()).max(),"cache_state":cache,"concurrency":1})
}

fn command(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|r| r.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().into())
        .unwrap_or_default()
}

fn replay(demo: &Index) -> Replay {
    let mut offers = BTreeMap::new();
    for mut offer in demo
        .snapshot
        .offers
        .iter()
        .filter(|o| ["unknown", "expired"].contains(&o.key.trip_id.as_str()))
        .cloned()
    {
        offer.observed_at = demo.snapshot.observed_at;
        offer.expires_at = offer.observed_at + 180;
        offer.price_fen = Some(34000);
        offer.stock = if offer.key.trip_id == "expired" {
            Stock::Available(6)
        } else {
            Stock::Unavailable
        };
        offers.insert(offer.key.clone(), offer);
    }
    Replay {
        offers,
        delay: Duration::from_millis(15),
        namespace: "bench-fixed-delay".into(),
    }
}

fn single_train() -> (Index, Query) {
    let (mut snapshot, mut q) = railopt_data::synth(SEED, 18, 1, 18, true);
    let trip = &mut snapshot.trips[0];
    let departure = q.depart_from + 10;
    let seats = ["first", "second", "business", "standing"];
    trip.seats = seats.iter().map(|s| (*s).into()).collect();
    trip.stops = (0..18)
        .map(|i| Stop {
            station_id: format!("s{i}"),
            seq: i,
            arr_abs: departure + 12 * i as i64,
            dep_abs: departure + 12 * i as i64 + 1,
        })
        .collect();
    snapshot.offers.clear();
    for board in 0..18 {
        for alight in board + 1..18 {
            for (seat_number, seat) in seats.iter().enumerate() {
                snapshot.offers.push(Offer {
                    key: OfferKey {
                        trip_id: trip.trip_id.clone(),
                        service_date: trip.service_date,
                        board_seq: board,
                        alight_seq: alight,
                        seat_class: (*seat).into(),
                    },
                    stock: if alight - board <= 9 {
                        Stock::Available(8)
                    } else {
                        Stock::Unavailable
                    },
                    price_fen: Some(100 + (alight - board) as i64 * (seat_number as i64 + 1) * 125),
                    observed_at: snapshot.observed_at,
                    expires_at: snapshot.observed_at + 120,
                    source: "合成单车基准".into(),
                });
            }
        }
    }
    snapshot.version = "synthetic-18-stops-4-seats".into();
    q.max_segments = 3;
    q.max_transfers = 0;
    q.allow_standing = true;
    (Index::new(snapshot).unwrap(), q)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        return Err("use cargo run --release".into());
    }
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "results".into()));
    fs::create_dir_all(&out)?;
    let mut csv = "scenario,iteration,elapsed_ms,labels,pruned,candidates,requests,hits,misses,timeout,network_ms,verified_options\n".to_string();
    let demo = railopt_data::demo();
    let q = railopt_data::demo_query();
    let mut direct = q.clone();
    direct.max_transfers = 0;
    direct.max_segments = 1;
    let (single, single_query) = single_train();
    let (small, mut small_query) = railopt_data::synth(SEED, 8, 14, 5, true);
    let small = Index::new(small)?;
    small_query.max_segments = 3;
    small_query.max_transfers = 2;
    let mut arr_query = small_query.clone();
    arr_query.preferences.weights = [0., 0., 0., 0., 0., 0., 0., 0., 1., 0.];
    let (medium, mut medium_query) = railopt_data::synth(SEED, 80, 400, 8, true);
    let medium = Index::new(medium)?;
    medium_query.max_segments = 4;
    medium_query.max_transfers = 2;
    medium_query.deadline_ms = 250;
    let mut scenarios = Vec::new();
    for (name, idx, q, engine) in [
        ("direct", &demo, &direct, Engine::Rounds),
        ("single_train_dp", &single, &single_query, Engine::Rounds),
        ("small_oracle", &small, &small_query, Engine::Oracle),
        (
            "small_label_setting",
            &small,
            &small_query,
            Engine::LabelSetting,
        ),
        ("small_rounds", &small, &small_query, Engine::Rounds),
        (
            "small_arrival_dijkstra",
            &small,
            &arr_query,
            Engine::Dijkstra,
        ),
        ("medium_pareto", &medium, &medium_query, Engine::Rounds),
        (
            "medium_label_setting",
            &medium,
            &medium_query,
            Engine::LabelSetting,
        ),
    ] {
        scenarios.push(measure(name, size(idx, "indexed"), &mut csv, |_| {
            run(idx, q, engine).into()
        }));
    }
    scenarios.push(measure(
        "small_raptor_earliest",
        size(&small, "indexed"),
        &mut csv,
        |_| Sample {
            count: usize::from(raptor_arrival(&small, &arr_query).unwrap().is_some()),
            ..Sample::default()
        },
    ));
    let known = run(&medium, &medium_query, Engine::Rounds).itineraries;
    scenarios.push(measure(
        "cached_rerank",
        size(&medium, "in_memory_itineraries"),
        &mut csv,
        |i| {
            let mut cloned = known.clone();
            let mut weights = DEFAULT_WEIGHTS;
            weights[0] = 0.5 + (i % 6) as f64;
            rerank(&mut cloned, &weights);
            Sample {
                count: cloned.len(),
                ..Sample::default()
            }
        },
    ));
    let cold = replay(&demo);
    scenarios.push(measure(
        "replay_cold_15ms",
        size(&demo, "fresh_sqlite_per_query"),
        &mut csv,
        |_| {
            let cache = Cache::memory().unwrap();
            let provider = Replay {
                offers: cold.offers.clone(),
                delay: cold.delay,
                namespace: cold.namespace.clone(),
            };
            let verifier = Verifier::new(provider, cache);
            verifier
                .run(
                    &demo,
                    &q,
                    demo.snapshot.observed_at,
                    &AtomicBool::new(false),
                    |_| {},
                )
                .unwrap()
                .into()
        },
    ));
    let hot = Verifier::new(replay(&demo), Cache::memory()?);
    hot.run(
        &demo,
        &q,
        demo.snapshot.observed_at,
        &AtomicBool::new(false),
        |_| {},
    )?;
    scenarios.push(measure(
        "replay_warm_15ms",
        size(&demo, "prewarmed_sqlite"),
        &mut csv,
        |_| {
            hot.run(
                &demo,
                &q,
                demo.snapshot.observed_at,
                &AtomicBool::new(false),
                |_| {},
            )
            .unwrap()
            .into()
        },
    ));
    let (large, mut large_query) = railopt_data::synth(SEED, 3000, 12000, 9, true);
    let large = Index::new(large)?;
    large_query.max_transfers = 2;
    large_query.max_segments = 3;
    large_query.deadline_ms = 1000;
    scenarios.push(measure(
        "large_synthetic",
        size(&large, "indexed"),
        &mut csv,
        |_| run(&large, &large_query, Engine::Rounds).into(),
    ));
    let mut quality = Vec::new();
    for (name, idx, q) in [
        ("single_train_dp", &single, &single_query),
        ("medium_pareto", &medium, &medium_query),
        ("large_synthetic", &large, &large_query),
    ] {
        let complete = run(idx, q, Engine::Rounds);
        let mut fast_query = q.clone();
        fast_query.mode = Mode::Fast;
        let fast = run(idx, &fast_query, Engine::Rounds);
        let best = complete.itineraries.first().map(|i| i.score);
        let fast_score = fast.itineraries.first().map(|i| i.score);
        let gap = if complete.coverage.weighted_certified {
            best.zip(fast_score).map(|(best, fast)| fast - best)
        } else {
            None
        };
        quality.push(json!({"scenario":name,"deep_best_score":best,"fast_best_score":fast_score,
            "fast_weighted_absolute_gap":gap,"fast_termination":fast.termination,
            "deep_pareto_count":complete.itineraries.len(),"fast_pareto_count":fast.itineraries.len()}));
    }
    let cpus = std::thread::available_parallelism()?.get();
    let cpu = fs::read_to_string("/proc/cpuinfo")
        .unwrap_or_default()
        .lines()
        .find_map(|line| {
            line.strip_prefix("model name")
                .and_then(|r| r.split_once(':'))
                .map(|(_, name)| name.trim().to_owned())
        });
    let memory = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| s.lines().next().map(str::to_owned));
    let summary = json!({"profile":"release","seed":SEED,"commit":command("git",&["rev-parse","HEAD"]),
        "os":command("uname",&["-srmo"]),"rust":command("rustc",&["-V"]),"cpu":cpu,"available_cpu_threads":cpus,
        "system_memory":memory,"real_provider":"not_enabled_no_requests","peak_rss_kib":peak_rss(),"scenarios":scenarios,"fast_quality":quality});
    fs::write(
        out.join("benchmark.json"),
        serde_json::to_string_pretty(&summary)? + "\n",
    )?;
    fs::write(out.join("benchmark.csv"), csv)?;
    Ok(())
}
