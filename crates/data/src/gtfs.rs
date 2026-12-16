//! Import schedules and station coordinates. Large track geometry files are ignored.
use chrono::{Days, NaiveDate};
use railopt_core::{Leg, Minute, Query, Station, Stop, Trip};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: u64 = 32 * 1024 * 1024;
type StopData = (String, u16, u16, bool, bool);
const MAX_MINUTE: u16 = 7 * 1440;
pub const SEATS: [&str; 9] = [
    "business",
    "special",
    "first",
    "second",
    "soft_sleeper",
    "hard_sleeper",
    "soft_seat",
    "hard_seat",
    "standing",
];

#[derive(Deserialize, Serialize)]
pub struct Timetable {
    pub version: String,
    pub publisher: String,
    pub source: String,
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
    pub skipped: usize,
    pub stations: BTreeMap<String, String>,
    /// GTFS latitude and longitude, used for display only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub coordinates: BTreeMap<String, (f64, f64)>,
    runs: BTreeMap<String, BTreeSet<NaiveDate>>,
    trips: Vec<Train>,
}

#[derive(Deserialize, Serialize)]
struct Train {
    id: String,
    number: String,
    service: String,
    stops: Vec<StopData>,
}

pub struct Window {
    pub trips: Vec<Trip>,
    pub boarding: Vec<Vec<bool>>,
    pub alighting: Vec<Vec<bool>>,
}

#[derive(Deserialize)]
struct Feed {
    feed_version: String,
    feed_publisher_name: String,
    feed_publisher_url: String,
}
#[derive(Deserialize)]
struct StationRow {
    stop_id: String,
    stop_name: String,
    #[serde(default, deserialize_with = "csv::invalid_option")]
    stop_lat: Option<f64>,
    #[serde(default, deserialize_with = "csv::invalid_option")]
    stop_lon: Option<f64>,
}

fn valid_point((lat, lon): (f64, f64)) -> bool {
    (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && (lat, lon) != (0., 0.)
}
#[derive(Deserialize)]
struct TripRow {
    trip_id: String,
    trip_short_name: String,
    service_id: String,
}
#[derive(Deserialize)]
struct StopRow {
    trip_id: String,
    stop_id: String,
    stop_sequence: u32,
    arrival_time: String,
    departure_time: String,
    #[serde(default)]
    pickup_type: Option<u8>,
    #[serde(default)]
    drop_off_type: Option<u8>,
}
#[derive(Deserialize)]
struct DateRow {
    service_id: String,
    date: String,
    exception_type: u8,
}
#[derive(Deserialize)]
struct WeekRow {
    service_id: String,
    start_date: String,
    end_date: String,
    monday: u8,
    tuesday: u8,
    wednesday: u8,
    thursday: u8,
    friday: u8,
    saturday: u8,
    sunday: u8,
}

type Zip = zip::ZipArchive<BufReader<File>>;
fn rows<T: DeserializeOwned>(zip: &mut Zip, file: &str) -> Result<Vec<T>, String> {
    let member = zip.by_name(file).map_err(|e| format!("GTFS {file}：{e}"))?;
    if member.size() > LIMIT {
        return Err(format!("GTFS {file} 超过大小限制"));
    }
    csv::Reader::from_reader(member)
        .deserialize()
        .collect::<Result<Vec<T>, _>>()
        .map_err(|e| format!("GTFS {file}：{e}"))
}

fn parse_day(day: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(day, "%Y%m%d").map_err(|_| format!("无效开行日 {day}"))
}

fn minute(time: &str) -> Option<u16> {
    let mut parts = time.split(':');
    let h: u16 = parts.next()?.parse().ok()?;
    let m: u16 = parts.next()?.parse().ok()?;
    let seconds: u16 = parts.next()?.parse().ok()?;
    if m > 59 || seconds != 0 || parts.next().is_some() {
        return None;
    }
    h.checked_mul(60)?
        .checked_add(m)
        .filter(|t| *t <= MAX_MINUTE)
}

fn trip_stops(mut rows: Vec<StopRow>) -> Option<Vec<StopData>> {
    rows.sort_unstable_by_key(|row| row.stop_sequence);
    if rows.len() < 2
        || rows
            .windows(2)
            .any(|w| w[0].stop_sequence == w[1].stop_sequence)
    {
        return None;
    }
    let last = rows.len() - 1;
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            let a = if i == 0 && row.arrival_time.is_empty() {
                &row.departure_time
            } else {
                &row.arrival_time
            };
            let d = if i == last && row.departure_time.is_empty() {
                &row.arrival_time
            } else {
                &row.departure_time
            };
            Some((
                row.stop_id,
                minute(a)?,
                minute(d)?,
                row.pickup_type.unwrap_or(0) == 0,
                row.drop_off_type.unwrap_or(0) == 0,
            ))
        })
        .collect()
}

