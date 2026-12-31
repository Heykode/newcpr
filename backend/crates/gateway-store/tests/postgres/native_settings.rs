//! 原生平台升级保留旧值，设置与画像同事务提交，价格和密钥轮换不制造草稿冲突。
use gateway_core::{
    account::OpaqueProviderData, provider_ports::ProviderUserAgentOverride, routing::ProviderKind,
};
use gateway_store::postgres::{
    ControlPlaneRepository, PgControlPlaneRepository, PgRuntimeSnapshotRepository,
    RuntimeSnapshotRepository,
};
use serde_json::{Value, json};

use super::{TestDatabase, runtime_settings::settings_replacement};

fn expect_runtime_upgrade_defaults(settings: &mut Value) {
    let mode = settings
        .as_object_mut()
        .unwrap()
        .remove("account_affinity")
        .unwrap();
    assert_eq!(mode, "preferred");
    settings["account_affinity_json"] = json!({"mode": mode});
    settings["require_codex_client"] = json!(false);
    settings["migrate_session_on_account_loss"] = json!(true);
    settings["session_error_protection_json"] =
        json!(gateway_core::account::SessionErrorProtection::default());
    settings["session_error_protection_revision"] = json!(1);
    // 0132、0133 保持单机未绑定、全局不限频，保留原有请求设置。
    settings["cluster_id"] = Value::Null;
    settings["cluster_timezone"] = Value::Null;
    settings["coordination_generation"] = Value::Null;
    settings["coordination_initialized"] = json!(false);
    settings["max_rpm_per_account"] = json!(0);
    settings["openai_request_settings_json"]["correlationScope"] = json!("client_account");
}

#[tokio::test]
async fn session_settings_upgrade_preserves_all_existing_runtime_fields() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 127)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("session_upgrade", &old).await else {
        return;
    };
    sqlx::query("update runtime_settings set config_revision=57,account_affinity='preferred',session_affinity_ttl_hours=37,max_concurrent_per_account=50 where id=1")
        .execute(&db.pool).await.unwrap();
    let read = || {
        sqlx::query_scalar::<_, Value>("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&db.pool)
    };
    let mut expected = read().await.unwrap();
    expect_runtime_upgrade_defaults(&mut expected);
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    assert_eq!(read().await.unwrap(), expected);
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    assert_eq!(read().await.unwrap(), expected);
    db.close().await;
}

#[tokio::test]
async fn native_upgrade_preserves_every_existing_setting_and_defaults_sharing_off() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 100)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    // This invariant belongs to the 0101/0102 native-platform upgrade.
    // Current runtime reads below use the latest schema after this assertion.
    let native_upgrade = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 102)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for mode in ["strict", "preferred", "relaxed"] {
        let Some(db) = TestDatabase::create_with_migrator("native_upgrade", &old).await else {
            return;
        };
        sqlx::query("update runtime_settings set config_revision=41,openai_account_affinity=$1,openai_session_binding_ttl_hours=37,refresh_margin_seconds=245,request_interval_ms=180")
            .bind(mode).execute(&db.pool).await.unwrap();
        sqlx::query("insert into client_api_keys(id,name,key,enabled,max_concurrency,requests_per_minute,created_at,updated_at) values ('key_upgrade','Upgrade fixture',$1,true,0,0,now(),now())")
            .bind(format!("sk_{}", "u".repeat(43))).execute(&db.pool).await.unwrap();
        let before: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        let key_before: Value =
            sqlx::query_scalar("select to_jsonb(k) from client_api_keys k where id='key_upgrade'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        native_upgrade.run(&db.pool).await.unwrap();
        let after: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        let mut expected = before;
        let fields = expected.as_object_mut().unwrap();
        let affinity = fields.remove("openai_account_affinity").unwrap();
        let ttl = fields.remove("openai_session_binding_ttl_hours").unwrap();
        fields.insert("account_affinity".into(), affinity);
        fields.insert("session_affinity_ttl_hours".into(), ttl);
        fields.insert("settings_revision".into(), json!(41));
        fields.insert(
            "codex_privacy_policy_json".into(),
            json!({"enabled":false,"onError":"skip_rule","rules":[]}),
        );
        fields.insert("pricing_overrides_json".into(), json!({}));
        fields.insert("pricing_synced_json".into(), json!({}));
        fields.insert("pricing_synced_at".into(), Value::Null);
        assert_eq!(after, expected);
        let mut key_after: Value =
            sqlx::query_scalar("select to_jsonb(k) from client_api_keys k where id='key_upgrade'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(
            key_after
                .as_object_mut()
                .unwrap()
                .remove("peer_sharing_json"),
            Some(json!({"enabled":false,"sharePool":false,"shareQuota":false,"sharePlans":false}))
        );
        assert_eq!(key_after, key_before);
        native_upgrade.run(&db.pool).await.unwrap();
        let repeated: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(repeated, after);
        super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
        let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
            .load_runtime_snapshot()
            .await
            .unwrap();
        assert_eq!(
            snapshot.settings.account_affinity.as_str(),
            if mode == "relaxed" { "strict" } else { mode }
        );
        assert_eq!(snapshot.settings.session_affinity_ttl_hours, 37);
        db.close().await;
    }
}

