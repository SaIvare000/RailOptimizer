use railopt_core::*;
use railopt_provider::*;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

fn replay(idx: &Index, delay: Duration) -> Replay {
    let mut offers = BTreeMap::new();
    for offer in &idx.snapshot.offers {
        if ["unknown", "expired"].contains(&offer.key.trip_id.as_str()) {
            let mut updated = offer.clone();
            updated.observed_at = idx.snapshot.observed_at;
            updated.expires_at = updated.observed_at + 120;
            if offer.key.trip_id == "unknown" {
                updated.stock = Stock::Unavailable;
            }
            offers.insert(updated.key.clone(), updated);
        }
    }
    Replay {
        offers,
        delay,
        namespace: "qa".into(),
    }
}

#[test]
fn invalid_first_offer_still_finds_later_offer_and_replays_cache() {
    let idx = railopt_data::demo();
    let clock = idx.snapshot.observed_at;
    let q = railopt_data::demo_query();
    let cache_path = std::env::temp_dir().join(format!("railopt-qa-{}.sqlite", std::process::id()));
    let cancel = AtomicBool::new(false);
    {
        let verifier = Verifier::new(
            replay(&idx, Duration::ZERO),
            Cache::open(&cache_path).unwrap(),
        );
        let result = verifier.run(&idx, &q, clock, &cancel, |_| {}).unwrap();
        assert!(result.stats.provider_requests > 0);
        assert!(result.coverage.pareto_certified);
        assert!(
            result
                .itineraries
                .iter()
                .any(|p| p.legs[0].key.trip_id == "expired")
        );
        assert!(
            result
                .itineraries
                .iter()
                .all(|p| p.legs[0].key.trip_id != "unknown")
        );
    }
    let verifier = Verifier::new(
        replay(&idx, Duration::ZERO),
        Cache::open(&cache_path).unwrap(),
    );
    let mut q = q;
    q.budget_requests = 0;
    let result = verifier.run(&idx, &q, clock, &cancel, |_| {}).unwrap();
    assert_eq!(result.stats.provider_requests, 0);
    assert_eq!(result.stats.cache_hits, 2);
    assert!(result.coverage.pareto_certified);
    drop(verifier);
    std::fs::remove_file(cache_path).unwrap();
}

#[test]
fn provider_deadline_budget_and_cancellation_return_partial_results() {
    let idx = railopt_data::demo();
    let mut q = railopt_data::demo_query();
    let clock = idx.snapshot.observed_at;
    let verifier = Verifier::new(
        replay(&idx, Duration::from_millis(50)),
        Cache::memory().unwrap(),
    );
    let run =
        |q: &Query, cancel: &AtomicBool| verifier.run(&idx, q, clock, cancel, |_| {}).unwrap();
    q.budget_requests = 0;
    assert_eq!(
        run(&q, &AtomicBool::new(false)).termination,
        Termination::RequestBudget
    );
    q.budget_requests = 2;
    q.deadline_ms = 8;
    let result = run(&q, &AtomicBool::new(false));
    assert_eq!(result.termination, Termination::Timeout);
    assert!(!result.itineraries.is_empty());
    assert!(!result.coverage.pareto_certified);
    let cancel = AtomicBool::new(false);
    q.deadline_ms = 150;
    let result = verifier
        .run(&idx, &q, clock, &cancel, |event| {
            if event["stage"] == "verifying" {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
    assert_eq!(result.termination, Termination::Cancelled);
    assert!(!result.itineraries.is_empty());
}

struct Restricted(AtomicUsize);
impl OfferProvider for Restricted {
    fn source(&self) -> &str {
        "restriction-test"
    }
    fn lookup(&self, _: Request<'_>) -> Result<Vec<Offer>, ProviderError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err(ProviderError::Restricted(Duration::from_secs(2)))
    }
}

#[test]
fn restriction_circuit_breaker_blocks_follow_up_requests() {
    let idx = railopt_data::demo();
    let verifier = Verifier::new(Restricted(AtomicUsize::new(0)), Cache::memory().unwrap());
    let cancel = AtomicBool::new(false);
    for request_count in [1, 0] {
        let r = verifier
            .run(
                &idx,
                &railopt_data::demo_query(),
                idx.snapshot.observed_at,
                &cancel,
                |_| {},
            )
            .unwrap();
        assert_eq!(r.termination, Termination::SourceUnavailable);
        assert_eq!(r.stats.provider_requests, request_count);
    }
    assert_eq!(verifier.provider.0.load(Ordering::Relaxed), 1);
}
