//! Ticket-page protocol decoder derived from first-party observations only.
use super::{LiveError, SOURCE};
use chrono::{FixedOffset, NaiveDate, NaiveTime, Timelike};
use railopt_core::{Offer, OfferKey, Snapshot, Station, Stock, Stop, Trip};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, btree_map::Entry};

// The official result script supplies the column names. Numbering starts at zero.
mod col {
    pub const ID: usize = 2;
    pub const TRAIN: usize = 3;
    pub const BOARD: usize = 6;
    pub const ALIGHT: usize = 7;
    pub const LEAVE: usize = 8;
    pub const ARRIVE: usize = 9;
    pub const DURATION: usize = 10;
    pub const SALE: usize = 11;
    pub const SERVICE_DAY: usize = 13;
    pub const BOARD_NUMBER: usize = 16;
    pub const ALIGHT_NUMBER: usize = 17;
    pub const FARES: usize = 39;
}

#[derive(Deserialize)]
struct EndpointReply {
    status: bool,
    httpstatus: u16,
    data: Option<TicketData>,
}

#[derive(Deserialize)]
pub(super) struct TicketData {
    pub(super) result: Vec<String>,
    #[serde(default)]
    pub(super) map: BTreeMap<String, String>,
}

pub(super) fn decode_reply(body: &[u8]) -> Result<TicketData, LiveError> {
    let reply: EndpointReply =
        serde_json::from_slice(body).map_err(|_| LiveError::Protocol("余票 JSON"))?;
    match (reply.httpstatus, reply.status) {
        (200, true) => reply.data.ok_or(LiveError::Protocol("缺少余票列表")),
        (403 | 429, _) => Err(LiveError::Restricted(std::time::Duration::from_secs(60))),
        _ => Err(LiveError::Protocol("余票服务状态")),
    }
}

pub(super) struct BoardSpec<'a> {
    pub(super) date: NaiveDate,
    pub(super) from: &'a str,
    pub(super) to: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SeatClass {
    Business,
    Special,
    First,
    Second,
    SoftSleeper,
    HardSleeper,
    SoftSeat,
    HardSeat,
    Standing,
}

impl SeatClass {
    const ALL: [Self; 9] = [
        Self::Business,
        Self::Special,
        Self::First,
        Self::Second,
        Self::SoftSleeper,
        Self::HardSleeper,
        Self::SoftSeat,
        Self::HardSeat,
        Self::Standing,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Business => "business",
            Self::Special => "special",
            Self::First => "first",
            Self::Second => "second",
            Self::SoftSleeper => "soft_sleeper",
            Self::HardSleeper => "hard_sleeper",
            Self::SoftSeat => "soft_seat",
            Self::HardSeat => "hard_seat",
            Self::Standing => "standing",
        }
    }
    fn inventory_column(self) -> usize {
        match self {
            Self::Business => 32,
            Self::Special => 25,
            Self::First => 31,
            Self::Second => 30,
            Self::SoftSleeper => 23,
            Self::HardSleeper => 28,
            Self::SoftSeat => 24,
            Self::HardSeat => 29,
            Self::Standing => 26,
        }
    }
    fn fare_category(code: u8, marker: u32) -> Option<Self> {
        if marker >= 3000 {
            return Some(Self::Standing);
        }
        match code {
            b'9' => Some(Self::Business),
            b'P' => Some(Self::Special),
            b'M' => Some(Self::First),
            b'O' => Some(Self::Second),
            b'4' => Some(Self::SoftSleeper),
            b'3' => Some(Self::HardSleeper),
            b'2' => Some(Self::SoftSeat),
            b'1' => Some(Self::HardSeat),
            _ => None,
        }
    }
}

fn digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |n, b| {
        if !b.is_ascii_digit() {
            return None;
        }
        n.checked_mul(10)?.checked_add(u32::from(*b - b'0'))
    })
}

fn fares(packed: &str) -> BTreeMap<SeatClass, Option<i64>> {
    let mut result = BTreeMap::new();
    let (records, tail) = packed.as_bytes().as_chunks::<10>();
    if !tail.is_empty() {
        return result;
    }
    for record in records {
        let Some(seat) =
            digits(&record[6..]).and_then(|marker| SeatClass::fare_category(record[0], marker))
        else {
            continue;
        };
        let price = digits(&record[1..6])
            .filter(|c| *c > 0)
            .map(|v| i64::from(v) * 10);
        match result.entry(seat) {
            Entry::Vacant(slot) => {
                slot.insert(price);
            }
            Entry::Occupied(mut slot) => {
                slot.insert(None);
            }
        }
    }
    result
}

