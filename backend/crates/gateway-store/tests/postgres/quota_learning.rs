use chrono::{Duration, Utc};
use gateway_admin::{
    model::quota_learning::{
        MONITOR_LEARNING_PREFIX, QuotaLearningObservation, QuotaLearningSource,
    },
    ports::store::AccountStore,
};

use super::{TestDatabase, admin_account_store};

#[tokio::test]
async fn quota_learning_waits_for_twenty_points_and_has_no_minimum_dollar_cost() {
    let Some(database) = TestDatabase::create("learning_twenty_points").await else {
        return;
    };
    let id = "acct_twenty";
    seed_account(&database.pool, id).await;
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    for (percent, cost) in [(0.0, 0.0), (10.0, 1.0), (19.99, 1.5)] {
        let result = store
            .record_quota_learning(&[observation(id, reset, percent, cost)])
            .await
            .unwrap();
        assert_eq!(result[0].source, QuotaLearningSource::Learning);
    }
    let result = store
        .record_quota_learning(&[observation(id, reset, 20.0, 2.0)])
        .await
        .unwrap();
    assert_eq!(result[0].effective_limit_usd, Some(10.0));
    let id = "acct_small_cost";
    seed_account(&database.pool, id).await;
    store
        .record_quota_learning(&[observation(id, reset, 80.0, 0.0)])
        .await
        .unwrap();
    let result = store
        .record_quota_learning(&[observation(id, reset, 100.0, 0.2)])
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Personal);
    assert_eq!(result[0].effective_limit_usd, Some(1.0));
    database.close().await;
}

#[tokio::test]
async fn quota_learning_updates_the_same_sample_continuously_after_twenty_points() {
    let Some(database) = TestDatabase::create("learning_continuous_twenty").await else {
        return;
    };
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    for id in ["acct_continuous", "acct_reference"] {
        seed_account(&database.pool, id).await;
    }
    store
        .record_quota_learning(&[observation("acct_continuous", reset, 0.0, 10.0)])
        .await
        .unwrap();
    for (percent, cost, expected) in [
        (20.0, 30.0, 100.0),
        (40.0, 70.0, 150.0),
        (80.0, 170.0, 200.0),
        (90.0, 235.0, 250.0),
    ] {
        let input = observation("acct_continuous", reset, percent, cost);
        let result = store
            .record_quota_learning(std::slice::from_ref(&input))
            .await
            .unwrap();
        assert_eq!(result[0].source, QuotaLearningSource::Personal);
        assert_eq!(result[0].effective_limit_usd, Some(expected));
        assert_eq!(result[0].sample_count, 1);
        let reference = store
            .load_quota_learning_plan_estimates(&[observation_without_cost(
                "acct_reference",
                reset,
                10.0,
            )])
            .await
            .unwrap();
        assert_eq!(reference[0].effective_limit_usd, Some(expected));
        assert_eq!(reference[0].source, QuotaLearningSource::PlanAverage);
        let before: serde_json::Value = sqlx::query_scalar(
            "select jsonb_agg(to_jsonb(s) order by id) from quota_learning_plan_samples s",
        )
        .fetch_one(&database.pool)
        .await
        .unwrap();
        store
            .record_quota_learning(std::slice::from_ref(&input))
            .await
            .unwrap();
        let mut unchanged = input;
        unchanged.observed_at = Utc::now();
        store.record_quota_learning(&[unchanged]).await.unwrap();
        let after: serde_json::Value = sqlx::query_scalar(
            "select jsonb_agg(to_jsonb(s) order by id) from quota_learning_plan_samples s",
        )
        .fetch_one(&database.pool)
        .await
        .unwrap();
        assert_eq!(before, after, "unchanged samples must not be rewritten");
    }
    database.close().await;
}

