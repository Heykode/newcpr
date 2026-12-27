use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use gateway_admin::model::settings::RequestTuningOverrides;
use gateway_core::settings::OverloadWaitAction;
use gateway_store::postgres::{
    AdminAuditActorKind, AdminAuditEvent, ControlPlaneReplacement, ControlPlaneRepository,
    PgControlPlaneRepository, PgRuntimeSettingsRepository, PgRuntimeSnapshotRepository,
    RuntimeSettingsRepository, RuntimeSettingsUpdate, RuntimeSnapshotRepository,
};
use serde_json::{Value, json};

use super::TestDatabase;

// Older migration preservation assertions stop before the explicit queue reset.
fn legacy_settings_migrator() -> sqlx::migrate::Migrator {
    sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 83)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    }
}

pub(super) fn settings_replacement(
    revision: gateway_store::Revision,
    id: &str,
    margin: u64,
) -> ControlPlaneReplacement {
    ControlPlaneReplacement {
        expected_revision: revision,
        settings: settings_with_margin(margin),
        audit: AdminAuditEvent {
            id: id.to_owned(),
            actor_kind: AdminAuditActorKind::System,
            actor_admin_user_id: None,
            actor_ref: "settings-test".to_owned(),
            admin_request_id: None,
            action: "settings.replace".to_owned(),
            entity_kind: "runtime_settings".to_owned(),
            entity_ref: "1".to_owned(),
            config_revision: None,
            changed_fields: vec!["refresh_margin_seconds".to_owned()],
            created_at: Utc::now(),
        },
    }
}

#[tokio::test]
async fn upstream_concurrency_defaults_preserve_saved_and_customized_settings() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 78)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for (revision, limit, guardian, tuning, change) in [
        (1_i64, 5_i64, 0_i64, Value::Null, true),
        (2, 5, 0, Value::Null, false),
        (1, 7, 0, Value::Null, false),
        (1, 5, 2, Value::Null, false),
        (1, 5, 0, json!({"accountBusyWaitEnabled":true}), false),
        (1, 5, 0, json!({"maxWaitingPerKey":12}), false),
        (
            1,
            5,
            0,
            json!({"accountBusyWaitStickyTimeoutSeconds":60}),
            false,
        ),
        (
            1,
            5,
            0,
            json!({"maxWaitingPerKey":0,"keyConcurrencyWaitTimeoutSeconds":30,"websocketMaxRetries":7}),
            true,
        ),
    ] {
        let Some(database) = TestDatabase::create_with_migrator("concurrency_defaults", &old).await
        else {
            return;
        };
        sqlx::query(
            "update runtime_settings set config_revision=$1,max_concurrent_per_account=$2,
                    openai_guardian_reserved_concurrency=$3,request_tuning_json=$4 where id=1",
        )
        .bind(revision)
        .bind(limit)
        .bind(guardian)
        .bind(if tuning.is_null() {
            None
        } else {
            Some(tuning.clone())
        })
        .execute(&database.pool)
        .await
        .unwrap();
        let before: Value = sqlx::query_scalar(
            "select to_jsonb(s) - 'disable_fast' from runtime_settings s where id=1",
        )
        .fetch_one(&database.pool)
        .await
        .unwrap();
        let migration_78 = sqlx::migrate::Migrator {
            migrations: super::TEST_MIGRATOR
                .iter()
                .filter(|migration| migration.version <= 78)
                .cloned()
                .collect::<Vec<_>>()
                .into(),
            ..sqlx::migrate::Migrator::DEFAULT
        };
        migration_78.run(&database.pool).await.unwrap();
        let after: Value = sqlx::query_scalar(
            "select to_jsonb(s) - 'disable_fast' from runtime_settings s where id=1",
        )
        .fetch_one(&database.pool)
        .await
        .unwrap();
        if change {
            assert_eq!(after["max_concurrent_per_account"], 3);
            assert_eq!(after["openai_guardian_reserved_concurrency"], 5);
            assert_eq!(after["request_tuning_json"]["maxWaitingPerKey"], 10);
            assert_eq!(
                after["request_tuning_json"]["accountBusyWaitStickyMaxWaiting"],
                10
            );
            assert_eq!(
                after["request_tuning_json"]["accountBusyWaitFallbackMaxWaiting"],
                10
            );
            assert_eq!(after["request_tuning_json"]["accountBusyWaitEnabled"], true);
            assert_eq!(
                after["request_tuning_json"]["accountBusyWaitStickyTimeoutSeconds"],
                30
            );
            assert_eq!(
                after["request_tuning_json"]["accountBusyWaitFallbackTimeoutSeconds"],
                30
            );
            for (key, value) in before.as_object().unwrap() {
                if ![
                    "max_concurrent_per_account",
                    "openai_guardian_reserved_concurrency",
                    "request_tuning_json",
                ]
                .contains(&key.as_str())
                {
                    assert_eq!(&after[key], value, "unrelated setting {key}");
                }
            }
            if tuning.get("websocketMaxRetries").is_some() {
                assert_eq!(after["request_tuning_json"]["websocketMaxRetries"], 7);
            }
        } else {
            assert_eq!(before, after);
        }
        database.close().await;
    }
}

#[tokio::test]
async fn fresh_concurrency_defaults_reach_runtime_snapshot() {
    let Some(database) = TestDatabase::create("fresh_concurrency_defaults").await else {
        return;
    };
    let settings = PgRuntimeSettingsRepository::new(database.pool.clone())
        .load_runtime_settings()
        .await
        .unwrap();
    assert_eq!(settings.max_concurrent_per_account, 3);
    assert_eq!(settings.openai_guardian_reserved_concurrency, 5);
    let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert_eq!(
        snapshot.settings.request_tuning.max_waiting_per_key,
        Some(10)
    );
    assert_eq!(
        snapshot.settings.request_tuning.account_busy_wait_enabled,
        Some(true)
    );
    assert_eq!(
        snapshot.settings.request_tuning.max_waiting_per_account,
        Some(10)
    );
    assert_eq!(
        snapshot
            .settings
            .request_tuning
            .account_concurrency_wait_timeout_seconds,
        Some(30)
    );
    assert_eq!(
        snapshot
            .settings
            .request_tuning
            .key_concurrency_wait_timeout_seconds,
        Some(30)
    );
    database.close().await;
}

