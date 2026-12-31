//! 持久化额度的有效期与短暂并发占用共同参与选号。

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gateway_core::account::{
    AccountCandidate, AccountConcurrencyLimit, AccountEligibilityPolicy, AccountRuntimeSignals,
    AccountSelectionContext, AccountSelectionPolicy, AccountSelector, AccountWeight,
    OpaqueProviderData, ProviderAccount, ProviderAccountStore as _, QuotaAccessState,
    QuotaEvidence, QuotaObservation, QuotaState, RotationStrategy,
};
use gateway_core::time::DeploymentTimeZone;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{
    CodexRateLimitObservation, MemoryAccountStore, QuotaRefreshAuthority, create_account,
    quota_service,
};

async fn persist_snapshot(
    store: &Arc<MemoryAccountStore>,
    id: &str,
    observed_at: SystemTime,
    rate_limit: Value,
) -> ProviderAccount {
    persist_document(store, id, observed_at, json!({"rate_limit":rate_limit})).await
}

async fn persist_document(
    store: &Arc<MemoryAccountStore>,
    id: &str,
    observed_at: SystemTime,
    document: Value,
) -> ProviderAccount {
    create_account(store, id).await;
    let account = store.account(id).expect("created account");
    store
        .compare_and_swap_quota(QuotaObservation {
            merge_base: None,
            quota_pause: Default::default(),
            plan_type: None,
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            quota: OpaqueProviderData::new(document.as_object().expect("quota object").clone()),
            observed_at,
            state: QuotaState::allowed(observed_at),
        })
        .await
        .expect("persist quota");
    store.account(id).expect("persisted account")
}

fn timestamp(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).expect("epoch").as_secs()
}

#[tokio::test]
async fn only_account_wide_weekly_quota_supplies_shift_threshold() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let future = timestamp(now + Duration::from_secs(3600));
    for (id, seconds, reset, expected) in [
        ("acct_weekly", 604_800, future, Some(0)),
        ("acct_short", 18_000, future, None),
        ("acct_daily", 86_400, future, None),
        ("acct_monthly", 2_592_000, future, None),
        ("acct_expired", 604_800, timestamp(now) - 60, None),
    ] {
        let account = persist_snapshot(
            &store,
            id,
            now,
            json!({
                "allowed": true, "primary_window": {
                    "used_percent": 79.9, "limit_window_seconds": seconds, "reset_at": reset
                }
            }),
        )
        .await;
        let service = quota_service(&store);
        service
            .prepare_scheduling(std::slice::from_ref(&account))
            .await;
        let percent = service
            .scheduling_signals(&account)
            .and_then(|signals| signals.shift_usage().map(|usage| usage.used_percent));
        assert_eq!(percent, expected, "{id}");
    }
}

#[tokio::test]
async fn named_quota_cannot_clear_a_weekly_cutoff_or_renew_an_unbounded_reading() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    for (id, reset, expected) in [
        ("acct_weekly_named", Some(timestamp(now) - 60), Some(0)),
        ("acct_weekly_no_reset", None, None),
    ] {
        let mut window = json!({"used_percent":90, "limit_window_seconds":604_800});
        if let Some(reset) = reset {
            window["reset_at"] = json!(reset);
        }
        let account = persist_snapshot(
            &store,
            id,
            now - Duration::from_secs(3600),
            json!({"secondary_window":window}),
        )
        .await;
        let service = quota_service(&store);
        service
            .prepare_scheduling(std::slice::from_ref(&account))
            .await;
        let percent = |s: &super::CodexCredentialQuotaService| {
            s.scheduling_signals(&account)
                .and_then(|q| q.shift_usage().map(|usage| usage.used_percent))
        };
        assert_eq!(percent(&service), expected);
        service
            .synchronize_passive_headers(
                &account,
                &[
                    ("x-codex-active-limit".into(), "codex_bengalfox".into()),
                    (
                        "x-codex-bengalfox-primary-window-minutes".into(),
                        "10080".into(),
                    ),
                    ("x-codex-bengalfox-primary-used-percent".into(), "1".into()),
                    (
                        "x-codex-bengalfox-primary-reset-at".into(),
                        (timestamp(now) + 50000).to_string(),
                    ),
                ],
                now,
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap();
        let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
        assert_eq!(snapshot.observed_at(), now);
        assert!(
            snapshot
                .windows()
                .iter()
                .any(|w| w.is_account_wide() && w.used_percent() == Some(90.0))
        );
        assert!(
            snapshot
                .windows()
                .iter()
                .any(|w| !w.is_account_wide() && w.used_percent() == Some(1.0))
        );
        let cold = quota_service(&store);
        cold.prepare_scheduling(std::slice::from_ref(&account))
            .await;
        assert_eq!(
            (percent(&service), percent(&cold)),
            (expected, expected),
            "{id}"
        );
    }
}