#[tokio::test]
async fn quota_learning_rereads_same_round_plan_reference_without_writing_recipient_state() {
    let Some(database) = TestDatabase::create("quota_learning_same_round").await else {
        return;
    };
    for id in ["acct_new", "acct_donor"] {
        seed_account(&database.pool, id).await;
    }
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    store
        .record_quota_learning(&[observation("acct_donor", reset, 0.0, 0.0)])
        .await
        .unwrap();
    let recipient = observation("acct_new", reset, 0.0, 0.0);
    let first = store
        .record_quota_learning(std::slice::from_ref(&recipient))
        .await
        .unwrap();
    assert_eq!(first[0].source, QuotaLearningSource::Learning);
    let before: serde_json::Value = sqlx::query_scalar(
        "select to_jsonb(q) from quota_learning_accounts q where provider_account_id = 'acct_new'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    store
        .record_quota_learning(&[observation("acct_donor", reset, 80.0, 96.0)])
        .await
        .unwrap();
    let mut other_plan = recipient.clone();
    other_plan.plan_type = "pro".to_owned();
    let mut other_window = recipient.clone();
    other_window.window_minutes = 300;
    let references = store
        .load_quota_learning_plan_estimates(&[recipient, other_plan, other_window])
        .await
        .unwrap();
    assert_eq!(references[0].effective_limit_usd, Some(120.0));
    assert_eq!(references[0].source, QuotaLearningSource::PlanAverage);
    assert_eq!(references[0].sample_count, 1);
    assert_eq!(references[1].effective_limit_usd, None);
    assert_eq!(references[2].effective_limit_usd, None);
    let after: serde_json::Value = sqlx::query_scalar(
        "select to_jsonb(q) from quota_learning_accounts q where provider_account_id = 'acct_new'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(before, after);
    let samples: i64 = sqlx::query_scalar("select count(*) from quota_learning_plan_samples")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(samples, 1);
    database.close().await;
}

#[tokio::test]
async fn monitor_learning_isolates_legacy_state_and_retains_reference_for_paid_zero_percent() {
    let Some(database) = TestDatabase::create("monitor_learning_namespace").await else {
        return;
    };
    let id = "acct_monitor_donor";
    seed_account(&database.pool, id).await;
    let store = admin_account_store(&database.pool);
    let now = Utc::now();
    let reset = now + Duration::days(6);
    // Historical v2 values were learned at 3pp; they must remain intact but never
    // qualify as v3 personal or pooled estimates after an upgrade.
    let legacy_key = "monitor-v2:weekly";
    sqlx::query("insert into quota_learning_accounts (provider_account_id, provider_kind, plan_type, window_key, window_minutes, baseline_cost_usd, baseline_percent, baseline_reset_at, bound_usd, bound_at, last_observed_at) values ($1,'openai','plus',$2,10080,0,0,$3,999,$4,$4)")
        .bind(id).bind(legacy_key).bind(reset).bind(now).execute(&database.pool).await.unwrap();
    sqlx::query("insert into quota_learning_plan_samples (provider_kind, plan_type, window_key, window_minutes, bound_usd, source_account_id, bound_at) values ('openai','plus',$1,10080,999,$2,$3)")
        .bind(legacy_key).bind(id).bind(now).execute(&database.pool).await.unwrap();
    let mut current = observation(id, reset, 0.0, 0.0);
    current.observed_at = now - Duration::minutes(2);
    let result = store
        .record_quota_learning(&[current.clone()])
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Learning);
    current.observed_at = now - Duration::minutes(1);
    current.used_percent = 80.0;
    current.observed_cost_usd = Some(96.0);
    let result = store
        .record_quota_learning(&[current.clone()])
        .await
        .unwrap();
    assert_eq!(result[0].effective_limit_usd, Some(120.0));
    assert_eq!(result[0].source, QuotaLearningSource::Personal);
    current.observed_at = Utc::now();
    current.reset_at += Duration::days(1);
    current.used_percent = 0.0;
    current.observed_cost_usd = Some(0.0);
    let result = store
        .record_quota_learning(&[current.clone()])
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::PlanAverage);
    let legacy: Option<f64> = sqlx::query_scalar("select bound_usd from quota_learning_accounts where provider_account_id = $1 and window_key = $2")
        .bind(id).bind(legacy_key).fetch_one(&database.pool).await.unwrap();
    assert_eq!(legacy, Some(999.0));
    sqlx::query("delete from provider_accounts where id = $1")
        .bind(id)
        .execute(&database.pool)
        .await
        .unwrap();
    seed_account(&database.pool, "acct_monitor_new").await;
    current.account_id = "acct_monitor_new".to_owned();
    for cost in [None, Some(0.0), Some(1.0), Some(8.0)] {
        current.observed_at = Utc::now();
        current.observed_cost_usd = cost;
        let result = admin_account_store(&database.pool)
            .record_quota_learning(&[current.clone()])
            .await
            .unwrap();
        assert_eq!(result[0].source, QuotaLearningSource::PlanAverage);
        assert_eq!(result[0].effective_limit_usd, Some(120.0));
        assert_eq!(result[0].sample_count, 1);
    }
    database.close().await;
}