fn stock(text: &str, sellable: bool) -> Stock {
    match text {
        "无" | "候补" | "0" => Stock::Unavailable,
        "有" | "充足" if sellable => Stock::AtLeast(1),
        _ if sellable && !text.is_empty() => {
            digits(text.as_bytes()).map_or(Stock::Unknown, Stock::Available)
        }
        _ => Stock::Unknown,
    }
}

#[derive(Clone)]
struct SeatReading {
    seat: SeatClass,
    stock: Stock,
    fare: Option<i64>,
    shown: bool,
}

pub(super) struct ObservedTrip<'a> {
    pub(super) id: &'a str,
    pub(super) train_no: &'a str,
    pub(super) service_date: NaiveDate,
    pub(super) board_minute: i64,
    pub(super) arrival_minute: i64,
    positions: Option<(u16, u16)>,
    seats: Vec<SeatReading>,
}

impl<'a> ObservedTrip<'a> {
    pub(super) fn decode(raw: &'a str, spec: &BoardSpec<'_>) -> Option<Self> {
        let fields: Vec<_> = raw.split('|').collect();
        let at = |index: usize| fields.get(index).copied();
        let nonempty = |index| at(index).filter(|value| !value.is_empty());
        if fields.len() < 33 || at(col::BOARD)? != spec.from || at(col::ALIGHT)? != spec.to {
            return None;
        }
        let service_date = NaiveDate::parse_from_str(at(col::SERVICE_DAY)?, "%Y%m%d").ok()?;
        if service_date > spec.date {
            return None;
        }
        let leave = NaiveTime::parse_from_str(at(col::LEAVE)?, "%H:%M").ok()?;
        let arrive = NaiveTime::parse_from_str(at(col::ARRIVE)?, "%H:%M").ok()?;
        let (h, m) = at(col::DURATION)?.split_once(':')?;
        let hours = h.parse::<u16>().ok()?;
        let mins = m.parse::<u16>().ok()?;
        if hours > 168 || mins >= 60 || (hours == 0 && mins == 0) {
            return None;
        }
        let china = FixedOffset::east_opt(8 * 3600).unwrap();
        let board_minute = spec
            .date
            .and_time(leave)
            .and_local_timezone(china)
            .single()?
            .timestamp()
            / 60;
        let arrival_minute = board_minute + i64::from(hours) * 60 + i64::from(mins);
        if (arrival_minute + 480).rem_euclid(1440)
            != i64::from(arrive.num_seconds_from_midnight() / 60)
        {
            return None;
        }
        let ordinal = |index| at(index).and_then(|value| value.parse::<u16>().ok());
        let positions = ordinal(col::BOARD_NUMBER)
            .zip(ordinal(col::ALIGHT_NUMBER))
            .filter(|(a, b)| a < b);
        let fare_map = fares(at(col::FARES).unwrap_or_default());
        let sellable = at(col::SALE) == Some("Y");
        let seats = SeatClass::ALL
            .into_iter()
            .map(|seat| {
                let inventory = at(seat.inventory_column()).unwrap_or_default();
                let fare = fare_map.get(&seat).copied().flatten();
                SeatReading {
                    seat,
                    stock: stock(inventory, sellable),
                    fare,
                    shown: fare.is_some() || !matches!(inventory, "" | "--" | "*"),
                }
            })
            .collect();
        Some(Self {
            id: nonempty(col::ID)?,
            train_no: nonempty(col::TRAIN)?,
            service_date,
            board_minute,
            arrival_minute,
            positions,
            seats,
        })
    }

    pub(super) fn quote(&self, key: OfferKey, time: i64) -> Option<Offer> {
        let reading = self.seats.iter().find(|r| r.seat.id() == key.seat_class)?;
        Some(Offer {
            key,
            stock: reading.stock.clone(),
            price_fen: reading.fare,
            observed_at: time,
            expires_at: time + 90,
            source: SOURCE.into(),
        })
    }
}

type Instance = (String, NaiveDate);

#[derive(Clone, Default, Serialize)]
pub struct Diagnostics {
    pub other_stations: usize,
    pub invalid_rows: usize,
}
#[derive(Clone, Serialize)]
pub struct Sample {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    pub diagnostics: Diagnostics,
    #[serde(skip)]
    pub(crate) positions: BTreeMap<Instance, (u16, u16)>,
}