#[tokio::test]
async fn weekly_cutoff_uses_capture_time_even_in_a_partial_buffered_batch() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let id = "acct_weekly_buffered";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let reading = |minutes: &str, percent: &str, at, reset: u64| {
        CodexRateLimitObservation::from_headers(
            &[
                ("x-codex-primary-window-minutes".into(), minutes.into()),
                ("x-codex-primary-used-percent".into(), percent.into()),
                ("x-codex-primary-reset-at".into(), reset.to_string()),
            ],
            at,
        )
        .unwrap()
    };
    let earlier = now - Duration::from_secs(120);
    let later = now - Duration::from_secs(5);
    service
        .synchronize_passive_rate_limits(
            &account,
            &[
                reading("300", "2", later, timestamp(now) + 3600),
                reading(
                    "10080",
                    "-1",
                    earlier + Duration::from_secs(1),
                    timestamp(now) + 604_800,
                ),
                reading("10080", "93", earlier, timestamp(now) - 60),
                reading(
                    "10080",
                    "0",
                    earlier - Duration::from_millis(1),
                    timestamp(now) - 60,
                ),
            ],
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(
        snapshot.windows().len(),
        1,
        "do not synthesize a quota window"
    );
    let cold = quota_service(&store);
    cold.prepare_scheduling(std::slice::from_ref(&account))
        .await;
    for source in [&service, &cold] {
        assert_eq!(
            source
                .scheduling_signals(&account)
                .unwrap()
                .shift_usage()
                .map(|usage| usage.used_percent),
            Some(93)
        );
    }
    cold.synchronize_passive_rate_limits(
        &account,
        &[reading("10080", "0", now, timestamp(now) + 604_800)],
        QuotaRefreshAuthority::ObserveAccess,
    )
    .await
    .unwrap();
    assert_eq!(
        cold.scheduling_signals(&account)
            .unwrap()
            .shift_usage()
            .map(|usage| usage.used_percent),
        Some(
            if DeploymentTimeZone::default().local(now.into()).date_naive()
                == DeploymentTimeZone::default()
                    .local(earlier.into())
                    .date_naive()
            {
                93
            } else {
                0
            }
        )
    );
}

fn weekly_slot_headers(
    primary: Option<(u32, u8)>,
    secondary: Option<(u32, u8)>,
    reset: i64,
) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    for (slot, sample) in [("primary", primary), ("secondary", secondary)] {
        if let Some((minutes, used)) = sample {
            headers.extend([
                (
                    format!("x-codex-{slot}-window-minutes"),
                    minutes.to_string(),
                ),
                (format!("x-codex-{slot}-used-percent"), used.to_string()),
                (format!("x-codex-{slot}-reset-at"), reset.to_string()),
            ]);
        }
    }
    headers
}

#[tokio::test]
async fn weekly_partial_slots_keep_the_highest_daily_share_across_restarts() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_weekly_partial";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let noon = DeploymentTimeZone::default()
        .day_start(chrono::Utc::now())
        .unwrap()
        - chrono::Duration::hours(12);
    let reset = (noon + chrono::Duration::days(3)).timestamp();
    for (second, primary, secondary, expected) in [
        (0, Some(10), Some(20), 0),
        (1, Some(40), Some(25), 30),
        (2, None, Some(26), 30),
        (3, Some(41), None, 31),
        (4, Some(42), Some(55), 35),
    ] {
        let headers = weekly_slot_headers(
            primary.map(|used| (10_080, used)),
            secondary.map(|used| (10_080, used)),
            reset,
        );
        let service = quota_service(&store);
        service
            .synchronize_passive_headers(
                &account,
                &headers,
                (noon + chrono::Duration::seconds(second)).into(),
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap();
        let cold = quota_service(&store);
        let snapshot = cold.read_account(account.id()).await.unwrap().unwrap();
        assert_eq!(
            snapshot.windows().len(),
            usize::from(primary.is_some()) + usize::from(secondary.is_some())
        );
        assert_eq!(
            cold.scheduling_signals(&account)
                .unwrap()
                .shift_usage()
                .unwrap()
                .used_percent,
            expected,
            "sample {second}"
        );
    }

    // 今天只刷新主窗。昨天副窗的 35% 不能盖过今天主窗的 3%。
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit":{"primary_window":{"used_percent":45,"limit_window_seconds":604800,"reset_at":reset}}
        }))).expect(1).mount(&server).await;
    let active = super::quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    active.refresh_account(account.id()).await.unwrap();
    let cold = quota_service(&store);
    let snapshot = cold.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(snapshot.windows().len(), 1);
    for service in [&active, &cold] {
        let signals = service.scheduling_signals(&account).unwrap();
        assert_eq!(signals.shift_usage().unwrap().used_percent, 3);
        assert_eq!(signals.remaining_rank(), Some(5500));
    }
    server.verify().await;
}

#[tokio::test]
async fn weekly_partial_slots_compare_only_their_own_reset() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_weekly_alternating";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let noon = DeploymentTimeZone::default()
        .day_start(chrono::Utc::now())
        .unwrap()
        - chrono::Duration::hours(12);
    let primary = (noon + chrono::Duration::days(6)).timestamp();
    let secondary = (noon + chrono::Duration::days(3)).timestamp();
    let p = |used, end| weekly_slot_headers(Some((10_080, used)), None, end);
    let s = |used| weekly_slot_headers(None, Some((10_080, used)), secondary);
    let mut both = p(10, primary);
    both.extend(s(20));
    for (second, sample, accepted, daily) in [
        (0, both, true, 0),
        (1, p(11, primary), true, 1),
        (2, s(40), true, 20),
        (3, p(100, primary - 86_400), false, 20),
        (4, p(35, primary), true, 25),
    ] {
        let updated = quota_service(&store)
            .synchronize_passive_headers(
                &account,
                &sample,
                (noon + chrono::Duration::seconds(second)).into(),
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap();
        assert_eq!(updated, accepted, "sample {second}");
        let cold = quota_service(&store);
        let snapshot = cold.read_account(account.id()).await.unwrap().unwrap();
        assert!(!snapshot.quota().is_exhausted());
        assert_eq!(
            cold.scheduling_signals(&account)
                .unwrap()
                .shift_usage()
                .unwrap()
                .used_percent,
            daily,
            "sample {second}"
        );
    }
}

