use crate::{
    app::{Sort, perform},
    form::{FIELDS, Form, Mode},
    station_book,
};
use railopt_core::Itinerary;
use railopt_data::gtfs::load_installed;
use railopt_journey::demo;
use railopt_provider::Railway;
use serde_json::{Map, Value, json};
use std::{
    io::{self, Read},
    process::ExitCode,
    sync::{OnceLock, atomic::AtomicBool},
};

const HELP: &str =
    "RailOptimizer search [--live | --demo] --from 出发站 --to 到达站 --date YYYY-MM-DD
RailOptimizer search [--live | --demo] --stdin
默认仅查本地 GTFS。--live 只读核验 12306。--demo 可省略起终点和日期。
选项：
  --via 站1,站2     --people 人数      --budget 总预算元
  --max-transfers 次数  --max-segments 段数  --min-transfer 分钟
  --depart HH:MM-HH:MM  --arrive \"[+N ]HH:MM\"  --seats 二等座,一等座
  --sort overall|fastest|cheapest|comfort    --limit 1..20（默认 5）
--stdin 从标准输入读取一个 UTF-8 JSON 对象，字段用下划线，例如 max_transfers。
示例：RailOptimizer search --demo --sort cheapest --limit 1
输出单个 JSON 对象，金额单位为分。模拟或未核实结果不能当作真实可售票。";

// Same ordering as Form.values. The TUI owns field defaults and validation.
const KEYS: [&str; FIELDS.len()] = [
    "from",
    "to",
    "date",
    "via",
    "people",
    "budget",
    "max_transfers",
    "max_segments",
    "min_transfer",
    "depart",
    "arrive",
    "seats",
];

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Local,
    Live,
    Demo,
}

struct Options {
    source: Source,
    form: Form,
    sort: Sort,
    limit: usize,
}

fn parse(args: &[String], input: impl Read) -> Result<Options, String> {
    let mut source = Source::Local;
    let mut fields = Map::new();
    let mut stdin = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" | "--live" if source == Source::Local => {
                source = if arg == "--demo" {
                    Source::Demo
                } else {
                    Source::Live
                };
            }
            "--demo" | "--live" => return Err("只能指定一种查询模式。".into()),
            "--stdin" if !stdin => stdin = true,
            "--stdin" => return Err("重复的 --stdin。".into()),
            _ => {
                let key = arg
                    .strip_prefix("--")
                    .ok_or_else(|| format!("未知参数 {arg}"))?
                    .replace('-', "_");
                let value = args
                    .next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("{arg} 缺少参数值"))?;
                if fields.insert(key, Value::String(value.clone())).is_some() {
                    return Err(format!("重复参数 {arg}"));
                }
            }
        }
    }
    if stdin {
        if !fields.is_empty() {
            return Err("--stdin 只能搭配 --demo 或 --live。".into());
        }
        let mut bytes = Vec::new();
        input
            .take(65537)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 65536 {
            return Err("JSON 输入不能超过 64 KiB。".into());
        }
        fields = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
            .map_err(|e| format!("需要一个 JSON 对象：{e}"))?;
    }
    let mut form = Form::new(if source == Source::Demo {
        Mode::Demo
    } else {
        Mode::Live
    });
    if source == Source::Demo && (fields.contains_key("from") || fields.contains_key("to")) {
        // The sample's two waypoints only belong to the prefilled journey.
        form.values[3].clear();
    }
    if source != Source::Demo {
        for name in ["from", "to", "date"] {
            if !fields.contains_key(name) {
                return Err(format!("缺少必填字段 {name}"));
            }
        }
    }
    let mut sort = Sort::Overall;
    let mut limit = 5;
    for (key, value) in fields {
        let text = match value {
            Value::String(s) => s,
            Value::Number(n) => n.to_string(),
            Value::Array(values) if matches!(key.as_str(), "via" | "seats") => values
                .iter()
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| format!("{key} 数组只能包含字符串"))
                })
                .collect::<Result<Vec<_>, _>>()?
                .join(","),
            _ => return Err(format!("字段 {key} 的值类型无效")),
        };
        match key.as_str() {
            "sort" => {
                sort = match text.as_str() {
                    "overall" => Sort::Overall,
                    "fastest" => Sort::Fastest,
                    "cheapest" => Sort::Cheapest,
                    "comfort" => Sort::Comfort,
                    _ => return Err("sort 应为 overall、fastest、cheapest 或 comfort。".into()),
                }
            }
            "limit" => {
                limit = text
                    .parse()
                    .ok()
                    .filter(|n| (1..=20).contains(n))
                    .ok_or("limit 应为 1 到 20 的整数。")?
            }
            _ => {
                let i = KEYS
                    .iter()
                    .position(|&k| k == key)
                    .ok_or_else(|| format!("未知字段 {key}"))?;
                form.values[i] = text;
            }
        }
    }
    Ok(Options {
        source,
        form,
        sort,
        limit,
    })
}

