use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub type Minute = i64;
pub const DIM: usize = 10;
pub const OBJECTIVES: [&str; DIM] = [
    "duration",
    "price",
    "transfers",
    "segments",
    "discomfort",
    "standing",
    "transfer_penalty",
    "seat_changes",
    "arrival_delay",
    "departure_deviation",
];
pub type Vector = [i64; DIM];
pub type Weights = [f64; DIM];
pub const DEFAULT_WEIGHTS: Weights = [1., 1., 0.25, 0.1, 0.4, 1., 0.3, 0.1, 0.25, 0.];
const SCALES: [f64; DIM] = [60., 10000., 1., 1., 60., 60., 30., 1., 60., 60.];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Station {
    pub id: String,
    pub city_id: String,
    pub city: String,
    pub name: String,
    pub code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stop {
    pub station_id: String,
    pub seq: usize,
    pub arr_abs: Minute,
    pub dep_abs: Minute,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trip {
    pub trip_id: String,
    pub service_date: NaiveDate,
    pub train_no: String,
    pub kind: String,
    pub seats: Vec<String>,
    #[serde(default)]
    pub cancelled: bool,
    pub stops: Vec<Stop>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OfferKey {
    pub trip_id: String,
    pub service_date: NaiveDate,
    pub board_seq: usize,
    pub alight_seq: usize,
    pub seat_class: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "count")]
pub enum Stock {
    Available(u32),
    AtLeast(u32),
    Unavailable,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Offer {
    pub key: OfferKey,
    pub stock: Stock,
    pub price_fen: Option<i64>,
    pub observed_at: i64,
    pub expires_at: i64,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transfer {
    pub from: String,
    pub to: String,
    pub min_duration: i64,
    pub cost_fen: i64,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: String,
    pub source: String,
    pub simulated: bool,
    pub observed_at: i64,
    pub stations: Vec<Station>,
    pub trips: Vec<Trip>,
    pub offers: Vec<Offer>,
    #[serde(default)]
    pub transfers: Vec<Transfer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub weights: Weights,
    pub seat_rank: BTreeMap<String, i64>,
    pub max_downgrade_minutes: Option<i64>,
    pub preferred_departure: Option<Minute>,
    pub seat_position: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            weights: DEFAULT_WEIGHTS,
            seat_rank: BTreeMap::from([
                ("business".into(), 0),
                ("first".into(), 1),
                ("second".into(), 2),
                ("sleeper".into(), 1),
                ("standing".into(), 6),
            ]),
            max_downgrade_minutes: None,
            preferred_departure: None,
            seat_position: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub from: String,
    pub to: String,
    pub depart_from: Minute,
    pub depart_to: Minute,
    pub arrive_from: Minute,
    pub arrive_to: Minute,
    pub max_price_fen: Option<i64>,
    pub max_transfers: u8,
    pub max_segments: u8,
    pub min_transfer: i64,
    pub train_kinds: BTreeSet<String>,
    pub seat_classes: BTreeSet<String>,
    pub allow_standing: bool,
    pub allow_cross_station: bool,
    pub people: u32,
    pub deadline_ms: u64,
    pub budget_requests: usize,
    pub mode: Mode,
    pub preferences: Preferences,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Deep,
    Fast,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            from: String::new(),
            to: String::new(),
            depart_from: 0,
            depart_to: 0,
            arrive_from: 0,
            arrive_to: 0,
            max_price_fen: None,
            max_transfers: 1,
            max_segments: 3,
            min_transfer: 15,
            train_kinds: BTreeSet::new(),
            seat_classes: BTreeSet::new(),
            allow_standing: false,
            allow_cross_station: false,
            people: 1,
            deadline_ms: 5000,
            budget_requests: 24,
            mode: Mode::Deep,
            preferences: Preferences::default(),
        }
    }
}

impl Query {
    pub fn validate(&self) -> Result<(), String> {
        if self.from.is_empty() || self.to.is_empty() || self.from == self.to {
            return Err("请选择不同的出发地和目的地".into());
        }
        if [
            self.depart_from,
            self.depart_to,
            self.arrive_from,
            self.arrive_to,
        ]
        .into_iter()
        .any(|time| !(0..=75_000_000).contains(&time))
            || self.depart_from > self.depart_to
            || self.arrive_from > self.arrive_to
            || self.depart_from > self.arrive_to
            || self.arrive_to - self.depart_from > 7 * 1440
            || self.depart_to - self.depart_from > 7 * 1440
        {
            return Err("北京时间范围无效，搜索跨度最多七天".into());
        }
        if !(1..=99).contains(&self.people)
            || !(1..=12).contains(&self.max_segments)
            || self.max_transfers > 6
            || !(0..=1440).contains(&self.min_transfer)
            || self
                .max_price_fen
                .is_some_and(|price| !(0..=10_000_000_000).contains(&price))
            || self
                .preferences
                .max_downgrade_minutes
                .is_some_and(|m| !(0..=10080).contains(&m))
            || self
                .preferences
                .preferred_departure
                .is_some_and(|m| !(0..=75_000_000).contains(&m))
            || self
                .preferences
                .seat_rank
                .values()
                .any(|rank| !(0..=1000).contains(rank))
            || !(1..=30000).contains(&self.deadline_ms)
            || self.budget_requests > 1000
        {
            return Err("人数、预算、换乘、分段、时间或请求上限无效".into());
        }
        validate_weights(&self.preferences.weights)
    }
}

pub fn validate_weights(weights: &Weights) -> Result<(), String> {
    if weights
        .iter()
        .any(|w| !w.is_finite() || !(0.0..=1000.).contains(w))
    {
        return Err("权重必须在 0 至 1000 之间".into());
    }
    Ok(())
}

pub fn score(vector: &Vector, weights: &Weights) -> f64 {
    let weights = if weights.iter().all(|w| *w == 0.) {
        &DEFAULT_WEIGHTS
    } else {
        weights
    };
    vector
        .iter()
        .zip(weights)
        .zip(SCALES)
        .map(|((&v, &w), scale)| v as f64 * w / scale)
        .sum()
}

pub fn local_time(minute: Minute) -> String {
    DateTime::<Utc>::from_timestamp(minute * 60, 0)
        .expect("validated minute")
        .with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap())
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Verified,
    Unknown,
    Expired,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Leg {
    pub key: OfferKey,
    pub train_no: String,
    pub from: String,
    pub to: String,
    pub from_name: String,
    pub to_name: String,
    pub depart: String,
    pub arrive: String,
    pub people: u32,
    pub price_fen: Option<i64>,
    pub stock: Stock,
    pub status: Status,
    pub observed_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub source: Option<String>,
    pub transfer_buffer: Option<i64>,
    pub cross_station: Option<Transfer>,
    pub possible_seat_change: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Itinerary {
    pub objectives: Vector,
    pub legs: Vec<Leg>,
    pub status: Status,
    pub total_price_fen: Option<i64>,
    pub score: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Termination {
    Complete,
    Timeout,
    Cancelled,
    FastLimit,
    RequestBudget,
    SourceUnavailable,
    SnapshotIncomplete,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub labels_generated: u64,
    pub labels_pruned: u64,
    pub candidate_count: u64,
    pub provider_requests: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub compute_ms: f64,
    pub network_ms: f64,
    pub unavailable_edges: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Coverage {
    pub snapshot: String,
    pub source: String,
    pub simulated: bool,
    pub snapshot_observed_at: i64,
    pub as_of: i64,
    pub verified_candidates: usize,
    pub pending_candidates: usize,
    pub blocked_opportunities: usize,
    pub pareto_certified: bool,
    pub weighted_certified: bool,
    pub approximate: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchResult {
    pub itineraries: Vec<Itinerary>,
    pub pending: Vec<Itinerary>,
    pub coverage: Coverage,
    pub termination: Termination,
    pub stats: Stats,
}