#[tokio::test]
async fn request_profiles_upgrade_preserves_rows_and_accepts_compact_byte_limit() {
    use gateway_core::{
        account::OpaqueProviderData, provider_ports::ProviderUserAgentOverride,
        routing::ProviderKind,
    };
    let old = settings_migrator_through(118);
    let Some(db) = TestDatabase::create_with_migrator("profile_bytes", &old).await else {
        return;
    };
    sqlx::query(
        "insert into provider_outbound_user_agents
         (provider_kind,mode,custom_user_agent,configuration_json) values
         ('fixed','custom','exact UA',null),('auto','custom-auto-version','automatic UA',null),
         ('empty','default',null,null),('saved','configuration',null,'{\"client\":\"cli\"}')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let rows = "select to_jsonb(u) from provider_outbound_user_agents u order by provider_kind";
    let before: Vec<Value> = sqlx::query_scalar(rows).fetch_all(&db.pool).await.unwrap();
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    let after: Vec<Value> = sqlx::query_scalar(rows).fetch_all(&db.pool).await.unwrap();
    assert_eq!(before, after);

    let repository = PgControlPlaneRepository::new(db.pool.clone());
    let revision = repository
        .load_control_plane()
        .await
        .unwrap()
        .settings
        .settings_revision;
    let kind = ProviderKind::new("antigravity").unwrap();
    let document = |value: &Value| OpaqueProviderData::new(value.as_object().unwrap().clone());
    let prompt = document(&json!({
        "client":"cli","platform":"linux","versionMode":"latest","systemPrompt":"a".repeat(16384)
    }));
    let mut update = settings_replacement(revision, "prompt", 700);
    update
        .settings
        .request_profile_updates
        .insert(kind.clone(), Some(prompt.clone()));
    let saved = repository.replace_control_plane(update).await.unwrap();
    assert_eq!(saved.settings.request_profiles.get(&kind), Some(&prompt));

    // Do not subtract punctuation or spaces inside quoted keys and values.
    let mut boundary = json!({"key: x":[{},[],{"nested":"中, : \"\\\n"},true,null],"text":""});
    let padding = 65536 - serde_json::to_vec(&boundary).unwrap().len();
    boundary["text"] = json!("x".repeat(padding));
    let selection = ProviderUserAgentOverride::Configuration {
        document: document(&boundary),
    };
    repository
        .replace_user_agent_override(
            &kind,
            selection.clone(),
            settings_replacement(revision, "boundary", 700).audit,
        )
        .await
        .unwrap();
    assert_eq!(
        repository.load_user_agent_override(&kind).await.unwrap(),
        selection
    );
    let saved = repository.load_control_plane().await.unwrap();
    boundary["text"] = json!("x".repeat(padding + 1));
    let mut oversized = settings_replacement(saved.settings.settings_revision, "oversized", 700);
    oversized
        .settings
        .request_profile_updates
        .insert(kind, Some(document(&boundary)));
    assert!(matches!(
        repository.replace_control_plane(oversized).await,
        Err(gateway_store::StoreError::InvalidData { .. })
    ));
    for invalid in [boundary, json!([])] {
        let error = sqlx::query("update provider_outbound_user_agents set configuration_json=$1 where provider_kind='antigravity'")
            .bind(invalid).execute(&db.pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().constraint(),
            Some("provider_outbound_user_agent_selection")
        );
    }
    assert_eq!(repository.load_control_plane().await.unwrap(), saved);
    db.close().await;
}

#[tokio::test]
async fn request_profiles_reset_audits_legacy_overrides_once_and_preserves_archive() {
    use gateway_core::routing::ProviderKind;
    let Some(db) = TestDatabase::create("profile_reset").await else {
        return;
    };
    let repository = PgControlPlaneRepository::new(db.pool.clone());
    sqlx::query(
        "insert into provider_outbound_user_agents
         (provider_kind,mode,custom_user_agent,legacy_selection) values
         ('openai','custom','fixed UA','{\"mode\":\"custom\"}'),
         ('xai','custom-auto-version','automatic UA',null),('other','default',null,null)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let mut revision = repository
        .load_control_plane()
        .await
        .unwrap()
        .settings
        .settings_revision;
    for (id, kinds) in [
        ("omitted", &[][..]),
        ("fixed", &["openai"]),
        ("automatic", &["xai"]),
        ("unchanged", &["openai", "xai", "other", "missing"]),
    ] {
        let mut update = settings_replacement(revision, id, 700);
        for kind in kinds {
            update
                .settings
                .request_profile_updates
                .insert(ProviderKind::new(*kind).unwrap(), None);
        }
        revision = repository
            .replace_control_plane(update)
            .await
            .unwrap()
            .settings
            .settings_revision;
    }
    let fields: Vec<Vec<String>> = sqlx::query_scalar(
        "select changed_fields from admin_audit_events order by config_revision",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(fields.len(), 4);
    assert!(
        !fields[0]
            .iter()
            .any(|f| f == "provider_request_profiles_json")
    );
    assert_eq!(fields[1], ["provider_request_profiles_json"]);
    assert_eq!(fields[2], ["provider_request_profiles_json"]);
    assert!(fields[3].is_empty());
    let archive: Value = sqlx::query_scalar(
        "select legacy_selection from provider_outbound_user_agents where provider_kind='openai'
         and mode='default' and custom_user_agent is null and configuration_json is null",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(archive, json!({"mode":"custom"}));
    db.close().await;
}

#[tokio::test]
async fn request_profiles_check_retained_entries_and_audit_actual_changes() {
    use gateway_core::{account::OpaqueProviderData, routing::ProviderKind};
    let Some(database) = TestDatabase::create("profiles_capacity").await else {
        return;
    };
    let repository = PgControlPlaneRepository::new(database.pool.clone());
    sqlx::query(
        "insert into provider_outbound_user_agents (provider_kind,mode,configuration_json)
        select 'provider_' || n, 'configuration', '{}'::jsonb from generate_series(1,256) n",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let initial = repository.load_control_plane().await.unwrap();
    let revision = initial.settings.settings_revision;
    let profile = OpaqueProviderData::new(Default::default());
    let new_kind = ProviderKind::new("newprovider").unwrap();
    let mut update = settings_replacement(revision, "overflow", 700);
    update
        .settings
        .request_profile_updates
        .insert(new_kind.clone(), Some(profile.clone()));
    assert!(matches!(
        repository.replace_control_plane(update).await,
        Err(gateway_store::StoreError::InvalidData { .. })
    ));
    assert_eq!(repository.load_control_plane().await.unwrap(), initial);
    let mut replace = settings_replacement(revision, "replace", 700);
    replace
        .settings
        .request_profile_updates
        .insert(new_kind.clone(), Some(profile.clone()));
    replace
        .settings
        .request_profile_updates
        .insert(ProviderKind::new("provider_1").unwrap(), None);
    let saved = repository.replace_control_plane(replace).await.unwrap();
    assert_eq!(saved.settings.request_profiles.len(), 256);
    assert_eq!(
        saved.settings.request_profiles.get(&new_kind),
        Some(&profile)
    );
    let repeated = settings_replacement(saved.settings.settings_revision, "repeat", 700);
    repository.replace_control_plane(repeated).await.unwrap();
    let fields: Vec<Vec<String>> = sqlx::query_scalar(
        "select changed_fields from admin_audit_events order by config_revision",
    )
    .fetch_all(&database.pool)
    .await
    .unwrap();
    assert_eq!(fields.len(), 2);
    assert!(
        fields[0]
            .iter()
            .any(|field| field == "provider_request_profiles_json")
    );
    assert!(fields[1].is_empty(), "{fields:?}");
    database.close().await;
}

#[tokio::test]
async fn settings_revision_rejects_stale_forms_without_writes_or_audit() {
    let Some(database) = TestDatabase::create("settings_revision_stale").await else {
        return;
    };
    let repository = PgControlPlaneRepository::new(database.pool.clone());
    let initial = repository.load_control_plane().await.unwrap();
    let first = repository
        .replace_control_plane(settings_replacement(
            initial.settings.config_revision,
            "settings-first",
            700,
        ))
        .await
        .unwrap();
    let error = repository
        .replace_control_plane(settings_replacement(
            initial.settings.config_revision,
            "settings-stale",
            800,
        ))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        gateway_store::StoreError::Conflict {
            kind: gateway_store::ConflictKind::StaleRevision,
            ..
        }
    ));
    assert_eq!(repository.load_control_plane().await.unwrap(), first);
    let audits: i64 = sqlx::query_scalar("select count(*) from admin_audit_events")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(audits, 1);
    let reloaded = repository
        .replace_control_plane(settings_replacement(
            first.settings.config_revision,
            "settings-reloaded",
            800,
        ))
        .await
        .unwrap();
    assert_eq!(reloaded.settings.refresh_margin_seconds, 800);
    assert_eq!(
        reloaded.settings.config_revision.get(),
        first.settings.config_revision.get() + 1
    );
    database.close().await;
}

#[tokio::test]
async fn settings_revision_concurrent_saves_have_one_winner() {
    let Some(database) = TestDatabase::create("settings_revision_race").await else {
        return;
    };
    let repository = PgControlPlaneRepository::new(database.pool.clone());
    let initial = repository.load_control_plane().await.unwrap();
    let revision = initial.settings.config_revision;
    let (first, second) = tokio::join!(
        repository.replace_control_plane(settings_replacement(revision, "settings-race-a", 700)),
        repository.replace_control_plane(settings_replacement(revision, "settings-race-b", 800)),
    );
    let (winner, loser) = match (first, second) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        other => panic!("exactly one save must succeed: {other:?}"),
    };
    assert!(matches!(
        loser,
        gateway_store::StoreError::Conflict {
            kind: gateway_store::ConflictKind::StaleRevision,
            ..
        }
    ));
    assert_eq!(repository.load_control_plane().await.unwrap(), winner);
    assert_eq!(winner.settings.config_revision.get(), revision.get() + 1);
    let audits: i64 = sqlx::query_scalar("select count(*) from admin_audit_events")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(audits, 1);
    database.close().await;
}

#[tokio::test]
async fn settings_revision_audit_failure_rolls_back_and_key_rotation_preserves_drafts() {
    let Some(database) = TestDatabase::create("settings_revision_atomic").await else {
        return;
    };
    let repository = PgControlPlaneRepository::new(database.pool.clone());
    let initial = repository.load_control_plane().await.unwrap();
    let first = repository
        .replace_control_plane(settings_replacement(
            initial.settings.config_revision,
            "settings-duplicate-audit",
            700,
        ))
        .await
        .unwrap();
    assert!(
        repository
            .replace_control_plane(settings_replacement(
                first.settings.config_revision,
                "settings-duplicate-audit",
                800,
            ))
            .await
            .is_err()
    );
    assert_eq!(repository.load_control_plane().await.unwrap(), first);

    let audit =
        settings_replacement(first.settings.config_revision, "settings-key-change", 800).audit;
    repository
        .replace_admin_api_key(Some("synthetic-settings-key".to_owned()), audit)
        .await
        .unwrap();
    let changed = repository.load_control_plane().await.unwrap();
    assert_eq!(
        changed.settings.settings_revision,
        first.settings.settings_revision
    );
    assert!(changed.settings.config_revision > first.settings.config_revision);
    let saved = repository
        .replace_control_plane(settings_replacement(
            first.settings.settings_revision,
            "settings-draft-after-key",
            800,
        ))
        .await
        .unwrap();
    assert_eq!(saved.settings.refresh_margin_seconds, 800);
    assert_eq!(
        saved.settings.admin_api_key.as_deref(),
        Some("synthetic-settings-key")
    );
    assert!(saved.settings.settings_revision > first.settings.settings_revision);
    assert_eq!(
        saved.settings.settings_revision,
        saved.settings.config_revision
    );
    database.close().await;
}

#[tokio::test]
async fn preferred_affinity_upgrade_preserves_existing_rows_and_defaults() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 68)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for mode in ["strict", "relaxed"] {
        let Some(database) = TestDatabase::create_with_migrator("preferred_upgrade", &old).await
        else {
            return;
        };
        sqlx::query("update runtime_settings set openai_account_affinity = $1, rotation_strategy = 'sticky', openai_guardian_reserved_concurrency = 2 where id = 1").bind(mode).execute(&database.pool).await.unwrap();
        let mut before: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id = 1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        legacy_settings_migrator()
            .run(&database.pool)
            .await
            .unwrap();
        legacy_settings_migrator()
            .run(&database.pool)
            .await
            .unwrap();
        let mut after: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id = 1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        for (field, default) in [
            ("codex_quota_overdraft_enabled", json!(false)),
            ("codex_quota_overdraft_probe_model", json!("gpt-6-astra")),
        ] {
            assert_eq!(after.as_object_mut().unwrap().remove(field), Some(default));
        }
        assert_eq!(
            before.as_object_mut().unwrap().remove("disable_fast"),
            Some(json!(false))
        );
        assert!(after.get("disable_fast").is_none());
        assert_eq!(before, after);
        sqlx::query(
            "update runtime_settings set openai_account_affinity = 'preferred' where id = 1",
        )
        .execute(&database.pool)
        .await
        .unwrap();
        super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
        let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
        assert_eq!(
            repository
                .load_runtime_settings()
                .await
                .unwrap()
                .account_affinity,
            gateway_core::account::AccountAffinity::Preferred
        );
        database.close().await;
    }
}

