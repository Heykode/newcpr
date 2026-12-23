//! 通用亲和策略只影响选号和绑定，不覆盖资格或固定续接账号

use gateway_core::{
    account::{
        AccountAffinity, AccountCandidate, AccountEligibilityPolicy, AccountRuntimeSignals,
        AccountSelectionContext, AccountSelectionPolicy, AccountSelector, CredentialRevision,
        CredentialState, ProviderAccount, ProviderAccountId, QuotaState, RotationStrategy,
    },
    provider_ports::{
        ProviderSessionAffinityBinding, ProviderSessionAffinityKey, ProviderSessionAffinityState,
    },
    routing::ProviderKind,
};
use std::{
    num::NonZeroU32,
    time::{Duration, SystemTime},
};

fn candidate(id: &str, busy: bool) -> AccountCandidate {
    AccountCandidate {
        planned_weekly_reset: None,
        account: ProviderAccount::new(
            ProviderAccountId::new(id).unwrap(),
            ProviderKind::new("antigravity").unwrap(),
            id.into(),
            Some("synthetic-principal".into()),
            "oauth".into(),
            CredentialRevision::new(1).unwrap(),
            None,
        )
        .with_account_facts(
            true,
            CredentialState::Ready,
            QuotaState::unknown(),
            None,
            None,
        ),
        signals: AccountRuntimeSignals {
            in_flight: u32::from(busy),
            recent_requests: 0,
            last_started_at: None,
            quota_reset_at: None,
            shift_usage: None,
            quota_reset_windows: None,
            quota_remaining_rank: None,
            rate_limited_until: None,
            failure_rate_basis_points: None,
            first_output_latency_ms: None,
        },
    }
}

fn context(mode: AccountAffinity) -> AccountSelectionContext {
    AccountSelectionContext {
        policy: AccountSelectionPolicy::new(
            RotationStrategy::RoundRobin,
            NonZeroU32::MIN,
            Duration::ZERO,
        )
        .with_account_affinity(mode)
        .with_session_affinity_ttl(Duration::from_secs(7200)),
        now: SystemTime::now(),
        excluded_accounts: Default::default(),
        waiting_counts: Default::default(),
        allow_codex_quota_overdraft: false,
        preferred_account: None,
        bound_session_account: None,
        preferred_account_overrides_weight: false,
        round_robin_cursor: 0,
        eligibility: AccountEligibilityPolicy::Enforce,
        account_scope: None,
        reserved_concurrency: 0,
    }
}

fn binding() -> ProviderSessionAffinityBinding {
    ProviderSessionAffinityBinding::new(
        ProviderAccountId::new("acct_primary").unwrap(),
        gateway_core::provider_ports::BindingToken::new("a".repeat(32)).unwrap(),
    )
}

#[test]
fn interval_keeps_preferred_binding_but_only_concurrency_pins_strict_waiting() {
    let key = ProviderSessionAffinityKey::try_new("session").unwrap();
    for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
        let mut ctx = context(mode);
        ctx.policy = AccountSelectionPolicy::new(
            RotationStrategy::RoundRobin,
            NonZeroU32::MIN,
            Duration::from_millis(50),
        )
        .with_account_affinity(mode);
        let state = ProviderSessionAffinityState::new(&key, Some(binding()), ctx.policy);
        let mut candidates = [
            candidate("acct_primary", false),
            candidate("acct_backup", false),
        ];
        candidates[0].signals.last_started_at = Some(ctx.now);
        state.apply_preference(&mut ctx);
        assert!(state.binding_eligible(&candidates, &ctx));
        assert!(state.wait_account(&candidates, &ctx, true).is_none());
        let selected = AccountSelector
            .select(&candidates, &ctx)
            .unwrap()
            .candidate()
            .account
            .id();
        assert_eq!(selected, candidates[1].account.id());
        let claim = state.claim_binding(selected, state.binding_eligible(&candidates, &ctx), false);
        assert_eq!(
            claim.account_id(),
            if mode == AccountAffinity::Preferred {
                candidates[0].account.id()
            } else {
                selected
            }
        );
        candidates[0].signals.in_flight = 1;
        assert_eq!(
            state.wait_account(&candidates, &ctx, true).is_some(),
            mode == AccountAffinity::Strict
        );
    }
}

#[test]
fn strict_waits_only_while_primary_remains_eligible_and_queuing_is_enabled() {
    let key = ProviderSessionAffinityKey::try_new("session").unwrap();
    let mut context = context(AccountAffinity::Strict);
    let state = ProviderSessionAffinityState::new(&key, Some(binding()), context.policy);
    let candidates = [
        candidate("acct_primary", true),
        candidate("acct_backup", false),
    ];
    state.apply_preference(&mut context);
    assert_eq!(
        state.wait_account(&candidates, &context, true),
        state.bound_account()
    );
    assert!(state.wait_account(&candidates, &context, false).is_none());
    context
        .excluded_accounts
        .insert(ProviderAccountId::new("acct_primary").unwrap());
    assert!(state.wait_account(&candidates, &context, true).is_none());
}

#[test]
fn preferred_spillover_renews_primary_but_ineligible_binding_can_migrate() {
    let key = ProviderSessionAffinityKey::try_new("session").unwrap();
    let mut context = context(AccountAffinity::Preferred);
    let state = ProviderSessionAffinityState::new(&key, Some(binding()), context.policy);
    let candidates = [
        candidate("acct_primary", true),
        candidate("acct_backup", false),
    ];
    state.apply_preference(&mut context);
    let selected = AccountSelector
        .select(&candidates, &context)
        .unwrap()
        .candidate()
        .account
        .id();
    let claimed = state.claim_binding(
        selected,
        state.binding_eligible(&candidates, &context),
        false,
    );
    assert_eq!(claimed.account_id(), state.bound_account().unwrap());
    assert_eq!(state.claim(&claimed).ttl, Duration::from_secs(7200));
    context
        .excluded_accounts
        .insert(ProviderAccountId::new("acct_primary").unwrap());
    assert_eq!(
        state
            .claim_binding(
                selected,
                state.binding_eligible(&candidates, &context),
                false
            )
            .account_id(),
        selected
    );
}

#[test]
fn strict_prefers_primary_and_commits_a_replacement() {
    let key = ProviderSessionAffinityKey::try_new("session").unwrap();
    let mut context = context(AccountAffinity::Strict);
    let state = ProviderSessionAffinityState::new(&key, Some(binding()), context.policy);
    state.apply_preference(&mut context);
    assert_eq!(context.preferred_account.as_ref(), state.bound_account());
    assert!(context.bound_session_account.is_none());
    assert!(context.preferred_account_overrides_weight);
    let selected = ProviderAccountId::new("acct_backup").unwrap();
    assert_eq!(
        state.claim_binding(&selected, true, false).account_id(),
        &selected
    );
}

#[test]
fn native_pinned_account_keeps_its_preference_and_does_not_replace_primary() {
    let key = ProviderSessionAffinityKey::try_new("session").unwrap();
    let mut context = context(AccountAffinity::Strict);
    let state = ProviderSessionAffinityState::new(&key, Some(binding()), context.policy);
    let pinned = ProviderAccountId::new("acct_native_owner").unwrap();
    context.preferred_account = Some(pinned.clone());
    context.bound_session_account = Some(pinned.clone());
    state.apply_preference(&mut context);
    assert_eq!(context.bound_session_account.as_ref(), Some(&pinned));
    assert_eq!(context.preferred_account.as_ref(), Some(&pinned));
    assert_eq!(
        state.claim_binding(&pinned, false, true).account_id(),
        state.bound_account().unwrap()
    );
}
