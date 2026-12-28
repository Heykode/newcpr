use std::time::{Duration, Instant};

use gateway_core::account::{
    AccountAttemptFeedback, AccountCandidate, AccountFeedbackStats, AccountSelector,
    ProviderAccountId, RotationStrategy,
};
use gateway_core::routing::ProviderKind;

use super::{candidate, candidate_with_concurrency, context};

const FAILURE_RATE_HALF_LIFE: Duration = Duration::from_secs(15 * 60);

#[test]
fn native_wait_candidates_admit_interval_without_bypassing_eligibility() {
    use gateway_core::account::{AccountSelectionPolicy, CredentialState, QuotaState};
    let mut ctx = context(RotationStrategy::Sticky);
    ctx.policy = AccountSelectionPolicy::new(
        RotationStrategy::Sticky,
        std::num::NonZeroU32::new(3).unwrap(),
        Duration::from_millis(50),
    );
    for in_flight in [0, 3] {
        let mut account = candidate("acct_interval", in_flight, None);
        account.signals.last_started_at = Some(ctx.now);
        assert!(
            AccountSelector
                .select(std::slice::from_ref(&account), &ctx)
                .is_none()
        );
        assert_eq!(
            AccountSelector.wait_candidates(std::slice::from_ref(&account), &ctx),
            vec![account.account.id().clone()]
        );
        ctx.excluded_accounts.insert(account.account.id().clone());
        assert!(
            AccountSelector
                .wait_candidates(std::slice::from_ref(&account), &ctx)
                .is_empty()
        );
        ctx.excluded_accounts.clear();
        account.signals.rate_limited_until = Some(ctx.now + Duration::from_secs(30));
        assert!(
            AccountSelector
                .wait_candidates(std::slice::from_ref(&account), &ctx)
                .is_empty()
        );
        account.signals.rate_limited_until = None;
        account.account = account.account.with_account_facts(
            false,
            CredentialState::Ready,
            QuotaState::unknown(),
            None,
            None,
        );
        assert!(AccountSelector.wait_candidates(&[account], &ctx).is_empty());
    }
}

#[test]
fn native_interval_wait_uses_the_queued_accounts_delay_and_keeps_fifo() {
    use futures::{FutureExt, executor::block_on};
    use gateway_core::{
        account::AccountSelectionPolicy,
        concurrency::{
            CapacityWait, ConcurrencyQueuePolicy, ConcurrencyWaitBudget, ConcurrencyWaitQueue,
        },
    };
    // A 10 ms interval fits inside this budget; the former fixed 100 ms sleep cannot.
    for strategy in [RotationStrategy::Sticky, RotationStrategy::Smart] {
        for periodic in [false, true] {
            let mut ctx = context(strategy);
            ctx.policy = AccountSelectionPolicy::new(
                strategy,
                std::num::NonZeroU32::new(3).unwrap(),
                Duration::from_millis(10),
            );
            let mut account = candidate("acct_interval", 0, None);
            account.signals.last_started_at = Some(ctx.now);
            let keys = vec![account.account.id().clone()];
            let candidates = [account];
            let queue = ConcurrencyWaitQueue::default();
            let budget = ConcurrencyWaitBudget::default();
            let lease_rechecks = Default::default();
            let mut waiting = CapacityWait::new(
                &queue,
                ConcurrencyQueuePolicy {
                    max_waiting: 2,
                    timeout: Duration::from_millis(80),
                },
                None,
                &budget,
            )
            .with_periodic_recheck(periodic);
            block_on(AccountSelector.wait_for_capacity(
                &mut waiting,
                &keys,
                &candidates,
                &ctx,
                &lease_rechecks,
            ))
            .unwrap();
            assert!(waiting.can_try(&keys[0]));
            let other_budget = ConcurrencyWaitBudget::default();
            let mut other = CapacityWait::new(
                &queue,
                ConcurrencyQueuePolicy {
                    max_waiting: 2,
                    timeout: Duration::from_secs(2),
                },
                None,
                &other_budget,
            )
            .with_periodic_recheck(periodic);
            let pending = AccountSelector.wait_for_capacity(
                &mut other,
                &keys,
                &candidates,
                &ctx,
                &lease_rechecks,
            );
            futures::pin_mut!(pending);
            assert!(pending.as_mut().now_or_never().is_none());
            drop(waiting);
            assert_eq!(pending.as_mut().now_or_never(), Some(Ok(())));
        }
    }
}