#[tokio::test]
async fn refresh_margin_migration_updates_only_historical_default_and_preserves_settings() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 63)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for (margin, expected) in [(3_600_i64, 300_i64), (300, 300), (900, 900)] {
        let Some(database) =
            TestDatabase::create_with_migrator("refresh_default_upgrade", &old).await
        else {
            return;
        };
        sqlx::query(
            "update runtime_settings set refresh_margin_seconds = $1,
             openai_guardian_reserved_concurrency = 2, rotation_strategy = 'sticky'
             where id = 1",
        )
        .bind(margin)
        .execute(&database.pool)
        .await
        .unwrap();
        let before: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id = 1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        legacy_settings_migrator()
            .run(&database.pool)
            .await
            .unwrap();
        legacy_settings_migrator()
            .run(&database.pool)
            .await
            .unwrap();
        let after: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id = 1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        assert_eq!(after["refresh_margin_seconds"], expected);
        assert_eq!(after["openai_session_binding_ttl_hours"], 24);
        assert_eq!(after["openai_account_affinity"], "strict");
        assert_eq!(
            after["config_revision"].as_i64().unwrap(),
            before["config_revision"].as_i64().unwrap() + i64::from(margin == 3_600)
        );
        for (field, value) in before.as_object().unwrap() {
            if matches!(
                field.as_str(),
                "refresh_margin_seconds" | "config_revision" | "updated_at" | "disable_fast"
            ) {
                continue;
            }
            assert_eq!(
                &after[field], value,
                "migration changed unrelated setting {field}"
            );
        }
        assert!(after.get("disable_fast").is_none());
        database.close().await;
    }
}

#[tokio::test]
async fn warmup_cursor_is_atomic_durable_and_monotonic_across_configuration_updates() {
    use gateway_core::provider_ports::ProviderRuntimePolicyPort as _;
    let Some(database) = TestDatabase::create("warmup_cursor").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let zone = "America/New_York".parse().unwrap();
    let slot = "2026-11-01T01:30:00".parse().unwrap();
    let results =
        futures::future::join_all((0..16).map(|_| repository.claim_warmup_slot(zone, slot))).await;
    assert_eq!(
        results
            .into_iter()
            .filter(|result| *result.as_ref().unwrap())
            .count(),
        1
    );
    let revision = repository
        .load_runtime_settings()
        .await
        .unwrap()
        .config_revision;
    let recreated = PgRuntimeSettingsRepository::new(database.pool.clone());
    assert!(!recreated.claim_warmup_slot(zone, slot).await.unwrap());
    assert!(
        !recreated
            .claim_warmup_slot(zone, slot - TimeDelta::days(1))
            .await
            .unwrap()
    );
    assert_eq!(
        recreated
            .load_runtime_settings()
            .await
            .unwrap()
            .config_revision,
        revision
    );
    let mut update = settings_with_margin(3_600);
    update.account_warmup_enabled = true;
    update.account_warmup_cron = "30 1 * * *;45 8 * * *;30 1 * * SUN".to_owned();
    update.account_warmup_model = Some("fixture-model".into());
    update.openai_guardian_reserved_concurrency = 2;
    recreated.update_runtime_settings(update).await.unwrap();
    let policy = recreated.load_warmup_policy().await.unwrap();
    assert!(policy.enabled());
    assert!(policy.matches_slot(slot));
    assert!(!policy.matches_slot(slot + TimeDelta::minutes(1)));
    assert_eq!(
        recreated
            .load_runtime_settings()
            .await
            .unwrap()
            .account_warmup_cron,
        "30 1 * * *;45 8 * * *;30 1 * * SUN"
    );
    assert!(!recreated.claim_warmup_slot(zone, slot).await.unwrap());
    assert!(
        recreated
            .claim_warmup_slot(zone, slot + TimeDelta::days(1))
            .await
            .unwrap()
    );
    database.close().await;
}

pub(super) fn settings_with_margin(refresh_margin_seconds: u64) -> RuntimeSettingsUpdate {
    RuntimeSettingsUpdate {
        provider_settings: Default::default(),
        prompt_rewrite_rules: None,
        request_profile_updates: Default::default(),
        codex_privacy_policy: None,
        openai_request_settings: Default::default(),
        openai_websocket_pool: Default::default(),

        turn_state_probe_proxy_id: None,
        turn_state_probe_concurrency: None,
        account_affinity: None,
        session_affinity_ttl_hours: None,
        migrate_session_on_account_loss: None,
        require_codex_client: None,
        session_error_protection: None,
        turn_state_injection_enabled: None,
        excel_default_models: Default::default(),
        turn_state_models: vec![
            "gpt-6-astra".to_owned(),
            "gpt-5.6-sol".to_owned(),
            "gpt-5.6-terra".to_owned(),
        ],
        responses_max_decompressed_body_bytes: 64 * 1024 * 1024,
        refresh_margin_seconds,
        refresh_concurrency: 2,
        max_concurrent_per_account: 3,
        max_rpm_per_account: 0,
        overload_wait_action: OverloadWaitAction::SwitchAccount,
        overload_retry_delays_seconds: vec![30, 60, 120],
        openai_guardian_reserved_concurrency: 0,
        account_warmup_enabled: false,
        account_warmup_cron: "0 3 * * *".to_owned(),
        account_warmup_model: None,
        codex_quota_overdraft_enabled: false,
        codex_quota_overdraft_probe_model: "gpt-6-astra".to_owned(),
        request_interval_ms: 50,
        quota_reset_window_weights: Default::default(),
        rotation_strategy: "smart".to_owned(),
        model_mappings: BTreeMap::from([
            ("gpt-5.4".to_owned(), "gpt-5.5".to_owned()),
            ("grok-latest".to_owned(), "grok-4.5".to_owned()),
        ]),
        min_codex_desktop_version: None,
        min_codex_cli_version: None,
        usage_retention_days: 31,
        ops_event_retention_days: 30,
        audit_retention_days: 90,
        request_tuning: Default::default(),
    }
}

#[test]
fn runtime_settings_validate_probe_concurrency_bounds() {
    for (value, valid) in [
        (None, true),
        (Some(1), true),
        (Some(3), true),
        (Some(10), true),
        (Some(0), false),
        (Some(11), false),
    ] {
        let mut settings = settings_with_margin(3_600);
        settings.turn_state_probe_concurrency = value;
        assert_eq!(settings.validate().is_ok(), valid, "{value:?}");
    }
}

#[tokio::test]
async fn legacy_probe_concurrency_persists_without_changing_runtime_capacity() {
    let Some(database) = TestDatabase::create("probe_concurrency").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let snapshots = PgRuntimeSnapshotRepository::new(database.pool.clone());
    assert_eq!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .turn_state_probe_concurrency,
        3
    );
    for (value, expected) in [(Some(1), 1), (Some(10), 10), (None, 10), (Some(3), 3)] {
        let mut update = settings_with_margin(3_600);
        update.turn_state_probe_concurrency = value;
        repository.update_runtime_settings(update).await.unwrap();
        assert_eq!(
            repository
                .load_runtime_settings()
                .await
                .unwrap()
                .turn_state_probe_concurrency,
            expected
        );
        assert_eq!(
            snapshots
                .load_runtime_snapshot()
                .await
                .unwrap()
                .settings
                .max_concurrent_per_account,
            3
        );
    }
    let revision = repository
        .load_runtime_settings()
        .await
        .unwrap()
        .config_revision;
    for invalid in [0, 11] {
        let mut update = settings_with_margin(3_600);
        update.turn_state_probe_concurrency = Some(invalid);
        assert!(repository.update_runtime_settings(update).await.is_err());
        assert!(
            sqlx::query("update runtime_settings set turn_state_probe_concurrency = $1")
                .bind(i64::from(invalid))
                .execute(&database.pool)
                .await
                .is_err()
        );
    }
    assert_eq!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .config_revision,
        revision
    );
    database.close().await;
}

#[test]
fn runtime_settings_keep_account_rotation_global() {
    let settings = settings_with_margin(3_600);
    assert!(settings.validate().is_ok());
}

#[tokio::test]
async fn excel_global_models_roundtrip_and_publish_configuration_revision() {
    let Some(database) = TestDatabase::create("excel_defaults").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let before = repository.load_runtime_settings().await.unwrap();
    assert_eq!(
        before.excel_default_models.as_slice(),
        ["gpt-5.6-sol", "gpt-6-astra"]
    );
    let mut update = settings_with_margin(3_600);
    update.excel_default_models =
        gateway_core::account::ExcelModels::try_from(vec!["custom-model".into()]).unwrap();
    repository.update_runtime_settings(update).await.unwrap();
    let after = repository.load_runtime_settings().await.unwrap();
    assert_eq!(after.excel_default_models.as_slice(), ["custom-model"]);
    assert_ne!(after.config_revision, before.config_revision);
    database.close().await;
}

