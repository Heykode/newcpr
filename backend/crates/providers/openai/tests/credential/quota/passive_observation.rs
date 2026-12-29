use super::*;
use std::time::Duration;

fn sample(used: &str, at: SystemTime) -> CodexRateLimitObservation {
    CodexRateLimitObservation::from_headers(
        &[("x-codex-primary-used-percent".to_owned(), used.to_owned())],
        at,
    )
    .unwrap()
}

#[tokio::test]
async fn passive_quota_retains_capture_time_and_rejects_stale_buffered_samples() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_quota_clock";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let now = SystemTime::now();
    let old = sample("8", now - Duration::from_secs(20));
    let fresh = sample("60", now - Duration::from_secs(10));
    service
        .synchronize_passive_rate_limits(
            &account,
            std::slice::from_ref(&fresh),
            QuotaRefreshAuthority::PreserveAccess,
        )
        .await
        .unwrap();
    let before = store.quota_json(id).unwrap();
    assert!(
        !service
            .synchronize_passive_rate_limits(
                &account,
                &[old],
                QuotaRefreshAuthority::PreserveAccess,
            )
            .await
            .unwrap()
    );
    assert_eq!(store.quota_json(id).unwrap(), before);
    let persisted = store
        .get_quotas(std::slice::from_ref(account.id()))
        .await
        .unwrap();
    assert_eq!(persisted[0].observed_at, fresh.observed_at);
}

#[tokio::test]
async fn malformed_final_window_rejects_the_whole_passive_write() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_invalid_final_window";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let now = SystemTime::now();
    let result = quota_service(&store)
        .synchronize_passive_rate_limits(
            &account,
            &[
                sample("93", now - Duration::from_secs(1)),
                sample("-1", now),
            ],
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await;
    assert!(matches!(
        result,
        Err(CodexCredentialQuotaError::InvalidCredentialData)
    ));
    assert!(store.quota_json(id).is_none());
}

#[tokio::test]
async fn passive_quota_orders_buffered_samples_by_capture_time() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_quota_sample_order";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let now = SystemTime::now();
    service
        .synchronize_passive_rate_limits(
            &account,
            &[
                sample("60", now),
                sample("8", now - Duration::from_secs(10)),
            ],
            QuotaRefreshAuthority::PreserveAccess,
        )
        .await
        .unwrap();
    let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(snapshot.fact().remaining_percent(), Some(40));
    assert_eq!(snapshot.observed_at(), now);
}

#[tokio::test]
async fn passive_failure_preserves_plan_access_and_identity_revisions() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_quota_failure_plan";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    persist_quota_state(&store, &account, exhausted_quota(None)).await;
    let before = store.account(id).unwrap();
    let service = quota_service(&store);
    service
        .synchronize_passive_headers(
            &account,
            &[
                ("x-codex-primary-used-percent".to_owned(), "8".to_owned()),
                ("x-codex-plan-type".to_owned(), "team".to_owned()),
            ],
            SystemTime::now(),
            QuotaRefreshAuthority::PreserveAccess,
        )
        .await
        .unwrap();
    let after = store.account(id).unwrap();
    assert_eq!(after.quota().access(), QuotaAccessState::Exhausted);
    assert_eq!(after.plan_type(), before.plan_type());
    assert_eq!(after.revision(), before.revision());
    assert_eq!(
        after.turn_state_binding_revision(),
        before.turn_state_binding_revision()
    );
}

#[tokio::test]
async fn stale_successful_observation_preserves_exhausted_access_and_quota_age() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_quota_stale_success";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    persist_quota_state(&store, &account, exhausted_quota(None)).await;
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let now = SystemTime::now();
    let fresh = sample("60", now);
    service
        .synchronize_passive_rate_limits(&account, &[fresh], QuotaRefreshAuthority::PreserveAccess)
        .await
        .unwrap();
    let before = store.quota_json(id).unwrap();
    service
        .synchronize_passive_rate_limits(
            &account,
            &[sample("8", now - Duration::from_secs(10))],
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    assert_eq!(
        store.account(id).unwrap().quota().access(),
        QuotaAccessState::Exhausted
    );
    assert_eq!(store.quota_json(id).unwrap(), before);
    assert_eq!(
        service
            .read_account(account.id())
            .await
            .unwrap()
            .unwrap()
            .observed_at(),
        now
    );
}

