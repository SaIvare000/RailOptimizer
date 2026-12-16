mod network;
mod railway;
mod stations;
pub use network::{NetworkReport, STATIONS, TripRequest, assemble_observed};
pub use railway::{LiveError, Railway, Sample};
pub use stations::{StationName, read_station_cache, save_station_cache};

use railopt_core::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Group {
    pub from: String,
    pub to: String,
    pub boarding_date: String,
}

pub enum ProviderError {
    Unavailable,
    Restricted(Duration),
    Interrupted,
}

pub struct Request<'a> {
    pub group: &'a Group,
    pub keys: &'a [OfferKey],
    pub as_of: i64,
    pub deadline: Instant,
    pub cancel: &'a AtomicBool,
}

pub trait OfferProvider: Send + Sync {
    fn source(&self) -> &str;
    fn enabled(&self) -> bool {
        true
    }
    fn live_clock(&self) -> bool {
        false
    }
    fn requests_sent(&self) -> usize {
        0
    }
    fn state(&self) -> &'static str {
        "disabled"
    }
    fn lookup(&self, request: Request<'_>) -> Result<Vec<Offer>, ProviderError>;
}

impl OfferProvider for Box<dyn OfferProvider> {
    fn source(&self) -> &str {
        self.as_ref().source()
    }
    fn enabled(&self) -> bool {
        self.as_ref().enabled()
    }
    fn live_clock(&self) -> bool {
        self.as_ref().live_clock()
    }
    fn requests_sent(&self) -> usize {
        self.as_ref().requests_sent()
    }
    fn state(&self) -> &'static str {
        self.as_ref().state()
    }
    fn lookup(&self, request: Request<'_>) -> Result<Vec<Offer>, ProviderError> {
        self.as_ref().lookup(request)
    }
}

pub struct OfficialUnavailable;

impl OfferProvider for OfficialUnavailable {
    fn source(&self) -> &str {
        "12306-disabled"
    }
    fn enabled(&self) -> bool {
        false
    }
    fn lookup(&self, _: Request<'_>) -> Result<Vec<Offer>, ProviderError> {
        Err(ProviderError::Unavailable)
    }
}

/// Frozen responses for QA and for replaying an explicitly imported feed.
pub struct Replay {
    pub offers: BTreeMap<OfferKey, Offer>,
    pub delay: Duration,
    pub namespace: String,
}

impl OfferProvider for Replay {
    fn source(&self) -> &str {
        &self.namespace
    }

    fn lookup(&self, request: Request<'_>) -> Result<Vec<Offer>, ProviderError> {
        let until = Instant::now() + self.delay;
        while Instant::now() < until {
            if request.cancel.load(Ordering::Relaxed) || Instant::now() >= request.deadline {
                return Err(ProviderError::Interrupted);
            }
            std::thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(request.deadline.saturating_duration_since(Instant::now()))
                    .min(Duration::from_millis(2)),
            );
        }
        Ok(request
            .keys
            .iter()
            .filter_map(|key| self.offers.get(key).cloned())
            .collect())
    }
}

pub struct Cache(Mutex<Connection>);

