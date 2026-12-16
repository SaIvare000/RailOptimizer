use chrono::NaiveDate;
use railopt_core::{Index, Stock};
use railopt_provider::Railway;
use std::{
    env, fs,
    io::Write,
    process::ExitCode,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (date, from, to, output) = match args.as_slice() {
        [command, date, from, to] if command == "check" => (date, from, to, None),
        [command, date, from, to, output] if command == "import-direct" => (date, from, to, Some(output)),
        _ => return Err("用法：railopt-12306 check YYYY-MM-DD FROM TO | railopt-12306 import-direct YYYY-MM-DD FROM TO OUTPUT.json（站点使用三字母电报码）".into()),
    };
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d")?;
    let railway = Railway::new(None)?;
    let snapshot = railway
        .import_direct(
            date,
            from,
            to,
            Instant::now() + Duration::from_secs(12),
            &AtomicBool::new(false),
        )
        .map_err(|error| format!("{error}；HTTPS 请求次数：{}", railway.requests_sent()))?;
    let idx = Index::new(snapshot)?;
    let snapshot = &idx.snapshot;
    let priced = snapshot
        .offers
        .iter()
        .filter(|o| o.price_fen.is_some())
        .count();
    let available = snapshot
        .offers
        .iter()
        .filter(|o| {
            o.price_fen.is_some() && matches!(o.stock, Stock::Available(1..) | Stock::AtLeast(1..))
        })
        .count();
    if let Some(path) = output {
        let mut bytes = serde_json::to_vec_pretty(snapshot)?;
        bytes.push(b'\n');
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(&bytes)?;
    }
    println!(
        "{}",
        serde_json::json!({
            "source":snapshot.source, "date":date, "from":from, "to":to, "observed_at":snapshot.observed_at,
            "trips":snapshot.trips.len(), "priced_offers":priced, "available_priced_offers":available,
            "https_requests":railway.requests_sent(),"output":output,
        })
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