fn route(path: &Itinerary) -> Value {
    let legs: Vec<_> = path
        .legs
        .iter()
        .map(|leg| {
            json!({
                "train_no": leg.train_no,
                "from": leg.from_name, "from_code": leg.from, "depart": leg.depart,
                "to": leg.to_name, "to_code": leg.to, "arrive": leg.arrive,
                "seat_class": (leg.key.seat_class != "unverified").then_some(&leg.key.seat_class),
                "people": leg.people, "price_fen": leg.price_fen, "stock": leg.stock,
                "status": leg.status, "observed_at": leg.observed_at, "expires_at": leg.expires_at,
                "transfer_buffer_minutes": leg.transfer_buffer,
                "possible_seat_change": leg.possible_seat_change,
            })
        })
        .collect();
    json!({
        "status":path.status, "total_price_fen":path.total_price_fen,
        "duration_minutes":path.objectives[0], "transfers":path.objectives[2],
        "segments":legs.len(), "legs":legs,
    })
}

fn search(options: Options) -> Result<Value, (&'static str, String)> {
    let Options {
        source,
        form,
        sort,
        limit,
    } = options;
    let demo = demo().0;
    let timetable = OnceLock::new();
    let (mode, name, stations) = match source {
        Source::Demo => (Mode::Demo, "demo", station_book::demo_entries(&demo)),
        Source::Local | Source::Live => {
            let table = load_installed().map_err(|e| ("timetable", e))?;
            let entries = table
                .stations
                .iter()
                .map(|(code, name)| station_book::entry(code, name))
                .collect();
            let _ = timetable.set(table);
            (
                Mode::Live,
                if source == Source::Live {
                    "live"
                } else {
                    "local"
                },
                entries,
            )
        }
    };
    let request = form
        .parse_request(mode, &demo, &stations, source == Source::Live)
        .map_err(|e| ("invalid_input", e))?;
    let railway = if source == Source::Live {
        Some(Railway::new(None).map_err(|e| ("provider", e.to_string()))?)
    } else {
        None
    };
    let answer = perform(
        request,
        railway.as_ref(),
        &demo,
        &timetable,
        sort.goal(),
        &AtomicBool::new(false),
        None,
    )
    .map_err(|e| ("search", e))?;
    let result = answer.result;
    let mut paths: Vec<_> = result.itineraries.iter().chain(&result.pending).collect();
    paths.sort_by(|a, b| sort.compare(a, b));
    let routes: Vec<_> = paths.iter().take(limit).map(|p| route(p)).collect();
    Ok(json!({
        "ok":true, "mode":name, "simulated":result.coverage.simulated,
        "from":answer.from_name,"to":answer.to_name,"via":answer.required,
        "termination":result.termination,"timetable":answer.timetable,
        "total":paths.len(),"routes":routes,
    }))
}

pub fn run(args: &[String]) -> ExitCode {
    if matches!(args, [arg] if arg == "--help" || arg == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match parse(args, io::stdin().lock())
        .map_err(|e| ("invalid_input", e))
        .and_then(search)
    {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err((code, message)) => {
            println!(
                "{}",
                json!({"ok":false,"error":{"code":code,"message":message}})
            );
            ExitCode::from(if code == "invalid_input" { 2 } else { 1 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_matches_json_and_flags() {
        let args = [
            "--demo",
            "--sort",
            "cheapest",
            "--limit",
            "1",
            "--via",
            "衡阳东,长沙南",
            "--seats",
            "二等座",
        ];
        let flags = search(parse(&args.map(String::from), io::empty()).unwrap()).unwrap();
        let input = r#"{"via":["衡阳东","长沙南"],"seats":["second"],"sort":"cheapest","limit":1}"#;
        let json =
            search(parse(&["--demo".into(), "--stdin".into()], input.as_bytes()).unwrap()).unwrap();
        assert_eq!(flags, json);
        assert_eq!(json["simulated"], true);
        assert_eq!(json["routes"].as_array().unwrap().len(), 1);
        let first = &json["routes"][0];
        assert_eq!(first["total_price_fen"], 36100);
        assert_eq!(first["duration_minutes"], 312);
        assert_eq!(first["legs"][1]["transfer_buffer_minutes"], 75);
        assert_eq!(first["legs"][0]["seat_class"], "second");
    }

    #[test]
    fn local_is_default_and_input_cannot_enable_network() {
        let args = ["--stdin".into()];
        let valid = r#"{"from":"北京南","to":"上海虹桥","date":"2026-12-17"}"#;
        assert!(parse(&args, valid.as_bytes()).unwrap().source == Source::Local);
        for invalid in [
            "{}",
            "[]",
            r#"{"from":"VNP","to":"AOH","date":"2026-12-17","live":true}"#,
            r#"{"from":"VNP","to":"AOH","date":"2026-12-17","mode":"live"}"#,
        ] {
            assert!(parse(&args, invalid.as_bytes()).is_err());
        }
        for args in [
            "--demo --live",
            "--demo --limit 0",
            "--demo --limit 21",
            "--demo --sort random",
            "--demo --from",
            "--demo --from A --from B",
            "--demo --stdin --limit 1",
        ] {
            let args: Vec<_> = args.split_whitespace().map(String::from).collect();
            assert!(parse(&args, io::empty()).is_err());
        }
    }

    #[test]
    fn no_matches_is_a_valid_empty_result() {
        let args = ["--demo", "--via", "长沙南,衡阳东"].map(String::from);
        let result = search(parse(&args, io::empty()).unwrap()).unwrap();
        assert_eq!(result["total"], 0);
        assert_eq!(result["routes"], json!([]));
    }
}
