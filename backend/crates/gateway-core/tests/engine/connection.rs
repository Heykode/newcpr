use std::cell::Cell;
use std::time::{Duration, Instant};

use gateway_core::engine::connection::ConnectionBudget;

thread_local! { static NOW: Cell<Instant> = Cell::new(Instant::now()); }
fn now() -> Instant {
    NOW.with(Cell::get)
}

#[test]
fn openings_share_one_budget_and_elapsed_window() {
    let budget = ConnectionBudget::with_clock(now);
    let clone = budget.clone();
    assert_eq!(budget.startup_remaining(), None);
    assert_eq!(budget.begin().unwrap(), Some(Duration::from_secs(30)));
    NOW.with(|now| now.set(now.get() + Duration::from_secs(28)));
    assert_eq!(clone.begin().unwrap(), Some(Duration::from_secs(2)));
    NOW.with(|now| now.set(now.get() + Duration::from_millis(1900)));
    assert_eq!(clone.remaining(), Some(Duration::from_millis(100)));
    assert_eq!(clone.startup_remaining(), Some(Duration::from_millis(100)));
    assert!(budget.retry_delay(0, "req_budget").is_none());
    NOW.with(|now| now.set(now.get() + Duration::from_millis(100)));
    assert!(budget.begin().is_err());
    assert_eq!(clone.startup_remaining(), Some(Duration::ZERO));
    assert!(clone.retry_delay(0, "req_budget").is_none());
}

#[test]
fn four_openings_are_bounded_across_clones() {
    let budget = ConnectionBudget::with_clock(now);
    for _ in 0..4 {
        assert!(budget.clone().begin().is_ok());
    }
    assert!(budget.begin().is_err());
    assert!(budget.retry_delay(0, "req_budget").is_none());
}

#[test]
fn recovery_reserves_half_the_time_and_one_opening_for_another_account() {
    let budget = ConnectionBudget::with_clock(now);
    budget.begin().unwrap();
    budget.begin().unwrap();
    NOW.with(|now| now.set(now.get() + Duration::from_secs(16)));
    let retry = budget.clone().reserve_next_opening();
    assert_eq!(retry.begin().unwrap(), Some(Duration::from_secs(7)));
    assert_eq!(budget.remaining_openings(), 1);
    assert!(retry.begin().is_err());
    NOW.with(|now| now.set(now.get() + Duration::from_secs(7)));
    assert_eq!(budget.begin().unwrap(), Some(Duration::from_secs(7)));
    assert!(budget.remaining().is_none());
    budget.complete();
    assert_eq!(retry.begin().unwrap(), None);
}

#[test]
fn sending_disables_recovery_without_limiting_generation() {
    let budget = ConnectionBudget::with_clock(now);
    budget.begin().unwrap();
    let shared = budget.clone();
    shared.complete();
    drop(shared);
    NOW.with(|now| now.set(now.get() + Duration::from_secs(3600)));
    assert_eq!(budget.begin().unwrap(), None);
    assert_eq!(budget.startup_remaining(), None);
    assert!(budget.retry_delay(0, "req_budget").is_none());
}

#[test]
fn connection_backoff_doubles_from_200ms_with_ten_percent_jitter() {
    let budget = ConnectionBudget::with_clock(now);
    for (retry, base_ms) in [(0, 200), (1, 400), (2, 800)] {
        budget.begin().unwrap();
        let range =
            Duration::from_millis(base_ms * 9 / 10)..Duration::from_millis(base_ms * 11 / 10);
        let delay = budget.retry_delay(retry, "req_connect").unwrap();
        assert!(range.contains(&delay), "retry {retry}: {delay:?}");
        assert_eq!(budget.retry_delay(retry, "req_connect"), Some(delay));
        assert_ne!(budget.retry_delay(retry, "req_budget"), Some(delay));
    }
    assert!(budget.retry_delay(3, "req_connect").is_none());
}