#[tokio::test]
async fn weekly_reset_only_slot_never_borrows_the_other_slots_usage() {
    let store = Arc::new(MemoryAccountStore::default());
    let noon = DeploymentTimeZone::default()
        .day_start(chrono::Utc::now())
        .unwrap()
        - chrono::Duration::hours(12);
    let reset = (noon + chrono::Duration::days(3)).timestamp();
    let account = persist_snapshot(
        &store,
        "acct_weekly_mixed",
        noon.into(),
        json!({
            "primary_window":{"limit_window_seconds":604800,"reset_at":reset,"used_percent":10},
            "secondary_window":{"limit_window_seconds":604800,"reset_at":reset}
        }),
    )
    .await;
    for (second, primary, secondary, daily) in [
        (1, None, Some((10_080, 90)), 0),
        (2, Some((10_080, 15)), None, 5),
    ] {
        let service = quota_service(&store);
        assert!(
            service
                .synchronize_passive_headers(
                    &account,
                    &weekly_slot_headers(primary, secondary, reset),
                    (noon + chrono::Duration::seconds(second)).into(),
                    QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .unwrap()
        );
        assert_eq!(
            service
                .scheduling_signals(&account)
                .unwrap()
                .shift_usage()
                .unwrap()
                .used_percent,
            daily
        );
    }
}

#[tokio::test]
async fn weekly_distinct_durations_follow_the_period_across_slot_changes() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_weekly_swap";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let noon = DeploymentTimeZone::default()
        .day_start(chrono::Utc::now())
        .unwrap()
        - chrono::Duration::hours(12);
    let reset = (noon + chrono::Duration::days(3)).timestamp();
    for (second, primary, secondary, expected) in [
        (0, Some((10_000, 10)), Some((10_080, 20)), 0),
        (1, Some((10_080, 25)), Some((10_000, 40)), 30),
        (2, Some((10_000, 41)), None, 31),
        (3, None, Some((10_080, 55)), 35),
    ] {
        let headers = weekly_slot_headers(primary, secondary, reset);
        let service = quota_service(&store);
        service
            .synchronize_passive_headers(
                &account,
                &headers,
                (noon + chrono::Duration::seconds(second)).into(),
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap();
        assert_eq!(
            service
                .scheduling_signals(&account)
                .unwrap()
                .shift_usage()
                .unwrap()
                .used_percent,
            expected,
            "sample {second}"
        );
    }
}

#[tokio::test]
async fn weekly_legacy_readings_recover_distinct_window_baselines() {
    for (minutes, dual, partial, expected) in [
        (10_000, false, false, 30),
        (10_080, true, false, 30),
        (10_080, true, true, 31),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        let id = "acct_weekly_legacy";
        create_account(&store, id).await;
        let account = store.account(id).unwrap();
        let now = SystemTime::now();
        let reset = timestamp(now) + 3 * 86_400;
        let window = |used| json!({"used_percent":used, "limit_window_seconds":minutes * 60, "reset_at":reset});
        let mut doc = json!({"rate_limit": {"primary_window":window(10.8)},
            "_cpr_weekly_readings":[{"percent":10, "expires_at":null}]});
        if dual {
            let secondary: f64 = if partial { 10.8 } else { 70.0 };
            if partial {
                doc["rate_limit"]
                    .as_object_mut()
                    .unwrap()
                    .remove("primary_window");
            }
            doc["rate_limit"]["secondary_window"] = window(secondary);
            doc["_cpr_weekly_readings"]
                .as_array_mut()
                .unwrap()
                .push(json!({"percent":secondary.floor(), "expires_at":null}));
        }
        let at = now - Duration::from_secs(60);
        store
            .compare_and_swap_quota(QuotaObservation {
                merge_base: None,
                quota_pause: None,
                plan_type: None,
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                quota: OpaqueProviderData::new(doc.as_object().unwrap().clone()),
                observed_at: at,
                state: QuotaState::allowed(at),
            })
            .await
            .unwrap();
        let mut headers = vec![
            ("x-codex-primary-window-minutes".into(), minutes.to_string()),
            ("x-codex-primary-used-percent".into(), "41.2".into()),
            ("x-codex-primary-reset-at".into(), reset.to_string()),
        ];
        if dual {
            headers.extend([
                (
                    "x-codex-secondary-window-minutes".into(),
                    minutes.to_string(),
                ),
                (
                    "x-codex-secondary-used-percent".into(),
                    if partial { "11" } else { "71" }.into(),
                ),
                ("x-codex-secondary-reset-at".into(), reset.to_string()),
            ]);
        }
        let service = quota_service(&store);
        service
            .synchronize_passive_headers(
                &account,
                &headers,
                now,
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap();
        assert_eq!(
            service
                .scheduling_signals(&account)
                .unwrap()
                .shift_usage()
                .unwrap()
                .used_percent,
            expected,
            "minutes={minutes}, partial={partial}"
        );
    }
}

#[tokio::test]
async fn weekly_share_survives_restart_and_streams_across_midnight() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_weekly_share";
    let midnight = DeploymentTimeZone::default()
        .day_start(chrono::Utc::now())
        .unwrap();
    let reset = (midnight + chrono::Duration::days(4)).timestamp();
    // 升级前只有原始周额度，昨天最后一条读数来自同一条跨日流
    let account = persist_snapshot(
        &store,
        id,
        (midnight - chrono::Duration::hours(1)).into(),
        json!({"secondary_window": {
            "used_percent": 0, "limit_window_seconds": 604_800, "reset_at": reset
        }}),
    )
    .await;
    let observations = [(-1, 25), (0, 35)]
        .into_iter()
        .flat_map(|(second, used)| {
            let headers = [
                ("x-codex-active-limit".into(), "codex".into()),
                ("x-codex-secondary-window-minutes".into(), "10080".into()),
                ("x-codex-secondary-used-percent".into(), used.to_string()),
                ("x-codex-secondary-reset-at".into(), reset.to_string()),
            ];
            CodexRateLimitObservation::from_headers(
                &headers,
                (midnight + chrono::Duration::seconds(second)).into(),
            )
        })
        .collect::<Vec<_>>();
    quota_service(&store)
        .synchronize_passive_rate_limits(
            &account,
            &observations,
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit":{"secondary_window":{"used_percent":50,"limit_window_seconds":604800,"reset_at":reset}}
        }))).mount(&server).await;
    let restarted = super::quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    restarted
        .prepare_scheduling(std::slice::from_ref(&account))
        .await;
    let signals = restarted.scheduling_signals(&account).unwrap();
    assert_eq!(signals.shift_usage().unwrap().used_percent, 10);
    assert_eq!(signals.remaining_rank(), Some(6500));
    store.set_quota_settings(
        id,
        serde_json::from_value(json!({"codex:604800s":{"limitPercent":45}})).unwrap(),
    );
    restarted.refresh_account(account.id()).await.unwrap();
    let account = store.account(id).unwrap();
    assert!(account.quota_paused());
    let service = quota_service(&store);
    service.read_account(account.id()).await.unwrap();
    let signals = service.scheduling_signals(&account).unwrap();
    assert_eq!(signals.shift_usage().unwrap().used_percent, 25);
    assert_eq!(signals.remaining_rank(), Some(5000));
}