async fn seed_account(pool: &sqlx::PgPool, id: &str) {
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, email, upstream_user_id, plan_type,
           authentication_kind, provider_credentials_json, credential_revision,
           has_refresh_token, enabled, credential_state, credential_observed_at,
           created_at, updated_at
         ) values (
           $1, 'openai', $1, null, $1 || '-user', 'plus',
           'oauth', '{}'::jsonb, 1, false, true, 'ready', now(), now(), now()
         )",
    )
    .bind(id)
    .execute(pool)
    .await
    .expect("seed learning account");
}

fn observation(
    account_id: &str,
    reset_at: chrono::DateTime<Utc>,
    percent: f64,
    cost: f64,
) -> QuotaLearningObservation {
    QuotaLearningObservation {
        account_id: account_id.to_owned(),
        provider_kind: "openai".to_owned(),
        plan_type: "Plus".to_owned(),
        window_key: format!("{MONITOR_LEARNING_PREFIX}weekly"),
        window_minutes: 10_080,
        used_percent: percent,
        reset_at,
        observed_at: Utc::now(),
        observed_cost_usd: Some(cost),
    }
}

fn observation_without_cost(
    account_id: &str,
    reset_at: chrono::DateTime<Utc>,
    percent: f64,
) -> QuotaLearningObservation {
    let mut result = observation(account_id, reset_at, percent, 0.0);
    result.observed_cost_usd = None;
    result
}