#[tokio::test]
async fn legacy_probe_proxy_is_preserved_but_never_resolved_by_runtime_snapshot() {
    let Some(database) = TestDatabase::create("probe_proxy_settings").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    assert!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .turn_state_probe_proxy_id
            .is_none()
    );
    sqlx::query(
        "insert into outbound_proxies (id, name, proxy_url, last_test_success, enabled)
         values ('probe-proxy', 'Probe proxy', 'http://127.0.0.1:18080', true, true),
                ('untested-proxy', 'Untested', 'http://127.0.0.1:18081', null, true),
                ('disabled-proxy', 'Disabled', 'http://127.0.0.1:18082', true, false)",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let before = repository
        .load_runtime_settings()
        .await
        .unwrap()
        .config_revision;
    for id in ["missing-proxy", "disabled-proxy"] {
        let mut update = settings_with_margin(3_600);
        update.turn_state_probe_proxy_id = Some(Some(id.to_owned()));
        assert!(repository.update_runtime_settings(update).await.is_err());
        assert_eq!(
            repository
                .load_runtime_settings()
                .await
                .unwrap()
                .config_revision,
            before
        );
    }
    let mut update = settings_with_margin(3_600);
    update.turn_state_probe_proxy_id = Some(Some("untested-proxy".to_owned()));
    repository.update_runtime_settings(update).await.unwrap();
    assert_eq!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .turn_state_probe_proxy_id
            .as_deref(),
        Some("untested-proxy")
    );
    let mut update = settings_with_margin(3_600);
    update.turn_state_probe_proxy_id = Some(Some("probe-proxy".to_owned()));
    repository.update_runtime_settings(update).await.unwrap();
    repository
        .update_runtime_settings(settings_with_margin(3_600))
        .await
        .unwrap();
    assert_eq!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .turn_state_probe_proxy_id
            .as_deref(),
        Some("probe-proxy")
    );
    let snapshots = PgRuntimeSnapshotRepository::new(database.pool.clone());
    assert_eq!(
        snapshots
            .load_runtime_snapshot()
            .await
            .unwrap()
            .settings
            .max_concurrent_per_account,
        3
    );
    assert!(
        sqlx::query("delete from outbound_proxies where id = 'probe-proxy'")
            .execute(&database.pool)
            .await
            .is_err()
    );
    sqlx::query(
        "update outbound_proxies set proxy_url = 'invalid-retired-proxy' where id = 'probe-proxy'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        snapshots
            .load_runtime_snapshot()
            .await
            .unwrap()
            .settings
            .max_concurrent_per_account,
        3
    );
    let mut update = settings_with_margin(3_600);
    update.turn_state_probe_proxy_id = Some(None);
    repository.update_runtime_settings(update).await.unwrap();
    assert_eq!(
        snapshots
            .load_runtime_snapshot()
            .await
            .unwrap()
            .settings
            .max_concurrent_per_account,
        3
    );
    sqlx::query("delete from outbound_proxies where id = 'probe-proxy'")
        .execute(&database.pool)
        .await
        .unwrap();
    database.close().await;
}

#[tokio::test]
async fn affinity_upgrade_changes_only_the_mode_and_preserves_the_settings_row() {
    let old = settings_migrator_through(127);
    for (mode, expected) in [
        ("strict", "strict"),
        ("preferred", "preferred"),
        ("relaxed", "strict"),
    ] {
        let Some(db) = TestDatabase::create_with_migrator("affinity_upgrade", &old).await else {
            return;
        };
        sqlx::query("update runtime_settings set account_affinity=$1, max_concurrent_per_account=50, session_affinity_ttl_hours=37 where id=1")
            .bind(mode).execute(&db.pool).await.unwrap();
        let read = || {
            sqlx::query_scalar::<_, Value>("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&db.pool)
        };
        let mut row = read().await.unwrap();
        assert_eq!(
            row.as_object_mut().unwrap().remove("account_affinity"),
            Some(json!(mode))
        );
        row["account_affinity_json"] = json!({"mode":expected});
        settings_migrator_through(128).run(&db.pool).await.unwrap();
        assert_eq!(read().await.unwrap(), row);
        super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
        let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
            .load_runtime_snapshot()
            .await
            .unwrap();
        assert_eq!(snapshot.settings.account_affinity.as_str(), expected);
        db.close().await;
    }
}

#[tokio::test]
async fn account_affinity_defaults_strict_and_round_trips_through_settings_and_snapshot() {
    use gateway_core::account::AccountAffinity;
    let Some(db) = TestDatabase::create("account_affinity").await else {
        return;
    };
    let settings = PgRuntimeSettingsRepository::new(db.pool.clone());
    assert_eq!(
        settings
            .load_runtime_settings()
            .await
            .unwrap()
            .account_affinity,
        AccountAffinity::Strict
    );
    sqlx::query("update runtime_settings set account_affinity_json = $1 where id=1")
        .bind(json!({"mode":"strict","extension":{"keep":true}}))
        .execute(&db.pool)
        .await
        .unwrap();
    for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
        let before = settings.load_runtime_settings().await.unwrap();
        let mut update = settings_with_margin(300);
        update.account_affinity = Some(mode);
        update.migrate_session_on_account_loss = Some(mode != AccountAffinity::Preferred);
        settings.update_runtime_settings(update).await.unwrap();
        settings
            .update_runtime_settings(settings_with_margin(300))
            .await
            .unwrap();
        let loaded = settings.load_runtime_settings().await.unwrap();
        assert_eq!(loaded.account_affinity, mode);
        let document: Value =
            sqlx::query_scalar("select account_affinity_json from runtime_settings where id=1")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(
            document,
            json!({"mode":mode.as_str(),"extension":{"keep":true}})
        );
        assert!(loaded.config_revision > before.config_revision);
        let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
            .load_runtime_snapshot()
            .await
            .unwrap();
        assert_eq!(snapshot.settings.account_affinity, mode);
        assert_eq!(
            loaded.migrate_session_on_account_loss,
            mode != AccountAffinity::Preferred
        );
        assert_eq!(
            snapshot.settings.migrate_session_on_account_loss,
            loaded.migrate_session_on_account_loss
        );
        assert_eq!(loaded.session_affinity_ttl_hours, 24);
    }
    for invalid in [
        json!({}),
        json!([]),
        json!({"mode": null}),
        json!({"mode": 123}),
    ] {
        assert!(
            sqlx::query("update runtime_settings set account_affinity_json = $1 where id = 1")
                .bind(invalid)
                .execute(&db.pool)
                .await
                .is_err()
        );
    }
    sqlx::query("update runtime_settings set account_affinity_json = $1 where id = 1")
        .bind(json!({"mode":"relaxed"}))
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(settings.load_runtime_settings().await.is_err());
    db.close().await;
}

#[tokio::test]
async fn session_policy_revision_survives_omission_and_message_only_changes() {
    let Some(db) = TestDatabase::create("session_revision").await else {
        return;
    };
    let settings = PgRuntimeSettingsRepository::new(db.pool.clone());
    let snapshots = PgRuntimeSnapshotRepository::new(db.pool.clone());
    let initial = snapshots.load_runtime_snapshot().await.unwrap().settings;
    assert!(initial.migrate_session_on_account_loss);
    assert!(!initial.require_codex_client);
    assert_eq!(initial.session_error_protection, Default::default());
    let mut policy = initial.session_error_protection;
    policy.threshold += 1;
    let mut update = settings_with_margin(300);
    update.session_error_protection = Some(policy.clone());
    settings.update_runtime_settings(update).await.unwrap();
    let revision = snapshots
        .load_runtime_snapshot()
        .await
        .unwrap()
        .settings
        .session_error_protection_revision;
    assert!(revision > initial.session_error_protection_revision);
    policy.message = "Wait {remaining_seconds} seconds".to_owned();
    let mut update = settings_with_margin(600);
    update.session_error_protection = Some(policy.clone());
    settings.update_runtime_settings(update).await.unwrap();
    settings
        .update_runtime_settings(settings_with_margin(900))
        .await
        .unwrap();
    let saved = snapshots.load_runtime_snapshot().await.unwrap().settings;
    assert_eq!(saved.session_error_protection_revision, revision);
    assert_eq!(saved.session_error_protection, policy);
    db.close().await;
}

#[tokio::test]
async fn binding_ttl_round_trips_and_old_settings_clients_do_not_reset_it() {
    let Some(db) = TestDatabase::create("binding_ttl").await else {
        return;
    };
    let settings = PgRuntimeSettingsRepository::new(db.pool.clone());
    assert_eq!(
        settings
            .load_runtime_settings()
            .await
            .unwrap()
            .session_affinity_ttl_hours,
        24
    );
    for hours in [1, 48, 720] {
        let mut update = settings_with_margin(300);
        update.session_affinity_ttl_hours = Some(hours);
        settings.update_runtime_settings(update).await.unwrap();
        settings
            .update_runtime_settings(settings_with_margin(300))
            .await
            .unwrap();
        assert_eq!(
            settings
                .load_runtime_settings()
                .await
                .unwrap()
                .session_affinity_ttl_hours,
            hours
        );
        let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
            .load_runtime_snapshot()
            .await
            .unwrap();
        assert_eq!(snapshot.settings.session_affinity_ttl_hours, hours);
    }
    for hours in [0, 721] {
        let mut update = settings_with_margin(300);
        update.session_affinity_ttl_hours = Some(hours);
        assert!(update.validate().is_err());
    }
    db.close().await;
}

#[test]
fn runtime_settings_reject_invalid_model_mapping() {
    let settings = RuntimeSettingsUpdate {
        prompt_rewrite_rules: None,
        request_profile_updates: Default::default(),
        model_mappings: BTreeMap::from([("".to_owned(), "gpt-5.5".to_owned())]),
        ..settings_with_margin(3_600)
    };

    assert!(settings.validate().is_err());
}

#[test]
fn runtime_settings_reject_non_semver_client_min() {
    let settings = RuntimeSettingsUpdate {
        prompt_rewrite_rules: None,
        request_profile_updates: Default::default(),
        min_codex_cli_version: Some("v0.40.0".to_owned()),
        ..settings_with_margin(3_600)
    };

    assert!(settings.validate().is_err());
}

#[tokio::test]
async fn refresh_margin_change_should_preserve_existing_account_refresh_facts() {
    let Some(database) = TestDatabase::create("refresh_margin_reschedule").await else {
        return;
    };
    let expires_at = timestamp_micros(Utc::now() + TimeDelta::hours(2));
    insert_refreshable_account(
        &database.pool,
        "acct_refresh_margin_changed",
        expires_at,
        expires_at - TimeDelta::hours(1),
    )
    .await;
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let before = account_refresh_facts(&database.pool, "acct_refresh_margin_changed").await;

    repository
        .update_runtime_settings(settings_with_margin(1_800))
        .await
        .expect("update refresh margin");

    assert_eq!(
        account_refresh_facts(&database.pool, "acct_refresh_margin_changed").await,
        before
    );
    database.close().await;
}

