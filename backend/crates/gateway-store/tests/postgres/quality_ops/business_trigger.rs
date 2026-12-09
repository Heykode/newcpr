use super::*;
use gateway_core::{
    engine::ExecutionStore,
    error::{GatewayError, GatewayErrorKind},
    upstream::UpstreamSendState,
};
use gateway_store::postgres::{
    OpsEvent, OpsEventLevel, OpsEventRepository, PgExecutionStore, PgOpsEventRepository,
};

async fn pending(store: &PgQualityOpsStore) -> bool {
    store.rules().await.unwrap()[0].pending
}

fn failure_event(id: &str) -> OpsEvent {
    OpsEvent {
        id: id.into(),
        model_request_id: Some("req_quality_event_5".into()),
        attempt_index: Some(1),
        level: OpsEventLevel::Warning,
        component: "routing".into(),
        operation: "retry".into(),
        provider_kind: Some("openai".into()),
        provider_account_id: Some("acct_quality_a".into()),
        provider_account_ref: Some("acct_quality_a".into()),
        upstream_model_id: Some("fixture-model".into()),
        failure_kind: "upstream_unavailable".into(),
        upstream_send_state: Some("sent".into()),
        raw_upstream_error: None,
        status_code: Some(503),
        provider_error_code: None,
        retry_after_ms: None,
        upstream_request_id: None,
        latency_ms: Some(1),
        message: "synthetic failure".into(),
        created_at: Utc::now(),
    }
}

#[tokio::test]
async fn quality_wakeup_business_errors_use_structured_code_or_upstream_503() {
    let Some(db) = TestDatabase::create("quality_wakeup_business").await else {
        return;
    };
    let store = setup(&db).await;
    let rule = store
        .save(None, None, config("acct_quality_a"), Utc::now(), &context())
        .await
        .unwrap();
    scheduled_round(&store, &rule, &[QualityVerdict::Correct]).await;
    let execution = PgExecutionStore::new(db.pool.clone());
    let events = PgOpsEventRepository::new(db.pool.clone());
    // Every case starts with an empty queue, for both intermediate and final failures.
    for terminal in [false, true] {
        for (index, status, code, protocol, kind, expected) in [
            (
                0,
                Some(200),
                Some("server_is_overloaded"),
                "openai",
                None,
                true,
            ),
            (1, None, Some("server_is_overloaded"), "openai", None, true),
            (
                2,
                Some(429),
                Some("server_is_overloaded"),
                "openai",
                None,
                true,
            ),
            (3, Some(503), None, "openai", None, true),
            (4, None, None, "openai", None, false),
            (5, Some(502), Some("slow_down"), "openai", None, false),
            (
                6,
                Some(200),
                Some("server_is_overloaded"),
                "admin_quality_check",
                None,
                false,
            ),
            (
                7,
                None,
                Some("server_is_overloaded"),
                "openai",
                Some("account_quality_check"),
                false,
            ),
            (
                8,
                Some(503),
                Some("server_is_overloaded"),
                "openai",
                Some("account_connection_test"),
                false,
            ),
            (
                9,
                Some(503),
                Some("server_is_overloaded"),
                "openai",
                Some("prewarm"),
                false,
            ),
        ] {
            let mut request = super::super::execution::accepted_request(&format!(
                "req_wakeup_{terminal}_{index}"
            ));
            request.protocol = protocol.into();
            request.request_kind = kind.map(str::to_owned);
            ExecutionStore::create_model_request(&execution, request.clone())
                .await
                .unwrap();
            if terminal {
                sqlx::query("update model_requests set provider_account_id='acct_quality_a',provider_account_ref='acct_quality_a',provider_kind='openai' where id=$1")
                    .bind(request.id.as_str()).execute(&db.pool).await.unwrap();
                let mut finalization = super::super::execution::early_failure(&request);
                finalization.upstream_status_code = status;
                finalization.completed_at = std::time::SystemTime::now();
                finalization.send_state = UpstreamSendState::Sent;
                finalization.attempt_count = 1;
                finalization.upstream_transport = Some("http_sse".into());
                let error = GatewayError::new(
                    GatewayErrorKind::UpstreamUnavailable,
                    "server_is_overloaded in message alone is not evidence",
                );
                finalization.provider_error_code = code.map(str::to_owned);
                finalization.error = Some(error);
                ExecutionStore::finalize_model_request(&execution, finalization)
                    .await
                    .unwrap();
            } else {
                let mut event = failure_event(&format!("event_wakeup_{index}"));
                event.model_request_id = Some(request.id.to_string());
                event.status_code = status;
                event.provider_error_code = code.map(str::to_owned);
                event.message = "server_is_overloaded in message alone is not evidence".into();
                events.append_ops_event(event).await.unwrap();
            }
            assert_eq!(
                pending(&store).await,
                expected,
                "terminal={terminal}, case={index}"
            );
            if expected {
                let claim = store.claim().await.unwrap().unwrap();
                let result = store.detail(&claim.run_id).await.unwrap().unwrap();
                assert_eq!(result.status, "running");
                store
                    .finish(
                        &claim,
                        Utc::now() + Duration::hours(6),
                        vec![answer(QualityVerdict::Correct)],
                    )
                    .await
                    .unwrap();
                assert!(!pending(&store).await);
            }
        }
    }
    db.close().await;
}

