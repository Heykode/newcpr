//! 独立验证准备失败和流失败时的发送、交付与预算边界

#[path = "../../src/engine/retry.rs"]
mod implementation;

use std::time::Duration;

use gateway_core::{
    account::ProviderAccountId,
    engine::{AttemptTransport, ClientReplayTrigger, ContinuationAttempt},
    error::{self, ProviderError, ProviderErrorKind, TransientRetryPolicy},
    upstream::UpstreamSendState,
};
use implementation::{
    PrepareFailure, PrepareRetry, RetryBudget, RoutingBudget, StreamFailure, StreamRetry,
};

fn failure(send: UpstreamSendState) -> StreamFailure {
    StreamFailure {
        attempt_send: send,
        request_send: send,
        delivery_allows_replay: true,
        external_effect: false,
        required_account: false,
        continuation: ContinuationAttempt::None,
        has_session_state: false,
        connection_rotation_reserved: false,
    }
}

fn budget() -> RetryBudget {
    RetryBudget {
        routing: RoutingBudget {
            attempts_left: 1,
            can_rotate_account: true,
        },
        credential_recovery_attempted: false,
        max_same_account_retries: 1,
        used: Default::default(),
        client_retry_failed: false,
        max_retry_after: Duration::from_secs(5),
        connection_exhausted: false,
        remaining_openings: 2,
        connection_delay: Some(Duration::from_millis(500)),
    }
}

#[test]
fn empty_selection_cannot_move_to_another_provider_after_an_earlier_send() {
    let error = ProviderError::new(
        ProviderErrorKind::NoEligibleAccount,
        UpstreamSendState::NotSent,
    );
    let mut failure = PrepareFailure {
        request_send: UpstreamSendState::NotSent,
        delivery_allows_replay: true,
        required_account: false,
        continuation: ContinuationAttempt::None,
        session_owner: None,
        connection_rotation: false,
        unreachable_proxy: false,
        connection_exhausted: false,
        next_candidate: Some(1),
    };
    let budget = budget().routing;
    assert_eq!(
        failure.plan(&error, &budget).retry,
        Some(PrepareRetry::NextCandidate(1))
    );
    failure.required_account = true;
    assert_eq!(failure.plan(&error, &budget).retry, None);
    failure.required_account = false;
    for send in [UpstreamSendState::Ambiguous, UpstreamSendState::Sent] {
        let sent = ProviderError::new(ProviderErrorKind::NoEligibleAccount, send);
        failure.request_send = UpstreamSendState::NotSent;
        assert_eq!(failure.plan(&sent, &budget).retry, None);
        failure.request_send = send;
        let plan = failure.plan(&error, &budget);
        assert_eq!(plan.retry, None);
        assert!(plan.selection_failed);
        assert!(!plan.report_provider_failure);
    }
}

#[test]
fn uncertain_send_only_allows_explicit_transport_recovery_before_output_or_effects() {
    let send = UpstreamSendState::Ambiguous;
    let error = ProviderError::new(ProviderErrorKind::Transport, send)
        .with_pre_delivery_retry()
        .with_replay_safe();
    let mut failure = failure(send);
    let mut budget = budget();
    let plan = failure.plan(&error, &budget);
    assert!(!plan.replay_safe);
    assert!(!plan.explicit_rotation);
    assert_eq!(plan.action(), None);

    let recovery = error.with_pre_delivery_transport_fallback();
    budget.routing.attempts_left = 0;
    assert_eq!(
        failure.plan(&recovery, &budget).action(),
        Some(StreamRetry::Transport {
            transport: AttemptTransport::Fallback,
            delay: Duration::ZERO,
            reserve_rotation: false,
        })
    );
    failure.external_effect = true;
    assert_eq!(failure.plan(&recovery, &budget).action(), None);
    failure.external_effect = false;
    failure.delivery_allows_replay = false;
    assert_eq!(failure.plan(&recovery, &budget).action(), None);
}