fn profile(marker: &str) -> OpaqueProviderData {
    OpaqueProviderData::new(json!({"marker":marker}).as_object().unwrap().clone())
}

#[tokio::test]
async fn privacy_and_three_profiles_commit_atomically_and_legacy_identity_uses_same_revision() {
    let Some(db) = TestDatabase::create("native_settings").await else {
        return;
    };
    let repository = PgControlPlaneRepository::new(db.pool.clone());
    let old = repository.load_control_plane().await.unwrap();
    let mut replacement = settings_replacement(old.settings.settings_revision, "native-save", 1200);
    replacement.settings.codex_privacy_policy = Some(
        serde_json::from_value(json!({"enabled":true,"onError":"reject_request","rules":[]}))
            .unwrap(),
    );
    for name in ["openai", "xai", "antigravity"] {
        replacement
            .settings
            .request_profile_updates
            .insert(ProviderKind::new(name).unwrap(), Some(profile(name)));
    }
    let saved = repository.replace_control_plane(replacement).await.unwrap();
    assert_eq!(
        saved.settings.settings_revision,
        saved.settings.config_revision
    );
    let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert!(snapshot.settings.codex_privacy_policy.enabled);
    for name in ["openai", "xai", "antigravity"] {
        let provider = ProviderKind::new(name).unwrap();
        assert_eq!(
            snapshot.settings.request_profiles.get(&provider),
            Some(&profile(name))
        );
        assert_eq!(
            repository
                .load_user_agent_override(&provider)
                .await
                .unwrap(),
            ProviderUserAgentOverride::Configuration {
                document: profile(name)
            }
        );
    }
    assert!(
        repository
            .replace_control_plane(settings_replacement(
                old.settings.settings_revision,
                "stale-settings",
                500
            ))
            .await
            .is_err()
    );
    let draft = settings_replacement(saved.settings.settings_revision, "after-key-rotation", 1200);
    let audit = settings_replacement(saved.settings.settings_revision, "key-rotation", 1200).audit;
    repository
        .replace_admin_api_key(Some("synthetic-new-admin-credential".into()), audit)
        .await
        .unwrap();
    let after_key = repository.load_control_plane().await.unwrap();
    assert_eq!(
        after_key.settings.settings_revision,
        saved.settings.settings_revision
    );
    let saved = repository.replace_control_plane(draft).await.unwrap();
    // Omitted policy and profile changes preserve the already saved values.
    assert_eq!(
        saved.settings.codex_privacy_policy,
        snapshot.settings.codex_privacy_policy
    );
    assert_eq!(
        saved.settings.request_profiles,
        snapshot.settings.request_profiles
    );
    let stale = settings_replacement(saved.settings.settings_revision, "stale-profile", 1200);
    let audit =
        settings_replacement(saved.settings.settings_revision, "legacy-profile", 1200).audit;
    repository
        .replace_user_agent_override(
            &ProviderKind::new("openai").unwrap(),
            ProviderUserAgentOverride::CustomAutoVersion {
                user_agent: "fixture-cli/0.0.0".into(),
            },
            audit,
        )
        .await
        .unwrap();
    assert!(repository.replace_control_plane(stale).await.is_err());
    let after_legacy = repository.load_control_plane().await.unwrap();
    assert!(
        !after_legacy
            .settings
            .request_profiles
            .contains_key(&ProviderKind::new("openai").unwrap())
    );
    assert_eq!(after_legacy.settings.request_profiles.len(), 2);
    db.close().await;
}