#[tokio::test]
async fn quality_business_503_queues_once_excludes_probes_and_does_not_count_as_evidence() {
    let Some(db) = TestDatabase::create("quality_business_503").await else {
        return;
    };
    let store = setup(&db).await;
    let rule = store
        .save(None, None, config("acct_quality_a"), Utc::now(), &context())
        .await
        .unwrap();
    scheduled_round(&store, &rule, &[QualityVerdict::Correct]).await;
    let execution = PgExecutionStore::new(db.pool.clone());
    let events = PgOpsEventRepository::new(db.pool.clone());
    let revision: i64 =
        sqlx::query_scalar("select config_revision from runtime_settings where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    for (index, protocol, kind, status, sent, expected) in [
        (
            0,
            "admin_quality_check",
            Some("account_quality_check"),
            503,
            true,
            false,
        ),
        (1, "admin_connection_test", None, 503, true, false),
        (2, "openai", None, 502, true, false),
        (3, "openai", None, 503, false, true),
        (4, "openai", None, 503, true, true),
        (5, "openai", Some("turn"), 503, true, true),
    ] {
        let mut request =
            super::super::execution::accepted_request(&format!("req_quality_event_{index}"));
        request.protocol = protocol.into();
        request.request_kind = kind.map(str::to_owned);
        ExecutionStore::create_model_request(&execution, request.clone())
            .await
            .unwrap();
        events
            .append_ops_event(OpsEvent {
                id: format!("event_quality_{index}"),
                model_request_id: Some(request.id.as_str().into()),
                attempt_index: Some(1),
                level: OpsEventLevel::Warning,
                component: "routing".into(),
                operation: "retry".into(),
                provider_kind: Some("openai".into()),
                provider_account_id: Some("acct_quality_a".into()),
                provider_account_ref: Some("acct_quality_a".into()),
                upstream_model_id: Some("fixture-model".into()),
                failure_kind: "upstream_unavailable".into(),
                upstream_send_state: Some(if sent { "sent" } else { "not_sent" }.into()),
                raw_upstream_error: None,
                status_code: Some(status),
                provider_error_code: None,
                retry_after_ms: None,
                upstream_request_id: None,
                latency_ms: Some(1),
                message: "synthetic failure".into(),
                created_at: Utc::now(),
            })
            .await
            .unwrap();
        assert_eq!(pending(&store).await, expected, "case {index}");
    }
    let claim = store.claim().await.unwrap().unwrap();
    assert!(store.claim().await.unwrap().is_none());
    events
        .append_ops_event(failure_event("event_during_quality_run"))
        .await
        .unwrap();
    assert!(
        !pending(&store).await,
        "running check absorbs new business triggers"
    );
    store
        .finish(
            &claim,
            Utc::now() + Duration::hours(6),
            vec![answer(QualityVerdict::Overloaded)],
        )
        .await
        .unwrap();
    assert_eq!(
        store.detail(&claim.run_id).await.unwrap().unwrap().status,
        "overloaded",
        "business 503 is not the first overload test"
    );
    let confirmation = store.claim().await.unwrap().unwrap();
    store
        .finish(
            &confirmation,
            Utc::now() + Duration::hours(6),
            vec![answer(QualityVerdict::Correct)],
        )
        .await
        .unwrap();
    assert!(!pending(&store).await);
    let after: i64 = sqlx::query_scalar("select config_revision from runtime_settings where id=1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        revision, after,
        "background trigger must not publish configuration"
    );
    let mut stale = failure_event("event_old_quality_failure");
    stale.created_at = Utc::now() - Duration::hours(1);
    events.append_ops_event(stale).await.unwrap();
    assert!(
        !pending(&store).await,
        "delayed historical failures do not trigger again"
    );
    // No request path waits behind an administrative/quality rule lock.
    let mut lock = db.pool.begin().await.unwrap();
    sqlx::query("select id from quality_rules where id=$1 for update")
        .bind(&rule.id)
        .execute(&mut *lock)
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        events.append_ops_event(failure_event("event_locked_rule")),
    )
    .await
    .expect("nonblocking trigger")
    .unwrap();
    lock.rollback().await.unwrap();
    assert!(!pending(&store).await);
    // Terminal upstream 503 also triggers; client-only/local 503 does not.
    for (index, upstream) in [(0, None), (1, Some(503))] {
        let request =
            super::super::execution::accepted_request(&format!("req_quality_terminal_{index}"));
        ExecutionStore::create_model_request(&execution, request.clone())
            .await
            .unwrap();
        sqlx::query("update model_requests set provider_account_id='acct_quality_a',provider_account_ref='acct_quality_a',provider_kind='openai' where id=$1")
            .bind(request.id.as_str()).execute(&db.pool).await.unwrap();
        let mut finalization = super::super::execution::early_failure(&request);
        finalization.upstream_status_code = upstream;
        finalization.completed_at = std::time::SystemTime::now();
        if upstream.is_some() {
            finalization.send_state = UpstreamSendState::Sent;
            finalization.attempt_count = 1;
            finalization.upstream_transport = Some("http_sse".into());
            finalization.error = Some(GatewayError::new(
                GatewayErrorKind::UpstreamUnavailable,
                "synthetic upstream failure",
            ));
        }
        ExecutionStore::finalize_model_request(&execution, finalization)
            .await
            .unwrap();
        assert_eq!(pending(&store).await, upstream.is_some());
    }
    let paused = store
        .set_enabled(&rule.id, rule.revision, false, &context())
        .await
        .unwrap();
    assert!(!paused.pending);
    events
        .append_ops_event(failure_event("event_monitoring_paused"))
        .await
        .unwrap();
    assert!(
        !pending(&store).await,
        "monitoring pause cancels and prevents business triggers"
    );
    db.close().await;
}