#[test]
fn native_wait_ignores_another_accounts_lease_hint_and_honors_future_start_time() {
    use gateway_core::{
        account::AccountSelectionPolicy,
        concurrency::{
            CapacityWait, ConcurrencyQueuePolicy, ConcurrencyWaitBudget, ConcurrencyWaitQueue,
            QueueRejection,
        },
    };
    let mut ctx = context(RotationStrategy::Sticky);
    ctx.policy = AccountSelectionPolicy::new(
        RotationStrategy::Sticky,
        std::num::NonZeroU32::MIN,
        Duration::ZERO,
    );
    let mut account = candidate("acct_wait", 0, None);
    account.signals.last_started_at = Some(ctx.now + Duration::from_secs(2));
    let keys = [account.account.id().clone()];
    let other = ProviderAccountId::new("acct_other").unwrap();
    let hints = [(other, Instant::now())].into();
    let queue = ConcurrencyWaitQueue::default();
    let budget = ConcurrencyWaitBudget::default();
    let mut wait = CapacityWait::new(
        &queue,
        ConcurrencyQueuePolicy {
            max_waiting: 1,
            timeout: Duration::from_millis(20),
        },
        None,
        &budget,
    );
    assert_eq!(
        futures::executor::block_on(AccountSelector.wait_for_capacity(
            &mut wait,
            &keys,
            &[account],
            &ctx,
            &hints
        )),
        Err(QueueRejection::Timeout)
    );
}

#[test]
fn guardian_reservation_keeps_frozen_and_live_capacity_consistent() {
    for (limit, reserved, normal_limit) in
        [(4, 0, 4), (4, 1, 1), (4, 4, 4), (1, u32::MAX, u32::MAX)]
    {
        for inflight in 0..=limit {
            let candidates = vec![candidate_with_concurrency("acct_reserved", inflight, limit)];
            let mut ctx = context(RotationStrategy::Smart);
            ctx.reserved_concurrency = reserved;
            let limits = live_limits(&[("acct_reserved", limit)]);
            assert_eq!(
                ctx.concurrency_limit(&candidates[0].account).get(),
                normal_limit
            );
            let trace = gateway_core::diagnostics::TraceContext::new("req_pool_capacity");
            trace.account_selection(&candidates, &ctx, None);
            assert_eq!(
                trace.snapshot().unwrap()["events"][0]["data"]["candidates"][0]["concurrencyLimit"],
                normal_limit
            );
            assert!(
                AccountSelector
                    .select_with_live_capacity(&candidates, &ctx, &live_limits(&[]))
                    .is_none()
            );
            assert_eq!(
                AccountSelector.select(&candidates, &ctx).is_some(),
                inflight < normal_limit
            );
            assert_eq!(
                AccountSelector
                    .select_with_live_capacity(&candidates, &ctx, &limits)
                    .is_some(),
                inflight < normal_limit
            );
            assert_eq!(
                AccountSelector
                    .capacity_snapshot_with_live_limits(&candidates, &ctx, &limits)
                    .unwrap()
                    .total_slots(),
                u64::from(normal_limit)
            );
            ctx.reserved_concurrency = 0;
            assert_eq!(
                AccountSelector.select(&candidates, &ctx).is_some(),
                inflight < limit
            );
            assert_eq!(
                AccountSelector
                    .select_with_live_capacity(&candidates, &ctx, &limits)
                    .is_some(),
                inflight < limit
            );
        }
    }
}