fn sane(stops: &[StopData], stations: &BTreeMap<String, String>) -> bool {
    stops.len() >= 2
        && stops
            .iter()
            .all(|s| stations.contains_key(&s.0) && s.1 <= s.2 && s.2 <= MAX_MINUTE)
        && stops.windows(2).all(|w| w[0].2 < w[1].1)
}

impl Timetable {
    pub fn import(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut zip = Zip::new(BufReader::new(file)).map_err(|e| e.to_string())?;
        let mut runs = BTreeMap::<String, BTreeSet<NaiveDate>>::new();
        if zip.index_for_name("calendar.txt").is_some() {
            use chrono::Datelike;
            for row in rows::<WeekRow>(&mut zip, "calendar.txt")? {
                let first = parse_day(&row.start_date)?;
                let last = parse_day(&row.end_date)?;
                let span = last.signed_duration_since(first).num_days();
                let week = [
                    row.monday,
                    row.tuesday,
                    row.wednesday,
                    row.thursday,
                    row.friday,
                    row.saturday,
                    row.sunday,
                ];
                if !(0..=730).contains(&span)
                    || week.iter().any(|&valid| valid > 1)
                    || runs.contains_key(&row.service_id)
                {
                    return Err("GTFS 周历无效或重复".into());
                }
                let days = (0..=span)
                    .map(|n| first + Days::new(n as u64))
                    .filter(|d| week[d.weekday().num_days_from_monday() as usize] == 1)
                    .collect();
                runs.insert(row.service_id, days);
            }
        }
        if zip.index_for_name("calendar_dates.txt").is_some() {
            let mut seen = BTreeSet::new();
            for row in rows::<DateRow>(&mut zip, "calendar_dates.txt")? {
                let date = parse_day(&row.date)?;
                if !seen.insert((row.service_id.clone(), date)) {
                    return Err("GTFS 开行日例外重复".into());
                }
                let service = runs.entry(row.service_id).or_default();
                match row.exception_type {
                    1 => {
                        service.insert(date);
                    }
                    2 => {
                        service.remove(&date);
                    }
                    _ => return Err("GTFS 开行日例外类型无效".into()),
                }
            }
        }
        let mut stations = BTreeMap::new();
        let mut coordinates = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        for mut row in rows::<StationRow>(&mut zip, "stops.txt")? {
            // The 20261124 feed contains this trailing separator. The 12306
            // station catalog identifies 徐州东 as UUH.
            if row.stop_id == "UUH/" && row.stop_name == "徐州东" {
                aliases.insert(row.stop_id.clone(), String::from("UUH"));
                row.stop_id = "UUH".into();
            }
            if let Some(point) = row.stop_lat.zip(row.stop_lon).filter(|p| valid_point(*p)) {
                coordinates.insert(row.stop_id.clone(), point);
            }
            if !station_code(&row.stop_id)
                || !clean(&row.stop_name)
                || stations.insert(row.stop_id, row.stop_name).is_some()
            {
                return Err("GTFS 车站电报码、名称无效或重复".into());
            }
        }
        let mut by_trip = BTreeMap::<String, Vec<StopRow>>::new();
        for mut row in rows::<StopRow>(&mut zip, "stop_times.txt")? {
            if let Some(code) = aliases.get(&row.stop_id) {
                row.stop_id.clone_from(code);
            }
            by_trip.entry(row.trip_id.clone()).or_default().push(row);
        }
        let mut trips = Vec::new();
        let mut skipped = 0;
        let mut ids = BTreeSet::new();
        for row in rows::<TripRow>(&mut zip, "trips.txt")? {
            if !ids.insert(row.trip_id.clone()) {
                return Err("GTFS 车次标识重复".into());
            }
            let stops = by_trip.remove(&row.trip_id).and_then(trip_stops);
            if let Some(stops) = stops.filter(|s| sane(s, &stations))
                && clean(&row.trip_id)
                && clean(&row.trip_short_name)
                && runs
                    .get(&row.service_id)
                    .is_some_and(|dates| !dates.is_empty())
            {
                trips.push(Train {
                    id: row.trip_id,
                    number: row.trip_short_name,
                    service: row.service_id,
                    stops,
                });
            } else {
                skipped += 1;
            }
        }
        if !by_trip.is_empty() {
            return Err("GTFS 停站表引用了不存在的车次".into());
        }
        let feed = rows::<Feed>(&mut zip, "feed_info.txt")?
            .into_iter()
            .next()
            .ok_or("缺少 GTFS 发布信息")?;
        let used: BTreeSet<_> = trips.iter().map(|t| t.service.as_str()).collect();
        runs.retain(|key, _| used.contains(key.as_str()));
        let first_day = runs
            .values()
            .filter_map(|ds| ds.first().copied())
            .min()
            .ok_or("没有有效开行日")?;
        let last_day = runs
            .values()
            .filter_map(|ds| ds.last().copied())
            .max()
            .unwrap();
        let timetable = Self {
            version: feed.feed_version,
            publisher: feed.feed_publisher_name,
            source: feed.feed_publisher_url,
            first_day,
            last_day,
            skipped,
            stations,
            coordinates,
            runs,
            trips,
        };
        timetable.validate()?;
        Ok(timetable)
    }