impl Cache {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::new(Connection::open(path))
    }

    pub fn memory() -> Result<Self, String> {
        Self::new(Connection::open_in_memory())
    }

    fn new(connection: rusqlite::Result<Connection>) -> Result<Self, String> {
        let connection = connection.map_err(|e| e.to_string())?;
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS quotes (
            scope TEXT NOT NULL, offer_key TEXT NOT NULL, observed INTEGER NOT NULL,
            expires INTEGER NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(scope, offer_key));",
            )
            .map_err(|e| e.to_string())?;
        Ok(Self(Mutex::new(connection)))
    }

    fn read(&self, scope: &str, key: &OfferKey, clock: i64) -> Result<Option<Offer>, String> {
        let key = serde_json::to_string(key).map_err(|e| e.to_string())?;
        let conn = self.0.lock().map_err(|e| e.to_string())?;
        let payload: Option<String> = conn
            .query_row(
                "SELECT payload FROM quotes
            WHERE scope=?1 AND offer_key=?2 AND observed<=?3 AND expires>?3",
                params![scope, key, clock],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        payload
            .map(|value| serde_json::from_str(&value).map_err(|e| e.to_string()))
            .transpose()
    }

    fn write(&self, scope: &str, offers: &[Offer]) -> Result<(), String> {
        let mut conn = self.0.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        {
            let mut statement = tx.prepare("INSERT INTO quotes VALUES (?1,?2,?3,?4,?5)
                ON CONFLICT(scope,offer_key) DO UPDATE SET observed=excluded.observed,
                expires=excluded.expires,payload=excluded.payload WHERE excluded.observed>=quotes.observed")
                .map_err(|e| e.to_string())?;
            for offer in offers {
                statement
                    .execute(params![
                        scope,
                        serde_json::to_string(&offer.key).unwrap(),
                        offer.observed_at,
                        offer.expires_at,
                        serde_json::to_string(offer).unwrap()
                    ])
                    .map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }
}

pub struct Verifier<P> {
    pub provider: P,
    pub cache: Cache,
    /// Serializes request issuance per provider and retains shared backoff.
    gate: Mutex<Option<Instant>>,
}

impl<P: OfferProvider> Verifier<P> {
    pub fn new(provider: P, cache: Cache) -> Self {
        Self {
            provider,
            cache,
            gate: Mutex::new(None),
        }
    }

    pub fn run(
        &self,
        idx: &Index,
        query: &Query,
        mut as_of: i64,
        cancel: &AtomicBool,
        mut progress: impl FnMut(Value),
    ) -> Result<SearchResult, String> {
        let budget = if self.provider.live_clock() {
            query.budget_requests.min(4)
        } else {
            query.budget_requests
        };
        let deadline = Instant::now() + Duration::from_millis(query.deadline_ms);
        let scope = serde_json::to_string(&(idx.snapshot.version.as_str(), self.provider.source()))
            .unwrap();
        let mut overlay = BTreeMap::new();
        let mut attempted = HashSet::new();
        let mut stats = Stats::default();
        progress(serde_json::json!({"stage":"computing","iteration":0}));
        let mut iteration = 0;
        loop {
            if self.provider.live_clock() {
                as_of = chrono::Utc::now().timestamp();
            }
            let mut result = search(
                idx,
                query,
                Run {
                    engine: Engine::Rounds,
                    as_of,
                    deadline,
                    cancel,
                    overlay: &overlay,
                },
            )?;
            stats.labels_generated += result.stats.labels_generated;
            stats.labels_pruned += result.stats.labels_pruned;
            stats.candidate_count += result.stats.candidate_count;
            stats.compute_ms += result.stats.compute_ms;
            stats.unavailable_edges = result.stats.unavailable_edges;
            let mut stop = match result.termination {
                Termination::Complete
                | Termination::Timeout
                | Termination::Cancelled
                | Termination::FastLimit => Some(result.termination),
                _ if result.coverage.blocked_opportunities == 0 => Some(result.termination),
                _ if !self.provider.enabled() => Some(Termination::SourceUnavailable),
                _ => None,
            };
            let relevant = |pending: &Itinerary| {
                !result.itineraries.iter().any(|known| {
                    known
                        .objectives
                        .iter()
                        .zip(&pending.objectives)
                        .all(|(a, b)| a <= b)
                })
            };
            let groups = || {
                let mut groups = BTreeMap::<Group, BTreeSet<OfferKey>>::new();
                let mut first = None;
                for pending in result.pending.iter().filter(|p| relevant(p)) {
                    for leg in pending.legs.iter().filter(|l| l.status != Status::Verified) {
                        if attempted.contains(&leg.key) {
                            continue;
                        }
                        let group = Group {
                            from: leg.from.clone(),
                            to: leg.to.clone(),
                            boarding_date: leg.depart[..10].into(),
                        };
                        first.get_or_insert_with(|| group.clone());
                        groups.entry(group).or_default().insert(leg.key.clone());
                    }
                }
                first.map(|first| {
                    let keys = groups
                        .remove(&first)
                        .unwrap()
                        .into_iter()
                        .collect::<Vec<_>>();
                    (first, keys)
                })
            };
            if stop.is_none() {
                match groups() {
                    None => stop = Some(Termination::SnapshotIncomplete),
                    Some((group, keys)) => {
                        let mut missing = Vec::new();
                        let mut cache_changed = false;
                        for key in keys {
                            match self.cache.read(&scope, &key, as_of)? {
                                Some(offer) => {
                                    stats.cache_hits += 1;
                                    cache_changed = true;
                                    attempted.insert(key.clone());
                                    overlay.insert(key, offer);
                                }
                                None => missing.push(key),
                            }
                        }
                        if missing.is_empty() {
                            continue;
                        }
                        if stats.provider_requests >= budget {
                            if cache_changed {
                                continue;
                            }
                            stop = Some(Termination::RequestBudget);
                        } else {
                            iteration += 1;
                            progress(
                                serde_json::json!({"stage":"verifying","iteration":iteration,
                                "requests":stats.provider_requests,"verified":result.itineraries.len(),
                                "pending":result.pending.len()}),
                            );
                            let started = Instant::now();
                            let mut gate = loop {
                                if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                                    break None;
                                }
                                if let Ok(gate) = self.gate.try_lock() {
                                    break Some(gate);
                                }
                                std::thread::sleep(Duration::from_millis(1));
                            };
                            let fetched = match gate.as_mut() {
                                None => Err(ProviderError::Interrupted),
                                Some(gate) if gate.is_some_and(|until| Instant::now() < until) => {
                                    Err(ProviderError::Unavailable)
                                }
                                Some(_) => {
                                    // A concurrent query can populate the cache while this job waits.
                                    let mut uncached = Vec::new();
                                    for key in missing {
                                        if let Some(offer) = self.cache.read(&scope, &key, as_of)? {
                                            stats.cache_hits += 1;
                                            attempted.insert(key.clone());
                                            overlay.insert(key, offer);
                                        } else {
                                            uncached.push(key);
                                        }
                                    }
                                    if uncached.is_empty() {
                                        continue;
                                    }
                                    stats.provider_requests += 1;
                                    stats.cache_misses += uncached.len();
                                    attempted.extend(uncached.iter().cloned());
                                    self.provider
                                        .lookup(Request {
                                            group: &group,
                                            keys: &uncached,
                                            deadline,
                                            cancel,
                                            as_of,
                                        })
                                        .map(|mut offers| {
                                            if self.provider.live_clock() {
                                                as_of = chrono::Utc::now().timestamp();
                                            }
                                            offers.retain(|o| {
                                                uncached.binary_search(&o.key).is_ok()
                                                    && valid_offer(o)
                                                    && o.observed_at <= as_of
                                                    && o.expires_at > as_of
                                            });
                                            offers
                                                .sort_by_key(|o| std::cmp::Reverse(o.observed_at));
                                            let mut seen = HashSet::new();
                                            offers.retain(|o| seen.insert(o.key.clone()));
                                            offers
                                        })
                                }
                            };
                            stats.network_ms += started.elapsed().as_secs_f64() * 1000.;
                            match fetched {
                                Ok(offers) => {
                                    self.cache.write(&scope, &offers)?;
                                    overlay.extend(
                                        offers.into_iter().map(|offer| (offer.key.clone(), offer)),
                                    );
                                    continue;
                                }
                                Err(ProviderError::Restricted(duration)) => {
                                    if let Some(gate) = gate.as_mut() {
                                        **gate = Some(
                                            Instant::now() + duration.max(Duration::from_secs(30)),
                                        );
                                    }
                                    stop = Some(Termination::SourceUnavailable);
                                }
                                Err(ProviderError::Unavailable) => {
                                    stop = Some(Termination::SourceUnavailable)
                                }
                                Err(ProviderError::Interrupted) => {
                                    stop = Some(if cancel.load(Ordering::Relaxed) {
                                        Termination::Cancelled
                                    } else {
                                        Termination::Timeout
                                    })
                                }
                            }
                        }
                    }
                }
            }
            result.termination = stop.expect("loop either continues or records a stopping reason");
            result.stats = stats;
            return Ok(result);
        }
    }
}
