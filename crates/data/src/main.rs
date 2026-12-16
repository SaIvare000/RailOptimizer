use railopt_core::{Engine, Run, search};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [command] if command == "stations" => println!("{}", serde_json::to_string_pretty(&railopt_data::demo().snapshot.stations).unwrap()),
        [] | [_] | [_, _] | [_, _, _] if args.first().is_none_or(|s| s == "search") => {
            let idx = args.get(1).map_or_else(|| Ok(railopt_data::demo()), |file| railopt_data::load(Path::new(file)))?;
            let query = if let Some(file) = args.get(2) {
                serde_json::from_slice(&std::fs::read(file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?
            } else { railopt_data::demo_query() };
            let result = search(&idx, &query, Run { engine: Engine::Rounds,
                as_of: idx.snapshot.observed_at, deadline: Instant::now() + Duration::from_millis(query.deadline_ms),
                cancel: &AtomicBool::new(false), overlay: &BTreeMap::new() })?;
            println!("{}", serde_json::to_string_pretty(&result).unwrap());
        }
        [command, seed, stations, trips, limit] if command == "generate" => {
            let number = |s: &str| s.parse::<usize>().map_err(|e| e.to_string());
            let stations = number(stations)?;
            let trips = number(trips)?;
            let limit = number(limit)?;
            if !(2..=2000).contains(&stations) || !(2..=40).contains(&limit) || trips > 20000 {
                return Err("合成规模无效".into());
            }
            let (snapshot, _) = railopt_data::synth(number(seed)? as u64, stations, trips, limit, true);
            println!("{}", serde_json::to_string_pretty(&snapshot).unwrap());
        }
        _ => return Err("用法：railopt-data search [snapshot.json] [query.json] | stations | generate SEED STATIONS TRIPS MAX_STOPS".into()),
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