#[tokio::test]
async fn quota_learning_keeps_plan_average_after_account_deletion() {
    let Some(database) = TestDatabase::create("quota_learning").await else {
        return;
    };
    for id in ["acct_learn_a", "acct_learn_b", "acct_learn_c"] {
        seed_account(&database.pool, id).await;
    }
    let store = admin_account_store(&database.pool);
    let reset_at = Utc::now() + Duration::days(6);
    seed_account(&database.pool, "acct_learn_oldest").await;
    store
        .record_quota_learning(&[observation("acct_learn_oldest", reset_at, 0.0, 0.0)])
        .await
        .unwrap();
    store
        .record_quota_learning(&[observation("acct_learn_oldest", reset_at, 80.0, 40.0)])
        .await
        .unwrap();

    for (id, cost) in [
        ("acct_learn_a", 80.0),
        ("acct_learn_b", 96.0),
        ("acct_learn_c", 120.0),
    ] {
        store
            .record_quota_learning(&[observation(id, reset_at, 10.0, 0.0)])
            .await
            .expect("record learning baseline");
        let result = store
            .record_quota_learning(&[observation(id, reset_at, 90.0, cost)])
            .await
            .expect("record learning binding");
        assert_eq!(result[0].source, QuotaLearningSource::Personal);
    }

    sqlx::query("delete from provider_accounts where id like 'acct_learn_%'")
        .execute(&database.pool)
        .await
        .expect("delete learning accounts");
    let sample_count: i64 = sqlx::query_scalar(
        "select count(*) from quota_learning_plan_samples
          where provider_kind = 'openai' and lower(plan_type) = 'plus'
            and window_key = 'monitor-v3:weekly'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("count retained plan samples");
    assert_eq!(sample_count, 3);
    let personal_count: i64 = sqlx::query_scalar("select count(*) from quota_learning_accounts")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(personal_count, 0);

    seed_account(&database.pool, "acct_learn_new").await;
    let result = admin_account_store(&database.pool)
        .record_quota_learning(&[observation_without_cost("acct_learn_new", reset_at, 20.0)])
        .await
        .expect("load plan average");
    assert_eq!(result[0].source, QuotaLearningSource::PlanAverage);
    assert_eq!(result[0].sample_count, 3);
    assert!((result[0].effective_limit_usd.unwrap() - 123.3333333333).abs() < 0.000001);

    database.close().await;
}

#[tokio::test]
async fn quota_learning_uses_increment_since_baseline_and_deduplicates_concurrent_reads() {
    let Some(database) = TestDatabase::create("learning_thresholds").await else {
        return;
    };
    let id = "acct_threshold";
    seed_account(&database.pool, id).await;
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    for (percent, cost) in [(80.0, 0.0), (90.0, 4.0), (99.99, 5.0)] {
        let estimate = store
            .record_quota_learning(&[observation(id, reset, percent, cost)])
            .await
            .unwrap();
        assert_eq!(estimate[0].source, QuotaLearningSource::Learning);
    }
    let observations = [observation(id, reset, 100.0, 40.0)];
    let (first, second) = tokio::join!(
        store.record_quota_learning(&observations),
        store.record_quota_learning(&observations),
    );
    for result in [first.unwrap(), second.unwrap()] {
        assert_eq!(result[0].effective_limit_usd, Some(200.0));
        assert_eq!(result[0].source, QuotaLearningSource::Personal);
        assert_eq!(result[0].sample_count, 1);
    }
    let rows: i64 = sqlx::query_scalar("select count(*) from quota_learning_plan_samples")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    let before: chrono::DateTime<Utc> =
        sqlx::query_scalar("select updated_at from quota_learning_accounts")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    store.record_quota_learning(&observations).await.unwrap();
    let after: chrono::DateTime<Utc> =
        sqlx::query_scalar("select updated_at from quota_learning_accounts")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(before, after, "duplicate snapshots must not rewrite state");
    database.close().await;
}

#[tokio::test]
async fn quota_learning_new_plans_and_window_durations_are_dynamic_and_isolated() {
    let Some(database) = TestDatabase::create("learning_new_plan").await else {
        return;
    };
    for id in ["acct_future", "acct_future_new", "acct_other"] {
        seed_account(&database.pool, id).await;
    }
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    let mut baseline = observation("acct_future", reset, 20.0, 0.0);
    baseline.plan_type = "  Future-Pro_2027  ".to_owned();
    store
        .record_quota_learning(&[baseline.clone()])
        .await
        .unwrap();
    let mut bound = baseline.clone();
    bound.observed_at = Utc::now();
    bound.used_percent = 100.0;
    bound.observed_cost_usd = Some(96.0);
    store.record_quota_learning(&[bound]).await.unwrap();

    let mut inherited = baseline.clone();
    inherited.account_id = "acct_future_new".to_owned();
    inherited.plan_type = "future-pro_2027".to_owned();
    inherited.observed_at = Utc::now();
    inherited.observed_cost_usd = None;
    let result = store
        .record_quota_learning(&[inherited.clone()])
        .await
        .unwrap();
    assert_eq!(result[0].effective_limit_usd, Some(120.0));
    assert_eq!(result[0].source, QuotaLearningSource::PlanAverage);
    assert_eq!(result[0].sample_count, 1);

    for (provider, plan, minutes) in [
        ("openai", "plus", 10_080),
        ("other-provider", "future-pro_2027", 10_080),
        ("openai", "future-pro_2027", 20_160),
    ] {
        let mut other = inherited.clone();
        other.account_id = "acct_other".to_owned();
        other.provider_kind = provider.to_owned();
        other.plan_type = plan.to_owned();
        other.window_minutes = minutes;
        other.observed_at = Utc::now();
        let result = store.record_quota_learning(&[other]).await.unwrap();
        assert_eq!(result[0].effective_limit_usd, None);
        assert_eq!(result[0].sample_count, 0);
    }
    for plan in ["", " ", " Unknown "] {
        inherited.plan_type = plan.to_owned();
        assert!(
            store
                .record_quota_learning(&[inherited.clone()])
                .await
                .unwrap()
                .is_empty()
        );
    }
    database.close().await;
}

#[tokio::test]
async fn quota_learning_normal_rollover_keeps_binding_and_refreshes_baseline() {
    let Some(database) = TestDatabase::create("learning_rollover").await else {
        return;
    };
    let id = "acct_rollover";
    seed_account(&database.pool, id).await;
    let store = admin_account_store(&database.pool);
    let now = Utc::now();
    let old_reset = now - Duration::hours(1);
    let mut baseline = observation(id, old_reset, 20.0, 0.0);
    baseline.observed_at = now - Duration::hours(3);
    store
        .record_quota_learning(&[baseline.clone()])
        .await
        .unwrap();
    baseline.used_percent = 100.0;
    baseline.observed_cost_usd = Some(80.0);
    baseline.observed_at = now - Duration::hours(2);
    store.record_quota_learning(&[baseline]).await.unwrap();
    let current = observation(id, old_reset + Duration::days(7), 0.0, 0.0);
    let result = store.record_quota_learning(&[current]).await.unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Personal);
    assert_eq!(result[0].effective_limit_usd, Some(100.0));
    assert_eq!(result[0].sample_count, 1);
    let (cost, percent): (Option<f64>, f64) =
        sqlx::query_as("select baseline_cost_usd, baseline_percent from quota_learning_accounts")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!((cost, percent), (Some(0.0), 0.0));
    database.close().await;
}