fn live_limits(values: &[(&str, u32)]) -> gateway_core::runtime::AccountConcurrencySnapshot {
    gateway_core::runtime::AccountConcurrencySnapshot::new(
        gateway_core::routing::ConfigRevision::new(1).unwrap(),
        values
            .iter()
            .map(|(id, limit)| ((*id).to_owned(), std::num::NonZeroU32::new(*limit).unwrap()))
            .collect(),
    )
}

#[test]
fn account_wait_limits_accept_shared_snapshots_and_neutral_implementations() {
    use std::num::NonZeroU32;
    use std::sync::Arc;

    use gateway_core::account::{
        AccountConcurrencyLimits, AccountSchedulingAvailability as Availability,
        AccountSchedulingBlocker,
    };

    struct MissingLimits;
    impl AccountConcurrencyLimits for MissingLimits {
        fn limit_for(&self, _: &str) -> Option<NonZeroU32> {
            None
        }
    }

    let candidates = vec![candidate("acct_busy", 1, None)];
    let ctx = context(RotationStrategy::Smart);
    let shared = Arc::new(live_limits(&[("acct_busy", 1)]));
    let erased: Arc<dyn AccountConcurrencyLimits> = shared.clone();
    for limits in [&shared as &dyn AccountConcurrencyLimits, &erased] {
        assert_eq!(
            AccountSelector.availability(&candidates[0], &ctx, limits),
            Availability::Busy
        );
        assert!(
            AccountSelector
                .select_with_live_capacity(&candidates, &ctx, limits)
                .is_none()
        );
        assert!(
            AccountSelector
                .select_for_capacity_wait(&candidates, &ctx, limits)
                .is_some()
        );
        assert_eq!(
            AccountSelector
                .capacity_snapshot_with_live_limits(&candidates, &ctx, limits)
                .unwrap()
                .total_slots(),
            1
        );
    }
    assert_eq!(
        AccountSelector.availability(&candidates[0], &ctx, &MissingLimits),
        Availability::Blocked(AccountSchedulingBlocker::LocalAvailability)
    );
}

#[test]
fn account_wait_classification_distinguishes_busy_unhealthy_and_live_capacity() {
    use gateway_core::account::{
        AccountSchedulingAvailability as Availability, AccountSchedulingBlocker,
    };
    let candidates = vec![
        candidate_with_concurrency("acct_busy", 2, 9),
        candidate("acct_ready", 0, None),
    ];
    let ctx = context(RotationStrategy::Smart);
    let limits = live_limits(&[("acct_busy", 2), ("acct_ready", 1)]);
    assert_eq!(
        AccountSelector.availability(&candidates[0], &ctx, &limits),
        Availability::Busy
    );
    assert_eq!(
        AccountSelector.availability(&candidates[1], &ctx, &limits),
        Availability::Ready
    );
    assert_eq!(
        AccountSelector
            .select_for_capacity_wait(&candidates, &ctx, &limits)
            .unwrap()
            .candidate()
            .account
            .id()
            .as_str(),
        "acct_busy"
    );
    assert_eq!(
        AccountSelector
            .select_with_live_capacity(&candidates, &ctx, &limits)
            .unwrap()
            .candidate()
            .account
            .id()
            .as_str(),
        "acct_ready"
    );
    assert_eq!(
        AccountSelector.availability(&candidates[0], &ctx, &live_limits(&[])),
        Availability::Blocked(AccountSchedulingBlocker::LocalAvailability)
    );
    assert_eq!(
        AccountSelector.availability(&candidates[0], &ctx, &live_limits(&[("acct_busy", 3)])),
        Availability::Ready
    );
    assert_eq!(
        candidates[0].account.concurrency_limit().unwrap().get(),
        9,
        "live selection must not rewrite credential facts"
    );
    assert_eq!(candidates[0].signals.in_flight, 2);
}