#[tokio::test]
async fn codex_client_requirement_and_minimum_versions_round_trip_into_the_snapshot() {
    use gateway_store::postgres::{PgRuntimeSnapshotRepository, RuntimeSnapshotRepository};
    let Some(database) = TestDatabase::create("client_min_versions").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let mut update = settings_with_margin(3_600);
    assert!(
        !repository
            .load_runtime_settings()
            .await
            .unwrap()
            .require_codex_client
    );
    update.require_codex_client = Some(true);
    update.min_codex_desktop_version = Some("26.825.6671".to_owned());
    update.min_codex_cli_version = Some("0.40.0".to_owned());

    repository
        .update_runtime_settings(update)
        .await
        .expect("update client min versions");
    let settings = repository
        .load_runtime_settings()
        .await
        .expect("load client min versions");

    assert!(settings.require_codex_client);
    let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert!(snapshot.settings.require_codex_client);
    assert_eq!(
        settings.min_codex_desktop_version.as_deref(),
        Some("26.825.6671")
    );
    assert_eq!(settings.min_codex_cli_version.as_deref(), Some("0.40.0"));
    database.close().await;
}

#[tokio::test]
async fn request_tuning_overrides_should_round_trip() {
    let Some(database) = TestDatabase::create("request_tuning_round_trip").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let mut update = settings_with_margin(3_600);
    update.request_tuning = RequestTuningOverrides {
        account_error_protection: None,
        smart_scheduling: Some(
            serde_json::from_value(serde_json::json!({
                "loadWeight": 2.5, "quotaWeight": 0.4, "healthWeight": 1,
                "latencyWeight": 0.2, "resetWeight": 0.5, "queueWeight": 0.7,
                "preferHigherWeight": true,
                "resetWindowWeights": { "fiveHour": 1.5, "weekly": 2, "monthly": 3 }
            }))
            .unwrap(),
        ),
        openai_request_location: Some(gateway_core::account::RequestLocation::default()),
        openai_location_override_enabled: Some(true),
        max_waiting_per_key: Some(8),
        key_concurrency_wait_timeout_seconds: Some(30),
        max_account_switches: Some(7),
        max_same_account_retries: Some(0),
        max_request_attempts: Some(8),
        websocket_max_retries: Some(9),

        stream_prefetch_bytes: Some(256 * 1024),
        websocket_max_age_ms: None,
        websocket_stream_idle_timeout_ms: None,
        websocket_failure_threshold: Some(3),
        websocket_failure_window_ms: Some(30_000),
        websocket_failure_open_duration_ms: Some(45_000),
        rate_limit_cooldown_seconds: Some(60),
        max_retry_after_seconds: Some(400),
        account_busy_wait_enabled: Some(true),
        switch_account_on_queue_failure: None,
        max_waiting_per_account: Some(4),
        account_concurrency_wait_timeout_seconds: Some(120),
    };
    let expected = update.request_tuning.clone();

    repository
        .update_runtime_settings(update)
        .await
        .expect("update request tuning");
    let settings = repository
        .load_runtime_settings()
        .await
        .expect("load request tuning");

    assert_eq!(settings.request_tuning, expected);
    let persisted: sqlx::types::Json<Value> =
        sqlx::query_scalar("select request_tuning_json from runtime_settings where id = 1")
            .fetch_one(&database.pool)
            .await
            .expect("load persisted tuning JSON");
    assert_eq!(
        persisted.0,
        serde_json::to_value(&expected).expect("serialize live overrides")
    );
    assert!(persisted.0.get("websocketMaxConnecting").is_none());

    let mut disabled = settings_with_margin(3_600);
    disabled.request_tuning = RequestTuningOverrides {
        account_busy_wait_enabled: Some(false),
        switch_account_on_queue_failure: None,
        max_same_account_retries: None,
        ..expected
    };
    let mut expected_disabled = disabled.request_tuning.clone();
    expected_disabled.max_same_account_retries = Some(0);
    repository
        .update_runtime_settings(disabled)
        .await
        .expect("disable waiting without clearing numeric settings");
    let reloaded = PgRuntimeSettingsRepository::new(database.pool.clone())
        .load_runtime_settings()
        .await
        .expect("reload disabled waiting in a new repository");
    assert_eq!(reloaded.request_tuning, expected_disabled);
    assert!(reloaded.config_revision > settings.config_revision);
    assert_eq!(reloaded.model_mappings, settings.model_mappings);
    assert_eq!(
        reloaded.max_concurrent_per_account,
        settings.max_concurrent_per_account
    );
    assert_eq!(reloaded.rotation_strategy, settings.rotation_strategy);
    database.close().await;
}

#[tokio::test]
async fn legacy_request_tuning_should_load_in_settings_and_snapshot_and_disappear_on_save() {
    let Some(database) = TestDatabase::create("legacy_tuning").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let snapshots = PgRuntimeSnapshotRepository::new(database.pool.clone());
    for legacy in [
        json!({}),
        json!({"websocketMaxConnecting": 4}),
        json!({"websocketMaxConnecting": null}),
        json!({"websocketMaxConnecting": 4, "maxRequestAttempts": 8}),
        json!({"websocketHttpFallbackEnabled": false, "maxRequestAttempts": 8}),
        json!({"websocketHttpFallbackEnabled": true, "maxRequestAttempts": 8}),
        json!({"websocketHttpFallbackEnabled": null}),
        json!({
            "accountBusyWaitEnabled": null,
            "maxWaitingPerAccount": null,
            "accountConcurrencyWaitTimeoutSeconds": null,
        }),
    ] {
        sqlx::query("update runtime_settings set request_tuning_json = $1 where id = 1")
            .bind(sqlx::types::Json(&legacy))
            .execute(&database.pool)
            .await
            .expect("seed historical tuning JSON");
        let expected = RequestTuningOverrides {
            max_request_attempts: legacy["maxRequestAttempts"]
                .as_u64()
                .map(|value| u32::try_from(value).expect("u32")),
            ..Default::default()
        };
        let loaded = repository
            .load_runtime_settings()
            .await
            .expect("load historical settings");
        assert_eq!(loaded.request_tuning, expected);
        let snapshot = snapshots
            .load_runtime_snapshot()
            .await
            .expect("load historical snapshot");
        assert_eq!(snapshot.settings.request_tuning, expected);

        let mut update = settings_with_margin(3_600);
        update.request_tuning = loaded.request_tuning;
        repository
            .update_runtime_settings(update)
            .await
            .expect("save historical settings");
        let persisted: sqlx::types::Json<Value> =
            sqlx::query_scalar("select request_tuning_json from runtime_settings where id = 1")
                .fetch_one(&database.pool)
                .await
                .expect("load rewritten tuning JSON");
        assert_eq!(
            persisted.0,
            serde_json::to_value(&expected).expect("serialize live overrides")
        );
        assert!(persisted.0.get("websocketMaxConnecting").is_none());
        assert!(persisted.0.get("websocketHttpFallbackEnabled").is_none());
        assert_eq!(
            repository
                .load_runtime_settings()
                .await
                .expect("reload current settings")
                .request_tuning,
            expected
        );
    }
    database.close().await;
}

#[tokio::test]
async fn persisted_request_tuning_should_still_reject_unrelated_unknown_fields() {
    let Some(database) = TestDatabase::create("unknown_tuning").await else {
        return;
    };
    sqlx::query("update runtime_settings set request_tuning_json = $1 where id = 1")
        .bind(sqlx::types::Json(json!({
            "websocketMaxConnecting": 4,
            "websocketMaxConnectng": 4
        })))
        .execute(&database.pool)
        .await
        .expect("seed invalid tuning JSON");
    assert!(
        PgRuntimeSettingsRepository::new(database.pool.clone())
            .load_runtime_settings()
            .await
            .is_err()
    );
    assert!(
        PgRuntimeSnapshotRepository::new(database.pool.clone())
            .load_runtime_snapshot()
            .await
            .is_err()
    );
    database.close().await;
}

#[tokio::test]
async fn decompression_limit_round_trips_to_settings_and_snapshot() {
    let Some(database) = TestDatabase::create("decompression_limit_settings").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let mut update = settings_with_margin(3_600);
    update.responses_max_decompressed_body_bytes = 128 * 1024 * 1024;
    repository
        .update_runtime_settings(update)
        .await
        .expect("update decompression limit");

    let loaded = repository
        .load_runtime_settings()
        .await
        .expect("load decompression limit");
    assert_eq!(
        loaded.responses_max_decompressed_body_bytes,
        128 * 1024 * 1024
    );
    let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
        .load_runtime_snapshot()
        .await
        .expect("load snapshot");
    assert_eq!(
        snapshot.settings.responses_max_decompressed_body_bytes,
        128 * 1024 * 1024
    );

    for invalid in [0, 256 * 1024 * 1024 + 1] {
        let mut update = settings_with_margin(3_600);
        update.responses_max_decompressed_body_bytes = invalid;
        assert!(repository.update_runtime_settings(update).await.is_err());
    }
    database.close().await;
}

#[tokio::test]
async fn removing_global_fast_preserves_all_other_runtime_settings_and_group_policy() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 81)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for enabled in [false, true] {
        let Some(database) = TestDatabase::create_with_migrator("remove_global_fast", &old).await
        else {
            return;
        };
        sqlx::query("update runtime_settings set disable_fast=$1 where id=1")
            .bind(enabled)
            .execute(&database.pool)
            .await
            .unwrap();
        sqlx::query("insert into account_groups (id,name,color,enabled,disable_fast,fast_mode,created_at,updated_at) values ('grp_00000000000000000000000000000001','Fast policy','#2563EBFF',true,true,'disabled',now(),now())")
            .execute(&database.pool).await.unwrap();
        let before: Value = sqlx::query_scalar(
            "select to_jsonb(s) - 'disable_fast' from runtime_settings s where id=1",
        )
        .fetch_one(&database.pool)
        .await
        .unwrap();
        let groups_before: Vec<Value> =
            sqlx::query_scalar("select to_jsonb(g) from account_groups g order by id")
                .fetch_all(&database.pool)
                .await
                .unwrap();
        legacy_settings_migrator()
            .run(&database.pool)
            .await
            .unwrap();
        legacy_settings_migrator()
            .run(&database.pool)
            .await
            .unwrap();
        let after: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        let groups_after: Vec<Value> =
            sqlx::query_scalar("select to_jsonb(g) from account_groups g order by id")
                .fetch_all(&database.pool)
                .await
                .unwrap();
        assert_eq!(before, after);
        assert_eq!(groups_before, groups_after);
        // 旧迁移的数据保留断言完成后，升级到当前读取器所需的完整 schema。
        super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
        PgRuntimeSettingsRepository::new(database.pool.clone())
            .load_runtime_settings()
            .await
            .unwrap();
        PgRuntimeSnapshotRepository::new(database.pool.clone())
            .load_runtime_snapshot()
            .await
            .unwrap();
        database.close().await;
    }
}