#[test]
fn eligibility_is_not_replay_permission() {
    let sent = UpstreamSendState::Sent;
    let budget = budget();
    for error in [
        ProviderError::new(ProviderErrorKind::QuotaExhausted, sent),
        ProviderError::new(ProviderErrorKind::Unsupported, sent).with_account_model_unsupported(),
    ] {
        let mut facts = failure(sent);
        assert_eq!(facts.plan(&error, &budget).action(), None);
        let safe = error.with_replay_safe();
        assert_eq!(
            facts.plan(&safe, &budget).action(),
            Some(StreamRetry::ExcludeAccount)
        );
        facts.required_account = true;
        assert_eq!(facts.plan(&safe, &budget).action(), None);
        facts.required_account = false;
        facts.external_effect = true;
        assert_eq!(facts.plan(&safe, &budget).action(), None);
        facts.external_effect = false;
        facts.delivery_allows_replay = false;
        assert_eq!(facts.plan(&safe, &budget).action(), None);
    }
}

#[test]
fn connection_recovery_depends_on_the_request_watermark_and_reserved_openings() {
    let mut failure = failure(UpstreamSendState::NotSent);
    let error = ProviderError::new(ProviderErrorKind::Transport, failure.attempt_send)
        .with_connection_retry(AttemptTransport::Default);
    let budget = budget();
    assert_eq!(
        failure.plan(&error, &budget).action(),
        Some(StreamRetry::Transport {
            transport: AttemptTransport::Default,
            delay: Duration::from_millis(500),
            reserve_rotation: true,
        })
    );
    failure.connection_rotation_reserved = true;
    assert_eq!(
        failure.plan(&error, &budget).action(),
        Some(StreamRetry::ConnectionRotation {
            transport: AttemptTransport::Default,
            delay: Duration::from_millis(500),
        })
    );
    failure.request_send = UpstreamSendState::Sent;
    let plan = failure.plan(&error, &budget);
    assert!(!plan.connection_requested);
    assert!(plan.ordinary);
    assert_eq!(plan.action(), Some(StreamRetry::ExcludeAccount));
}

#[test]
fn endpoint_connect_retries_do_not_allow_replay_or_rotation() {
    let mut budget = budget();
    budget.max_same_account_retries = 0;
    let error = |send| {
        ProviderError::new(ProviderErrorKind::Transport, send)
            .with_replay_safe()
            .with_endpoint_connect_retry(&[Duration::ZERO])
    };
    let unsent = UpstreamSendState::NotSent;
    let mut facts = failure(unsent);
    assert_eq!(
        facts.plan(&error(unsent), &budget).action(),
        Some(StreamRetry::EndpointConnect(Duration::ZERO))
    );
    for state in [UpstreamSendState::Sent, UpstreamSendState::Ambiguous] {
        assert_eq!(failure(state).plan(&error(unsent), &budget).action(), None);
        assert_eq!(facts.plan(&error(state), &budget).action(), None);
    }
    for denied in [
        error(unsent).with_retry_prohibited(),
        error(unsent).with_same_account_retry_blocked(),
    ] {
        assert_eq!(facts.plan(&denied, &budget).action(), None);
    }
    facts.required_account = true;
    assert_eq!(facts.plan(&error(unsent), &budget).action(), None);
    facts.required_account = false;
    budget.used.endpoint_connect = 1;
    assert_eq!(facts.plan(&error(unsent), &budget).action(), None);
}

#[test]
fn retry_after_limit_and_account_budget_apply_to_different_actions() {
    let failure = failure(UpstreamSendState::Sent);
    let mut budget = budget();
    let delay = budget.max_retry_after;
    let rejection = ProviderError::new(ProviderErrorKind::Unavailable, failure.attempt_send)
        .with_replay_safe()
        .with_transient_retry_policy(
            Duration::ZERO,
            Duration::ZERO,
            Duration::ZERO,
            TransientRetryPolicy::RetryThenRotateAccount,
        )
        .with_retry_after(delay);
    budget.routing.can_rotate_account = false;
    assert_eq!(
        failure.plan(&rejection, &budget).action(),
        Some(StreamRetry::Transient(delay))
    );
    budget.max_retry_after = Duration::ZERO;
    let plan = failure.plan(&rejection, &budget);
    assert!(plan.retry_after_exceeded);
    assert!(!plan.suppress_transient);
    assert_eq!(plan.action(), None);
    budget.routing.can_rotate_account = true;
    assert_eq!(
        failure.plan(&rejection, &budget).action(),
        Some(StreamRetry::ExcludeAccount)
    );
}