#[tokio::test]
async fn admin_authentication_observes_key_rotation_and_revocation_immediately() {
    use gateway_admin::model::{MutationActor, MutationContext, settings::AdminApiKey};

    let Some((db, bundle)) = super::pricing::pricing_store("admin_key").await else {
        return;
    };
    let auth = bundle.admin_ports().auth();
    let settings = bundle.admin_ports().settings();
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "key-rotation".into(),
    };
    assert!(auth.load_admin_api_key().await.unwrap().is_none());
    for value in ["first-test-key", "second-test-key"] {
        settings
            .replace_admin_api_key(AdminApiKey::new(value), &context)
            .await
            .unwrap();
        assert!(settings.admin_api_key_exists().await.unwrap());
        let key = auth.load_admin_api_key().await.unwrap().unwrap();
        assert!(key.expose_for_auth() == value);
    }
    settings.delete_admin_api_key(&context).await.unwrap();
    assert!(!settings.admin_api_key_exists().await.unwrap());
    assert!(auth.load_admin_api_key().await.unwrap().is_none());
    drop(auth);
    drop(settings);
    drop(bundle);
    db.close().await;
}

#[tokio::test]
async fn audit_failure_rolls_back_privacy_profiles_prices_and_both_revisions() {
    use gateway_admin::model::{
        MutationActor, MutationContext,
        pricing::{PricingChange, UpdatePricing},
    };
    let Some((db, bundle)) = super::pricing::pricing_store("native_rollback").await else {
        return;
    };
    let repository = PgControlPlaneRepository::new(db.pool.clone());
    let before = repository.load_control_plane().await.unwrap();
    let settings_before: Value =
        sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    sqlx::raw_sql("create function reject_native_audit() returns trigger language plpgsql as $$ begin raise exception 'synthetic audit failure'; end $$; create trigger reject_native_audit before insert on admin_audit_events for each row execute function reject_native_audit()")
        .execute(&db.pool).await.unwrap();
    let mut update = settings_replacement(before.settings.settings_revision, "failed-save", 1200);
    update.settings.codex_privacy_policy = Some(
        serde_json::from_value(json!({"enabled":true,"onError":"reject_request","rules":[]}))
            .unwrap(),
    );
    for name in ["openai", "xai", "antigravity"] {
        update
            .settings
            .request_profile_updates
            .insert(ProviderKind::new(name).unwrap(), Some(profile(name)));
    }
    assert!(repository.replace_control_plane(update).await.is_err());
    let settings = bundle.admin_ports().settings();
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "failed-price".into(),
    };
    assert!(settings.update_pricing(UpdatePricing { provider:"openai".into(),models:vec!["fixture-model".into()],change:PricingChange::Replace(serde_json::from_value(json!({"multiplierBps":12500,"bands":{"standard":{"input":"1","output":"2","cacheRead":"0","cacheWrite":"0"}}})).unwrap()) }, &context).await.is_err());
    let settings_after: Value =
        sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(settings_after, settings_before);
    let profiles: i64 = sqlx::query_scalar("select count(*) from provider_outbound_user_agents")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(profiles, 0);
    let audits: i64 = sqlx::query_scalar("select count(*) from admin_audit_events")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(audits, 0);
    drop(settings);
    drop(bundle);
    drop(repository);
    db.close().await;
}