#[tokio::test]
async fn unchanged_refresh_margin_should_preserve_existing_account_refresh_facts() {
    let Some(database) = TestDatabase::create("refresh_margin_unchanged").await else {
        return;
    };
    let expires_at = timestamp_micros(Utc::now() + TimeDelta::hours(2));
    let retry_at = timestamp_micros(Utc::now() + TimeDelta::minutes(5));
    insert_refreshable_account(
        &database.pool,
        "acct_refresh_margin_unchanged",
        expires_at,
        retry_at,
    )
    .await;
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let before = account_refresh_facts(&database.pool, "acct_refresh_margin_unchanged").await;

    repository
        .update_runtime_settings(settings_with_margin(3_600))
        .await
        .expect("update unrelated runtime settings");

    assert_eq!(
        account_refresh_facts(&database.pool, "acct_refresh_margin_unchanged").await,
        before
    );
    database.close().await;
}

async fn insert_refreshable_account(
    pool: &sqlx::PgPool,
    account_id: &str,
    expires_at: DateTime<Utc>,
    next_refresh_at: DateTime<Utc>,
) {
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, upstream_user_id, authentication_kind,
           provider_credentials_json, has_refresh_token, access_token_expires_at,
           next_refresh_at, credential_state, credential_observed_at, created_at, updated_at
         ) values ($1, 'openai', $1, $1, 'oauth', '{}'::jsonb, true, $2, $3,
                   'ready', now(), now(), now())",
    )
    .bind(account_id)
    .bind(expires_at)
    .bind(next_refresh_at)
    .execute(pool)
    .await
    .expect("insert refreshable account");
}

#[derive(Debug, PartialEq, Eq)]
struct AccountRefreshFacts {
    access_token_expires_at: DateTime<Utc>,
    next_refresh_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    credential_revision: i64,
}

async fn account_refresh_facts(pool: &sqlx::PgPool, account_id: &str) -> AccountRefreshFacts {
    let (access_token_expires_at, next_refresh_at, updated_at, credential_revision) =
        sqlx::query_as(
            "select access_token_expires_at, next_refresh_at, updated_at, credential_revision
         from provider_accounts
         where id = $1",
        )
        .bind(account_id)
        .fetch_one(pool)
        .await
        .expect("load account refresh facts");
    AccountRefreshFacts {
        access_token_expires_at,
        next_refresh_at,
        updated_at,
        credential_revision,
    }
}

fn timestamp_micros(value: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(value.timestamp_micros()).expect("valid test timestamp")
}

#[tokio::test]
async fn protection_policy_persists_old_client_omission_and_explicit_disable() {
    let Some(database) = TestDatabase::create("protection_settings").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let policy: gateway_core::account::AccountErrorProtection = serde_json::from_value(json!({
        "enabled":true,"threshold":3,"windowSeconds":600,"durationSeconds":300,
        "probeEnabled":true,"probeModel":"fixture-model",
        "rules":[{"id":"rule","name":"Synthetic failures","conditions":[
            {"field":"status","operator":"equals","values":["503"],"ignoreCase":false}
        ]}]
    }))
    .unwrap();
    let mut update = settings_with_margin(300);
    update.request_tuning.account_error_protection = Some(policy.clone());
    repository.update_runtime_settings(update).await.unwrap();
    repository
        .update_runtime_settings(settings_with_margin(300))
        .await
        .unwrap();
    assert_eq!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .request_tuning
            .account_error_protection,
        Some(policy.clone())
    );
    let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert_eq!(
        snapshot.settings.request_tuning.account_error_protection,
        Some(policy.clone())
    );
    let mut disabled = policy;
    disabled.enabled = false;
    let mut update = settings_with_margin(300);
    update.request_tuning.account_error_protection = Some(disabled.clone());
    repository.update_runtime_settings(update).await.unwrap();
    assert_eq!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .request_tuning
            .account_error_protection,
        Some(disabled)
    );
    database.close().await;
}

#[tokio::test]
async fn v3420_migration_preserves_queue_settings_and_converts_key_installation_seeds() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 86)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(database) = TestDatabase::create_with_migrator("v3420_settings", &old).await else {
        return;
    };
    sqlx::query("update runtime_settings set request_tuning_json = $1 where id=1")
        .bind(serde_json::json!({
            "accountBusyWaitEnabled": false, "maxWaitingPerAccount": 17,
            "maxWaitingPerKey": 0, "keyConcurrencyWaitTimeoutSeconds": 12,
            "accountConcurrencyWaitTimeoutSeconds": 600, "streamMaxRetries": 4
        }))
        .execute(&database.pool)
        .await
        .unwrap();
    let seed = "3b11bc82-c666-417d-b9ff-2a34fd040385";
    for (id, profile) in [
        (
            "key_seed_inherit",
            serde_json::json!({"openai":{"inherit":{"installationId":seed}}}),
        ),
        (
            "key_seed_custom",
            serde_json::json!({"openai":{"mode":"custom","userAgent":"codex-tui/1.0.0","installationId":seed}}),
        ),
        ("key_seed_empty", serde_json::json!({})),
    ] {
        sqlx::query("insert into client_api_keys (id,name,key,enabled,max_concurrency,requests_per_minute,provider_request_profiles_json,created_at,updated_at) values ($1,$1,$2,true,0,0,$3,now(),now())")
            .bind(id).bind(format!("sk_{}", match id { "key_seed_inherit" => "a", "key_seed_custom" => "b", _ => "c" }.repeat(43))).bind(profile)
            .execute(&database.pool).await.unwrap();
    }
    super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
    let settings: Value =
        sqlx::query_scalar("select request_tuning_json from runtime_settings where id=1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(
        settings,
        serde_json::json!({
            "accountBusyWaitEnabled":false, "maxWaitingPerAccount":17,
            "maxWaitingPerKey":0, "keyQueueTimeoutSeconds":12,
            "accountQueueTimeoutSeconds":120, "streamMaxRetries":4,
            "switchAccountOnQueueFailure":false
        })
    );
    for (id, expected) in [
        (
            "key_seed_inherit",
            serde_json::json!({"openai":{"inherit":{"installationSeed":seed}}}),
        ),
        (
            "key_seed_custom",
            serde_json::json!({"openai":{"mode":"custom","userAgent":"codex-tui/1.0.0","installationSeed":seed}}),
        ),
        ("key_seed_empty", serde_json::json!({})),
    ] {
        let profile: Value = sqlx::query_scalar(
            "select provider_request_profiles_json from client_api_keys where id=$1",
        )
        .bind(id)
        .fetch_one(&database.pool)
        .await
        .unwrap();
        assert_eq!(profile, expected);
    }
    super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
    database.close().await;
}

#[tokio::test]
async fn cron_upgrade_disables_old_warmup_without_changing_other_settings() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 88)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(database) = TestDatabase::create_with_migrator("cron_upgrade", &old).await else {
        return;
    };
    sqlx::query("update runtime_settings set account_warmup_enabled=true,account_warmup_schedule_time='08:00',account_warmup_model='fixture-model'").execute(&database.pool).await.unwrap();
    let mut before: Value =
        sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 88)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    }
    .run(&database.pool)
    .await
    .unwrap();
    let mut after: Value =
        sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(after["account_warmup_enabled"], false);
    assert_eq!(after["account_warmup_cron"], "");
    before
        .as_object_mut()
        .unwrap()
        .remove("account_warmup_schedule_time");
    before["account_warmup_enabled"] = json!(false);
    after.as_object_mut().unwrap().remove("account_warmup_cron");
    assert_eq!(before, after);
    assert!(
        sqlx::query("update runtime_settings set account_warmup_enabled=true")
            .execute(&database.pool)
            .await
            .is_err()
    );
    database.close().await;
}

#[tokio::test]
async fn retention_upgrade_preserves_saved_values_and_reconciles_short_cleanup_windows() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 91)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for days in [0_i64, 1, 30, 31, 3650] {
        let Some(db) = TestDatabase::create_with_migrator("retention_upgrade", &old).await else {
            return;
        };
        sqlx::query("update runtime_settings set usage_retention_days=45, ops_event_retention_days=50 where id=1")
            .execute(&db.pool).await.unwrap();
        sqlx::query("update log_cleanup_control set config=jsonb_set(config,'{requests,retentionDays}',to_jsonb($1::bigint)) where singleton")
            .bind(days).execute(&db.pool).await.unwrap();
        let before: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        sqlx::migrate::Migrator {
            migrations: super::TEST_MIGRATOR
                .iter()
                .filter(|m| m.version <= 91)
                .cloned()
                .collect::<Vec<_>>()
                .into(),
            ..sqlx::migrate::Migrator::DEFAULT
        }
        .run(&db.pool)
        .await
        .unwrap();
        let after: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        let mut expected = before;
        if (1..31).contains(&days) {
            expected["usage_retention_days"] = json!(days);
            expected["ops_event_retention_days"] = json!(days);
            expected["config_revision"] = json!(expected["config_revision"].as_i64().unwrap() + 1);
        }
        assert_eq!(after, expected);
        // Runtime repository reads require the current schema after the historical assertion.
        super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
        for value in [1_i64, 30, 31, 3651, i64::from(u32::MAX)] {
            sqlx::query("update runtime_settings set usage_retention_days=$1 where id=1")
                .bind(value)
                .execute(&db.pool)
                .await
                .unwrap();
            let settings = PgRuntimeSettingsRepository::new(db.pool.clone())
                .load_runtime_settings()
                .await
                .unwrap();
            assert_eq!(i64::from(settings.usage_retention_days), value);
        }
        assert!(
            sqlx::query("update runtime_settings set usage_retention_days=0 where id=1")
                .execute(&db.pool)
                .await
                .is_err()
        );
        db.close().await;
    }
}

