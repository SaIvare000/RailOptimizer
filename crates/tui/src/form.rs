use crate::station_book;
use chrono::{Days, NaiveDate, NaiveTime};
use railopt_core::{Query, Snapshot};
use railopt_journey::{MAX_WAYPOINTS, china_today, last_bookable_day};
use railopt_provider::StationName;
use std::collections::BTreeSet;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Live,
    Demo,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Live => "12306 实时",
            Self::Demo => "离线演示",
        }
    }
}

pub const SEATS: [(&str, &str); 9] = [
    ("second", "二等座"),
    ("first", "一等座"),
    ("business", "商务座"),
    ("special", "特等座"),
    ("hard_seat", "硬座"),
    ("soft_seat", "软座"),
    ("hard_sleeper", "硬卧"),
    ("soft_sleeper", "软卧"),
    ("standing", "无座"),
];

pub struct Field {
    pub label: &'static str,
    pub help: &'static str,
}

pub const FIELDS: [Field; 12] = [
    Field {
        label: "出发站",
        help: "站名、拼音或电报码 · Ctrl+U 清空",
    },
    Field {
        label: "到达站",
        help: "站名、拼音或电报码 · Ctrl+U 清空",
    },
    Field {
        label: "乘车日期",
        help: "YYYY-MM-DD · 北京时间",
    },
    Field {
        label: "必经站",
        help: "最多 4 站，按顺序用逗号分隔",
    },
    Field {
        label: "同行人数",
        help: "每段均需满足同行人数",
    },
    Field {
        label: "总预算 ¥",
        help: "总价上限，留空不限",
    },
    Field {
        label: "最多换车",
        help: "0–6 次，同车分票不计换车",
    },
    Field {
        label: "最多购票段",
        help: "1–12 段",
    },
    Field {
        label: "换乘分钟",
        help: "同站最短换乘时间 · 0–1440 分钟",
    },
    Field {
        label: "出发时段",
        help: "HH:MM-HH:MM · 北京时间",
    },
    Field {
        label: "最晚到达",
        help: "HH:MM 或 +1 至 +5，如 +2 18:00",
    },
    Field {
        label: "允许席别",
        help: "逗号分隔，允许无座需写「无座」",
    },
];

pub struct Form {
    pub values: [String; FIELDS.len()],
    pub focused: usize,
    // Byte offset, always at a char boundary in the focused field.
    pub cursor: usize,
}

pub struct Request {
    pub query: Query,
    pub via: Vec<String>,
    pub mode: Mode,
}

impl Form {
    pub fn new(mode: Mode) -> Self {
        let defaults = match mode {
            Mode::Live => [
                "VNP",
                "AOH",
                "",
                "",
                "1",
                "",
                "2",
                "5",
                "15",
                "00:00-23:59",
                "",
                "",
            ],
            Mode::Demo => [
                "GZS",
                "WUH",
                "",
                "HNY,CSS",
                "1",
                "",
                "2",
                "5",
                "15",
                "00:00-23:59",
                "",
                "",
            ],
        };
        let mut values = defaults.map(str::to_owned);
        if mode == Mode::Live {
            values[2] = (china_today() + Days::new(1)).to_string();
        } else {
            values[2] = railopt_journey::demo_date().to_string();
        }
        Self {
            cursor: values[0].len(),
            values,
            focused: 0,
        }
    }

    pub fn focus(&mut self, offset: isize) {
        self.focused = (self.focused as isize + offset).rem_euclid(FIELDS.len() as isize) as usize;
        self.cursor = self.value().len();
    }

    pub fn value(&self) -> &str {
        &self.values[self.focused]
    }