#[tokio::test]
async fn quota_learning_early_reset_relearns_all_windows_and_preserves_plan_samples() {
    let Some(database) = TestDatabase::create("learning_reset").await else {
        return;
    };
    let id = "acct_reset";
    seed_account(&database.pool, id).await;
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    let windows = |percent, cost| {
        let weekly = observation(id, reset, percent, cost);
        let mut short = weekly.clone();
        short.window_key = format!("{MONITOR_LEARNING_PREFIX}primary");
        short.window_minutes = 300;
        short.reset_at = Utc::now() + Duration::hours(4);
        [weekly, short]
    };
    store
        .record_quota_learning(&windows(20.0, 0.0))
        .await
        .unwrap();
    for index in [0, 1] {
        store
            .record_quota_learning(&[windows(100.0, 80.0)[index].clone()])
            .await
            .unwrap();
    }
    let mut reset_observations = windows(0.0, 5.0);
    for item in &mut reset_observations {
        item.observed_cost_usd = None;
    }
    let result = store
        .record_quota_learning(&reset_observations)
        .await
        .unwrap();
    assert!(
        result
            .iter()
            .all(|item| item.source == QuotaLearningSource::PlanAverage)
    );
    assert!(
        result
            .iter()
            .all(|item| item.effective_limit_usd == Some(100.0))
    );
    let personal: i64 = sqlx::query_scalar(
        "select count(*) from quota_learning_accounts where bound_usd is not null",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(personal, 0);

    store
        .record_quota_learning(&windows(0.0, 5.0))
        .await
        .unwrap();
    for index in [0, 1] {
        let result = store
            .record_quota_learning(&[windows(80.0, 165.0)[index].clone()])
            .await
            .unwrap();
        assert_eq!(result[0].source, QuotaLearningSource::Personal);
        assert_eq!(result[0].effective_limit_usd, Some(200.0));
        assert_eq!(result[0].sample_count, 1);
    }
    database.close().await;
}

#[tokio::test]
async fn quota_learning_changed_plan_without_cost_does_not_reuse_old_personal_binding() {
    let Some(database) = TestDatabase::create("learning_plan_change").await else {
        return;
    };
    let id = "acct_plan_change";
    seed_account(&database.pool, id).await;
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    store
        .record_quota_learning(&[observation(id, reset, 20.0, 0.0)])
        .await
        .unwrap();
    let bound = observation(id, reset, 100.0, 80.0);
    store
        .record_quota_learning(std::slice::from_ref(&bound))
        .await
        .unwrap();
    let mut changed = observation_without_cost(id, reset, 25.0);
    changed.plan_type = "future-business".to_owned();
    let result = store
        .record_quota_learning(&[changed.clone()])
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Learning);
    assert_eq!(result[0].effective_limit_usd, None);
    let mut late_other_window = bound.clone();
    late_other_window.window_key = format!("{MONITOR_LEARNING_PREFIX}primary");
    late_other_window.window_minutes = 300;
    let stale = store
        .record_quota_learning(&[bound, late_other_window.clone()])
        .await
        .unwrap();
    assert!(stale.is_empty());
    late_other_window.observed_at = changed.observed_at;
    assert!(
        store
            .record_quota_learning(&[late_other_window])
            .await
            .unwrap()
            .is_empty()
    );
    let plan: String = sqlx::query_scalar("select plan_type from quota_learning_accounts")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(plan, "future-business");
    let sample_plan: String =
        sqlx::query_scalar("select plan_type from quota_learning_plan_samples")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(sample_plan, "Plus");
    database.close().await;
}