#[tokio::test]
async fn overload_migration_preserves_existing_settings_and_round_trips_ordered_delays() {
    let Some(db) =
        TestDatabase::create_with_migrator("overload", &settings_migrator_through(124)).await
    else {
        return;
    };
    sqlx::query("update runtime_settings set max_concurrent_per_account=37, request_tuning_json='{\"maxRetryAfterSeconds\":412}' where id=1")
        .execute(&db.pool).await.unwrap();
    let before: Value = sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    settings_migrator_through(125).run(&db.pool).await.unwrap();
    let after: Value = sqlx::query_scalar("select to_jsonb(s) - 'overload_wait_action' - 'overload_retry_delays_seconds' from runtime_settings s where id=1")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(before, after);
    // 先验证 0125 的独立变更，再用完整结构测试当前仓库的读写。
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    let repository = PgRuntimeSettingsRepository::new(db.pool.clone());
    let saved = repository.load_runtime_settings().await.unwrap();
    assert_eq!(
        saved.overload_wait_action,
        OverloadWaitAction::SwitchAccount
    );
    assert_eq!(saved.overload_retry_delays_seconds, [30, 60, 120]);
    for (action, delays) in [
        (
            OverloadWaitAction::RetrySameAccount,
            vec![5, 0, 5, u32::MAX],
        ),
        (OverloadWaitAction::ReturnError, vec![]),
    ] {
        let mut update = settings_with_margin(300);
        update.overload_wait_action = action;
        update.overload_retry_delays_seconds = delays.clone();
        update.request_tuning.max_retry_after_seconds = Some(412);
        repository.update_runtime_settings(update).await.unwrap();
        let saved = repository.load_runtime_settings().await.unwrap();
        let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
            .load_runtime_snapshot()
            .await
            .unwrap();
        assert_eq!(saved.overload_wait_action, action);
        assert_eq!(saved.overload_retry_delays_seconds, delays);
        assert_eq!(snapshot.settings.overload_wait_action, action);
        assert_eq!(snapshot.settings.overload_retry_delays_seconds, delays);
        assert_eq!(
            snapshot.settings.request_tuning.max_retry_after_seconds,
            Some(412)
        );
    }
    for invalid in [vec![Some(-1_i64)], vec![None], vec![Some(4_294_967_296)]] {
        let error =
            sqlx::query("update runtime_settings set overload_retry_delays_seconds=$1 where id=1")
                .bind(invalid)
                .execute(&db.pool)
                .await
                .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    db.close().await;
}

fn settings_migrator_through(version: i64) -> sqlx::migrate::Migrator {
    sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version <= version)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    }
}

#[tokio::test]
async fn account_rpm_upgrade_preserves_settings_and_rejects_rolling() {
    use gateway_core::settings::OpenAiCorrelationScope;
    use gateway_store::postgres::{check_migrations, verify_migrations};
    let old = settings_migrator_through(131);
    let Some(db) = TestDatabase::create_with_migrator("rpm_upgrade", &old).await else {
        return;
    };
    let old_request: Value = sqlx::query_scalar(
        "update runtime_settings set openai_request_settings_json = openai_request_settings_json ||
         '{\"residency\":\"eu\",\"oauthGuardianReviewModel\":false}'::jsonb
         where id=1 returning openai_request_settings_json",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let failure = check_migrations(&db.pool).await.unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("does not support a rolling upgrade"),
        "{failure}"
    );
    assert!(verify_migrations(&db.pool).await.is_err());
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    verify_migrations(&db.pool).await.unwrap();
    assert!(
        check_migrations(&db.pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("initialized cluster")
    );
    let (request, bound): (Value, bool) = sqlx::query_as(
        "select openai_request_settings_json - 'correlationScope', cluster_id is not null
         from runtime_settings where id=1",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(!bound);
    assert_eq!(request, old_request);
    let repository = PgRuntimeSettingsRepository::new(db.pool.clone());
    let upgraded = repository.load_runtime_settings().await.unwrap();
    assert_eq!(upgraded.max_rpm_per_account, 0);
    assert_eq!(
        upgraded.openai_request_settings.correlation_scope,
        OpenAiCorrelationScope::ClientAccount
    );
    let mut update = settings_with_margin(3600);
    update.max_rpm_per_account = u32::MAX;
    update.openai_request_settings.correlation_scope = OpenAiCorrelationScope::ClientKey;
    repository.update_runtime_settings(update).await.unwrap();
    let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert_eq!(snapshot.settings.max_rpm_per_account, u32::MAX);
    assert_eq!(
        snapshot.settings.openai_request_settings.correlation_scope,
        OpenAiCorrelationScope::ClientKey
    );
    sqlx::query("update runtime_settings set cluster_id='test', cluster_timezone='UTC', coordination_generation=gen_random_uuid(), coordination_initialized=true where id=1")
        .execute(&db.pool).await.unwrap();
    assert_eq!(
        check_migrations(&db.pool).await.unwrap(),
        gateway_store::MigrationCheck::Current {
            version: super::TEST_MIGRATOR.iter().last().unwrap().version
        }
    );
    sqlx::query("update _sqlx_migrations set checksum='bad'::bytea where version=132")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(check_migrations(&db.pool).await.is_err());
    assert!(verify_migrations(&db.pool).await.is_err());
    db.close().await;
}

#[tokio::test]
async fn quota_reset_weights_upgrade_and_persist_through_runtime_snapshot() {
    use gateway_core::account::QuotaResetConfig;
    let old = settings_migrator_through(92);
    let Some(database) = TestDatabase::create_with_migrator("quota_reset_weights", &old).await
    else {
        return;
    };
    let before: Value = sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    settings_migrator_through(93)
        .run(&database.pool)
        .await
        .unwrap();
    let after: Value = sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(
        after["quota_reset_window_weights_json"],
        json!({"fiveHour":0,"weekly":0,"monthly":0})
    );
    for (field, value) in before.as_object().unwrap() {
        assert_eq!(&after[field], value, "{field}");
    }
    settings_migrator_through(117)
        .run(&database.pool)
        .await
        .unwrap();
    let previous: i64 = sqlx::query_scalar(
        "update runtime_settings set quota_reset_window_weights_json = $1 where id=1 returning config_revision"
    ).bind(json!({"fiveHour":0.5,"weekly":2,"monthly":0})).fetch_one(&database.pool).await.unwrap();
    super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let upgraded = repository.load_runtime_settings().await.unwrap();
    assert_eq!(
        upgraded.quota_reset_window_weights,
        QuotaResetConfig::new([0.5, 2.0, 0.0], 0).unwrap()
    );
    assert_eq!(upgraded.config_revision, upgraded.settings_revision);
    let revision: i64 =
        sqlx::query_scalar("select config_revision from runtime_settings where id=1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(revision, previous + 1);
    let defaults: Value = sqlx::query_scalar("update runtime_settings set quota_reset_window_weights_json=default where id=1 returning quota_reset_window_weights_json")
        .fetch_one(&database.pool).await.unwrap();
    assert_eq!(
        defaults,
        json!({"fiveHour":0,"weekly":0,"monthly":0,"toleranceMinutes":0})
    );
    let weights = QuotaResetConfig::new([1.5, 2.0, 0.0], 30).unwrap();
    for strategy in ["quota_reset_priority", "smart", "sticky"] {
        let mut update = settings_with_margin(3_600);
        update.rotation_strategy = strategy.to_owned();
        update.quota_reset_window_weights = weights;
        repository.update_runtime_settings(update).await.unwrap();
        let loaded = repository.load_runtime_settings().await.unwrap();
        assert_eq!(loaded.quota_reset_window_weights, weights);
        assert_eq!(loaded.rotation_strategy, strategy);
        let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
            .load_runtime_snapshot()
            .await
            .unwrap();
        assert_eq!(snapshot.settings.quota_reset_window_weights, weights);
        assert_eq!(snapshot.settings.rotation_strategy, strategy);
    }
    database.close().await;
}

#[tokio::test]
async fn openai_settings_upgrade_imports_legacy_values_once_and_preserves_edits() {
    use gateway_core::{
        account::OpenAiRequestCountry, provider_ports::ProviderRuntimePolicyPort,
        settings::OpenAiWebSocketPoolSettings,
    };
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version <= 102)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(database) = TestDatabase::create_with_migrator("openai_runtime_upgrade", &old).await
    else {
        return;
    };
    sqlx::query("update runtime_settings set openai_request_country_json='{\"mode\":\"custom\",\"country\":\"CA\"}', openai_oauth_guardian_review_model=false, request_tuning_json='{\"websocketMaxAgeMs\":90000,\"websocketStreamIdleTimeoutMs\":0,\"maxRequestAttempts\":9}'")
        .execute(&database.pool).await.unwrap();
    super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let defaults = repository.load_runtime_settings().await.unwrap();
    assert_eq!(defaults.openai_request_settings.residency.as_deref(), None);
    assert!(!defaults.openai_request_settings.oauth_guardian_review_model);
    assert_eq!(
        defaults.openai_request_settings.request_country,
        OpenAiRequestCountry::Custom {
            country: "CA".into()
        }
    );
    let legacy = OpenAiWebSocketPoolSettings {
        enabled: false,
        max_age_ms: 120000,
        fast_path_budget_ms: 321,
        idle_timeout_ms: 654000,
        stream_idle_timeout_ms: 777000,
    };
    repository
        .import_legacy_openai_settings(None, Some("us_cr".into()), legacy)
        .await
        .unwrap();
    let imported = repository.load_runtime_settings().await.unwrap();
    assert_eq!(imported.openai_request_settings.residency, None);
    assert_eq!(
        imported
            .openai_request_settings
            .account_routing_override
            .as_deref(),
        Some("us_cr")
    );
    assert_eq!(
        imported.openai_websocket_pool,
        OpenAiWebSocketPoolSettings {
            max_age_ms: 90000,
            stream_idle_timeout_ms: 0,
            ..legacy
        }
    );
    assert_eq!(imported.request_tuning.max_request_attempts, Some(9));
    assert_eq!(imported.request_tuning.websocket_max_age_ms, None);
    let mut update = settings_with_margin(100);
    update.openai_request_settings = imported.openai_request_settings.clone();
    update.openai_request_settings.account_routing_override = None;
    update.openai_websocket_pool = OpenAiWebSocketPoolSettings {
        fast_path_budget_ms: 1234,
        ..Default::default()
    };
    repository.update_runtime_settings(update).await.unwrap();
    let saved = repository.load_runtime_settings().await.unwrap();
    let restarted = PgRuntimeSettingsRepository::new(database.pool.clone());
    restarted
        .import_legacy_openai_settings(Some("ignored".into()), Some("ignored".into()), legacy)
        .await
        .unwrap();
    assert_eq!(restarted.load_runtime_settings().await.unwrap(), saved);
    assert_eq!(
        restarted.load_openai_request_settings().await.unwrap(),
        saved.openai_request_settings
    );
    let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert_eq!(
        snapshot.settings.openai_websocket_pool,
        saved.openai_websocket_pool
    );
    assert_eq!(
        snapshot.settings.openai_request_settings,
        saved.openai_request_settings
    );
    for invalid in [
        json!({"fastPathBudgetMs": 15001}),
        json!({"maxAgeMs": 0}),
        json!({"enabled": "false"}),
        json!({"maxConnecting": 8}),
    ] {
        assert!(sqlx::query("update runtime_settings set openai_websocket_pool_json=openai_websocket_pool_json || $1").bind(invalid).execute(&database.pool).await.is_err());
    }
    database.close().await;
}

#[tokio::test]
async fn prompt_rewrite_order_scope_optional_updates_and_snapshot_round_trip() {
    let Some(database) = TestDatabase::create("prompt_rewrite").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    assert!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .prompt_rewrite_rules
            .is_empty()
    );
    let expected = json!([
        {"name":"Scoped","providers":["antigravity","xai"],"matchMode":"prefix","pattern":"example","replacement":"first"},
        {"name":"Global","providers":[],"matchMode":"prefix","pattern":"example","replacement":"second"}
    ]);
    let mut update = settings_with_margin(300);
    update.prompt_rewrite_rules = Some(serde_json::from_value(expected.clone()).unwrap());
    repository.update_runtime_settings(update).await.unwrap();
    repository
        .update_runtime_settings(settings_with_margin(600))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(
            repository
                .load_runtime_settings()
                .await
                .unwrap()
                .prompt_rewrite_rules
        )
        .unwrap(),
        expected
    );
    let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(snapshot.settings.prompt_rewrite_rules).unwrap(),
        expected
    );
    let mut invalid = settings_with_margin(600);
    invalid.prompt_rewrite_rules = Some(
        serde_json::from_value(
            json!([{"name":"Invalid","matchMode":"regex","pattern":"[","replacement":""}]),
        )
        .unwrap(),
    );
    assert!(repository.update_runtime_settings(invalid).await.is_err());
    assert_eq!(
        serde_json::to_value(
            repository
                .load_runtime_settings()
                .await
                .unwrap()
                .prompt_rewrite_rules
        )
        .unwrap(),
        expected
    );
    let mut clear = settings_with_margin(600);
    clear.prompt_rewrite_rules = Some(Vec::new());
    repository.update_runtime_settings(clear).await.unwrap();
    assert!(
        repository
            .load_runtime_settings()
            .await
            .unwrap()
            .prompt_rewrite_rules
            .is_empty()
    );
    database.close().await;
}