#[test]
fn account_wait_admits_spacing_without_masking_other_blockers() {
    use gateway_core::account::{
        AccountSchedulingAvailability as Availability, AccountSchedulingBlocker,
        AccountSelectionPolicy, CredentialState, QuotaEvidence, QuotaState,
    };
    let limits = live_limits(&[("acct_busy", 1)]);
    let mut ctx = context(RotationStrategy::Smart);
    let busy = candidate("acct_busy", 1, None);
    for account in [
        busy.account.clone().with_account_facts(
            false,
            CredentialState::Ready,
            QuotaState::unknown(),
            None,
            None,
        ),
        busy.account.clone().with_account_facts(
            true,
            CredentialState::Ready,
            QuotaState::exhausted(QuotaEvidence::UsageLimitReached, ctx.now, None),
            None,
            None,
        ),
    ] {
        let rejected = AccountCandidate {
            planned_weekly_reset: None,
            account,
            signals: busy.signals.clone(),
        };
        assert_eq!(
            AccountSelector.availability(&rejected, &ctx, &limits),
            Availability::Blocked(AccountSchedulingBlocker::LocalAvailability)
        );
    }
    ctx.excluded_accounts.insert(busy.account.id().clone());
    assert_eq!(
        AccountSelector.availability(&busy, &ctx, &limits),
        Availability::Blocked(AccountSchedulingBlocker::Excluded)
    );
    ctx.excluded_accounts.clear();
    ctx.policy = AccountSelectionPolicy::new(
        RotationStrategy::Smart,
        std::num::NonZeroU32::new(1).unwrap(),
        Duration::from_secs(5),
    );
    let mut interval_busy = busy.clone();
    interval_busy.signals.last_started_at = Some(ctx.now);
    assert_eq!(
        AccountSelector.availability(&interval_busy, &ctx, &limits),
        Availability::Blocked(AccountSchedulingBlocker::RequestInterval)
    );
    assert!(
        AccountSelector
            .select_for_capacity_wait(std::slice::from_ref(&interval_busy), &ctx, &limits)
            .is_some()
    );
    assert!(
        AccountSelector
            .select_with_live_capacity(&[interval_busy], &ctx, &limits)
            .is_none()
    );
    let mut cooled = busy;
    cooled.signals.rate_limited_until = Some(ctx.now + Duration::from_secs(60));
    assert_eq!(
        AccountSelector.availability(&cooled, &ctx, &limits),
        Availability::Blocked(AccountSchedulingBlocker::LocalAvailability)
    );
    assert!(
        AccountSelector
            .select_for_capacity_wait(&[cooled], &ctx, &limits)
            .is_none()
    );
}

#[test]
fn account_wait_live_selection_keeps_existing_strategy_weight_and_affinity() {
    for strategy in [
        RotationStrategy::Smart,
        RotationStrategy::Sticky,
        RotationStrategy::RoundRobin,
        RotationStrategy::QuotaResetPriority,
    ] {
        let candidates = vec![
            super::weighted_candidate("acct_one", 10, 1),
            super::weighted_candidate("acct_two", 80, 1),
        ];
        let limits = live_limits(&[("acct_one", 3), ("acct_two", 3)]);
        let mut ctx = context(strategy);
        for cursor in 0..4 {
            ctx.round_robin_cursor = cursor;
            assert_eq!(
                AccountSelector
                    .select(&candidates, &ctx)
                    .unwrap()
                    .candidate()
                    .account
                    .id(),
                AccountSelector
                    .select_with_live_capacity(&candidates, &ctx, &limits)
                    .unwrap()
                    .candidate()
                    .account
                    .id()
            );
        }
        let full = live_limits(&[("acct_one", 1), ("acct_two", 1)]);
        assert_eq!(
            AccountSelector
                .select_for_capacity_wait(&candidates, &ctx, &full)
                .unwrap()
                .candidate()
                .account
                .id()
                .as_str(),
            "acct_two"
        );
        ctx.preferred_account = Some(candidates[0].account.id().clone());
        ctx.preferred_account_overrides_weight = true;
        assert_eq!(
            AccountSelector
                .select_for_capacity_wait(&candidates, &ctx, &full)
                .unwrap()
                .candidate()
                .account
                .id()
                .as_str(),
            "acct_one"
        );
    }
}