#[tokio::test]
async fn quota_learning_excludes_late_imports_but_allows_references_and_next_cycle() {
    let Some(database) = TestDatabase::create("learning_late_import").await else {
        return;
    };
    let now = Utc::now();
    let old_reset = now - Duration::hours(1);
    let store = admin_account_store(&database.pool);
    for id in ["acct_late", "acct_donor"] {
        seed_account(&database.pool, id).await;
    }
    let historical = |id: &str, percent, cost, hours| {
        let mut observation = observation(id, old_reset, percent, cost);
        observation.observed_at = now - Duration::hours(hours);
        observation
    };
    for input in [
        historical("acct_late", 80.01, 10.0, 5),
        historical("acct_late", 100.0, 90.0, 4),
    ] {
        let result = store.record_quota_learning(&[input]).await.unwrap();
        assert_eq!(result[0].source, QuotaLearningSource::Learning);
    }
    for input in [
        historical("acct_donor", 0.0, 0.0, 5),
        historical("acct_donor", 80.0, 80.0, 4),
    ] {
        store.record_quota_learning(&[input]).await.unwrap();
    }
    let result = store
        .record_quota_learning(&[historical("acct_late", 100.0, 100.0, 3)])
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::PlanAverage);
    assert_eq!(result[0].effective_limit_usd, Some(100.0));
    let count: i64 = sqlx::query_scalar(
        "select count(*) from quota_learning_plan_samples where source_account_id = 'acct_late'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        count, 0,
        "inherited and late-import values cannot become donors"
    );
    let new_reset = old_reset + Duration::days(7);
    store
        .record_quota_learning(&[observation("acct_late", new_reset, 0.0, 0.0)])
        .await
        .unwrap();
    let result = store
        .record_quota_learning(&[observation("acct_late", new_reset, 80.0, 120.0)])
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Personal);
    assert_eq!(result[0].effective_limit_usd, Some(150.0));
    database.close().await;
}