#[tokio::test]
async fn metadata_only_observation_does_not_refresh_quota_window_age() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_quota_metadata_clock";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let at = SystemTime::now() - Duration::from_secs(20);
    let document_at = at + Duration::from_secs(20);
    service
        .synchronize_passive_rate_limits(
            &account,
            &[sample("60", at)],
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let updated = service
        .synchronize_passive_headers(
            &account,
            &[
                ("x-codex-credits-has-credits".into(), "false".into()),
                ("x-codex-credits-unlimited".into(), "false".into()),
            ],
            document_at,
            QuotaRefreshAuthority::PreserveAccess,
        )
        .await
        .unwrap();
    assert!(updated);
    let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
    assert!(snapshot.credits().is_some());
    assert_eq!(snapshot.observed_at(), at);
    assert_eq!(snapshot.fact().remaining_percent(), Some(40));

    let captured = at + Duration::from_secs(10);
    assert!(
        service
            .synchronize_passive_rate_limits(
                &account,
                &[sample("70", captured)],
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap()
    );
    let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(snapshot.fact().remaining_percent(), Some(30));
    assert!(snapshot.credits().is_some());
    assert_eq!(snapshot.observed_at(), captured);
    assert_eq!(
        store
            .get_quotas(std::slice::from_ref(account.id()))
            .await
            .unwrap()[0]
            .observed_at,
        document_at
    );
}

#[tokio::test]
async fn delayed_refresh_keeps_the_window_time_when_only_metadata_arrived_first() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_refresh_metadata_clock";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit": {"allowed": true, "primary_window": {"limit_window_seconds": 18000, "used_percent": 70}}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(&store, reqwest::Client::new(), server.uri());
    service
        .synchronize_passive_rate_limits(
            &account,
            &[sample("60", SystemTime::now() - Duration::from_secs(20))],
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let (read, release) = store.hold_next_quota_read();
    let mut refresh = std::pin::pin!(service.refresh_account(account.id()));
    tokio::select! {
        result = &mut refresh => panic!("refresh finished before metadata: {result:?}"),
        ready = read => ready.unwrap(),
    }
    let document_at = SystemTime::now();
    assert!(
        service
            .synchronize_passive_headers(
                &account,
                &[("x-codex-plan-type".into(), "plus".into())],
                document_at,
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap()
    );
    release.send(()).unwrap();
    let refreshed = refresh.await.unwrap();
    let captured = refreshed.quota().observed_at().unwrap();
    assert!(captured < document_at);
    assert_eq!(refreshed.observed_at(), captured);
    let stored = service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(stored.observed_at(), captured);
    assert_eq!(stored.plan_type(), Some("plus"));
    assert_eq!(stored.fact().remaining_percent(), Some(30));
}

#[tokio::test]
async fn passive_merge_conflict_discards_only_observations_older_than_refresh() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_quota_conflict_order";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let newest = SystemTime::now();
    let refreshed_at = newest - Duration::from_secs(1);
    let observations = [
        CodexRateLimitObservation {
            rate_limits: parse_rate_limits_event(&json!({
                "type":"codex.rate_limits", "plan_type":"plus",
                "credits":{"has_credits":true,"balance":"42"},
                "rate_limits":{"primary":{"used_percent":95,"window_minutes":10080}}
            }))
            .unwrap(),
            observed_at: newest - Duration::from_secs(2),
        },
        CodexRateLimitObservation::from_headers(
            &[
                ("x-codex-bengalfox-primary-used-percent".into(), "13".into()),
                (
                    "x-codex-bengalfox-primary-window-minutes".into(),
                    "300".into(),
                ),
            ],
            newest,
        )
        .unwrap(),
    ];
    let (read, commit) = store.hold_next_quota_read();
    let mut passive = std::pin::pin!(service.synchronize_passive_rate_limits(
        &account,
        &observations,
        QuotaRefreshAuthority::ObserveAccess,
    ));
    tokio::select! {
        result = &mut passive => panic!("write finished before refresh: {result:?}"),
        ready = read => ready.unwrap(),
    }
    service
        .synchronize_passive_headers(
            &account,
            &[
                ("x-codex-primary-used-percent".into(), "0".into()),
                ("x-codex-primary-window-minutes".into(), "10080".into()),
                ("x-codex-plan-type".into(), "pro".into()),
            ],
            refreshed_at,
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let refreshed_usage =
        store.quota_json(id).unwrap()["_cpr_bucket_last_used_at"]["codex"].clone();
    commit.send(()).unwrap();
    assert!(passive.await.unwrap());
    let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(snapshot.observed_at(), newest);
    for (source, percent) in [("codex", 0.0), ("codex_bengalfox", 13.0)] {
        assert!(
            snapshot
                .windows()
                .iter()
                .any(|w| w.source() == source && w.used_percent() == Some(percent))
        );
    }
    assert_eq!(store.account(id).unwrap().plan_type(), Some("pro"));
    assert!(snapshot.credits().is_none());
    assert_eq!(
        store.quota_json(id).unwrap()["_cpr_bucket_last_used_at"]["codex"],
        refreshed_usage
    );
    assert!(
        !service
            .synchronize_passive_rate_limits(
                &account,
                &observations,
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap()
    );
}