#[tokio::test]
async fn prompt_rewrite_migration_adds_empty_rules_without_changing_existing_settings() {
    let prompt_rules = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 107)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 106)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("prompt_rules_upgrade", &old).await else {
        return;
    };
    sqlx::query("update runtime_settings set config_revision=42,settings_revision=38,refresh_margin_seconds=245,max_concurrent_per_account=3,account_affinity='strict'").execute(&db.pool).await.unwrap();
    let before: Value = sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    prompt_rules.run(&db.pool).await.unwrap();
    let mut after: Value =
        sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        after
            .as_object_mut()
            .unwrap()
            .remove("prompt_rewrite_rules_json"),
        Some(json!([]))
    );
    assert_eq!(before, after);
    prompt_rules.run(&db.pool).await.unwrap();
    db.close().await;
}

#[tokio::test]
async fn openai_request_defaults_migration_preserves_explicit_policies_and_advances_revision_once()
{
    use gateway_core::account::OpenAiRequestCountry;
    let old = settings_migrator_through(111);
    // 只检查 0112 的修订号与幂等性；0118 会独立推进修订号。
    let request_defaults = settings_migrator_through(112);
    for (country, residency, expected_country, expected_residency, changed) in [
        (
            json!({"mode":"follow_location"}),
            json!("us"),
            json!({"mode":"default"}),
            Value::Null,
            true,
        ),
        (
            json!({"mode":"custom","country":"JP"}),
            json!("us"),
            json!({"mode":"custom","country":"JP"}),
            Value::Null,
            true,
        ),
        (
            json!({"mode":"follow_location"}),
            json!("eu"),
            json!({"mode":"default"}),
            json!("eu"),
            true,
        ),
        (
            json!({"mode":"passthrough"}),
            json!("eu"),
            json!({"mode":"passthrough"}),
            json!("eu"),
            false,
        ),
        (
            json!({"mode":"default"}),
            Value::Null,
            json!({"mode":"default"}),
            Value::Null,
            false,
        ),
    ] {
        let Some(database) =
            TestDatabase::create_with_migrator("openai_request_defaults", &old).await
        else {
            return;
        };
        let settings = json!({"requestCountry":country,"residency":residency,"oauthGuardianReviewModel":false,"accountRoutingOverride":"custom-route"});
        sqlx::query("update runtime_settings set openai_request_settings_json=$1, config_revision=40, settings_revision=39 where id=1")
            .bind(&settings).execute(&database.pool).await.unwrap();
        let before: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        request_defaults.run(&database.pool).await.unwrap();
        let after: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        assert_eq!(
            after["openai_request_settings_json"],
            json!({"requestCountry":expected_country,"residency":expected_residency,"oauthGuardianReviewModel":false,"accountRoutingOverride":"custom-route"})
        );
        assert_eq!(after["config_revision"], if changed { 41 } else { 40 });
        assert_eq!(after["settings_revision"], if changed { 41 } else { 39 });
        for (field, value) in before.as_object().unwrap() {
            if !matches!(
                field.as_str(),
                "openai_request_settings_json"
                    | "config_revision"
                    | "settings_revision"
                    | "updated_at"
            ) {
                assert_eq!(&after[field], value, "unrelated field {field}");
            }
        }
        request_defaults.run(&database.pool).await.unwrap();
        let repeated: Value =
            sqlx::query_scalar("select to_jsonb(s) from runtime_settings s where id=1")
                .fetch_one(&database.pool)
                .await
                .unwrap();
        assert_eq!(repeated, after);
        database.close().await;
    }
    let Some(database) = TestDatabase::create("openai_fresh_defaults").await else {
        return;
    };
    let settings = PgRuntimeSettingsRepository::new(database.pool.clone())
        .load_runtime_settings()
        .await
        .unwrap();
    assert_eq!(
        settings.openai_request_settings.request_country,
        OpenAiRequestCountry::Default {}
    );
    assert!(settings.openai_request_settings.residency.is_none());
    database.close().await;
}

#[tokio::test]
async fn provider_settings_replace_only_submitted_providers() {
    use gateway_core::{
        account::OpaqueProviderData, provider_ports::ProviderRuntimePolicyPort,
        routing::ProviderKind,
    };
    let Some(database) = TestDatabase::create("provider_settings").await else {
        return;
    };
    let repository = PgRuntimeSettingsRepository::new(database.pool.clone());
    let provider = ProviderKind::new("antigravity").unwrap();
    assert!(
        repository
            .load_provider_settings(&provider)
            .await
            .unwrap()
            .is_none()
    );
    let mut update = settings_with_margin(3600);
    update.provider_settings.insert(
        provider.clone(),
        OpaqueProviderData::new(
            json!({"backgroundRefresh":false})
                .as_object()
                .unwrap()
                .clone(),
        ),
    );
    repository.update_runtime_settings(update).await.unwrap();
    repository
        .update_runtime_settings(settings_with_margin(7200))
        .await
        .unwrap();
    let saved = repository.load_runtime_settings().await.unwrap();
    assert_eq!(
        saved.provider_settings[&provider].expose_to_provider()["backgroundRefresh"],
        false
    );
    assert_eq!(
        repository
            .load_provider_settings(&provider)
            .await
            .unwrap()
            .as_ref(),
        saved.provider_settings.get(&provider)
    );
    let mut update = settings_with_margin(7200);
    update.provider_settings.insert(
        provider.clone(),
        OpaqueProviderData::new(Default::default()),
    );
    repository.update_runtime_settings(update).await.unwrap();
    assert!(
        repository
            .load_provider_settings(&provider)
            .await
            .unwrap()
            .unwrap()
            .expose_to_provider()
            .is_empty()
    );
    database.close().await;
}