#[tokio::test]
async fn quota_learning_updates_capacity_without_duplicating_samples_or_reusing_old_observations() {
    let Some(database) = TestDatabase::create("learning_dynamic").await else {
        return;
    };
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    for id in ["acct_a", "acct_b", "acct_c", "acct_d", "acct_recipient"] {
        seed_account(&database.pool, id).await;
    }
    for (id, cost, expected, count) in [
        ("acct_a", 80.0, 100.0, 1),
        ("acct_b", 160.0, 150.0, 2),
        ("acct_c", 240.0, 200.0, 3),
        ("acct_d", 320.0, 300.0, 3),
    ] {
        store
            .record_quota_learning(&[observation(id, reset, 0.0, 0.0)])
            .await
            .unwrap();
        store
            .record_quota_learning(&[observation(id, reset, 80.0, cost)])
            .await
            .unwrap();
        let result = store
            .record_quota_learning(&[observation("acct_recipient", reset, 50.0, 0.0)])
            .await
            .unwrap();
        assert_eq!(result[0].source, QuotaLearningSource::PlanAverage);
        assert_eq!(result[0].effective_limit_usd, Some(expected));
        assert_eq!(result[0].sample_count, count);
    }
    let updated = observation("acct_d", reset, 90.0, 450.0);
    let result = store
        .record_quota_learning(std::slice::from_ref(&updated))
        .await
        .unwrap();
    assert_eq!(result[0].effective_limit_usd, Some(500.0));
    let before: serde_json::Value = sqlx::query_scalar(
        "select jsonb_agg(to_jsonb(s) order by id) from quota_learning_plan_samples s",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    store
        .record_quota_learning(std::slice::from_ref(&updated))
        .await
        .unwrap();
    let mut same_values = updated.clone();
    same_values.observed_at = Utc::now();
    store.record_quota_learning(&[same_values]).await.unwrap();
    let mut stale = updated.clone();
    stale.observed_at -= Duration::minutes(1);
    stale.observed_cost_usd = Some(9999.0);
    assert!(
        store
            .record_quota_learning(&[stale])
            .await
            .unwrap()
            .is_empty()
    );
    let after: serde_json::Value = sqlx::query_scalar(
        "select jsonb_agg(to_jsonb(s) order by id) from quota_learning_plan_samples s",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(before, after);
    let references = store
        .load_quota_learning_plan_estimates(&[observation("acct_recipient", reset, 50.0, 0.0)])
        .await
        .unwrap();
    assert!((references[0].effective_limit_usd.unwrap() - 1000.0 / 3.0).abs() < 1e-8);
    assert_eq!(references[0].sample_count, 3);
    database.close().await;
}

#[tokio::test]
async fn quota_learning_selects_greater_progress_with_separate_window_costs_and_reuses_after_reset()
{
    let Some(database) = TestDatabase::create("learning_selected_window").await else {
        return;
    };
    let store = admin_account_store(&database.pool);
    let id = "acct_windows";
    seed_account(&database.pool, id).await;
    let now = Utc::now();
    let week_reset = now + Duration::days(6);
    let short_reset = now - Duration::minutes(1);
    let windows = |week_percent, short_percent, week_cost, short_cost, minutes| {
        let mut week = observation(id, week_reset, week_percent, week_cost);
        week.observed_at = now - Duration::minutes(minutes);
        let mut short = observation(id, short_reset, short_percent, short_cost);
        short.observed_at = week.observed_at;
        short.window_key = format!("{MONITOR_LEARNING_PREFIX}short");
        short.window_minutes = 300;
        [week, short]
    };
    store
        .record_quota_learning(&windows(0.0, 0.0, 50.0, 0.0, 4))
        .await
        .unwrap();
    let result = store
        .record_quota_learning(&windows(10.0, 20.0, 75.0, 4.0, 3))
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Learning);
    assert_eq!(result[1].effective_limit_usd, Some(20.0));
    let result = store
        .record_quota_learning(&windows(20.0, 30.0, 100.0, 9.0, 2))
        .await
        .unwrap();
    assert_eq!(
        result[0].source,
        QuotaLearningSource::Learning,
        "only the larger eligible delta learns this time"
    );
    assert_eq!(result[1].effective_limit_usd, Some(30.0));
    let mut current = windows(20.0, 0.0, 100.0, 0.0, 0)[1].clone();
    current.reset_at = short_reset + Duration::hours(5);
    let result = store.record_quota_learning(&[current]).await.unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Personal);
    assert_eq!(result[0].effective_limit_usd, Some(30.0));
    assert_eq!(result[0].learning_progress_percent, Some(0.0));
    database.close().await;
}

#[tokio::test]
async fn quota_learning_unknown_or_zero_cost_does_not_create_capacity() {
    let Some(database) = TestDatabase::create("learning_unknown_cost").await else {
        return;
    };
    let store = admin_account_store(&database.pool);
    let reset = Utc::now() + Duration::days(6);
    for id in ["acct_unknown", "acct_zero"] {
        seed_account(&database.pool, id).await;
    }
    for (percent, cost) in [(0.0, None), (80.0, Some(1.0)), (99.99, Some(2.0))] {
        let mut input = observation_without_cost("acct_unknown", reset, percent);
        input.observed_cost_usd = cost;
        let result = store.record_quota_learning(&[input]).await.unwrap();
        assert_eq!(result[0].source, QuotaLearningSource::Learning);
    }
    // Missing initial cost delays the baseline until 80%, then a full 20pp is required.
    let result = store
        .record_quota_learning(&[observation("acct_unknown", reset, 100.0, 3.0)])
        .await
        .unwrap();
    assert_eq!(result[0].source, QuotaLearningSource::Personal);
    assert_eq!(result[0].effective_limit_usd, Some(10.0));
    for percent in [0.0, 80.0, 100.0] {
        let result = store
            .record_quota_learning(&[observation("acct_zero", reset, percent, 0.0)])
            .await
            .unwrap();
        assert_ne!(result[0].source, QuotaLearningSource::Personal);
    }
    let zero_samples: i64 = sqlx::query_scalar(
        "select count(*) from quota_learning_plan_samples where source_account_id = 'acct_zero'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        zero_samples, 0,
        "zero cost must never produce a learning sample"
    );
    database.close().await;
}