#[test]
fn account_wait_capacity_uses_live_slots_without_counting_waiters() {
    let candidates = vec![
        candidate_with_concurrency("acct_one", 2, 90),
        candidate("acct_two", 1, None),
    ];
    let limits = live_limits(&[("acct_one", 2), ("acct_two", 4)]);
    let ctx = context(RotationStrategy::Smart);
    let capacity = AccountSelector
        .capacity_snapshot_with_live_limits(&candidates, &ctx, &limits)
        .unwrap();
    assert_eq!(capacity.used_slots(), 3);
    assert_eq!(capacity.total_slots(), 6);
    assert!(
        AccountSelector
            .capacity_snapshot_with_live_limits(&candidates, &ctx, &live_limits(&[]))
            .is_none()
    );
}

fn feedback_subject() -> (AccountFeedbackStats, ProviderKind, ProviderAccountId) {
    (
        AccountFeedbackStats::default(),
        ProviderKind::new("openai").expect("valid provider"),
        ProviderAccountId::new("acct_decay").expect("valid account"),
    )
}

fn report_failure(
    feedback: &AccountFeedbackStats,
    provider: &ProviderKind,
    account: &ProviderAccountId,
    observed_at: Instant,
) {
    feedback.report_at(
        provider,
        account,
        AccountAttemptFeedback::Failed {
            first_output_ms: None,
        },
        observed_at,
    );
}

#[test]
fn account_failure_rate_should_halve_after_one_half_life() {
    let (feedback, provider, account) = feedback_subject();
    let observed_at = Instant::now();
    report_failure(&feedback, &provider, &account, observed_at);

    let failure_rate = feedback
        .scheduling_signals_at(&provider, &account, observed_at + FAILURE_RATE_HALF_LIFE)
        .0;

    assert_eq!(failure_rate, Some(1_000));
}

#[test]
fn account_failure_rate_should_quarter_after_two_half_lives() {
    let (feedback, provider, account) = feedback_subject();
    let observed_at = Instant::now();
    report_failure(&feedback, &provider, &account, observed_at);

    let failure_rate = feedback
        .scheduling_signals_at(
            &provider,
            &account,
            observed_at + FAILURE_RATE_HALF_LIFE * 2,
        )
        .0;

    assert_eq!(failure_rate, Some(500));
}

#[test]
fn account_failure_rate_should_decay_before_applying_a_new_sample() {
    let (feedback, provider, account) = feedback_subject();
    let observed_at = Instant::now();
    report_failure(&feedback, &provider, &account, observed_at);
    feedback.report_at(
        &provider,
        &account,
        AccountAttemptFeedback::Succeeded {
            first_output_ms: None,
        },
        observed_at + FAILURE_RATE_HALF_LIFE,
    );

    let failure_rate = feedback
        .scheduling_signals_at(&provider, &account, observed_at + FAILURE_RATE_HALF_LIFE)
        .0;

    assert_eq!(failure_rate, Some(800));
}

#[test]
fn concurrent_account_failures_should_not_lose_samples() {
    let (feedback, provider, account) = feedback_subject();
    let observed_at = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| report_failure(&feedback, &provider, &account, observed_at));
        }
    });

    let failure_rate = feedback
        .scheduling_signals_at(&provider, &account, observed_at)
        .0;

    assert_eq!(failure_rate, Some(8_322));
}
fn smart_selection_ids(candidates: &[AccountCandidate]) -> Vec<&str> {
    let mut selection = context(RotationStrategy::Smart);
    (0..20)
        .map(|cursor| {
            selection.round_robin_cursor = cursor;
            AccountSelector
                .select(candidates, &selection)
                .expect("candidate available")
                .candidate()
                .account
                .id()
                .as_str()
        })
        .collect()
}