    pub fn train_count(&self) -> usize {
        self.trips.len()
    }

    /// A live interval may use different stop indices. Never draw unrelated stops.
    pub fn intermediate_stops(&self, leg: &Leg) -> impl Iterator<Item = &str> {
        let key = &leg.key;
        self.trips
            .iter()
            .find(|train| train.id == key.trip_id)
            .filter(|train| self.runs[&train.service].contains(&key.service_date))
            .and_then(|train| train.stops.get(key.board_seq..=key.alight_seq))
            .filter(|stops| {
                stops.len() >= 2 && stops[0].0 == leg.from && stops[stops.len() - 1].0 == leg.to
            })
            .into_iter()
            .flat_map(|stops| &stops[1..stops.len() - 1])
            .map(|stop| stop.0.as_str())
    }

    fn validate(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        if !clean(&self.version)
            || !clean(&self.publisher)
            || !clean(&self.source)
            || self.stations.is_empty()
            || self.trips.is_empty()
            || self.first_day > self.last_day
            || self
                .coordinates
                .iter()
                .any(|(id, &point)| !self.stations.contains_key(id) || !valid_point(point))
            || self
                .stations
                .iter()
                .any(|(code, name)| !station_code(code) || !clean(name))
            || self.trips.iter().any(|t| {
                !clean(&t.id)
                    || !clean(&t.number)
                    || !ids.insert(&t.id)
                    || !sane(&t.stops, &self.stations)
                    || self.runs.get(&t.service).is_none_or(BTreeSet::is_empty)
            })
            || self
                .runs
                .values()
                .flatten()
                .any(|d| *d < self.first_day || *d > self.last_day)
        {
            return Err("本地时刻表完整性校验失败".into());
        }
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("无法打开 {}：{e}", path.display()))?;
        if file.metadata().map_err(|e| e.to_string())?.len() > LIMIT {
            return Err("本地时刻表超过大小限制".into());
        }
        let table: Self =
            serde_json::from_reader(BufReader::new(file)).map_err(|e| e.to_string())?;
        table.validate()?;
        Ok(table)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let io = |error: std::io::Error| error.to_string();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(io)?;
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp = path.with_extension(format!("{}-{nonce}.tmp", std::process::id()));
        let result = (|| {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(io)?;
            let mut out = BufWriter::new(file);
            serde_json::to_writer(&mut out, self).map_err(|e| e.to_string())?;
            out.flush().map_err(io)?;
            out.get_ref().sync_all().map_err(io)?;
            drop(out);
            fs::rename(&temp, path).map_err(io)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }

    pub fn for_query(&self, query: &Query) -> Result<Window, String> {
        let day =
            |time| chrono::DateTime::from_timestamp((time + 480) * 60, 0).map(|t| t.date_naive());
        let start = day(query.depart_from).ok_or("出发日期无效")?;
        let end = day(query.arrive_to).ok_or("到达日期无效")?;
        if start < self.first_day
            || end > self.last_day
            || !self.runs.values().any(|dates| dates.contains(&start))
        {
            return Err(format!(
                "本地时刻表 {} 覆盖 {} 至 {}，所选日期没有完整日期范围，请更新时刻表。",
                self.version, self.first_day, self.last_day
            ));
        }
        let first_service = start.checked_sub_days(Days::new(7)).unwrap_or(start);
        let mut window = Window {
            trips: Vec::new(),
            boarding: Vec::new(),
            alighting: Vec::new(),
        };
        for train in &self.trips {
            let kind = train
                .number
                .chars()
                .next()
                .filter(|c| c.is_ascii_alphabetic())
                .map(|c| c.to_string())
                .unwrap_or_else(|| "other".into());
            if !query.train_kinds.is_empty() && !query.train_kinds.contains(&kind) {
                continue;
            }
            for &service_date in self.runs[&train.service].range(first_service..=end) {
                let zero: Minute = service_date
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp()
                    / 60
                    - 480;
                if zero + i64::from(train.stops.last().unwrap().1) <= query.depart_from
                    || zero + i64::from(train.stops[0].2) >= query.arrive_to
                {
                    continue;
                }
                let stops = train
                    .stops
                    .iter()
                    .enumerate()
                    .map(|(seq, s)| Stop {
                        station_id: s.0.clone(),
                        seq,
                        arr_abs: zero + i64::from(s.1),
                        dep_abs: zero + i64::from(s.2),
                    })
                    .collect();
                window.trips.push(Trip {
                    trip_id: train.id.clone(),
                    service_date,
                    train_no: train.number.clone(),
                    kind: kind.clone(),
                    seats: Vec::new(),
                    cancelled: false,
                    stops,
                });
                window
                    .boarding
                    .push(train.stops.iter().map(|s| s.3).collect());
                window
                    .alighting
                    .push(train.stops.iter().map(|s| s.4).collect());
            }
        }
        Ok(window)
    }

    pub fn station(&self, code: &str) -> Station {
        let name = self
            .stations
            .get(code)
            .cloned()
            .unwrap_or_else(|| code.into());
        Station {
            id: code.into(),
            code: code.into(),
            city_id: code.into(),
            city: name.clone(),
            name,
        }
    }
}

fn clean(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}
fn station_code(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase())
}