    pub fn left(&mut self) {
        self.cursor = self.value()[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
    }

    pub fn right(&mut self) {
        if let Some(ch) = self.value()[self.cursor..].chars().next() {
            self.cursor += ch.len_utf8();
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.value().len() {
            self.values[self.focused].remove(self.cursor);
        }
    }

    pub fn clear(&mut self) {
        self.values[self.focused].clear();
        self.cursor = 0;
    }

    pub fn insert(&mut self, text: impl IntoIterator<Item = char>) {
        let value = &mut self.values[self.focused];
        for ch in text.into_iter().filter(|ch| !ch.is_control()) {
            if value.len() + ch.len_utf8() > 320 {
                break;
            }
            value.insert(self.cursor, ch);
            self.cursor += ch.len_utf8();
        }
    }

    pub fn station_token(&self) -> Option<Range<usize>> {
        let text = self.value();
        match self.focused {
            0 | 1 => Some(0..text.len()),
            3 => {
                let start = text[..self.cursor]
                    .rfind(STATION_SEPARATORS)
                    .map_or(0, |i| i + text[i..].chars().next().unwrap().len_utf8());
                let end = text[self.cursor..]
                    .find(STATION_SEPARATORS)
                    .map_or(text.len(), |i| self.cursor + i);
                Some(start..end)
            }
            _ => None,
        }
    }

    pub fn complete_station(&mut self, text: &str) {
        if let Some(range) = self.station_token() {
            self.cursor = range.start + text.len();
            self.values[self.focused].replace_range(range, text);
        }
    }

    pub fn request(
        &self,
        mode: Mode,
        demo: &Snapshot,
        stations: &[StationName],
    ) -> Result<Request, String> {
        self.parse_request(mode, demo, stations, mode == Mode::Live)
    }

    pub(crate) fn parse_request(
        &self,
        mode: Mode,
        demo: &Snapshot,
        stations: &[StationName],
        check_presale: bool,
    ) -> Result<Request, String> {
        let [
            from,
            to,
            date,
            via,
            people,
            budget,
            transfers,
            segments,
            min_transfer,
            depart,
            arrive,
            seats,
        ] = self.values.each_ref().map(|s| s.trim());
        let resolve = |input| {
            let code = station_book::resolve(stations, input, mode == Mode::Live)?;
            if mode == Mode::Live {
                Ok(code)
            } else {
                demo.stations
                    .iter()
                    .find(|s| s.code == code)
                    .map(|s| s.id.clone())
                    .ok_or_else(|| format!("演示车站不存在：{code}"))
            }
        };
        let from = resolve(from)?;
        let to = resolve(to)?;
        let via: Vec<_> = if via.is_empty() {
            Vec::new()
        } else {
            split_list(via).map(resolve).collect::<Result<_, _>>()?
        };
        if via.len() > MAX_WAYPOINTS {
            return Err(format!("最多支持 {MAX_WAYPOINTS} 个必经站。"));
        }
        let mut ids = BTreeSet::new();
        if std::iter::once(&from)
            .chain(via.iter())
            .chain(std::iter::once(&to))
            .any(|id| !ids.insert(id))
        {
            return Err("出发站、到达站和各必经站必须互不相同。".into());
        }
        let date =
            NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| "日期格式应为 YYYY-MM-DD。")?;
        if check_presale && !(china_today()..=last_bookable_day()).contains(&date) {
            return Err(format!(
                "12306 查询日期需在 {} 至 {} 之间。",
                china_today(),
                last_bookable_day()
            ));
        }
        let (early, late) = depart
            .split_once('-')
            .ok_or("出发时段格式应为 HH:MM-HH:MM。")?;
        let (days_after_departure, arrive) = if let Some(offset) = arrive.strip_prefix('+') {
            let (days, time) = offset
                .split_once(' ')
                .ok_or("跨日到达格式应为 +N HH:MM，N 为 1 至 5。")?;
            let days = days
                .parse::<u64>()
                .ok()
                .filter(|days| (1..=5).contains(days))
                .ok_or("最晚到达支持出发日后 1 至 5 天。")?;
            (days, time)
        } else {
            (0, arrive)
        };
        let minute = |day: NaiveDate, time| {
            NaiveTime::parse_from_str(time, "%H:%M")
                .map(|t| day.and_time(t).and_utc().timestamp() / 60 - 480)
        };
        let depart_from = minute(date, early).map_err(|_| "最早出发时间无效。")?;
        let depart_to = minute(date, late).map_err(|_| "最晚出发时间无效。")?;
        let arrival_day = date
            .checked_add_days(Days::new(days_after_departure))
            .ok_or("到达日期超出范围。")?;
        let arrive_to = minute(
            arrival_day,
            if days_after_departure == 0 && arrive.is_empty() {
                "23:59"
            } else {
                arrive
            },
        )
        .map_err(|_| "最晚到达时间无效。")?;
        let seat_classes = if seats.is_empty() {
            BTreeSet::new()
        } else {
            split_list(seats)
                .map(|seat| {
                    SEATS
                        .iter()
                        .find(|(key, name)| *key == seat || *name == seat)
                        .map(|(key, _)| key.to_string())
                        .ok_or_else(|| format!("未知席别：{seat}"))
                })
                .collect::<Result<BTreeSet<_>, _>>()?
        };
        let query = Query {
            from,
            to,
            depart_from,
            depart_to,
            arrive_from: minute(date, "00:00").unwrap(),
            arrive_to,
            max_price_fen: (!budget.is_empty())
                .then(|| parse_price(budget))
                .transpose()?,
            people: people.parse().map_err(|_| "同行人数应为整数。")?,
            max_transfers: transfers.parse().map_err(|_| "换车上限应为整数。")?,
            max_segments: segments.parse().map_err(|_| "购票段数上限应为整数。")?,
            min_transfer: min_transfer.parse().map_err(|_| "换乘分钟数应为整数。")?,
            allow_standing: seat_classes.contains("standing"),
            seat_classes,
            ..Query::default()
        };
        query.validate()?;
        Ok(Request { query, via, mode })
    }
}

const STATION_SEPARATORS: [char; 3] = [',', '，', '、'];

fn split_list(text: &str) -> impl Iterator<Item = &str> {
    text.split(STATION_SEPARATORS).map(str::trim)
}

fn parse_price(text: &str) -> Result<i64, &'static str> {
    let error = "预算请填写非负金额，最多两位小数。";
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || frac.len() > 2
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return Err(error);
    }
    let cents = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().map_err(|_| error)? * 10,
        _ => frac.parse::<i64>().map_err(|_| error)?,
    };
    whole
        .parse::<i64>()
        .ok()
        .and_then(|v| v.checked_mul(100))
        .and_then(|v| v.checked_add(cents))
        .ok_or(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_ordered_stations_and_rejects_duplicates_and_overflow() {
        let (demo, _) = railopt_journey::demo();
        let mut form = Form::new(Mode::Live);
        form.values[3] = "济南西，nkh".into();
        assert_eq!(
            form.request(Mode::Live, &demo, &station_book::fallback())
                .unwrap()
                .via,
            ["JGK", "NKH"]
        );
        form.values[3] = "北京南，nkh".into();
        assert!(
            form.request(Mode::Live, &demo, &station_book::fallback())
                .is_err()
        );
        form.values[3] = "JGK,NKH,SJP,ZAF,WHN".into();
        assert!(
            form.request(Mode::Live, &demo, &station_book::fallback())
                .is_err()
        );
    }

    #[test]
    fn accepts_arrival_deadlines_up_to_five_days_after_departure() {
        let (demo, _) = railopt_journey::demo();
        let mut form = Form::new(Mode::Live);
        let stations = station_book::fallback();
        for (limit, offset) in [
            ("", 1439),
            ("19:00", 19 * 60),
            ("+1 07:45", 1440 + 7 * 60 + 45),
            ("+5 18:00", 5 * 1440 + 18 * 60),
        ] {
            form.values[10] = limit.into();
            let q = form.request(Mode::Live, &demo, &stations).unwrap().query;
            assert_eq!(q.arrive_to - q.depart_from, offset, "{limit}");
        }
        for limit in ["+0 18:00", "+6 18:00", "+5", "+5 24:00"] {
            form.values[10] = limit.into();
            assert!(
                form.request(Mode::Live, &demo, &stations).is_err(),
                "{limit}"
            );
        }
    }

    #[test]
    fn edits_multibyte_station_names_at_the_cursor() {
        let mut form = Form::new(Mode::Live);
        form.clear();
        form.insert("北京南".chars());
        form.left();
        form.delete();
        form.insert("西".chars());
        assert_eq!(form.value(), "北京西");
        assert_eq!(form.cursor, form.value().len());
        assert_eq!(parse_price("99.10").unwrap(), 9910);
        assert!(parse_price("99.001").is_err());
    }
}