#[test]
fn smart_selector_should_rotate_despite_small_signal_differences() {
    for signal in ["quota", "latency", "load", "failure"] {
        let mut candidates = [
            candidate_with_concurrency("acct_a", 0, 100),
            candidate_with_concurrency("acct_b", 0, 100),
        ];
        match signal {
            "quota" => {
                candidates[0].signals.quota_remaining_rank = Some(600);
                candidates[1].signals.quota_remaining_rank = Some(601);
            }
            "latency" => {
                candidates[0].signals.first_output_latency_ms = Some(2_500);
                candidates[1].signals.first_output_latency_ms = Some(2_501);
            }
            "load" => candidates[0].signals.in_flight = 1,
            "failure" => candidates[0].signals.failure_rate_basis_points = Some(1),
            _ => unreachable!(),
        }
        let selected = smart_selection_ids(&candidates);

        assert_eq!(selected, ["acct_a", "acct_b"].repeat(10), "{signal}");
    }
}

#[test]
fn smart_selector_should_keep_rotation_order_when_nearby_scores_cross() {
    let mut candidates = [
        candidate("acct_a", 0, Some(8_000)),
        candidate("acct_b", 0, Some(8_001)),
        candidate("acct_worse", 0, Some(2_000)),
    ];
    let mut selection = context(RotationStrategy::Smart);
    let mut selected = Vec::new();
    for cursor in 0..20 {
        selection.round_robin_cursor = cursor;
        for candidate in &mut candidates {
            match candidate.account.id().as_str() {
                "acct_a" => candidate.signals.quota_remaining_rank = Some(8_000 + cursor % 2),
                "acct_b" => candidate.signals.quota_remaining_rank = Some(8_001 - cursor % 2),
                _ => {}
            }
        }
        candidates.reverse();
        selected.push(
            AccountSelector
                .select(&candidates, &selection)
                .expect("candidate available")
                .candidate()
                .account
                .id()
                .as_str()
                .to_owned(),
        );
    }

    assert_eq!(selected, ["acct_a", "acct_b"].repeat(10));
}

#[test]
fn smart_selector_should_only_rotate_among_candidates_close_to_the_best() {
    let candidates = [
        candidate("acct_a", 0, Some(10_000)),
        candidate("acct_b", 0, Some(9_500)),
        candidate("acct_c", 0, Some(9_000)),
    ];

    assert_eq!(
        smart_selection_ids(&candidates),
        ["acct_a", "acct_b"].repeat(10)
    );
}

#[test]
fn smart_selector_should_preserve_material_signal_advantages() {
    for signal in ["quota", "latency", "load", "failure"] {
        let mut candidates = [
            candidate_with_concurrency("acct_a", 0, 10),
            candidate_with_concurrency("acct_b", 0, 10),
        ];
        match signal {
            "quota" => {
                candidates[0].signals.quota_remaining_rank = Some(600);
                candidates[1].signals.quota_remaining_rank = Some(2_600);
            }
            "latency" => {
                candidates[0].signals.first_output_latency_ms = Some(20_000);
                candidates[1].signals.first_output_latency_ms = Some(2_500);
            }
            "load" => candidates[0].signals.in_flight = 1,
            "failure" => candidates[0].signals.failure_rate_basis_points = Some(2_000),
            _ => unreachable!(),
        }

        assert_eq!(smart_selection_ids(&candidates), ["acct_b"; 20], "{signal}");
    }
}

#[test]
fn smart_selector_should_balance_actual_load_against_remaining_quota() {
    let mut candidates = [
        candidate_with_concurrency("acct_a", 0, 10),
        candidate_with_concurrency("acct_b", 1, 10),
    ];
    candidates[0].signals.quota_remaining_rank = Some(600);
    candidates[1].signals.quota_remaining_rank = Some(2_600);

    assert_eq!(smart_selection_ids(&candidates), ["acct_b"; 20]);
}