pub fn cache_path() -> PathBuf {
    if let Some(path) = std::env::var_os("RAILOPT_TIMETABLE").filter(|v| !v.is_empty()) {
        return path.into();
    }
    let folder = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    };
    folder
        .unwrap_or_else(std::env::temp_dir)
        .join("RailOpt/timetable-v1.json")
}

pub fn load_installed() -> Result<Timetable, String> {
    let path = cache_path();
    let sibling = std::env::current_exe()
        .map_err(|err| err.to_string())?
        .with_file_name("timetable-v1.json");
    if path.exists() {
        let mut table = Timetable::read(&path)?;
        // Pre-map v1 caches stay untouched. Only borrow positions from the same feed.
        if table.coordinates.is_empty()
            && sibling != path
            && sibling.exists()
            && let Ok(bundle) = Timetable::read(&sibling)
            && bundle.version == table.version
            && bundle.source == table.source
            && bundle.stations == table.stations
        {
            table.coordinates = bundle.coordinates;
        }
        return Ok(table);
    }
    let bundled = Timetable::read(&sibling).map_err(|_| {
        "未找到 GTFS 时刻表，请完整解压发行包，或使用 --import-gtfs <文件.zip> 导入。".to_string()
    })?;
    bundled.save(&path)?;
    Ok(bundled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_dates_and_cross_midnight_and_rejects_bad_train_only() {
        let folder = std::env::temp_dir().join(format!("railopt-gtfs-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let zip_path = folder.join("test.zip");
        let mut zip = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            (
                "feed_info.txt",
                "feed_version,feed_publisher_name,feed_publisher_url\nv1,Test,https://example.invalid\n",
            ),
            (
                "stops.txt",
                "stop_id,stop_name,stop_lat,stop_lon\nAAA,出发,30.2,112.1\nBBB,到达,,\n",
            ),
            (
                "trips.txt",
                "trip_id,trip_short_name,service_id\na,G1,s\nb,G2,s\n",
            ),
            (
                "calendar_dates.txt",
                "service_id,date,exception_type\ns,20261209,1\ns,20261210,1\n",
            ),
            (
                "stop_times.txt",
                "trip_id,stop_id,stop_sequence,arrival_time,departure_time\na,BBB,2,25:10:00,\na,AAA,1,,23:55:00\nb,AAA,1,08:00:00,08:01:00\nb,BBB,2,07:00:00,07:00:00\n",
            ),
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let table = Timetable::import(&zip_path).unwrap();
        assert_eq!((table.train_count(), table.skipped), (1, 1));
        let path = folder.join("timetable.json");
        table.save(&path).unwrap();
        let table = Timetable::read(&path).unwrap();
        assert_eq!(table.coordinates["AAA"], (30.2, 112.1));
        assert!(!table.coordinates.contains_key("BBB"));
        let day = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let midnight = day.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() / 60 - 480;
        let q = Query {
            depart_from: midnight,
            arrive_to: midnight + 120,
            ..Query::default()
        };
        let window = table.for_query(&q).unwrap();
        assert_eq!(window.trips.len(), 1);
        assert_eq!(window.trips[0].stops[1].arr_abs, midnight + 70);
        assert_eq!(window.trips[0].service_date, day - Days::new(1));
        fs::remove_dir_all(folder).unwrap();
    }
}