#[tokio::test]
async fn late_weekly_feedback_after_an_early_reset_keeps_the_new_window_and_daily_share() {
    use gateway_core::account::duty::{AccountSchedules, DailyShift, ScheduleDuty, SchedulePolicy};
    use gateway_core::routing::RuntimeAccount;
    use provider_openai::transport::CodexRateLimitObservation;

    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_early_weekly_reset";
    let start = DeploymentTimeZone::default()
        .day_start(chrono::Utc::now())
        .unwrap()
        - chrono::Duration::hours(12);
    let at = |seconds| SystemTime::from(start + chrono::Duration::seconds(seconds));
    let new = start.timestamp() + 604_800;
    let old = new - 25 * 3600;
    let account = persist_snapshot(
        &store,
        id,
        at(-180),
        json!({"primary_window": {
            "used_percent": 29, "limit_window_seconds": 604800, "reset_at": old
        }}),
    )
    .await;
    let reading = |seconds, used, reset| CodexRateLimitObservation {
        observed_at: at(seconds),
        rate_limits: super::parse_rate_limits_event(&json!({
            "type": "codex.rate_limits",
            "rate_limits": {"primary": {
                "used_percent": used, "window_minutes": 10080, "reset_at": reset
            }}
        }))
        .unwrap(),
    };
    let service = quota_service(&store);
    // 旧连接取到旧快照后才遇到并发提交，重试时须重新核对周期
    let late = [reading(35, 30, old)];
    let (read, commit) = store.hold_next_quota_read();
    let mut pending = std::pin::pin!(service.synchronize_passive_rate_limits(
        &account,
        &late,
        QuotaRefreshAuthority::ObserveAccess
    ));
    tokio::select! {
        result = &mut pending => panic!("feedback finished before reset: {result:?}"),
        ready = read => ready.unwrap(),
    }
    service
        .synchronize_passive_rate_limits(
            &account,
            &[
                reading(-60, 30, old),
                reading(0, 0, new),
                reading(30, 30, old),
            ],
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();

    commit.send(()).unwrap();
    assert!(!pending.await.unwrap());
    for reset in [start.timestamp() - 1, new - 61] {
        assert!(
            !service
                .synchronize_passive_rate_limits(
                    &account,
                    &[reading(36, 100, reset)],
                    QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .unwrap()
        );
    }
    let restarted = quota_service(&store);
    let saved = restarted.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(saved.windows()[0].reset_at().unwrap().timestamp(), new);
    assert_eq!(saved.windows()[0].used_percent(), Some(0.0));
    restarted
        .synchronize_passive_rate_limits(
            &account,
            &[reading(40, 0, new - 60), reading(2100, 1, new - 6)],
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let usage = restarted
        .scheduling_signals(&account)
        .unwrap()
        .shift_usage()
        .unwrap();
    assert_eq!(usage.used_percent, 2);
    let schedules = AccountSchedules {
        accounts: [(
            id.to_owned(),
            vec![DailyShift {
                id: "all".into(),
                start: 0,
                end: 0,
            }],
        )]
        .into(),
        policy: SchedulePolicy {
            early_finish: true,
            limit_percent: 30,
            ..Default::default()
        },
        ..Default::default()
    };
    let runtime = RuntimeAccount::new(account.provider().clone(), BTreeSet::new());
    assert_eq!(
        schedules.duty(account.id(), &runtime, at(2100), Some(usage)),
        Some(ScheduleDuty::OnDuty)
    );
}

#[tokio::test]
async fn weekly_reset_without_a_usage_percentage_still_rejects_an_older_cycle() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let reset = timestamp(now) + 6 * 86_400;
    let account = persist_snapshot(
        &store,
        "acct_weekly_reset_only",
        now - Duration::from_secs(60),
        json!({"secondary_window":{"limit_window_seconds":604800,"reset_at":reset}}),
    )
    .await;
    let service = quota_service(&store);
    let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(snapshot.windows()[0].used_percent(), None);
    assert_eq!(
        snapshot.windows()[0].reset_at().unwrap().timestamp(),
        reset as i64
    );
    for (end, accepted) in [(reset - 86_400, false), (reset, true)] {
        let headers = weekly_slot_headers(Some((10_080, 45)), None, end as i64);
        let observations = crate::support::quota_header_observations(&headers, now);
        assert_eq!(
            service
                .synchronize_passive_rate_limits(
                    &account,
                    &observations,
                    QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .unwrap(),
            accepted,
        );
    }
}

#[tokio::test]
async fn weekly_reset_without_usage_survives_a_short_window_and_restart() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let reset = timestamp(now) as i64 + 6 * 86_400;
    let account = persist_snapshot(
        &store,
        "acct_weekly_partial_reset",
        now - Duration::from_secs(60),
        json!({"secondary_window":{"limit_window_seconds":604800,"reset_at":reset}}),
    )
    .await;
    let short = weekly_slot_headers(Some((300, 5)), None, timestamp(now) as i64 + 3600);
    assert!(
        quota_service(&store)
            .synchronize_passive_headers(
                &account,
                &short,
                now - Duration::from_secs(30),
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap()
    );
    for (end, accepted) in [(reset - 86_400, false), (reset, true)] {
        let service = quota_service(&store);
        let saved = service.read_account(account.id()).await.unwrap().unwrap();
        assert!(!saved.quota().is_exhausted());
        assert_eq!(saved.windows().len(), 1);
        assert_eq!(saved.windows()[0].window_seconds(), Some(18_000));
        let signals = service.scheduling_signals(&account).unwrap();
        assert_eq!(signals.shift_usage(), None);
        assert_eq!(signals.remaining_rank(), Some(9500));
        let headers =
            weekly_slot_headers(None, Some((10_080, if accepted { 7 } else { 100 })), end);
        assert_eq!(
            service
                .synchronize_passive_headers(
                    &account,
                    &headers,
                    now,
                    QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .unwrap(),
            accepted
        );
    }
}

#[tokio::test]
async fn weekly_reset_only_refresh_corrects_a_unique_window_after_a_slot_change() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let reset = timestamp(now) as i64 + 4 * 86_400;
    let account = persist_snapshot(
        &store,
        "acct_weekly_corrected",
        now - Duration::from_secs(60),
        json!({"primary_window":{
            "used_percent":10, "limit_window_seconds":604800, "reset_at":reset + 86_400
        }}),
    )
    .await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit":{"secondary_window":{"limit_window_seconds":604800,"reset_at":reset}}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let active = super::quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    let corrected = active.refresh_account(account.id()).await.unwrap();
    assert_eq!(
        corrected.windows()[0].reset_at().unwrap().timestamp(),
        reset
    );
    assert_eq!(corrected.windows()[0].used_percent(), None);
    let at = corrected.observed_at();
    for (second, headers, accepted) in [
        (
            1,
            weekly_slot_headers(Some((300, 7)), None, timestamp(now) as i64 + 3600),
            true,
        ),
        (
            2,
            weekly_slot_headers(None, Some((10_080, 100)), reset - 61),
            false,
        ),
        (
            3,
            weekly_slot_headers(None, Some((10_080, 18)), reset),
            true,
        ),
    ] {
        assert_eq!(
            quota_service(&store)
                .synchronize_passive_headers(
                    &account,
                    &headers,
                    at + Duration::from_secs(second),
                    QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .unwrap(),
            accepted,
            "sample {second}"
        );
    }
    let cold = quota_service(&store);
    let saved = cold.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(saved.windows()[0].used_percent(), Some(18.0));
    assert_eq!(
        cold.scheduling_signals(&account)
            .unwrap()
            .shift_usage()
            .unwrap()
            .used_percent,
        8
    );
    server.verify().await;
}

#[tokio::test]
async fn weekly_invalid_stored_readings_are_not_silently_replaced() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_invalid_weekly_readings";
    let now = SystemTime::now();
    let reset = timestamp(now) as i64 + 5 * 86_400;
    let account = persist_document(
        &store,
        id,
        now - Duration::from_secs(60),
        json!({
            "rate_limit":{"primary_window":{
                "used_percent":10, "limit_window_seconds":604800, "reset_at":reset
            }},
            "_cpr_weekly_readings":[{"percent":"invalid"}]
        }),
    )
    .await;
    let before = store.quota_json(id).unwrap();
    let result = quota_service(&store)
        .synchronize_passive_headers(
            &account,
            &weekly_slot_headers(Some((10_080, 100)), None, reset - 86_400),
            now,
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await;
    assert!(matches!(
        result,
        Err(super::CodexCredentialQuotaError::InvalidCredentialData)
    ));
    assert_eq!(store.quota_json(id).unwrap(), before);
}

#[tokio::test]
async fn weekly_progress_restarts_without_a_saved_reset_and_survives_partial_feedback() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_partial_week";
    let now: SystemTime = (DeploymentTimeZone::default()
        .day_start(chrono::Utc::now())
        .unwrap()
        - chrono::Duration::hours(12))
    .into();
    let reset = timestamp(now) + 6 * 86_400;
    // 没有周期字段的进度不能参与排班，账号本身的额度仍然有效
    let observed_at = now - Duration::from_secs(60);
    let account = persist_document(
        &store,
        id,
        observed_at,
        json!({
            "rate_limit":{"secondary_window": {
                "used_percent": 1, "limit_window_seconds": 604800, "reset_at": reset
            }},
            "_cpr_weekly_progress":{"codex:604800s":{
                "used_percent": 1.0, "daily_percent": 32.0,
                "observed_at":chrono::DateTime::<chrono::Utc>::from(observed_at)
            }}
        }),
    )
    .await;
    let headers = |age, pairs: &[(&str, &str)]| {
        crate::support::quota_header_observations(
            &pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<Vec<_>>(),
            now - Duration::from_secs(age),
        )
    };
    let current = reset.to_string();
    let old = (reset - 86_400).to_string();
    let weekly = |age, used: &str, end: &str| {
        headers(
            age,
            &[
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", used),
                ("x-codex-primary-reset-at", end),
            ],
        )
    };
    let service = quota_service(&store);
    let saved = service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(saved.windows()[0].used_percent(), Some(1.0));
    assert_eq!(
        service.scheduling_signals(&account).unwrap().shift_usage(),
        None
    );
    assert!(
        !service
            .synchronize_passive_rate_limits(
                &account,
                &weekly(40, "30", &old),
                QuotaRefreshAuthority::ObserveAccess
            )
            .await
            .unwrap()
    );
    // 旧进度不能沿用，但首个未携带重置时间的比例不应抹去已确认的边界。
    let undated = headers(
        38,
        &[
            ("x-codex-primary-window-minutes", "10080"),
            ("x-codex-primary-used-percent", "3"),
        ],
    );
    for (sample, accepted) in [
        (undated, true),
        (weekly(35, "100", &old), false),
        (weekly(30, "3", &current), true),
    ] {
        assert_eq!(
            quota_service(&store)
                .synchronize_passive_rate_limits(
                    &account,
                    &sample,
                    QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .unwrap(),
            accepted
        );
    }
    let service = quota_service(&store);
    service.read_account(account.id()).await.unwrap().unwrap();
    assert_eq!(
        service
            .scheduling_signals(&account)
            .unwrap()
            .shift_usage()
            .unwrap()
            .used_percent,
        0
    );
    let partial = headers(
        20,
        &[
            ("x-codex-primary-window-minutes", "300"),
            ("x-codex-primary-used-percent", "7"),
        ],
    );
    quota_service(&store)
        .synchronize_passive_rate_limits(&account, &partial, QuotaRefreshAuthority::ObserveAccess)
        .await
        .unwrap();
    let mixed = headers(
        10,
        &[
            ("x-codex-primary-window-minutes", "10080"),
            ("x-codex-primary-used-percent", "100"),
            ("x-codex-primary-reset-at", &old),
            ("x-codex-limit-reached", "true"),
            ("x-codex-bengalfox-primary-window-minutes", "10080"),
            ("x-codex-bengalfox-primary-used-percent", "12"),
            ("x-codex-bengalfox-primary-reset-at", &old),
        ],
    );
    let restarted = quota_service(&store);
    restarted
        .synchronize_passive_rate_limits(&account, &mixed, QuotaRefreshAuthority::ObserveAccess)
        .await
        .unwrap();
    let saved = restarted.read_account(account.id()).await.unwrap().unwrap();
    assert!(!saved.quota().is_exhausted());
    let windows: Vec<_> = saved
        .windows()
        .iter()
        .map(|w| (w.key(), w.used_percent()))
        .collect();
    assert_eq!(
        windows,
        [
            ("codex:18000s", Some(7.0)),
            ("codex_bengalfox:604800s", Some(12.0))
        ]
    );
    restarted
        .synchronize_passive_rate_limits(
            &account,
            &weekly(0, "5", &current),
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let usage = restarted
        .scheduling_signals(&account)
        .unwrap()
        .shift_usage()
        .unwrap();
    assert_eq!(usage.used_percent, 2);
}

#[tokio::test]
async fn expired_weekly_reading_retains_daily_progress_but_drops_ranking() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let reset = timestamp(now) - 60;
    let account = persist_snapshot(
        &store,
        "acct_weekly_reset",
        now - Duration::from_secs(7200),
        json!({"secondary_window": {
            "used_percent": 65, "limit_window_seconds": 604_800, "reset_at": reset
        }}),
    )
    .await;
    let headers = [
        ("x-codex-active-limit".into(), "codex".into()),
        ("x-codex-secondary-window-minutes".into(), "10080".into()),
        ("x-codex-secondary-used-percent".into(), "90".into()),
        ("x-codex-secondary-reset-at".into(), reset.to_string()),
    ];
    quota_service(&store)
        .synchronize_passive_headers(
            &account,
            &headers,
            now - Duration::from_secs(3600),
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .unwrap();
    let service = quota_service(&store);
    service
        .prepare_scheduling(std::slice::from_ref(&account))
        .await;
    let signals = service.scheduling_signals(&account).unwrap();
    assert_eq!(signals.shift_usage().unwrap().used_percent, 25);
    assert_eq!((signals.reset_at(), signals.remaining_rank()), (None, None));
}

#[tokio::test]
async fn old_weekly_quota_should_outweigh_one_in_flight_title_request() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let reset_at = timestamp(now + Duration::from_secs(6 * 3600));
    let mut accounts = Vec::new();
    for (id, used_percent, age_minutes) in [("acct_74", 74, 41), ("acct_96", 96, 16)] {
        accounts.push(
            persist_snapshot(
                &store,
                id,
                now - Duration::from_secs(age_minutes * 60),
                json!({
                    "allowed": true,
                    "primary_window": {
                        "used_percent": used_percent,
                        "reset_at": reset_at,
                        "limit_window_seconds": 604_800
                    }
                }),
            )
            .await
            .with_scheduling(
                Some(AccountConcurrencyLimit::new(10).expect("concurrency")),
                AccountWeight::DEFAULT,
            ),
        );
    }
    let service = quota_service(&store);
    service.prepare_scheduling(&accounts).await;
    let candidates = accounts
        .into_iter()
        .map(|account| AccountCandidate {
            planned_weekly_reset: None,
            signals: AccountRuntimeSignals {
                in_flight: u32::from(account.id().as_str() == "acct_74"),
                recent_requests: 0,
                last_started_at: None,
                quota_reset_at: None,
                shift_usage: None,
                quota_reset_windows: None,
                quota_remaining_rank: None,
                rate_limited_until: None,
                failure_rate_basis_points: None,
                first_output_latency_ms: None,
            }
            .with_provider_quota(service.scheduling_signals(&account)),
            account,
        })
        .collect::<Vec<_>>();
    for cursor in 0..20 {
        let context = AccountSelectionContext {
            waiting_counts: Default::default(),
            policy: AccountSelectionPolicy::new(
                RotationStrategy::Smart,
                NonZeroU32::new(3).expect("default concurrency"),
                Duration::ZERO,
            ),
            now,
            excluded_accounts: BTreeSet::new(),
            preferred_account: None,
            bound_session_account: None,
            preferred_account_overrides_weight: true,
            round_robin_cursor: cursor,
            eligibility: AccountEligibilityPolicy::Enforce,
            allow_codex_quota_overdraft: false,
            account_scope: None,
            reserved_concurrency: 0,
        };
        let selected = AccountSelector
            .select(&candidates, &context)
            .expect("available account");
        assert_eq!(selected.candidate().account.id().as_str(), "acct_74");
    }
}

#[tokio::test]
async fn old_quota_should_drop_reset_short_window_and_keep_weekly_window() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let weekly_reset = now + Duration::from_secs(6 * 3600);
    let account = persist_snapshot(
        &store,
        "acct_mixed_resets",
        now - Duration::from_secs(41 * 60),
        json!({
            "primary_window": {
                "used_percent": 99,
                "reset_at": timestamp(now - Duration::from_secs(60)),
                "limit_window_seconds": 18_000
            },
            "secondary_window": {
                "used_percent": 74,
                "reset_at": timestamp(weekly_reset),
                "limit_window_seconds": 604_800
            }
        }),
    )
    .await;
    let service = quota_service(&store);
    service
        .read_account(account.id())
        .await
        .expect("read quota");
    let signals = service.scheduling_signals(&account).expect("weekly quota");
    assert_eq!(
        (signals.remaining_rank(), signals.reset_at().map(timestamp)),
        (Some(2600), Some(timestamp(weekly_reset)))
    );
}

#[tokio::test]
async fn undated_quota_should_expire_independently_of_dated_weekly_quota() {
    for (age_minutes, minutes, expected_remaining, expected_share) in [
        (1, None, 100, 14),
        (41, None, 2600, 14),
        (1, Some(300), 100, 14),
        (1, Some(10080), 100, 29),
        (41, Some(10080), 2600, 14),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        let id = "acct_undated_window";
        create_account(&store, id).await;
        let account = store.account(id).unwrap();
        let now = SystemTime::now();
        let at = now - Duration::from_secs(age_minutes * 60);
        let reset = timestamp(now + Duration::from_secs(6 * 3600));
        let quota = quota_service(&store);
        for (observed_at, primary, secondary) in
            [(at - Duration::from_secs(1), 70, 60), (at, 99, 74)]
        {
            let mut headers = vec![
                ("x-codex-primary-used-percent".into(), primary.to_string()),
                (
                    "x-codex-secondary-used-percent".into(),
                    secondary.to_string(),
                ),
                ("x-codex-secondary-window-minutes".into(), "10080".into()),
                ("x-codex-secondary-reset-at".into(), reset.to_string()),
            ];
            if let Some(minutes) = minutes {
                headers.push(("x-codex-primary-window-minutes".into(), minutes.to_string()));
            }
            quota
                .synchronize_passive_headers(
                    &account,
                    &headers,
                    observed_at,
                    QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .unwrap();
        }
        let service = quota_service(&store);
        service
            .prepare_scheduling(std::slice::from_ref(&account))
            .await;
        let signals = service.scheduling_signals(&account).unwrap();
        assert_eq!(
            (
                signals.remaining_rank(),
                signals.shift_usage().map(|usage| usage.used_percent)
            ),
            (Some(expected_remaining), Some(expected_share)),
            "observation age: {age_minutes} minutes, primary minutes: {minutes:?}"
        );
    }
}

#[tokio::test]
async fn old_undated_quota_should_remain_unknown_after_cache_hydration() {
    let store = Arc::new(MemoryAccountStore::default());
    let account = persist_snapshot(
        &store,
        "acct_undated_only",
        SystemTime::now() - Duration::from_secs(41 * 60),
        json!({"primary_window": {"used_percent": 74}}),
    )
    .await;
    let service = quota_service(&store);
    for _ in 0..2 {
        service
            .prepare_scheduling(std::slice::from_ref(&account))
            .await;
        assert_eq!(service.scheduling_signals(&account), None);
    }
    assert_eq!(store.quota_reads(), 1);
}

#[tokio::test]
async fn fresh_reset_observation_should_clear_previous_scheduling_signals() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let account = persist_snapshot(
        &store,
        "acct_fresh_reset",
        now,
        json!({"primary_window": {
            "used_percent": 74,
            "reset_at": timestamp(now + Duration::from_secs(3600))
        }}),
    )
    .await;
    let service = quota_service(&store);
    service
        .prepare_scheduling(std::slice::from_ref(&account))
        .await;
    assert_eq!(
        service
            .scheduling_signals(&account)
            .and_then(|s| s.remaining_rank()),
        Some(2600)
    );

    let headers = vec![
        ("x-codex-active-limit".to_owned(), "codex".to_owned()),
        ("x-codex-primary-used-percent".to_owned(), "74".to_owned()),
        (
            "x-codex-primary-reset-at".to_owned(),
            timestamp(now - Duration::from_secs(60)).to_string(),
        ),
    ];
    assert!(
        service
            .synchronize_passive_headers(
                &account,
                &headers,
                SystemTime::now(),
                QuotaRefreshAuthority::ObserveAccess
            )
            .await
            .expect("reset observation")
    );
    assert_eq!(service.scheduling_signals(&account), None);
}

#[tokio::test]
async fn reset_window_should_not_clear_confirmed_exhaustion() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let reset_at = now - Duration::from_secs(60);
    let account = persist_snapshot(
        &store,
        "acct_exhausted_reset",
        now - Duration::from_secs(41 * 60),
        json!({"primary_window": {"used_percent": 100, "reset_at": timestamp(reset_at)}}),
    )
    .await;
    super::persist_quota_state(
        &store,
        &account,
        QuotaState::exhausted(QuotaEvidence::ProviderDenied, now, Some(reset_at)),
    )
    .await;
    let service = quota_service(&store);
    service
        .prepare_scheduling(std::slice::from_ref(&account))
        .await;
    assert_eq!(service.scheduling_signals(&account), None);
    assert_eq!(
        store
            .account("acct_exhausted_reset")
            .expect("account")
            .quota()
            .access(),
        QuotaAccessState::Exhausted
    );
}

#[tokio::test]
async fn weekly_window_prefers_the_first_weekly_reset_independently_of_short_resets() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = UNIX_EPOCH + Duration::from_secs(timestamp(SystemTime::now()));
    let mut accounts = Vec::new();
    // 三个账号的短窗口与周窗口顺序相反，确保选择的是配置的窗口而非最早时间
    for (id, hour, day) in [("acct_one", 1, 2), ("acct_two", 2, 3), ("acct_three", 3, 1)] {
        accounts.push(persist_snapshot(&store, id, now, json!({
            "primary_window": {"used_percent":10,"limit_window_seconds":18000,"reset_at":timestamp(now) + hour * 3600u64},
            "secondary_window": {"used_percent":10,"limit_window_seconds":604800,"reset_at":timestamp(now) + day * 86400u64}
        })).await);
    }
    let service = quota_service(&store);
    service.prepare_scheduling(&accounts).await;
    let candidates = accounts
        .into_iter()
        .map(|account| AccountCandidate {
            planned_weekly_reset: None,
            signals: AccountRuntimeSignals {
                in_flight: 0,
                recent_requests: 0,
                last_started_at: None,
                quota_reset_at: None,
                shift_usage: None,
                quota_reset_windows: None,
                quota_remaining_rank: None,
                rate_limited_until: None,
                failure_rate_basis_points: None,
                first_output_latency_ms: None,
            }
            .with_provider_quota(service.scheduling_signals(&account)),
            account,
        })
        .collect::<Vec<_>>();
    let mut config = json!({"loadWeight":0,"quotaWeight":0,"healthWeight":0,"latencyWeight":0,"resetWeight":1,"queueWeight":0,"preferHigherWeight":false});
    let policy = |strategy, config: &Value| {
        AccountSelectionPolicy::new(
            strategy,
            NonZeroU32::new(3).unwrap(),
            Duration::from_secs(60),
        )
        .with_smart_scheduling(serde_json::from_value(config.clone()).unwrap())
    };
    let mut context = AccountSelectionContext {
        policy: policy(RotationStrategy::Smart, &config),
        now,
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
    };
    let selected = |pool: &[AccountCandidate], context: &AccountSelectionContext| {
        AccountSelector
            .select(pool, context)
            .unwrap()
            .candidate()
            .account
            .id()
            .as_str()
            .to_owned()
    };
    config["resetWindowWeights"] = json!({"fiveHour":1,"weekly":0,"monthly":0});
    context.policy = policy(RotationStrategy::Smart, &config);
    assert_eq!(selected(&candidates, &context), "acct_one");
    config["resetWindowWeights"] = json!({"fiveHour":0,"weekly":1,"monthly":0});
    context.policy = policy(RotationStrategy::Smart, &config);
    assert_eq!(selected(&candidates, &context), "acct_three");
    let trace = gateway_core::diagnostics::TraceContext::new("req_weekly");
    trace.account_selection(&candidates, &context, None);
    let snapshot = trace.snapshot().unwrap();
    let data = &snapshot["events"][0]["data"];
    for (candidate, expected) in
        data["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .zip([1.0 / 3.0, 0.25, 0.5])
    {
        assert!((candidate["smartScore"].as_f64().unwrap() - expected).abs() < 1e-10);
    }
    assert!(1.0 / 3.0 - 0.25 > data["smartScoreTolerance"].as_f64().unwrap());
    context.round_robin_cursor = 1;
    assert_eq!(selected(&candidates[..2], &context), "acct_one");
    context.policy = policy(RotationStrategy::QuotaResetPriority, &config);
    assert_eq!(selected(&candidates, &context), "acct_one");
}