enum Candidate<'a> {
    Unique(&'a str, ObservedTrip<'a>),
    Ambiguous,
}
pub(super) fn observations<'a>(
    data: &'a TicketData,
    spec: &BoardSpec<'_>,
) -> (Vec<ObservedTrip<'a>>, Diagnostics) {
    let mut identified = BTreeMap::new();
    let mut notes = Diagnostics::default();
    for raw in &data.result {
        let actual: Vec<_> = raw.split('|').skip(col::BOARD).take(2).collect();
        if let [a, b] = actual.as_slice()
            && a.len() == 3
            && b.len() == 3
            && (*a != spec.from || *b != spec.to)
        {
            notes.other_stations += 1;
            continue;
        }
        let Some(trip) = ObservedTrip::decode(raw, spec) else {
            notes.invalid_rows += 1;
            continue;
        };
        match identified.entry((trip.id, trip.service_date)) {
            Entry::Vacant(slot) => {
                slot.insert(Candidate::Unique(raw, trip));
            }
            Entry::Occupied(mut slot) => match slot.get() {
                Candidate::Unique(previous, _) if *previous == raw => {}
                Candidate::Unique(_, _) => {
                    slot.insert(Candidate::Ambiguous);
                    notes.invalid_rows += 2;
                }
                Candidate::Ambiguous => notes.invalid_rows += 1,
            },
        }
    }
    (
        identified
            .into_values()
            .filter_map(|candidate| match candidate {
                Candidate::Unique(_, trip) => Some(trip),
                Candidate::Ambiguous => None,
            })
            .collect(),
        notes,
    )
}

pub(super) fn sample(spec: &BoardSpec<'_>, data: TicketData, observed_at: i64) -> Sample {
    let stations = [spec.from, spec.to]
        .into_iter()
        .map(|station| {
            let name = data
                .map
                .get(station)
                .filter(|value| !value.is_empty())
                .cloned()
                .unwrap_or_else(|| station.into());
            Station {
                id: station.into(),
                code: station.into(),
                city_id: station.into(),
                city: name.clone(),
                name,
            }
        })
        .collect();
    let (observed, diagnostics) = observations(&data, spec);
    let mut snapshot = Snapshot {
        version: format!(
            "12306-{}-{}-{}-{observed_at}",
            spec.date, spec.from, spec.to
        ),
        source: SOURCE.into(),
        simulated: false,
        observed_at,
        stations,
        trips: Vec::new(),
        offers: Vec::new(),
        transfers: Vec::new(),
    };
    let mut positions = BTreeMap::new();
    for r in observed {
        let seats: Vec<_> = r
            .seats
            .iter()
            .filter(|s| s.shown)
            .map(|s| s.seat.id().to_owned())
            .collect();
        if seats.is_empty() {
            continue;
        }
        if let Some(ordinals) = r.positions {
            positions.insert((r.id.into(), r.service_date), ordinals);
        }
        for seat in &seats {
            let key = OfferKey {
                trip_id: r.id.into(),
                service_date: r.service_date,
                board_seq: 0,
                alight_seq: 1,
                seat_class: seat.clone(),
            };
            snapshot.offers.extend(r.quote(key, observed_at));
        }
        let stops = [(spec.from, r.board_minute), (spec.to, r.arrival_minute)]
            .into_iter()
            .enumerate()
            .map(|(seq, (code, event))| Stop {
                station_id: code.into(),
                seq,
                arr_abs: event,
                dep_abs: event,
            })
            .collect();
        snapshot.trips.push(Trip {
            trip_id: r.id.into(),
            service_date: r.service_date,
            train_no: r.train_no.into(),
            kind: r
                .train_no
                .chars()
                .next()
                .filter(char::is_ascii_alphabetic)
                .unwrap_or('O')
                .to_string(),
            stops,
            seats,
            cancelled: false,
        });
    }
    Sample {
        snapshot,
        diagnostics,
        positions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_or_truncated_price_records_are_not_verified() {
        let observed = fares("O005530002O006000002M010000005");
        assert_eq!(observed.get(&SeatClass::Second), Some(&None));
        assert_eq!(observed.get(&SeatClass::First), Some(&Some(10000)));
        assert!(fares("O005530002M").is_empty());
    }

    #[test]
    fn stock_reports_only_a_proven_minimum_and_never_overflows() {
        assert!(matches!(stock("有", true), Stock::AtLeast(1)));
        assert!(matches!(stock("有", false), Stock::Unknown));
        assert!(matches!(
            stock("99999999999999999999", true),
            Stock::Unknown
        ));
        assert!(matches!(stock("17", true), Stock::Available(17)));
    }
}
