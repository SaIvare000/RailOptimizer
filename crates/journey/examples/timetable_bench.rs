use chrono::NaiveDate;
use railopt_core::Query;
use railopt_data::gtfs::Timetable;
use railopt_journey::{Goal, search_timetable};
use std::{path::Path, sync::atomic::AtomicBool, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [file, date] = args.as_slice() else {
        return Err("usage: timetable_bench timetable-v1.json YYYY-MM-DD".into());
    };
    let table = Timetable::read(Path::new(file))?;
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d")?;
    let midnight = date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() / 60 - 480;
    let query = Query {
        from: "IOQ".into(),
        to: "NQZ".into(),
        depart_from: midnight + 7 * 60,
        depart_to: midnight + 22 * 60,
        arrive_from: midnight,
        arrive_to: midnight + 1439,
        max_transfers: 2,
        max_segments: 5,
        ..Query::default()
    };
    let cancel = AtomicBool::new(false);
    let run = || search_timetable(&table, None, &query, &[], Goal::Fastest, &cancel);
    for _ in 0..5 {
        run()?;
    }
    let mut ms = Vec::new();
    for _ in 0..100 {
        let start = Instant::now();
        let answer = run()?;
        assert!(
            answer
                .result
                .pending
                .iter()
                .any(|path| path.objectives[2] == 2)
        );
        assert_eq!(answer.result.stats.provider_requests, 0);
        ms.push(start.elapsed().as_secs_f64() * 1000.);
    }
    ms.sort_by(f64::total_cmp);
    println!(
        "GTFS {} IOQ→NQZ date={date}, 100 local searches, p50={:.2} ms p95={:.2} ms p99={:.2} ms",
        table.version, ms[49], ms[94], ms[98]
    );
    Ok(())
}