#[test]
fn smart_selector_ranks_unknown_quota_between_low_and_high_at_equal_load() {
    for (quota_a, quota_b, expected) in [
        (Some(8_000), Some(2_000), "acct_a"),
        (Some(600), None, "acct_b"),
        (Some(8_000), None, "acct_a"),
    ] {
        let mut candidates = [
            candidate("acct_a", 0, quota_a),
            candidate("acct_b", 0, quota_b),
        ];
        for _ in 0..2 {
            assert_eq!(
                smart_selection_ids(&candidates),
                [expected; 20],
                "quota ranks {quota_a:?} and {quota_b:?}"
            );
            candidates.reverse();
        }
    }
}
#[test]
fn account_affinity_policy_is_strict_by_default_and_rejects_unknown_values() {
    use gateway_core::account::{AccountAffinity, AccountSelectionPolicy, RotationStrategy};
    let policy = AccountSelectionPolicy::new(
        RotationStrategy::Smart,
        std::num::NonZeroU32::MIN,
        std::time::Duration::ZERO,
    );
    assert_eq!(policy.account_affinity(), AccountAffinity::Strict);
    assert_eq!(
        policy.session_affinity_ttl(),
        std::time::Duration::from_secs(24 * 3600)
    );
    for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
        assert_eq!(AccountAffinity::parse(mode.as_str()), Some(mode));
        assert_eq!(
            serde_json::from_value::<AccountAffinity>(serde_json::json!(mode.as_str())).unwrap(),
            mode
        );
    }
    for invalid in ["", "Strict", "sticky", "strict "] {
        assert!(AccountAffinity::parse(invalid).is_none());
        assert!(serde_json::from_value::<AccountAffinity>(serde_json::json!(invalid)).is_err());
    }
}

#[test]
fn candidate_health_and_recent_load_lookups_do_not_allocate() {
    let feedback = AccountFeedbackStats::default();
    let provider = ProviderKind::new("openai").unwrap();
    let accounts = (0..1_000)
        .map(|index| ProviderAccountId::new(format!("acct_{index}")).unwrap())
        .collect::<Vec<_>>();
    let now = Instant::now();
    for account in accounts.iter().step_by(2) {
        feedback.report_at(
            &provider,
            account,
            AccountAttemptFeedback::Succeeded {
                first_output_ms: Some(125),
            },
            now,
        );
        feedback.record_request_at(&provider, account, "model", now, now);
    }

    let allocations = allocation_counter::measure(|| {
        for (index, account) in accounts.iter().enumerate() {
            let health = feedback.scheduling_signals(&provider, account);
            let load = feedback.recent_requests(&provider, account, Some("model"));
            if index.is_multiple_of(2) {
                assert_eq!((health, load), ((Some(0), Some(125)), 1));
            } else {
                assert_eq!((health, load), ((None, None), 0));
            }
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

#[test]
fn capacity_rejections_should_raise_failure_rate_faster_than_regular_failures() {
    let (feedback, provider, account) = feedback_subject();
    let observed_at = Instant::now();
    let mut failure_rates = Vec::new();
    for _ in 0..2 {
        feedback.report_at(
            &provider,
            &account,
            AccountAttemptFeedback::CapacityRejected {
                first_output_ms: None,
            },
            observed_at,
        );
        failure_rates.push(
            feedback
                .scheduling_signals_at(&provider, &account, observed_at)
                .0,
        );
    }

    assert_eq!(failure_rates, [Some(4_000), Some(6_400)]);
}

#[test]
fn capacity_failure_rate_should_keep_time_decay_and_success_recovery() {
    let (feedback, provider, account) = feedback_subject();
    let observed_at = Instant::now();
    feedback.report_at(
        &provider,
        &account,
        AccountAttemptFeedback::CapacityRejected {
            first_output_ms: Some(100),
        },
        observed_at,
    );
    let recovered_at = observed_at + FAILURE_RATE_HALF_LIFE;
    feedback.report_at(
        &provider,
        &account,
        AccountAttemptFeedback::Succeeded {
            first_output_ms: Some(200),
        },
        recovered_at,
    );

    assert_eq!(
        feedback.scheduling_signals_at(&provider, &account, recovered_at),
        (Some(1_600), Some(120)),
    );
}