#[tokio::test]
async fn prompt_rules_admin_adapter_preserves_omission_clears_explicitly_and_audits_only_field_names()
 {
    use gateway_admin::model::{
        MutationActor, MutationContext,
        settings::{ReplaceRuntimeSettings, RuntimeSettings},
    };
    fn command(s: RuntimeSettings) -> ReplaceRuntimeSettings {
        ReplaceRuntimeSettings {
            provider_settings: Default::default(),
            prompt_rewrite_rules: None,
            request_profile_updates: Default::default(),
            codex_privacy_policy: None,
            expected_revision: s.config_revision,
            turn_state_injection_enabled: None,
            turn_state_models: None,
            turn_state_probe_proxy_id: None,
            turn_state_probe_concurrency: None,
            responses_max_decompressed_body_bytes: None,
            account_affinity: None,
            session_affinity_ttl_hours: None,
            migrate_session_on_account_loss: None,
            require_codex_client: None,
            session_error_protection: None,
            model_mappings: s.model_mappings,
            refresh_margin_seconds: s.refresh_margin_seconds,
            refresh_concurrency: s.refresh_concurrency,
            max_concurrent_per_account: s.max_concurrent_per_account,
            max_rpm_per_account: s.max_rpm_per_account,
            overload_wait_action: gateway_core::settings::OverloadWaitAction::SwitchAccount,
            overload_retry_delays_seconds: vec![30, 60, 120],
            openai_guardian_reserved_concurrency: None,
            openai_request_settings: s.openai_request_settings,
            openai_websocket_pool: s.openai_websocket_pool,
            account_warmup_enabled: None,
            account_warmup_cron: None,
            account_warmup_model: None,
            codex_quota_overdraft_enabled: None,
            codex_quota_overdraft_probe_model: None,
            request_interval_ms: s.request_interval_ms,
            rotation_strategy: s.rotation_strategy,
            quota_reset_window_weights: s.quota_reset_window_weights,
            min_codex_desktop_version: s.min_codex_desktop_version,
            min_codex_cli_version: s.min_codex_cli_version,
            usage_retention_days: s.usage_retention_days,
            ops_event_retention_days: s.ops_event_retention_days,
            audit_retention_days: s.audit_retention_days,
            request_tuning: s.request_tuning,
        }
    }
    let Some((db, bundle)) = super::pricing::pricing_store("prompt_adapter").await else {
        return;
    };
    let settings = bundle.admin_ports().settings();
    let rules = serde_json::from_value(json!([{"name":"Fixture private title","providers":["openai"],"matchMode":"prefix","pattern":"Private marker","replacement":"Public replacement"}])).unwrap();
    for (step, supplied) in [Some(rules), None, Some(vec![])].into_iter().enumerate() {
        let before = settings.load_runtime_settings().await.unwrap();
        let mut update = command(before.clone());
        update.prompt_rewrite_rules = supplied.clone();
        let context = MutationContext {
            actor: MutationActor::System,
            request_id: format!("prompt-adapter-{step}"),
        };
        let saved = settings
            .replace_runtime_settings(update, &context)
            .await
            .unwrap();
        assert_eq!(
            saved.prompt_rewrite_rules,
            supplied.unwrap_or(before.prompt_rewrite_rules)
        );
        assert_eq!(saved.openai_websocket_pool, before.openai_websocket_pool);
        assert_eq!(
            saved.openai_request_settings,
            before.openai_request_settings
        );
        assert_eq!(
            saved.max_concurrent_per_account,
            before.max_concurrent_per_account
        );
        let fields: Vec<String> = sqlx::query_scalar(
            "select changed_fields from admin_audit_events where admin_request_id=$1",
        )
        .bind(&context.request_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            fields.contains(&"prompt_rewrite_rules_json".to_owned()),
            step != 1
        );
        let audit: Value = sqlx::query_scalar(
            "select to_jsonb(a) from admin_audit_events a where admin_request_id=$1",
        )
        .bind(&context.request_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert!(!audit.to_string().contains("Private marker"));
        assert!(!audit.to_string().contains("Fixture private title"));
    }
    drop(settings);
    drop(bundle);
    db.close().await;
}

#[tokio::test]
async fn schedule_upgrade_preserves_existing_rows_and_backfills_only_agy_deadlines() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 113)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("schedule_upgrade", &old).await else {
        return;
    };
    sqlx::query("update runtime_settings set account_affinity='preferred',session_affinity_ttl_hours=37,request_interval_ms=180")
        .execute(&db.pool).await.unwrap();
    for (id, provider) in [("upgrade_codex", "openai"), ("upgrade_agy", "antigravity")] {
        sqlx::query("insert into provider_accounts(id,provider_kind,name,upstream_user_id,authentication_kind,provider_credentials_json,has_refresh_token,credential_observed_at,created_at,updated_at,quota_access_state,quota_evidence,quota_access_observed_at) values($1,$2,$1,$1,'oauth','{}',false,now(),now(),now(),'exhausted','usage_limit_reached',now())")
            .bind(id).bind(provider).execute(&db.pool).await.unwrap();
    }
    let settings_before: Value =
        sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let accounts_before: Value =
        sqlx::query_scalar("select jsonb_agg(to_jsonb(a) order by id) from provider_accounts a")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    let mut settings_after: Value =
        sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        settings_after
            .as_object_mut()
            .unwrap()
            .remove("provider_settings_json"),
        Some(json!({}))
    );
    assert_eq!(
        settings_after
            .as_object_mut()
            .unwrap()
            .remove("account_schedule_policy"),
        Some(
            json!({"enabled":true,"offShiftSession":"keep","earlyFinish":false,"limitPercent":80})
        )
    );
    // 0118 补齐容差并推进设置修订号；第二次运行不能再改变这一行。
    let mut expected_settings = settings_before;
    let windows = &mut expected_settings["quota_reset_window_weights_json"];
    assert_eq!(*windows, json!({"fiveHour":0,"weekly":0,"monthly":0}));
    windows["toleranceMinutes"] = json!(0);
    let revision = expected_settings["config_revision"].as_u64().unwrap() + 1;
    expected_settings["config_revision"] = json!(revision);
    expected_settings["settings_revision"] = json!(revision);
    // 0125 只补齐过载动作和间隔，不推进原有设置修订号。
    expected_settings["overload_wait_action"] = json!("switch_account");
    expected_settings["overload_retry_delays_seconds"] = json!([30, 60, 120]);
    expect_runtime_upgrade_defaults(&mut expected_settings);
    let updated_at = |row: &Value| {
        chrono::DateTime::parse_from_rfc3339(row["updated_at"].as_str().unwrap()).unwrap()
    };
    assert!(updated_at(&settings_after) > updated_at(&expected_settings));
    expected_settings["updated_at"] = settings_after["updated_at"].clone();
    assert_eq!(settings_after, expected_settings);
    let accounts_after: Value = sqlx::query_scalar("select jsonb_agg(to_jsonb(a)-'quota_exhaustion_deadline' order by id) from provider_accounts a").fetch_one(&db.pool).await.unwrap();
    let mut expected_accounts = accounts_before;
    for account in expected_accounts.as_array_mut().unwrap() {
        // No quality history exists in this fixture, so 0115 adds an unknown result.
        assert!(
            account
                .as_object_mut()
                .unwrap()
                .insert("quality_last_definitive_status".into(), Value::Null)
                .is_none()
        );
        // 0116 adds an unset recovery marker without manufacturing a quota event.
        assert!(
            account
                .as_object_mut()
                .unwrap()
                .insert("quality_quota_recovered_at".into(), Value::Null)
                .is_none()
        );
        // 0120 versions both empty credential documents without changing their owners.
        assert_eq!(account["provider_credentials_json"], json!({}));
        account["provider_credentials_json"] = json!({"schema_version": 2});
        // 0131 must not infer a group limit from whole-account exhaustion alone.
        assert!(
            account
                .as_object_mut()
                .unwrap()
                .insert("quota_group_limited_until".into(), Value::Null)
                .is_none()
        );
        // 0133 让存量账号继承全局限频，而不是显式设为不限。
        assert!(
            account
                .as_object_mut()
                .unwrap()
                .insert("rpm_limit".into(), Value::Null)
                .is_none()
        );
    }
    assert_eq!(accounts_after, expected_accounts);
    let deadlines: Vec<(String,bool)> = sqlx::query_as("select id,case when provider_kind='antigravity' then quota_exhaustion_deadline=quota_access_observed_at+interval '5 minutes' else quota_exhaustion_deadline is null end from provider_accounts order by id").fetch_all(&db.pool).await.unwrap();
    assert_eq!(
        deadlines,
        vec![("upgrade_agy".into(), true), ("upgrade_codex".into(), true)]
    );
    let schedules: i64 = sqlx::query_scalar("select count(*) from account_schedules")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        schedules, 0,
        "existing accounts keep their scheduling until explicitly enrolled"
    );
    let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert_eq!(snapshot.settings.account_affinity.as_str(), "preferred");
    assert_eq!(snapshot.settings.session_affinity_ttl_hours, 37);
    db.close().await;
}
