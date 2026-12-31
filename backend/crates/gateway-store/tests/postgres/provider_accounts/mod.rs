mod core_adapter;
mod native_updates;
use std::{
    collections::BTreeMap,
    num::NonZeroU32,
    time::{Duration, SystemTime},
};

mod auth_recovery;
mod authorization;
mod excel;
mod model_access;
mod model_cooldown;
mod peer_sharing;
mod plan_filters;
mod platform_icons;
mod quota_forecast;
mod quota_reauthorization;
mod state_retention;
mod usage_projection;

use chrono::{SubsecRound, TimeDelta, Utc};
use gateway_admin::{
    model::{
        MutationActor, MutationContext, PageSize,
        accounts::{
            AccountListQuery, AccountRuntimeSnapshot, AccountSort, AccountSortField, AccountStatus,
            AccountUsageWindowQuery, BatchUpdateAccounts, DeleteAccounts, SortDirection,
            UpdateAccount,
        },
        observability::TimeRange,
        provider_credentials::{
            AuthorizationCommit, AuthorizationCredentialCommit, AuthorizationMutationTarget,
            AuthorizationOwnerBinding, AuthorizationReceiptKey, CredentialListQuery,
            CredentialListWindow, CredentialStateFilter, PendingAuthorizationMutation,
            PreparedCredentialCreate, ProviderDocument,
        },
    },
    ports::store::AccountStore,
};
use gateway_core::account::{
    AccountErrorReason, AccountStateChange, CredentialCasOutcome, CredentialCasUpdate,
    CredentialRevision, CredentialState, OpaqueProviderData, PlaintextCredential,
    ProviderAccountId, ProviderAccountIdentity, ProviderAccountStore, ProviderAccountUpdate,
    ProviderRefreshQuery, QuotaAccessChange, QuotaAccessState, QuotaEvidence, QuotaObservation,
    QuotaObservationTouch, QuotaState, QuotaWriteOutcome,
};
use gateway_core::routing::{AccountGroupId, ProviderKind};
use gateway_store::{
    ConflictKind, JsonObject, Revision, StoreError,
    postgres::{
        AdminAuditActorKind, AdminAuditEvent, BatchUpdateProviderAccountsAdmin,
        DeleteProviderAccounts, ImportProviderAccounts, NewProviderAccount, PgAdminAccountStore,
        PgProviderAccountRepository, ProviderAccountAdminRepository, ProviderAccountAdminScope,
        ProviderAccountRepository, ProviderCredentialUpdate, RotateProviderAccount,
        UpdateProviderAccount,
    },
};
use serde_json::json;

use super::{TestDatabase, admin_account_store};

mod cumulative_costs;
mod devices;
mod purchase_costs;
mod timestamps;

#[tokio::test]
async fn account_import_and_rotation_validate_before_acquiring_a_database_connection() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://test@localhost/test")
        .unwrap();
    pool.close().await;
    let repository = PgProviderAccountRepository::new(pool);
    let import = repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![],
            audit: audit("invalid-import", "import", "accounts"),
        })
        .await
        .unwrap_err();
    let rotation = repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            profile: profile("acct_validation", "synthetic account"),
            replacement_identity: None,
            credential: credential_update("acct_different", 1, "synthetic-invalid-rotation"),
            audit: audit("invalid-rotation", "rotate", "acct_validation"),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(import, StoreError::InvalidData { .. })
            && matches!(rotation, StoreError::InvalidData { .. }),
        "invalid account commands must fail validation before database availability: {import:?}, {rotation:?}"
    );
}

#[tokio::test]
async fn optional_oauth_names_persist_and_bulk_import_applies_explicit_names() {
    use gateway_admin::model::accounts::AccountImportSettings;
    use gateway_admin::model::provider_credentials::{
        CredentialImportCommit, PreparedCredentialImport,
    };
    let Some(database) = TestDatabase::create("optional_oauth_names").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let mut unnamed = account("acct_unnamed", "owner-unnamed");
    unnamed.name = String::new();
    repository
        .insert_provider_account(unnamed.clone())
        .await
        .unwrap();
    assert_eq!(
        repository
            .load_provider_account("acct_unnamed")
            .await
            .unwrap()
            .unwrap()
            .summary
            .name,
        ""
    );
    sqlx::query(
        "update provider_accounts set custom_name='Keep individual' where id='acct_unnamed'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let settings = AccountImportSettings {
        platform_icon: None,
        credential_proxy_id: None,
        template_proxy_mode: None,
        purchase_cost: None,
        clear_outbound_proxy: false,
        egress_mode: None,
        model_access: None,
        custom_name: Some("  Import batch  ".into()),
        enabled: true,
        turn_state_injection_enabled: None,
        request_proxy_source: None,
        rpm_limit: None,
        concurrency_limit: Some(None),
        weight: Some(gateway_core::account::AccountWeight::DEFAULT),
        group_ids: vec![],
    };
    let scope = ProviderAccountAdminScope {
        provider_kind: "openai".into(),
    };
    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: Some(settings.clone()),
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![unnamed.clone(), account("acct_bulk_second", "owner-second")],
            audit: audit("audit_bulk_optional_name", "import", "acct_unnamed"),
        })
        .await
        .unwrap();
    assert_eq!(
        repository
            .load_provider_account("acct_unnamed")
            .await
            .unwrap()
            .unwrap()
            .summary
            .custom_name
            .as_deref(),
        Some("Import batch")
    );
    assert_eq!(
        repository
            .load_provider_account("acct_bulk_second")
            .await
            .unwrap()
            .unwrap()
            .summary
            .custom_name
            .as_deref(),
        Some("Import batch")
    );
    sqlx::query(
        "update provider_accounts set custom_name='Keep individual' where id='acct_bulk_second'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    for (index, name) in [None, Some("   ")].into_iter().enumerate() {
        let mut unnamed_settings = settings.clone();
        unnamed_settings.custom_name = name.map(str::to_owned);
        repository
            .import_provider_accounts(ImportProviderAccounts {
                settings: Some(unnamed_settings),
                outbound_proxy: None,
                scope: scope.clone(),
                accounts: vec![unnamed.clone(), account("acct_bulk_second", "owner-second")],
                audit: audit(
                    &format!("audit_bulk_unnamed_{index}"),
                    "import",
                    "acct_unnamed",
                ),
            })
            .await
            .unwrap();
        for (id, expected) in [
            ("acct_unnamed", "Import batch"),
            ("acct_bulk_second", "Keep individual"),
        ] {
            assert_eq!(
                repository
                    .load_provider_account(id)
                    .await
                    .unwrap()
                    .unwrap()
                    .summary
                    .custom_name
                    .as_deref(),
                Some(expected)
            );
        }
    }
    let mut invalid_settings = settings.clone();
    invalid_settings.custom_name = Some("invalid\nname".into());
    assert!(
        repository
            .import_provider_accounts(ImportProviderAccounts {
                settings: Some(invalid_settings),
                outbound_proxy: None,
                scope: scope.clone(),
                accounts: vec![
                    unnamed.clone(),
                    account("acct_rejected_name", "rejected-owner")
                ],
                audit: audit("audit_invalid_bulk_name", "import", "acct_unnamed"),
            })
            .await
            .is_err()
    );
    assert!(
        repository
            .load_provider_account("acct_rejected_name")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        repository
            .load_provider_account("acct_unnamed")
            .await
            .unwrap()
            .unwrap()
            .summary
            .custom_name
            .as_deref(),
        Some("Import batch")
    );
    let mut settings = settings;
    settings.custom_name = Some("Single only".into());
    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: Some(settings.clone()),
            outbound_proxy: None,
            scope,
            accounts: vec![unnamed],
            audit: audit("audit_single_optional_name", "import", "acct_unnamed"),
        })
        .await
        .unwrap();
    assert_eq!(
        repository
            .load_provider_account("acct_unnamed")
            .await
            .unwrap()
            .unwrap()
            .summary
            .custom_name
            .as_deref(),
        Some("Single only")
    );
    let imported = admin_account_store(&database.pool)
        .commit_credential_import(
            CredentialImportCommit {
                outbound_proxy: None,
                settings: Some(settings),
                prepared: PreparedCredentialImport {
                    provider_kind: ProviderKind::new("openai").unwrap(),
                    credentials: vec![
                        authorization::credential("acct_named_audit_a", "named-audit-a"),
                        authorization::credential("acct_named_audit_b", "named-audit-b"),
                    ],
                },
            },
            &MutationContext {
                actor: MutationActor::System,
                request_id: "request_named_batch".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(imported.credential_ids.len(), 2);
    let fields: Vec<String> = sqlx::query_scalar(
        "select changed_fields from admin_audit_events where admin_request_id='request_named_batch'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert!(fields.iter().any(|field| field == "custom_name"));
    database.close().await;
}

#[tokio::test]
async fn custom_names_are_atomic_searchable_and_preserve_account_identity() {
    let Some(database) = TestDatabase::create("custom_names").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for id in ["acct_name_one", "acct_name_two"] {
        repository
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
    }
    let ids = vec!["acct_name_one".to_owned(), "acct_name_two".to_owned()];
    let identity_before: Vec<serde_json::Value> = sqlx::query_scalar(
        "select to_jsonb(a)-array['custom_name','updated_at'] from provider_accounts a order by id",
    )
    .fetch_all(&database.pool)
    .await
    .unwrap();
    let store = admin_account_store(&database.pool);
    let command = BatchUpdateAccounts {
        platform_icon: None,
        credential_proxy_id: None,
        quota_settings: Default::default(),
        auto_use_quota_credits: None,
        purchase_cost: None,
        egress_mode: None,
        model_access: Default::default(),
        custom_name: Some(Some("  Local batch  ".into())),
        account_ids: ids.clone(),
        enabled: None,
        turn_state_injection_enabled: None,
        request_proxy_source: Default::default(),
        rpm_limit: None,
        concurrency_limit: None,
        weight: None,
        group_ids: None,
        outbound_proxy: None,
    };
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "custom-name-update".into(),
    };
    store
        .batch_update_accounts(command.clone(), Default::default(), &context)
        .await
        .unwrap();
    for id in &ids {
        let loaded = repository.load_provider_account(id).await.unwrap().unwrap();
        assert_eq!(loaded.summary.custom_name.as_deref(), Some("Local batch"));
    }
    let identity_after: Vec<serde_json::Value> = sqlx::query_scalar(
        "select to_jsonb(a)-array['custom_name','updated_at'] from provider_accounts a order by id",
    )
    .fetch_all(&database.pool)
    .await
    .unwrap();
    assert_eq!(identity_after, identity_before);
    let result = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(20).unwrap(),
                provider_kind: None,
                group_filter: None,
                search: Some("local batch".into()),
                status: None,
                plan_type: None,
                sort: Vec::new(),
            },
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.items.len(), 2);
    assert!(
        result
            .items
            .iter()
            .all(|item| item.account.custom_name.as_deref() == Some("Local batch"))
    );

    // Group failure must roll the name back in the same settings transaction.
    assert!(
        store
            .batch_update_accounts(
                BatchUpdateAccounts {
                    platform_icon: None,
                    auto_use_quota_credits: None,
                    purchase_cost: None,
                    model_access: Default::default(),
                    custom_name: Some(Some("Not committed".into())),
                    group_ids: Some(vec![
                        AccountGroupId::new("grp_00000000000000000000000000000099").unwrap()
                    ]),
                    ..command.clone()
                },
                Default::default(),
                &context
            )
            .await
            .is_err()
    );
    assert_eq!(
        repository
            .load_provider_account(&ids[0])
            .await
            .unwrap()
            .unwrap()
            .summary
            .custom_name
            .as_deref(),
        Some("Local batch")
    );
    for name in [
        None,
        Some(None),
        Some(Some("Renamed".into())),
        Some(Some("a".repeat(512))),
        Some(Some("名".repeat(170))),
        Some(Some("   ".into())),
    ] {
        store
            .batch_update_accounts(
                BatchUpdateAccounts {
                    platform_icon: None,
                    auto_use_quota_credits: None,
                    purchase_cost: None,
                    model_access: Default::default(),
                    custom_name: name.clone(),
                    ..command.clone()
                },
                Default::default(),
                &context,
            )
            .await
            .unwrap();
        let expected = match name {
            None => Some("Local batch"),
            Some(Some(ref value)) if !value.trim().is_empty() => Some(value.trim()),
            _ => None,
        };
        assert_eq!(
            repository
                .load_provider_account(&ids[0])
                .await
                .unwrap()
                .unwrap()
                .summary
                .custom_name
                .as_deref(),
            expected
        );
    }
    database.close().await;
}

#[tokio::test]
async fn model_success_rates_preserve_usage_across_window_and_rolling_reads() {
    let Some(database) = TestDatabase::create("account_model_health").await else {
        return;
    };
    PgProviderAccountRepository::new(database.pool.clone())
        .insert_provider_account(account("acct_health", "user-health"))
        .await
        .unwrap();
    let start = chrono::DateTime::from_timestamp(Utc::now().timestamp().div_euclid(3600) * 3600, 0)
        .unwrap()
        - TimeDelta::hours(3);
    for (index, (id, model, outcome, status)) in [
        ("health_success", "mixed", "succeeded", 200),
        ("health_retry", "mixed", "succeeded", 200),
        ("health_failed", "mixed", "failed", 502),
        ("health_incomplete", "mixed", "incomplete", 200),
        ("health_cancelled", "mixed", "cancelled", 408),
        ("health_caller", "mixed", "failed", 400),
        ("health_recovered", "mixed", "failed", 502),
        ("health_only_failed", "failed-only", "failed", 502),
        ("health_only_cancelled", "no-sample", "cancelled", 499),
        ("health_only_caller", "no-sample", "failed", 400),
    ]
    .into_iter()
    .enumerate()
    {
        seed_model_request(
            &database.pool,
            ModelRequestSeed {
                request_id: id,
                account_id: "acct_health",
                provider_kind: "openai",
                model,
                total_tokens: 11,
                cost_amount: "2.5",
                started_at: start + TimeDelta::minutes(5 + index as i64 * 5),
            },
        )
        .await
        .unwrap();
        sqlx::query("update model_requests set outcome=$2,client_status_code=$3,attempt_count=case when id='health_retry' then 3 else 1 end where id=$1")
            .bind(id).bind(outcome).bind(status).execute(&database.pool).await.unwrap();
    }
    sqlx::query("update model_requests set recovery_request_id='health_retry',recovered_at=completed_at,recovery_attempt_count=1,recovery_retry_delay_ms=0,recovery_total_latency_ms=1 where id='health_recovered'")
        .execute(&database.pool).await.unwrap();
    let windows = [
        AccountUsageWindowQuery {
            models: None,
            account_id: "acct_health".to_owned(),
            key: "whole".to_owned(),
            range: TimeRange {
                start,
                end: start + TimeDelta::hours(2),
            },
        },
        AccountUsageWindowQuery {
            models: None,
            account_id: "acct_health".to_owned(),
            key: "boundary".to_owned(),
            range: TimeRange {
                start: start + TimeDelta::minutes(3),
                end: start + TimeDelta::minutes(117),
            },
        },
    ];
    let store = admin_account_store(&database.pool);
    let source = store.load_account_usage_by_windows(&windows).await.unwrap();
    assert_eq!(source.len(), windows.len());
    for result in &source {
        let usage = &result.usage;
        assert_eq!((usage.request_count, usage.total_tokens), (2, Some(22)));
        assert_eq!(usage.costs[0].amount.as_str(), "5");
        assert_eq!(usage.cost_coverage.provider_reported_count, 2);
        let mixed = usage
            .models
            .iter()
            .find(|model| model.model == "mixed")
            .unwrap();
        assert_eq!(mixed.health.success_rate(), Some(50.0));
        assert_eq!(mixed.health.success_requests, 2);
        assert_eq!(mixed.health.failed_requests, 1);
        assert_eq!(mixed.health.cancelled_requests, 1);
        assert_eq!(mixed.health.caller_error_requests, 1);
        assert_eq!(mixed.health.incomplete_requests, 1);
        let failed = usage
            .models
            .iter()
            .find(|model| model.model == "failed-only")
            .unwrap();
        assert_eq!(failed.health.success_rate(), Some(0.0));
        assert_eq!(failed.last_used_at, None);
        assert!(failed.costs.is_empty());
        let excluded = usage
            .models
            .iter()
            .find(|model| model.model == "no-sample")
            .unwrap();
        assert_eq!(excluded.health.success_rate(), None);
        assert_eq!(excluded.health.cancelled_requests, 1);
        assert_eq!(excluded.health.caller_error_requests, 1);
    }
    super::drain_analytics(&database.pool).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        source
    );
    // 保留旧桶中取消的 408、499 误计，继续验证滚动读取及后续终态变更和删除。
    seed_legacy_cancelled_caller_errors(&database.pool, 2).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        source
    );
    let rolling = store
        .load_account_usage(windows[0].range, &["acct_health".to_owned()])
        .await
        .unwrap();
    assert_eq!(rolling[0].models.len(), source[0].usage.models.len());
    for model in &rolling[0].models {
        assert_eq!(
            model.health,
            source[0]
                .usage
                .models
                .iter()
                .find(|expected| expected.model == model.model)
                .unwrap()
                .health
        );
    }

    // 待处理的终态变更也要同步撤销或补回用量、费用和最近使用时间。
    sqlx::query("update model_requests set outcome='failed',client_status_code=502 where id in ('health_success','health_retry')")
        .execute(&database.pool).await.unwrap();
    sqlx::query("update model_requests set outcome='succeeded',client_status_code=200 where id='health_only_failed'")
        .execute(&database.pool).await.unwrap();
    sqlx::query("delete from model_requests where id='health_failed'")
        .execute(&database.pool)
        .await
        .unwrap();
    let pending = store.load_account_usage_by_windows(&windows).await.unwrap();
    assert_eq!(pending.len(), windows.len());
    for result in &pending {
        assert_eq!(
            (result.usage.request_count, result.usage.total_tokens),
            (1, Some(11))
        );
        assert_eq!(result.usage.costs[0].amount.as_str(), "2.5");
        let mixed = result
            .usage
            .models
            .iter()
            .find(|model| model.model == "mixed")
            .unwrap();
        assert_eq!(mixed.health.success_rate(), Some(0.0));
        assert_eq!(mixed.health.failed_requests, 2);
        assert_eq!(mixed.health.cancelled_requests, 1);
        assert_eq!(mixed.health.caller_error_requests, 1);
        assert_eq!(mixed.last_used_at, None);
        assert!(mixed.costs.is_empty());
        let recovered = result
            .usage
            .models
            .iter()
            .find(|model| model.model == "failed-only")
            .unwrap();
        assert_eq!(recovered.health.success_rate(), Some(100.0));
    }
    super::drain_analytics(&database.pool).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        pending
    );
    database.close().await;
}

#[tokio::test]
async fn custom_names_and_retired_storage_survive_reimport_rotation_and_credential_refresh() {
    use gateway_admin::model::accounts::AccountImportSettings;
    let Some(database) = TestDatabase::create("custom_name_retention").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let id = "acct_custom_name";
    let warning_at = "2026-09-27T00:00:00Z"
        .parse::<chrono::DateTime<chrono::Utc>>()
        .unwrap();
    let scope = ProviderAccountAdminScope {
        provider_kind: "openai".into(),
    };
    for (index, name) in [Some("  New batch  "), None, Some("   ")]
        .into_iter()
        .enumerate()
    {
        repository
            .import_provider_accounts(ImportProviderAccounts {
                settings: Some(AccountImportSettings {
                    platform_icon: None,
                    credential_proxy_id: None,
                    template_proxy_mode: None,
                    purchase_cost: None,
                    clear_outbound_proxy: false,
                    egress_mode: None,
                    model_access: Default::default(),
                    custom_name: name.map(str::to_owned),
                    enabled: true,
                    turn_state_injection_enabled: None,
                    request_proxy_source: None,
                    rpm_limit: None,
                    concurrency_limit: Some(None),
                    weight: Some(gateway_core::account::AccountWeight::DEFAULT),
                    group_ids: vec![],
                }),
                outbound_proxy: None,
                scope: scope.clone(),
                accounts: vec![account(id, "custom-name-owner")],
                audit: audit(&format!("audit_custom_import_{index}"), "import", id),
            })
            .await
            .unwrap();
        if index == 0 {
            // Seed a legacy stored value directly: new imports no longer set it.
            sqlx::query("update provider_accounts set excel_403_warning_at=$2, excel_ignore_encrypted_content=true where id=$1")
                .bind(id)
                .bind(warning_at)
                .execute(&database.pool)
                .await
                .unwrap();
        }
        assert_eq!(
            repository
                .load_provider_account(id)
                .await
                .unwrap()
                .unwrap()
                .summary
                .excel_403_warning_at,
            Some(warning_at)
        );
        assert_eq!(
            repository
                .load_provider_account(id)
                .await
                .unwrap()
                .unwrap()
                .summary
                .custom_name
                .as_deref(),
            Some("New batch")
        );
        assert!(
            repository
                .get_account(&ProviderAccountId::new(id).unwrap())
                .await
                .unwrap()
                .unwrap()
                .excel_ignore_encrypted_content()
        );
    }
    let current = repository
        .load_provider_account(id)
        .await
        .unwrap()
        .unwrap()
        .summary;
    repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope,
            profile: profile(id, "Upstream updated name"),
            replacement_identity: None,
            credential: credential_update(
                id,
                current.credential_revision.get(),
                "synthetic-rotation",
            ),
            audit: audit("audit_custom_rotation", "rotate", id),
        })
        .await
        .unwrap();
    let account_id = ProviderAccountId::new(id).unwrap();
    let current = repository.get_account(&account_id).await.unwrap().unwrap();
    assert!(current.excel_ignore_encrypted_content());
    let refresh = CredentialCasUpdate::new(
        account_id.clone(),
        current.revision(),
        ProviderAccountUpdate {
            account_id,
            name: "Upstream refreshed name".into(),
            email: current.email().map(str::to_owned),
            plan_type: None,
        },
        PlaintextCredential::new(
            json!({"access_token":"synthetic-refreshed"})
                .as_object()
                .unwrap()
                .clone(),
        ),
        true,
        None,
        None,
    )
    .unwrap();
    assert!(matches!(
        repository
            .compare_and_swap_credential(refresh)
            .await
            .unwrap(),
        CredentialCasOutcome::Updated(_)
    ));
    assert_eq!(
        repository
            .load_provider_account(id)
            .await
            .unwrap()
            .unwrap()
            .summary
            .excel_403_warning_at,
        Some(warning_at)
    );
    assert_eq!(
        repository
            .load_provider_account(id)
            .await
            .unwrap()
            .unwrap()
            .summary
            .custom_name
            .as_deref(),
        Some("New batch")
    );
    assert!(
        repository
            .get_account(&ProviderAccountId::new(id).unwrap())
            .await
            .unwrap()
            .unwrap()
            .excel_ignore_encrypted_content()
    );
    database.close().await;
}

#[tokio::test]
async fn explicit_quota_plan_is_fenced_and_survives_token_only_refreshes() {
    let Some(database) = TestDatabase::create("quota_plan_refresh").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let id = ProviderAccountId::new("acct_plan_refresh").unwrap();
    let mut seed = account(id.as_str(), "synthetic-plan-owner");
    seed.plan_type = Some("plus".to_owned());
    repository.insert_provider_account(seed).await.unwrap();
    let original = repository.get_account(&id).await.unwrap().unwrap();
    let observed_at = SystemTime::now();
    let observation = QuotaObservation {
        merge_base: None,
        quota_pause: Default::default(),
        account_id: id.clone(),
        expected_revision: original.revision(),
        plan_type: Some("pro".to_owned()),
        quota: OpaqueProviderData::new(json!({"plan_type": "pro"}).as_object().unwrap().clone()),
        observed_at,
        state: QuotaState::allowed(observed_at),
    };
    assert_eq!(
        repository
            .compare_and_swap_quota(observation.clone())
            .await
            .unwrap(),
        QuotaWriteOutcome::Updated
    );
    let stale = QuotaObservation {
        observed_at: observed_at - Duration::from_secs(1),
        plan_type: Some("free".to_owned()),
        ..observation.clone()
    };
    assert_eq!(
        repository.compare_and_swap_quota(stale).await.unwrap(),
        QuotaWriteOutcome::Conflict
    );
    let mut saved_quota = repository
        .get_quotas(std::slice::from_ref(&id))
        .await
        .unwrap()
        .remove(0);
    let refresh = CredentialCasUpdate::new(
        id.clone(),
        original.revision(),
        ProviderAccountUpdate {
            account_id: id.clone(),
            name: original.name().to_owned(),
            email: original.email().map(str::to_owned),
            plan_type: Some("plus".to_owned()),
        },
        PlaintextCredential::new(
            json!({"access_token":"synthetic-refreshed"})
                .as_object()
                .unwrap()
                .clone(),
        ),
        false,
        original.access_token_expires_at(),
        None,
    )
    .unwrap()
    .preserving_profile();
    assert!(matches!(
        repository
            .compare_and_swap_credential(refresh)
            .await
            .unwrap(),
        CredentialCasOutcome::Updated(_)
    ));
    let current = repository.get_account(&id).await.unwrap().unwrap();
    assert_eq!(current.plan_type(), Some("pro"));
    saved_quota.expected_revision = current.revision();
    assert_eq!(
        repository
            .get_quotas(std::slice::from_ref(&id))
            .await
            .unwrap(),
        vec![saved_quota.clone()]
    );
    assert_eq!(
        repository
            .compare_and_swap_quota(observation)
            .await
            .unwrap(),
        QuotaWriteOutcome::Conflict
    );

    let mut credential =
        credential_update(id.as_str(), current.revision().get(), "manual-synthetic");
    credential.preserve_profile = true;
    repository
        .rotate_provider_account(RotateProviderAccount {
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".to_owned(),
            },
            profile: profile(id.as_str(), "stale profile"),
            replacement_identity: None,
            credential,
            relogin_operation_id: None,
            audit: audit("audit_plan_refresh", "refresh", id.as_str()),
        })
        .await
        .unwrap();
    let refreshed = repository.get_account(&id).await.unwrap().unwrap();
    assert_eq!(refreshed.plan_type(), Some("pro"));
    assert_eq!(refreshed.name(), original.name());
    assert_eq!(refreshed.upstream_user_id(), original.upstream_user_id());
    saved_quota.expected_revision = refreshed.revision();
    assert_eq!(
        repository
            .get_quotas(std::slice::from_ref(&id))
            .await
            .unwrap(),
        vec![saved_quota]
    );
    database.close().await;
}

#[derive(sqlx::FromRow)]
struct RecoveredAccountRow {
    enabled: bool,
    credential_state: String,
    quota_access_state: String,
    quota_evidence: Option<String>,
    last_error_message: Option<String>,
    provider_quota_json: Option<serde_json::Value>,
    concurrency_limit: Option<i64>,
    weight: i16,
    provider_credentials_json: serde_json::Value,
    credential_revision: i64,
    access_token_expires_at: Option<chrono::DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct CoreRefreshRow {
    name: String,
    email: Option<String>,
    plan_type: Option<String>,
    provider_credentials_json: serde_json::Value,
    credential_revision: i64,
    credential_state: String,
    last_error_reason: Option<String>,
    last_error_message: Option<String>,
    quota_access_state: String,
    quota_evidence: Option<String>,
    quota_access_observed_at: Option<chrono::DateTime<Utc>>,
    quota_reset_at: Option<chrono::DateTime<Utc>>,
}

#[test]
fn postgres_provider_account_adapter_implements_core_port() {
    fn assert_port<T: ProviderAccountStore>() {}
    assert_port::<PgProviderAccountRepository>();

    fn assert_admin_port<T: ProviderAccountAdminRepository>() {}
    assert_admin_port::<PgProviderAccountRepository>();

    fn assert_terminal_admin_port<T: AccountStore>() {}
    assert_terminal_admin_port::<PgAdminAccountStore>();
}

#[tokio::test]
async fn refresh_candidates_should_filter_order_and_bound_in_one_query() {
    let Some(database) = TestDatabase::create("provider_refresh_candidates").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let now = Utc::now();
    let mut forced = account("acct_refresh_forced", "user-forced");
    forced.has_refresh_token = true;
    forced.access_token_expires_at = Some(now - TimeDelta::hours(3));
    forced.next_refresh_at = Some(now + TimeDelta::hours(1));
    let mut due = account("acct_refresh_due", "user-due");
    due.has_refresh_token = true;
    due.access_token_expires_at = Some(now);
    let mut retry_later = account("acct_refresh_retry_later", "user-retry-later");
    retry_later.has_refresh_token = true;
    retry_later.access_token_expires_at = Some(now);
    retry_later.next_refresh_at = Some(now + TimeDelta::hours(1));
    let mut disabled = account("acct_refresh_disabled", "user-disabled");
    disabled.has_refresh_token = true;
    disabled.access_token_expires_at = Some(now);
    disabled.enabled = false;
    let mut other_provider = account("acct_refresh_other", "user-other");
    other_provider.provider_kind = "xai".to_owned();
    other_provider.has_refresh_token = true;
    other_provider.access_token_expires_at = Some(now);
    for candidate in [forced, due, retry_later, disabled, other_provider] {
        repository
            .insert_provider_account(candidate)
            .await
            .expect("insert refresh candidate fixture");
    }

    let observed_at = SystemTime::from(now);
    let query = ProviderRefreshQuery::new(
        ProviderKind::new("openai").expect("Provider kind"),
        observed_at
            .checked_add(Duration::from_secs(5 * 60))
            .expect("refresh boundary"),
        observed_at
            .checked_sub(Duration::from_secs(2 * 60 * 60))
            .expect("force boundary"),
        observed_at,
        Vec::new(),
        NonZeroU32::new(2).expect("positive limit"),
    );
    let candidates = repository
        .list_refresh_candidates(query)
        .await
        .expect("load bounded refresh candidates");

    assert_eq!(
        candidates
            .iter()
            .map(|candidate| candidate.account.id().as_str())
            .collect::<Vec<_>>(),
        vec!["acct_refresh_forced", "acct_refresh_disabled"]
    );
    assert!(candidates.iter().all(|candidate| {
        candidate.credential.expose_to_provider()["access_token"] == "initial-secret"
    }));

    database.close().await;
}

#[tokio::test]
async fn provider_account_should_allow_missing_upstream_user_id() {
    let Some(database) = TestDatabase::create("provider_account_missing_upstream_identity").await
    else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let mut pending = account("acct_pending_identity", "unused");
    pending.upstream_user_id = None;
    pending.email = None;
    pending.credential_state = CredentialState::Ready;
    repository
        .insert_provider_account(pending)
        .await
        .expect("insert account without upstream identity");

    let stored = repository
        .load_provider_account("acct_pending_identity")
        .await
        .expect("load account")
        .expect("stored account");
    assert_eq!(
        (
            stored.summary.upstream_user_id,
            stored.summary.credential_state,
        ),
        (None, CredentialState::Unknown)
    );

    database.close().await;
}

#[tokio::test]
async fn core_quota_batch_reads_only_observed_accounts_in_one_contract_call() {
    let Some(database) = TestDatabase::create("provider_account_quota_batch").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for id in ["acct_quota_a", "acct_quota_b", "acct_quota_empty"] {
        repository
            .insert_provider_account(account(id, &format!("user-{id}")))
            .await
            .expect("insert quota fixture");
    }
    let revision = CredentialRevision::new(1).expect("revision");
    for (id, remaining) in [("acct_quota_a", 20), ("acct_quota_b", 80)] {
        let observed_at = SystemTime::now();
        let outcome = repository
            .compare_and_swap_quota(QuotaObservation {
                merge_base: None,
                quota_pause: Default::default(),
                plan_type: None,
                account_id: ProviderAccountId::new(id).expect("account id"),
                expected_revision: revision,
                quota: OpaqueProviderData::new(
                    json!({"remaining": remaining})
                        .as_object()
                        .expect("quota object")
                        .clone(),
                ),
                observed_at,
                state: QuotaState::allowed(observed_at),
            })
            .await
            .expect("persist quota");
        assert_eq!(outcome, QuotaWriteOutcome::Updated);
    }

    let mut observations = repository
        .get_quotas(&[
            ProviderAccountId::new("acct_quota_b").expect("account id"),
            ProviderAccountId::new("acct_quota_empty").expect("account id"),
            ProviderAccountId::new("acct_quota_a").expect("account id"),
        ])
        .await
        .expect("read quota batch");
    observations.sort_by(|left, right| left.account_id.cmp(&right.account_id));

    let ids = [
        "acct_quota_a",
        "acct_quota_empty",
        "acct_quota_b",
        "acct_missing",
    ]
    .map(|id| ProviderAccountId::new(id).unwrap());
    let mut versions = repository.get_quota_versions(&ids).await.unwrap();
    versions.sort_by(|left, right| left.account_id.cmp(&right.account_id));
    assert_eq!(versions.len(), observations.len());
    for (version, observation) in versions.iter().zip(&observations) {
        assert_eq!(version.account_id, observation.account_id);
        assert_eq!(version.credential_revision, observation.expected_revision);
        assert_eq!(version.observed_at, observation.observed_at);
    }
    assert_eq!(observations.len(), 2);
    assert_eq!(observations[0].account_id.as_str(), "acct_quota_a");
    assert_eq!(observations[0].expected_revision, revision);
    assert_eq!(observations[0].quota.expose_to_provider()["remaining"], 20);
    assert!(
        observations
            .iter()
            .all(|value| value.state.access() == QuotaAccessState::Allowed)
    );
    assert_eq!(
        current_revision(&database.pool).await,
        initial_revision,
        "quota observation is runtime state, not a global configuration mutation"
    );

    database.close().await;
}

#[tokio::test]
async fn quota_observation_touch_preserves_quota_state_and_advances_account_update_time() {
    let Some(database) = TestDatabase::create("provider_account_quota_touch").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let account_id = ProviderAccountId::new("acct_quota_touch").expect("account id");
    repository
        .insert_provider_account(account(account_id.as_str(), "user-quota-touch"))
        .await
        .expect("insert quota fixture");
    let revision = CredentialRevision::new(1).expect("revision");
    let observed_at = SystemTime::now()
        .checked_sub(Duration::from_secs(60))
        .expect("old observation time");
    let touched_at = observed_at
        .checked_add(Duration::from_secs(90))
        .expect("new observation time");
    let reset_at = observed_at
        .checked_add(Duration::from_secs(3_600))
        .expect("quota reset time");
    let quota_json = json!({
        "rate_limit": {
            "allowed": false,
            "limit_reached": true,
            "primary_window": {"used_percent": 100, "reset_at": 1_900_000_000}
        }
    });
    assert_eq!(
        repository
            .compare_and_swap_quota(QuotaObservation {
                merge_base: None,
                quota_pause: Default::default(),
                plan_type: None,
                account_id: account_id.clone(),
                expected_revision: revision,
                quota: OpaqueProviderData::new(
                    quota_json.as_object().expect("quota object").clone(),
                ),
                observed_at,
                state: QuotaState::exhausted(
                    QuotaEvidence::UsageLimitReached,
                    observed_at,
                    Some(reset_at),
                ),
            })
            .await
            .expect("persist exhausted quota"),
        QuotaWriteOutcome::Updated
    );
    let account_updated_at: chrono::DateTime<Utc> = sqlx::query_scalar(
        "select updated_at from provider_accounts where id = 'acct_quota_touch'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load account update time before quota touch");

    assert_eq!(
        repository
            .touch_quota_observation(QuotaObservationTouch {
                account_id,
                expected_revision: revision,
                observed_at: touched_at,
            })
            .await
            .expect("touch quota refresh time"),
        QuotaWriteOutcome::Updated
    );

    let stored = sqlx::query_as::<
        _,
        (
            serde_json::Value,
            chrono::DateTime<Utc>,
            String,
            Option<String>,
            chrono::DateTime<Utc>,
            Option<chrono::DateTime<Utc>>,
            chrono::DateTime<Utc>,
        ),
    >(
        "select provider_quota_json, quota_observed_at, quota_access_state,
                quota_evidence, quota_access_observed_at, quota_reset_at, updated_at
         from provider_accounts where id = 'acct_quota_touch'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load touched quota row");
    assert_eq!(stored.0, quota_json);
    assert_eq!(
        stored.1.timestamp_micros(),
        chrono::DateTime::<Utc>::from(touched_at).timestamp_micros()
    );
    assert_eq!(stored.2, "exhausted");
    assert_eq!(stored.3.as_deref(), Some("usage_limit_reached"));
    assert_eq!(
        stored.4.timestamp_micros(),
        chrono::DateTime::<Utc>::from(observed_at).timestamp_micros()
    );
    assert_eq!(
        stored.5.map(|value| value.timestamp_micros()),
        Some(chrono::DateTime::<Utc>::from(reset_at).timestamp_micros())
    );
    assert_eq!(
        stored.6.timestamp_micros(),
        chrono::DateTime::<Utc>::from(touched_at).timestamp_micros()
    );
    assert!(stored.6 > account_updated_at);

    database.close().await;
}

#[tokio::test]
async fn delayed_provider_observations_cannot_overwrite_newer_state_or_quota() {
    let Some(database) = TestDatabase::create("provider_account_observation_fence").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let account_id = ProviderAccountId::new("acct_observation_fence").expect("account id");
    repository
        .insert_provider_account(account(account_id.as_str(), "user-observation-fence"))
        .await
        .expect("insert observation fence fixture");
    let revision = CredentialRevision::new(1).expect("revision");
    let newer = SystemTime::now()
        .checked_add(Duration::from_secs(60))
        .expect("newer observation time");
    let older = newer
        .checked_sub(Duration::from_secs(30))
        .expect("older observation time");

    let quota = |marker: &str, observed_at| QuotaObservation {
        merge_base: None,
        quota_pause: Default::default(),
        plan_type: None,
        account_id: account_id.clone(),
        expected_revision: revision,
        quota: OpaqueProviderData::new(
            json!({"marker": marker})
                .as_object()
                .expect("quota object")
                .clone(),
        ),
        observed_at,
        state: QuotaState::allowed(observed_at),
    };
    assert_eq!(
        repository
            .compare_and_swap_quota(quota("newer", newer))
            .await
            .expect("persist newer quota"),
        QuotaWriteOutcome::Updated
    );
    assert_eq!(
        repository
            .compare_and_swap_quota(quota("older", older))
            .await
            .expect("reject older quota"),
        QuotaWriteOutcome::Conflict
    );

    repository
        .apply_state_change(AccountStateChange {
            message: None,
            account_id: account_id.clone(),
            expected_revision: revision,
            credential_state: CredentialState::Invalid,
            observed_at: newer,
            error_reason: Some(AccountErrorReason::CredentialInvalid),
        })
        .await
        .expect("persist newer account state");
    assert!(
        repository
            .apply_state_change(AccountStateChange {
                message: None,
                account_id: account_id.clone(),
                expected_revision: revision,
                credential_state: CredentialState::Ready,
                observed_at: older,
                error_reason: None,
            })
            .await
            .is_err(),
        "a delayed state observation must conflict"
    );

    let current = repository
        .get_account(&account_id)
        .await
        .expect("load fenced account")
        .expect("fenced account");
    assert_eq!(current.credential_state(), CredentialState::Invalid);
    let observed = repository
        .get_quotas(std::slice::from_ref(&account_id))
        .await
        .expect("load fenced quota")
        .pop()
        .expect("fenced quota");
    assert_eq!(observed.quota.expose_to_provider()["marker"], "newer");

    database.close().await;
}

#[tokio::test]
async fn credential_error_message_is_persisted_and_cleared_on_recovery() {
    let Some(database) = TestDatabase::create("provider_account_state_message").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let account_id = ProviderAccountId::new("acct_state_message").expect("account ID");
    repository
        .insert_provider_account(account(account_id.as_str(), "user-state-message"))
        .await
        .expect("insert state message fixture");
    let revision = CredentialRevision::new(1).expect("revision");

    repository
        .apply_state_change(AccountStateChange {
            message: Some("upstream returned 402 payment required".to_owned()),
            account_id: account_id.clone(),
            expected_revision: revision,
            credential_state: CredentialState::Invalid,
            observed_at: SystemTime::now(),
            error_reason: Some(AccountErrorReason::CredentialInvalid),
        })
        .await
        .expect("persist error message");
    let stored: Option<String> =
        sqlx::query_scalar("select last_error_message from provider_accounts where id = $1")
            .bind(account_id.as_str())
            .fetch_one(&database.pool)
            .await
            .expect("read error message");
    assert_eq!(
        stored.as_deref(),
        Some("upstream returned 402 payment required")
    );

    repository
        .apply_state_change(AccountStateChange {
            message: Some("Invalid refresh token.".to_owned()),
            account_id: account_id.clone(),
            expected_revision: revision,
            credential_state: CredentialState::Ready,
            observed_at: SystemTime::now(),
            error_reason: Some(AccountErrorReason::AccessTokenExpired),
        })
        .await
        .expect("persist recoverable refresh failure");
    let recoverable: (Option<String>, Option<String>) = sqlx::query_as(
        "select last_error_reason, last_error_message from provider_accounts where id = $1",
    )
    .bind(account_id.as_str())
    .fetch_one(&database.pool)
    .await
    .expect("read recoverable refresh failure");
    assert_eq!(recoverable.0.as_deref(), Some("access_token_expired"));
    assert_eq!(recoverable.1.as_deref(), Some("Invalid refresh token."));

    repository
        .apply_state_change(AccountStateChange {
            message: None,
            account_id: account_id.clone(),
            expected_revision: revision,
            credential_state: CredentialState::Ready,
            observed_at: SystemTime::now(),
            error_reason: None,
        })
        .await
        .expect("recover account");
    let cleared: Option<String> =
        sqlx::query_scalar("select last_error_message from provider_accounts where id = $1")
            .bind(account_id.as_str())
            .fetch_one(&database.pool)
            .await
            .expect("read cleared error message");
    assert_eq!(cleared, None);

    database.close().await;
}

#[tokio::test]
async fn diagnostic_state_preserves_disabled_flag_and_fences_revision_and_observation_time() {
    let Some(database) = TestDatabase::create("provider_diagnostic_state").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let account_id = ProviderAccountId::new("acct_diagnostic").expect("account ID");
    let mut fixture = account(account_id.as_str(), "user-diagnostic");
    fixture.enabled = false;
    repository
        .insert_provider_account(fixture)
        .await
        .expect("insert disabled account");
    let other_id = ProviderAccountId::new("acct_other").expect("other account ID");
    repository
        .insert_provider_account(account(other_id.as_str(), "user-other"))
        .await
        .expect("insert other account");
    let other = repository
        .get_account(&other_id)
        .await
        .expect("other account");
    let revision = CredentialRevision::new(1).expect("revision");
    let newer = SystemTime::now() + Duration::from_secs(60);
    let change = |credential_state, observed_at, expected_revision| AccountStateChange {
        account_id: account_id.clone(),
        expected_revision,
        credential_state,
        observed_at,
        error_reason: credential_state.error_reason(),
        message: (credential_state != CredentialState::Ready)
            .then(|| "diagnostic credential rejected".to_owned()),
    };

    repository
        .apply_state_change(change(CredentialState::Invalid, newer, revision))
        .await
        .expect("credential observation is independent of scheduling");
    let unchanged = repository
        .get_account(&account_id)
        .await
        .expect("load disabled account")
        .expect("disabled account");
    assert!(!unchanged.enabled());
    assert_eq!(unchanged.credential_state(), CredentialState::Invalid);

    repository
        .apply_diagnostic_state_change(change(CredentialState::Invalid, newer, revision))
        .await
        .expect("diagnostic writes disabled health");
    let failed = repository
        .get_account(&account_id)
        .await
        .expect("load diagnostic failure")
        .expect("diagnosed account");
    assert!(!failed.enabled());
    assert_eq!(failed.revision(), revision);
    assert_eq!(failed.credential_state(), CredentialState::Invalid);
    assert_eq!(
        failed.last_error_reason(),
        Some(AccountErrorReason::CredentialInvalid)
    );
    assert_eq!(
        failed.last_error_message(),
        Some("diagnostic credential rejected")
    );

    for (observed_at, expected_revision) in [
        (newer - Duration::from_secs(30), revision),
        (
            newer + Duration::from_secs(30),
            CredentialRevision::new(2).expect("wrong revision"),
        ),
    ] {
        let error = repository
            .apply_diagnostic_state_change(change(
                CredentialState::Ready,
                observed_at,
                expected_revision,
            ))
            .await
            .expect_err("stale diagnostic must conflict");
        assert_eq!(error.kind(), gateway_core::error::StoreErrorKind::Conflict);
        assert_eq!(
            repository
                .get_account(&account_id)
                .await
                .expect("fenced account"),
            Some(failed.clone()),
        );
    }

    let recovered_at = newer + Duration::from_secs(60);
    repository
        .apply_diagnostic_state_change(change(CredentialState::Ready, recovered_at, revision))
        .await
        .expect("diagnostic recovery");
    let recovered = repository
        .get_account(&account_id)
        .await
        .expect("load recovered account")
        .expect("recovered account");
    assert!(!recovered.enabled());
    assert_eq!(recovered.revision(), revision);
    assert_eq!(recovered.credential_state(), CredentialState::Ready);
    assert_eq!(recovered.last_error_reason(), None);
    assert_eq!(recovered.last_error_message(), None);
    let timestamps: (chrono::DateTime<Utc>, chrono::DateTime<Utc>) = sqlx::query_as(
        "select credential_observed_at, updated_at from provider_accounts where id = $1",
    )
    .bind(account_id.as_str())
    .fetch_one(&database.pool)
    .await
    .expect("load diagnostic timestamps");
    let expected = chrono::DateTime::<Utc>::from(recovered_at).timestamp_micros();
    assert_eq!(timestamps.0.timestamp_micros(), expected);
    assert_eq!(timestamps.1.timestamp_micros(), expected);
    assert_eq!(
        repository
            .get_account(&other_id)
            .await
            .expect("other account"),
        other
    );
    database.close().await;
}

#[tokio::test]
async fn disabled_accounts_are_exclusive_in_status_filters_counts_and_sorting() {
    let Some(database) = TestDatabase::create("disabled_directory_status").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let now = Utc::now();
    let scenarios = [
        ("normal", CredentialState::Ready, AccountStatus::Normal),
        ("error", CredentialState::Invalid, AccountStatus::Error),
        (
            "limited",
            CredentialState::Ready,
            AccountStatus::RateLimited,
        ),
        (
            "exhausted",
            CredentialState::Ready,
            AccountStatus::QuotaExhausted,
        ),
    ];
    for (suffix, state, _) in scenarios {
        for enabled in [true, false] {
            let prefix = if enabled { "acct" } else { "acct_paused" };
            let id = format!("{prefix}_{suffix}");
            let mut fixture = account(&id, &format!("user-{id}"));
            fixture.enabled = enabled;
            fixture.credential_state = state;
            repository.insert_provider_account(fixture).await.unwrap();
            if suffix == "exhausted" {
                repository
                    .apply_quota_access(QuotaAccessChange {
                        account_id: ProviderAccountId::new(id).unwrap(),
                        expected_revision: CredentialRevision::new(1).unwrap(),
                        state: QuotaState::exhausted(
                            QuotaEvidence::ProviderDenied,
                            now.into(),
                            None,
                        ),
                    })
                    .await
                    .unwrap();
            }
        }
    }
    sqlx::query("update provider_accounts set last_error_reason='credential_invalid', last_error_message='preserved credential error' where credential_state='invalid'")
        .execute(&database.pool).await.unwrap();
    let store = admin_account_store(&database.pool);
    let runtime = AccountRuntimeSnapshot {
        model_cooldowns: Default::default(),
        error_protections: Default::default(),
        rate_limited_until: ["acct_limited", "acct_paused_limited"]
            .into_iter()
            .map(|id| (id.to_owned(), now + TimeDelta::minutes(5)))
            .collect(),
        in_flight: None,
    };
    let query = AccountListQuery {
        page: 1,
        page_size: PageSize::new(1).unwrap(),
        provider_kind: None,
        group_filter: None,
        search: None,
        status: None,
        plan_type: None,
        sort: vec![AccountSort {
            field: AccountSortField::Status,
            direction: SortDirection::Asc,
        }],
    };
    for (suffix, _, status) in scenarios {
        let page = store
            .list_accounts(
                AccountListQuery {
                    status: Some(status),
                    ..query.clone()
                },
                runtime.clone().into(),
            )
            .await
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].account.id, format!("acct_{suffix}"));
        assert!(page.items[0].account.enabled);
        assert_eq!(page.items[0].projection.status, status);
        assert_eq!(page.summary.total, 8);
        assert_eq!(page.summary.disabled, 4);
        assert_eq!(page.summary.normal, 1);
        assert_eq!(page.summary.error, 1);
        assert_eq!(page.summary.rate_limited, 1);
        assert_eq!(page.summary.quota_exhausted, 1);
        let detail = store
            .load_account(&page.items[0].account.id, runtime.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.projection, page.items[0].projection);
    }
    for page_number in 1..=4 {
        let page = store
            .list_accounts(
                AccountListQuery {
                    page: page_number,
                    status: Some(AccountStatus::Disabled),
                    ..query.clone()
                },
                runtime.clone().into(),
            )
            .await
            .unwrap();
        assert_eq!(page.total, 4);
        assert_eq!(page.items.len(), 1);
        assert!(!page.items[0].account.enabled);
        assert_eq!(page.items[0].projection.status, AccountStatus::Disabled);
        assert_eq!(
            page.items[0].account.id,
            [
                "acct_paused_error",
                "acct_paused_exhausted",
                "acct_paused_limited",
                "acct_paused_normal",
            ][(page_number - 1) as usize],
        );
        let detail = store
            .load_account(&page.items[0].account.id, runtime.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.projection, page.items[0].projection);
    }
    for direction in [SortDirection::Asc, SortDirection::Desc] {
        let mut actual = Vec::new();
        for page in 1..=4 {
            let result = store
                .list_accounts(
                    AccountListQuery {
                        page,
                        page_size: PageSize::new(2).unwrap(),
                        sort: vec![AccountSort {
                            field: AccountSortField::Status,
                            direction,
                        }],
                        ..query.clone()
                    },
                    runtime.clone().into(),
                )
                .await
                .unwrap();
            assert_eq!(result.total, 8);
            actual.extend(result.items.into_iter().map(|item| item.account.id));
        }
        let mut expected = vec![
            "acct_normal",
            "acct_limited",
            "acct_exhausted",
            "acct_error",
            "acct_paused_error",
            "acct_paused_exhausted",
            "acct_paused_limited",
            "acct_paused_normal",
        ];
        if direction == SortDirection::Desc {
            expected.reverse();
        }
        assert_eq!(actual, expected);
    }
    // Exercise the real switch write: enabling must reveal retained facts, not repair them.
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "directory-toggle".to_owned(),
    };
    for (suffix, _, status) in scenarios {
        let id = format!("acct_paused_{suffix}");
        let retained: serde_json::Value = sqlx::query_scalar(
            "select to_jsonb(a) - array['enabled','updated_at'] from provider_accounts a where id=$1",
        ).bind(&id).fetch_one(&database.pool).await.unwrap();
        for enabled in [true, false, true] {
            store
                .update_account(
                    UpdateAccount {
                        connection: None,
                        platform_icon: None,
                        credential_proxy_id: None,
                        purchase_cost: None,
                        egress_mode: None,
                        model_access: Default::default(),
                        custom_name: None,
                        account_id: id.clone(),
                        enabled,
                        turn_state_injection_enabled: Some(false),
                        request_proxy_source: Default::default(),
                        rpm_limit: None,
                        concurrency_limit: None,
                        weight: gateway_core::account::AccountWeight::DEFAULT,
                        group_ids: Vec::new(),
                        outbound_proxy: None,
                    },
                    &context,
                )
                .await
                .unwrap();
            let detail = store
                .load_account(&id, runtime.clone())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                detail.projection.status,
                if enabled {
                    status
                } else {
                    AccountStatus::Disabled
                }
            );
            if enabled && status == AccountStatus::Error {
                assert_eq!(
                    detail.projection.error_message.as_deref(),
                    Some("preserved credential error")
                );
            }
            let after: serde_json::Value = sqlx::query_scalar(
                "select to_jsonb(a) - array['enabled','updated_at'] from provider_accounts a where id=$1",
            ).bind(&id).fetch_one(&database.pool).await.unwrap();
            assert_eq!(
                after, retained,
                "switch must preserve credentials, errors, quota and creation time"
            );
            let page = store
                .list_accounts(
                    AccountListQuery {
                        status: Some(status),
                        ..query.clone()
                    },
                    runtime.clone().into(),
                )
                .await
                .unwrap();
            assert_eq!(page.total, if enabled { 2 } else { 1 });
        }
    }
    database.close().await;
}

#[tokio::test]
async fn terminal_admin_list_sorts_created_at_before_pagination_with_stable_ties() {
    let Some(database) = TestDatabase::create("provider_created_at_sort").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let now = Utc::now();
    for (id, days_ago) in [("acct_z", 3), ("acct_a", 0), ("acct_b", 0), ("acct_m", 1)] {
        repository
            .insert_provider_account(account(id, &format!("user-{id}")))
            .await
            .expect("insert dated account");
        sqlx::query("update provider_accounts set created_at = $2 where id = $1")
            .bind(id)
            .bind(now - TimeDelta::days(days_ago))
            .execute(&database.pool)
            .await
            .expect("set fixture creation time");
    }
    let store = admin_account_store(&database.pool);
    for (sort, expected) in [
        (Vec::new(), ["acct_b", "acct_a", "acct_m", "acct_z"]),
        (
            vec![AccountSort {
                field: AccountSortField::CreatedAt,
                direction: SortDirection::Desc,
            }],
            ["acct_b", "acct_a", "acct_m", "acct_z"],
        ),
        (
            vec![AccountSort {
                field: AccountSortField::CreatedAt,
                direction: SortDirection::Asc,
            }],
            ["acct_z", "acct_m", "acct_a", "acct_b"],
        ),
    ] {
        let mut actual = Vec::new();
        for page in 1..=2 {
            let result = store
                .list_accounts(
                    AccountListQuery {
                        page,
                        page_size: PageSize::new(2).expect("page size"),
                        provider_kind: None,
                        group_filter: None,
                        search: None,
                        status: None,
                        plan_type: None,
                        sort: sort.clone(),
                    },
                    Default::default(),
                )
                .await
                .expect("load creation-sorted page");
            assert_eq!(result.total, 4);
            actual.extend(result.items.into_iter().map(|item| item.account.id));
        }
        assert_eq!(actual, expected);
    }
    database.close().await;
}

#[tokio::test]
async fn terminal_admin_list_filters_and_sorts_before_pagination_with_retained_usage() {
    let Some(database) = TestDatabase::create("provider_account_terminal_list").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let now = Utc::now();

    let mut alpha = account("acct_alpha", "user-alpha");
    alpha.name = "Zulu".to_owned();
    alpha.email = Some("alpha@example.invalid".to_owned());
    let mut beta = account("acct_beta", "user-beta");
    beta.provider_kind = "xai".to_owned();
    beta.name = "Team".to_owned();
    beta.email = Some("beta@example.invalid".to_owned());
    beta.credential_state = CredentialState::Banned;
    let mut charlie = account("acct_charlie", "user-charlie");
    charlie.name = "Team".to_owned();
    charlie.email = Some("charlie@example.invalid".to_owned());
    let mut invalid = account("acct_invalid", "user-invalid");
    invalid.name = " ".to_owned();
    invalid.email = Some("invalid@example.invalid".to_owned());
    invalid.credential_state = CredentialState::Invalid;
    let mut disabled = account("acct_disabled", "user-disabled");
    disabled.email = Some("disabled@example.invalid".to_owned());
    disabled.enabled = false;
    let mut quota_exhausted = account("acct_quota_exhausted", "user-quota-exhausted");
    quota_exhausted.email = Some("quota-exhausted@example.invalid".to_owned());
    for account in [alpha, beta, charlie, invalid, disabled, quota_exhausted] {
        repository
            .insert_provider_account(account)
            .await
            .expect("insert account list fixture");
    }
    for account_id in ["acct_charlie", "acct_quota_exhausted"] {
        let observed_at = SystemTime::now();
        repository
            .apply_quota_access(QuotaAccessChange {
                account_id: ProviderAccountId::new(account_id).expect("account id"),
                expected_revision: CredentialRevision::new(1).expect("credential revision"),
                state: QuotaState::exhausted(QuotaEvidence::ProviderDenied, observed_at, None),
            })
            .await
            .expect("seed exhausted account");
    }

    seed_model_request(
        &database.pool,
        ModelRequestSeed {
            request_id: "req_alpha_recent",
            account_id: "acct_alpha",
            provider_kind: "openai",
            model: "gpt-list",
            total_tokens: 10,
            cost_amount: "0.10",
            started_at: now - TimeDelta::minutes(20),
        },
    )
    .await
    .expect("seed alpha usage");
    seed_model_request(
        &database.pool,
        ModelRequestSeed {
            request_id: "req_beta_recent",
            account_id: "acct_beta",
            provider_kind: "xai",
            model: "grok-list",
            total_tokens: 50,
            cost_amount: "0.50",
            started_at: now - TimeDelta::minutes(5),
        },
    )
    .await
    .expect("seed beta usage");
    seed_model_request(
        &database.pool,
        ModelRequestSeed {
            request_id: "req_beta_expired_retention",
            account_id: "acct_beta",
            provider_kind: "xai",
            model: "grok-list",
            total_tokens: 500,
            cost_amount: "5.00",
            started_at: now - TimeDelta::days(40),
        },
    )
    .await
    .expect("seed expired beta usage");
    seed_model_request(
        &database.pool,
        ModelRequestSeed {
            request_id: "req_charlie_recent",
            account_id: "acct_charlie",
            provider_kind: "openai",
            model: "gpt-list",
            total_tokens: 60,
            cost_amount: "0.60",
            started_at: now - TimeDelta::minutes(10),
        },
    )
    .await
    .expect("seed charlie usage");

    let store = admin_account_store(&database.pool);
    let usage_page = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(2).expect("page size"),
                provider_kind: None,
                group_filter: None,
                search: None,
                status: None,
                plan_type: None,
                sort: vec![AccountSort {
                    field: AccountSortField::Usage,
                    direction: SortDirection::Desc,
                }],
            },
            Default::default(),
        )
        .await
        .expect("sort accounts by retained usage");
    assert_eq!(usage_page.config_revision.get(), initial_revision);
    assert_eq!(usage_page.total, 6);
    assert_eq!(usage_page.summary.total, 6);
    assert_eq!(usage_page.summary.normal, 1);
    assert_eq!(usage_page.summary.quota_exhausted, 2);
    assert_eq!(usage_page.summary.rate_limited, 0);
    assert_eq!(usage_page.summary.disabled, 1);
    assert_eq!(usage_page.summary.error, 2);
    assert_eq!(
        usage_page.summary.total,
        usage_page.summary.normal
            + usage_page.summary.quota_exhausted
            + usage_page.summary.rate_limited
            + usage_page.summary.disabled
            + usage_page.summary.error
    );
    assert_eq!(
        usage_page
            .items
            .iter()
            .map(|item| item.account.id.as_str())
            .collect::<Vec<_>>(),
        ["acct_charlie", "acct_beta"]
    );

    // The retained usage sort must accept the entire public u32 day domain.
    for (days, expected_first) in [
        (1_i64, "acct_charlie"),
        (3651, "acct_beta"),
        (10_000_000, "acct_beta"),
        (i64::from(u32::MAX), "acct_beta"),
    ] {
        sqlx::query("update runtime_settings set usage_retention_days=$1")
            .bind(days)
            .execute(&database.pool)
            .await
            .unwrap();
        for field in [AccountSortField::Usage, AccountSortField::LastUsedAt] {
            let page = store
                .list_accounts(
                    AccountListQuery {
                        page: 1,
                        page_size: PageSize::new(2).unwrap(),
                        provider_kind: None,
                        group_filter: None,
                        search: None,
                        status: None,
                        plan_type: None,
                        sort: vec![AccountSort {
                            field,
                            direction: SortDirection::Desc,
                        }],
                    },
                    Default::default(),
                )
                .await
                .unwrap();
            assert_eq!(
                page.items[0].account.id.as_str(),
                if field == AccountSortField::Usage {
                    expected_first
                } else {
                    "acct_beta"
                }
            );
        }
    }
    sqlx::query("update runtime_settings set usage_retention_days=31")
        .execute(&database.pool)
        .await
        .unwrap();

    let name_page = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(6).expect("page size"),
                provider_kind: None,
                plan_type: None,
                group_filter: None,
                search: None,
                status: None,
                sort: vec![AccountSort {
                    field: AccountSortField::Name,
                    direction: SortDirection::Desc,
                }],
            },
            Default::default(),
        )
        .await
        .expect("sort accounts by display name");
    assert_eq!(
        name_page
            .items
            .iter()
            .map(|item| item.account.id.as_str())
            .collect::<Vec<_>>(),
        [
            "acct_quota_exhausted",
            "acct_invalid",
            "acct_disabled",
            "acct_charlie",
            "acct_beta",
            "acct_alpha",
        ]
    );

    let last_used_page = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(2).expect("page size"),
                provider_kind: None,
                group_filter: None,
                search: None,
                status: None,
                plan_type: None,
                sort: vec![AccountSort {
                    field: AccountSortField::LastUsedAt,
                    direction: SortDirection::Desc,
                }],
            },
            Default::default(),
        )
        .await
        .expect("sort accounts by retained last use");
    assert_eq!(
        last_used_page
            .items
            .iter()
            .map(|item| item.account.id.as_str())
            .collect::<Vec<_>>(),
        ["acct_beta", "acct_charlie"]
    );

    let filtered = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(10).expect("page size"),
                provider_kind: Some(ProviderKind::new("openai").expect("Provider kind")),
                group_filter: None,
                search: Some("ALPHA@EXAMPLE".to_owned()),
                status: Some(AccountStatus::Normal),
                plan_type: None,
                sort: Vec::new(),
            },
            Default::default(),
        )
        .await
        .expect("filter account directory");
    assert_eq!(filtered.total, 1);
    assert_eq!(filtered.summary, usage_page.summary);
    assert_eq!(filtered.items[0].account.id, "acct_alpha");
    assert_eq!(filtered.items[0].account.provider_kind.as_str(), "openai");

    let rate_limited = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(10).expect("page size"),
                provider_kind: None,
                group_filter: None,
                search: None,
                status: Some(AccountStatus::RateLimited),
                plan_type: None,
                sort: Vec::new(),
            },
            AccountRuntimeSnapshot {
                model_cooldowns: BTreeMap::new(),
                error_protections: Default::default(),
                rate_limited_until: BTreeMap::from([(
                    "acct_alpha".to_owned(),
                    now + TimeDelta::minutes(5),
                )]),
                in_flight: None,
            }
            .into(),
        )
        .await
        .expect("filter active runtime status in PostgreSQL page query");
    assert_eq!(rate_limited.total, 1);
    assert_eq!(rate_limited.items[0].account.id, "acct_alpha");
    assert_eq!(rate_limited.summary.rate_limited, 1);
    assert_eq!(rate_limited.summary.normal, 0);
    assert_eq!(rate_limited.summary.disabled, 1);

    let contains_search = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(10).expect("page size"),
                provider_kind: None,
                group_filter: None,
                search: Some("example.invalid".to_owned()),
                status: None,
                plan_type: None,
                sort: Vec::new(),
            },
            Default::default(),
        )
        .await
        .expect("search an email substring");
    assert_eq!(contains_search.total, 6);
    for search in ["%", "alpha_", "example\\\\"] {
        let literal = store
            .list_accounts(
                AccountListQuery {
                    page: 1,
                    page_size: PageSize::new(10).unwrap(),
                    provider_kind: None,
                    group_filter: None,
                    search: Some(search.to_owned()),
                    status: None,
                    plan_type: None,
                    sort: Vec::new(),
                },
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(literal.total, 0, "search characters are literal");
    }

    let error_filter = AccountListQuery {
        plan_type: None,
        page: 1,
        page_size: PageSize::new(10).expect("page size"),
        provider_kind: None,
        group_filter: None,
        search: None,
        status: Some(AccountStatus::Error),
        sort: Vec::new(),
    };
    let error_accounts = store
        .list_accounts(error_filter.clone(), Default::default())
        .await
        .expect("filter error accounts");
    assert_eq!(error_accounts.items.len(), 2);
    assert_eq!(error_accounts.items[0].account.id, "acct_invalid");
    assert_eq!(error_accounts.items[1].account.id, "acct_beta");

    // 候选账号的导入贡献参与排序，筛选范围外的超额负修正不能干扰本页
    sqlx::query(
        "insert into request_analytics_1h
         (bucket_start,collection,dimensions,outcome,schema_version,histogram_version,counts,costs,distributions)
         select date_trunc('hour',$1::timestamptz),'usage_contribution',
                array['openai','',id,'','','','import'],'',0,0,jsonb_build_object('total_tokens',tokens),'{}','{}'
         from (values ('acct_invalid',80),('acct_disabled',-1)) imported(id,tokens)",
    )
    .bind(now - TimeDelta::hours(1))
    .execute(&database.pool)
    .await
    .unwrap();
    let ranked_errors = store
        .list_accounts(
            AccountListQuery {
                page_size: PageSize::new(1).expect("page size"),
                sort: vec![AccountSort {
                    field: AccountSortField::Usage,
                    direction: SortDirection::Desc,
                }],
                ..error_filter
            },
            Default::default(),
        )
        .await
        .expect("rank filtered accounts with aggregate contributions");
    assert_eq!(ranked_errors.total, 2);
    assert_eq!(ranked_errors.summary, usage_page.summary);
    assert_eq!(ranked_errors.items.len(), 1);
    assert_eq!(ranked_errors.items[0].account.id, "acct_invalid");
    database.close().await;
}

#[tokio::test]
async fn terminal_credential_list_preserves_grouped_filters_and_unpaged_collections() {
    let Some(database) = TestDatabase::create("provider_credential_terminal_windows").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for index in 0..205_u16 {
        let mut credential = account(
            &format!("acct_xai_{index:03}"),
            &format!("user-xai-{index:03}"),
        );
        credential.provider_kind = "xai".to_owned();
        credential.credential_state = match index {
            0 => CredentialState::Expired,
            1 => CredentialState::Banned,
            2 => CredentialState::Invalid,
            _ => CredentialState::Ready,
        };
        repository
            .insert_provider_account(credential)
            .await
            .expect("insert xAI credential fixture");
    }

    let store = admin_account_store(&database.pool);
    let provider = ProviderKind::new("xai").expect("xAI Provider kind");
    let complete = store
        .list_credentials(
            &provider,
            CredentialListQuery {
                credential_state: None,
                enabled: None,
                window: CredentialListWindow::All,
            },
        )
        .await
        .expect("unpaged credential collection");
    assert_eq!(complete.items.len(), 205);
    assert!(complete.next_cursor.is_none());

    let page = store
        .list_credentials(
            &provider,
            CredentialListQuery {
                credential_state: None,
                enabled: None,
                window: CredentialListWindow::Page {
                    cursor: None,
                    page_size: PageSize::new(200).expect("page size"),
                },
            },
        )
        .await
        .expect("paged credential collection");
    assert_eq!(page.items.len(), 200);
    assert!(page.next_cursor.is_some());
    let tail = store
        .list_credentials(
            &provider,
            CredentialListQuery {
                credential_state: None,
                enabled: None,
                window: CredentialListWindow::Page {
                    cursor: page.next_cursor,
                    page_size: PageSize::new(200).unwrap(),
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(tail.config_revision, page.config_revision);
    assert_eq!(tail.items.len(), 5);
    assert!(tail.next_cursor.is_none());
    assert!(
        tail.items
            .iter()
            .all(|item| !page.items.iter().any(|old| old.id == item.id))
    );
    let empty = store
        .list_credentials(
            &provider,
            CredentialListQuery {
                credential_state: Some(CredentialStateFilter::Exact(CredentialState::Unknown)),
                enabled: Some(true),
                window: CredentialListWindow::All,
            },
        )
        .await
        .unwrap();
    assert!(empty.items.is_empty());
    assert_eq!(empty.config_revision, page.config_revision);
    let id = ProviderAccountId::new(tail.items[0].id.clone()).unwrap();
    let detail = store
        .credential_details(&provider, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.config_revision, page.config_revision);
    assert_eq!(detail.credential.id, id.as_str());
    assert!(
        store
            .credential_details(&ProviderKind::new("openai").unwrap(), &id)
            .await
            .unwrap()
            .is_none()
    );

    let invalid_group = store
        .list_credentials(
            &provider,
            CredentialListQuery {
                credential_state: Some(CredentialStateFilter::AnyOf(vec![
                    CredentialState::Expired,
                    CredentialState::Banned,
                    CredentialState::Invalid,
                ])),
                enabled: None,
                window: CredentialListWindow::All,
            },
        )
        .await
        .expect("grouped invalid credential filter");
    assert_eq!(invalid_group.items.len(), 3);

    database.close().await;
}

#[tokio::test]
async fn terminal_admin_usage_chunks_large_selections_and_preserves_exact_costs() {
    let Some(database) = TestDatabase::create("provider_account_terminal_usage").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    repository
        .insert_provider_account(account("acct_usage_exact", "user-usage-exact"))
        .await
        .expect("insert exact usage account");
    let now = Utc::now();
    seed_model_request(
        &database.pool,
        ModelRequestSeed {
            request_id: "req_usage_exact",
            account_id: "acct_usage_exact",
            provider_kind: "openai",
            model: "gpt-exact",
            total_tokens: 18,
            cost_amount: "1.2345678901",
            started_at: now - TimeDelta::minutes(1),
        },
    )
    .await
    .expect("seed exact usage request");
    let mut account_ids = vec!["acct_usage_exact".to_owned()];
    account_ids.extend((0..200).map(|index| format!("missing_account_{index}")));

    let range = TimeRange {
        start: now - TimeDelta::hours(1),
        end: now + TimeDelta::hours(1),
    };
    let store = admin_account_store(&database.pool);
    let mut usage = store
        .load_account_usage(range, &account_ids)
        .await
        .expect("load account usage in bounded chunks");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].account_id, "acct_usage_exact");
    assert_eq!(usage[0].request_count, 1);
    assert_eq!(usage[0].success_count, 1);
    assert_eq!(usage[0].total_tokens, Some(18));
    assert_eq!(usage[0].costs[0].currency, "USD");
    assert_eq!(usage[0].costs[0].amount.as_str(), "1.2345678901");
    assert_eq!(usage[0].request_buckets.len(), 2);
    assert_eq!(
        usage[0]
            .request_buckets
            .iter()
            .map(|bucket| bucket.request_count)
            .sum::<u64>(),
        1,
    );
    assert_eq!(usage[0].models.len(), 1);
    assert_eq!(usage[0].models[0].model, "gpt-exact");
    assert_eq!(usage[0].models[0].costs[0].amount.as_str(), "1.2345678901");
    usage[0].request_buckets.clear();
    let summary = store
        .load_account_usage_summary(range, &account_ids)
        .await
        .unwrap();
    assert_eq!(summary, usage);

    database.close().await;
}

#[tokio::test]
async fn terminal_admin_quota_window_usage_prefers_provider_total_and_falls_back_to_components() {
    let Some(database) = TestDatabase::create("provider_account_quota_window_usage").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    repository
        .insert_provider_account(account("acct_quota_window", "user-quota-window"))
        .await
        .expect("insert quota window account");
    let now = Utc::now();
    seed_model_request(
        &database.pool,
        ModelRequestSeed {
            request_id: "req_quota_window_recent",
            account_id: "acct_quota_window",
            provider_kind: "openai",
            model: "gpt-window-recent",
            total_tokens: 10,
            cost_amount: "1.25",
            started_at: now - TimeDelta::minutes(30),
        },
    )
    .await
    .expect("seed recent quota window request");
    seed_model_request(
        &database.pool,
        ModelRequestSeed {
            request_id: "req_quota_window_older",
            account_id: "acct_quota_window",
            provider_kind: "openai",
            model: "gpt-window-older",
            total_tokens: 20,
            cost_amount: "2.50",
            started_at: now - TimeDelta::hours(6),
        },
    )
    .await
    .expect("seed older quota window request");
    sqlx::query(
        "update model_requests
         set input_tokens = case id
             when 'req_quota_window_recent' then 7
             when 'req_quota_window_older' then 11
           end,
             output_tokens = case id
             when 'req_quota_window_recent' then 3
             when 'req_quota_window_older' then 9
           end,
             total_tokens = case id
             when 'req_quota_window_recent' then 700
             when 'req_quota_window_older' then null
           end
         where id in ('req_quota_window_recent', 'req_quota_window_older')",
    )
    .execute(&database.pool)
    .await
    .expect("separate provider total from fallback components");

    let short = TimeRange {
        start: now - TimeDelta::hours(5),
        end: now + TimeDelta::minutes(1),
    };
    let week = TimeRange {
        start: now - TimeDelta::weeks(1),
        end: short.end,
    };
    let query = |key: &str, range: TimeRange, models| AccountUsageWindowQuery {
        account_id: "acct_quota_window".to_owned(),
        key: key.to_owned(),
        range,
        models,
    };
    let older = Some(["gpt-window-older".to_owned()].into());
    let windows = [
        query("short", short, None),
        query("long", week, None),
        query("model-short", short, older.clone()),
        query("model-week", week, older),
    ];
    let store = admin_account_store(&database.pool);
    let usage = store.load_account_usage_by_windows(&windows).await.unwrap();
    for (key, requests, tokens) in [("model-short", 0, 0), ("model-week", 1, 20)] {
        let result = usage.iter().find(|result| result.key == key).unwrap();
        assert_eq!(
            (result.usage.request_count, result.usage.total_tokens),
            (requests, Some(tokens))
        );
    }
    let error = store
        .load_quota_forecast_history(&windows[3])
        .await
        .unwrap_err();
    assert_eq!(
        error.kind(),
        gateway_admin::ports::store::AdminStoreErrorKind::Invalid
    );
    super::drain_analytics(&database.pool).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        usage
    );
    let account_usage = |key: &str| &usage.iter().find(|result| result.key == key).unwrap().usage;
    let long = account_usage("long");
    let short = account_usage("short");

    assert_eq!(long.total_tokens, Some(720));
    assert_eq!(long.models.len(), 2);
    assert_eq!(
        long.models
            .iter()
            .map(|model| (model.model.as_str(), model.total_tokens))
            .collect::<Vec<_>>(),
        [
            ("gpt-window-older", Some(20)),
            ("gpt-window-recent", Some(700)),
        ],
    );
    assert_eq!(long.costs.len(), 1);
    assert_eq!(long.costs[0].currency, "USD");
    assert_eq!(long.costs[0].amount.as_str(), "3.75");
    assert_eq!(long.models[0].costs[0].amount.as_str(), "2.5");
    assert_eq!(long.models[1].costs[0].amount.as_str(), "1.25");
    assert_eq!(short.total_tokens, Some(700));
    assert_eq!(short.costs.len(), 1);
    assert_eq!(short.costs[0].currency, "USD");
    assert_eq!(short.costs[0].amount.as_str(), "1.25");
    assert_eq!(short.models.len(), 1);
    assert_eq!(short.models[0].model, "gpt-window-recent");
    assert_eq!(short.models[0].total_tokens, Some(700));

    database.close().await;
}

#[tokio::test]
async fn terminal_admin_quota_windows_assign_crossing_requests_by_completion() {
    let Some(database) = TestDatabase::create("quota_completion_boundaries").await else {
        return;
    };
    PgProviderAccountRepository::new(database.pool.clone())
        .insert_provider_account(account("acct_completion", "quota-completion"))
        .await
        .unwrap();
    let start = Utc::now().trunc_subsecs(6) - TimeDelta::hours(3);
    let end = start + TimeDelta::hours(1);
    for (id, model, time, tokens, amount) in [
        ("before", "gemini", start - TimeDelta::seconds(2), 5, "0.05"),
        (
            "first",
            "gemini",
            start - TimeDelta::milliseconds(43),
            171,
            "0.17",
        ),
        (
            "inside",
            "gemini",
            start + TimeDelta::minutes(5),
            10,
            "0.10",
        ),
        ("end", "gemini", end - TimeDelta::seconds(1), 20, "0.20"),
        (
            "next-model",
            "claude",
            end - TimeDelta::milliseconds(43),
            30,
            "0.30",
        ),
        (
            "spanning",
            "gemini",
            start - TimeDelta::minutes(1),
            40,
            "0.40",
        ),
        (
            "failed",
            "gemini",
            start - TimeDelta::milliseconds(43),
            50,
            "0.50",
        ),
    ] {
        seed_model_request(
            &database.pool,
            ModelRequestSeed {
                request_id: id,
                account_id: "acct_completion",
                provider_kind: "antigravity",
                model,
                total_tokens: tokens,
                cost_amount: amount,
                started_at: time,
            },
        )
        .await
        .unwrap();
    }
    sqlx::query("update model_requests set completed_at=$1 where id='spanning'")
        .bind(end + TimeDelta::seconds(1))
        .execute(&database.pool)
        .await
        .unwrap();
    sqlx::query("update model_requests set outcome='failed',client_status_code=500,upstream_status_code=500 where id='failed'")
        .execute(&database.pool).await.unwrap();
    let window = |key: &str, start, end, models| AccountUsageWindowQuery {
        account_id: "acct_completion".into(),
        key: key.into(),
        range: TimeRange { start, end },
        models,
    };
    let windows = [
        window("current", start, end, None),
        window("next", end, end + TimeDelta::hours(1), None),
        window("claude", start, end, Some(["claude".into()].into())),
    ];
    let store = admin_account_store(&database.pool);
    let before = store.load_account_usage_by_windows(&windows).await.unwrap();
    super::drain_analytics(&database.pool).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        before
    );
    let current = &before
        .iter()
        .find(|row| row.key == "current")
        .unwrap()
        .usage;
    assert_eq!(
        (current.request_count, current.total_tokens),
        (2, Some(181))
    );
    assert_eq!(current.costs[0].amount.as_str(), "0.27");
    assert_eq!(current.last_used_at, Some(start + TimeDelta::minutes(5)));
    assert_eq!(
        current
            .models
            .iter()
            .map(|model| model.model.as_str())
            .collect::<Vec<_>>(),
        ["gemini"]
    );
    let next = &before.iter().find(|row| row.key == "next").unwrap().usage;
    assert_eq!((next.request_count, next.total_tokens), (3, Some(90)));
    assert_eq!(next.costs[0].amount.as_str(), "0.9");
    let claude = &before.iter().find(|row| row.key == "claude").unwrap().usage;
    assert_eq!(
        (
            claude.request_count,
            claude.total_tokens,
            claude.costs.len()
        ),
        (0, Some(0), 0)
    );
    // 投影完成后再补写终态，窗口查询仍须立即使用最新完成时间
    sqlx::query("update model_requests set completed_at=$1 where id='inside'")
        .bind(end)
        .execute(&database.pool)
        .await
        .unwrap();
    let pending = store.load_account_usage_by_windows(&windows).await.unwrap();
    let current = &pending
        .iter()
        .find(|row| row.key == "current")
        .unwrap()
        .usage;
    assert_eq!(
        (current.request_count, current.total_tokens),
        (1, Some(171))
    );
    assert_eq!(
        current.last_used_at,
        Some(start - TimeDelta::milliseconds(43))
    );
    super::drain_analytics(&database.pool).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        pending
    );
    database.close().await;
}

#[tokio::test]
async fn terminal_admin_quota_window_usage_should_include_only_statusless_websocket() {
    let Some(database) = TestDatabase::create("provider_account_quota_window_websocket").await
    else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    repository
        .insert_provider_account(account(
            "acct_quota_window_websocket",
            "user-quota-window-websocket",
        ))
        .await
        .expect("insert WebSocket quota window account");
    let now = Utc::now();
    for seed in [
        ModelRequestSeed {
            request_id: "req_quota_window_websocket",
            account_id: "acct_quota_window_websocket",
            provider_kind: "openai",
            model: "gpt-window-websocket",
            total_tokens: 13,
            cost_amount: "1.50",
            started_at: now - TimeDelta::minutes(2),
        },
        ModelRequestSeed {
            request_id: "req_quota_window_statusless_http",
            account_id: "acct_quota_window_websocket",
            provider_kind: "openai",
            model: "gpt-window-statusless-http",
            total_tokens: 29,
            cost_amount: "2.50",
            started_at: now - TimeDelta::minutes(1),
        },
    ] {
        seed_model_request(&database.pool, seed)
            .await
            .expect("seed statusless quota window request");
    }
    sqlx::query(
        "update model_requests
         set client_transport = case id
               when 'req_quota_window_websocket' then 'websocket'
               else 'http_sse'
             end,
             client_status_code = null
         where id in ('req_quota_window_websocket', 'req_quota_window_statusless_http')",
    )
    .execute(&database.pool)
    .await
    .expect("make quota window requests statusless");

    let usage = admin_account_store(&database.pool)
        .load_account_usage_by_windows(&[AccountUsageWindowQuery {
            models: None,
            account_id: "acct_quota_window_websocket".to_owned(),
            key: "statusless".to_owned(),
            range: TimeRange {
                start: now - TimeDelta::hours(1),
                end: now + TimeDelta::minutes(1),
            },
        }])
        .await
        .expect("load statusless quota window usage");

    assert_eq!(
        (
            usage[0].usage.request_count,
            usage[0].usage.success_count,
            usage[0].usage.total_tokens,
            usage[0].usage.costs[0].amount.as_str(),
            usage[0].usage.models[0].model.as_str(),
        ),
        (1, 1, Some(13), "1.5", "gpt-window-websocket"),
    );

    database.close().await;
}

#[tokio::test]
async fn terminal_admin_mutations_keep_revision_account_and_audit_atomic() {
    let Some(database) = TestDatabase::create("provider_account_terminal_mutation").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    PgProviderAccountRepository::new(database.pool.clone())
        .insert_provider_account(account("acct_terminal_mutation", "user-terminal-mutation"))
        .await
        .expect("insert mutation account");
    let store = admin_account_store(&database.pool);
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "request_terminal_mutation".to_owned(),
    };

    let result = store
        .update_account(
            UpdateAccount {
                connection: None,
                platform_icon: None,
                credential_proxy_id: None,
                purchase_cost: None,
                egress_mode: None,
                model_access: Default::default(),
                custom_name: None,
                outbound_proxy: None,
                account_id: "acct_terminal_mutation".to_owned(),
                enabled: false,
                turn_state_injection_enabled: None,
                request_proxy_source: Default::default(),
                rpm_limit: None,
                concurrency_limit: None,
                weight: gateway_core::account::AccountWeight::DEFAULT,
                group_ids: Vec::new(),
            },
            &context,
        )
        .await
        .expect("disable account atomically");
    assert_eq!(result.config_revision.get(), initial_revision + 1);
    let enabled: bool = sqlx::query_scalar(
        "select enabled from provider_accounts where id = 'acct_terminal_mutation'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("read disabled state");
    assert!(!enabled);

    let revision = store
        .delete_accounts(
            DeleteAccounts {
                delete_relogin: false,
                account_ids: vec!["acct_terminal_mutation".to_owned()],
            },
            &context,
        )
        .await
        .expect("delete disabled account atomically");
    assert_eq!(revision.get(), initial_revision + 2);
    assert_eq!(
        account_count(&database.pool, "acct_terminal_mutation").await,
        0
    );
    let audit_rows: Vec<(String, i64, Vec<String>)> = sqlx::query_as(
        "select action, config_revision, changed_fields
         from admin_audit_events order by config_revision",
    )
    .fetch_all(&database.pool)
    .await
    .expect("load terminal account audits");
    assert_eq!(
        audit_rows,
        vec![
            (
                "update".to_owned(),
                i64::try_from(initial_revision + 1).expect("revision"),
                vec!["enabled".to_owned()],
            ),
            (
                "delete".to_owned(),
                i64::try_from(initial_revision + 2).expect("revision"),
                Vec::new(),
            ),
        ]
    );

    database.close().await;
}

#[tokio::test]
async fn account_proxy_edits_preserve_credentials_and_clear_egress_without_audit_secrets() {
    let Some(database) = TestDatabase::create("account_proxy").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let mut seed = account("acct_proxy", "proxy-user");
    seed.outbound_proxy = Some(
        gateway_core::account::OutboundProxy::parse("http://initial:$secret@127.0.0.1:18080")
            .unwrap(),
    );
    repository.insert_provider_account(seed).await.unwrap();
    let store = admin_account_store(&database.pool);
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "proxy-edit".to_owned(),
    };
    let command = UpdateAccount {
        connection: None,
        platform_icon: None,
        credential_proxy_id: None,
        purchase_cost: None,
        egress_mode: None,
        model_access: Default::default(),
        custom_name: None,
        account_id: "acct_proxy".to_owned(),
        enabled: true,
        turn_state_injection_enabled: Some(false),
        request_proxy_source: Default::default(),
        rpm_limit: None,
        concurrency_limit: None,
        weight: gateway_core::account::AccountWeight::DEFAULT,
        group_ids: vec![],
        outbound_proxy: None,
    };
    store
        .update_account(command.clone(), &context)
        .await
        .unwrap();
    let read = || async {
        sqlx::query_as::<_, (Option<String>, i64)>("select outbound_proxy_url, credential_revision from provider_accounts where id = 'acct_proxy'").fetch_one(&database.pool).await.unwrap()
    };
    assert_eq!(
        read().await,
        (
            Some("http://initial:$secret@127.0.0.1:18080/".to_owned()),
            1
        )
    );
    store
        .update_account(
            UpdateAccount {
                connection: None,
                platform_icon: None,
                purchase_cost: None,
                model_access: Default::default(),
                outbound_proxy: Some(gateway_admin::model::proxies::AccountProxySelection::Url(
                    gateway_core::account::OutboundProxy::parse(
                        "socks5h://next:$new-secret@127.0.0.1:1080",
                    )
                    .unwrap(),
                )),
                ..command.clone()
            },
            &context,
        )
        .await
        .unwrap();
    assert_eq!(read().await.1, 1);
    store
        .update_account(
            UpdateAccount {
                connection: None,
                platform_icon: None,
                purchase_cost: None,
                model_access: Default::default(),
                outbound_proxy: Some(gateway_admin::model::proxies::AccountProxySelection::Direct),
                ..command
            },
            &context,
        )
        .await
        .unwrap();
    assert_eq!(read().await, (None, 1));
    let audits: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from admin_audit_events a")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    assert!(!serde_json::to_string(&audits).unwrap().contains("secret"));
    database.close().await;
}

#[tokio::test]
async fn account_enable_preserves_facts_and_explicit_recovery_clears_them() {
    const GROUP_ID: &str = "grp_00000000000000000000000000000070";
    let Some(database) = TestDatabase::create("provider_account_recovery").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let mut seeded = account("acct_recovery", "user-recovery");
    seeded.enabled = false;
    seeded.concurrency_limit = gateway_core::account::AccountConcurrencyLimit::new(7);
    seeded.weight = gateway_core::account::AccountWeight::new(25).expect("weight");
    seeded.credential_state = CredentialState::Invalid;
    repository
        .insert_provider_account(seeded)
        .await
        .expect("insert recoverable account");
    let observed_at = SystemTime::now();
    repository
        .compare_and_swap_quota(QuotaObservation {
            merge_base: None,
            quota_pause: Default::default(),
            plan_type: None,
            account_id: ProviderAccountId::new("acct_recovery").expect("account ID"),
            expected_revision: CredentialRevision::new(1).expect("credential revision"),
            quota: OpaqueProviderData::new(
                json!({
                    "rate_limit": {
                        "allowed": false,
                        "primary_window": {"used_percent": 100, "reset_at": 1_900_000_000}
                    }
                })
                .as_object()
                .expect("quota object")
                .clone(),
            ),
            observed_at,
            state: QuotaState::exhausted(
                QuotaEvidence::UsageLimitReached,
                observed_at,
                Some(observed_at + Duration::from_secs(60)),
            ),
        })
        .await
        .expect("persist exhausted quota");
    sqlx::query(
        "update provider_accounts
         set last_error_reason = 'credential_invalid',
             last_error_message = 'invalid credential',
             access_token_expires_at = now() - interval '1 hour'
         where id = 'acct_recovery'",
    )
    .execute(&database.pool)
    .await
    .expect("seed account error");
    sqlx::query(
        "insert into account_groups (id, name, description, color, enabled, created_at, updated_at)
         values ($1, 'Recovery group', null, '#2563EBFF', true, now(), now())",
    )
    .bind(GROUP_ID)
    .execute(&database.pool)
    .await
    .expect("insert recovery group");
    sqlx::query(
        "insert into account_group_accounts (account_group_id, provider_account_id, created_at)
         values ($1, 'acct_recovery', now())",
    )
    .bind(GROUP_ID)
    .execute(&database.pool)
    .await
    .expect("assign recovery group");
    let before: (serde_json::Value, i64) = sqlx::query_as(
        "select provider_credentials_json, credential_revision
         from provider_accounts where id = 'acct_recovery'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load account before recovery");
    let store = admin_account_store(&database.pool);
    let facts_query = "select to_jsonb(a) - 'enabled' - 'updated_at'
                       from provider_accounts a where id = 'acct_recovery'";
    let before_enable: serde_json::Value = sqlx::query_scalar(facts_query)
        .fetch_one(&database.pool)
        .await
        .expect("load disabled account facts");

    let enabled = store
        .batch_update_accounts(
            BatchUpdateAccounts {
                platform_icon: None,
                credential_proxy_id: None,
                quota_settings: Default::default(),
                auto_use_quota_credits: None,
                purchase_cost: None,
                egress_mode: None,
                model_access: Default::default(),
                custom_name: None,
                account_ids: vec!["acct_recovery".to_owned()],
                enabled: Some(true),
                turn_state_injection_enabled: None,
                request_proxy_source: Default::default(),
                rpm_limit: None,
                concurrency_limit: None,
                weight: None,
                group_ids: None,
                outbound_proxy: None,
            },
            Default::default(),
            &MutationContext {
                actor: MutationActor::System,
                request_id: "request_account_enable".to_owned(),
            },
        )
        .await
        .expect("enable account scheduling");

    assert_eq!(enabled.config_revision.get(), initial_revision + 1);
    assert!(
        repository
            .load_provider_account("acct_recovery")
            .await
            .unwrap()
            .unwrap()
            .summary
            .enabled
    );
    assert_eq!(
        sqlx::query_scalar::<_, serde_json::Value>(facts_query)
            .fetch_one(&database.pool)
            .await
            .expect("load enabled account facts"),
        before_enable
    );
    assert_eq!(
        account_group_ids(&database.pool, "acct_recovery").await,
        [GROUP_ID]
    );
    assert_eq!(
        audit_count(&database.pool, "request_account_enable").await,
        1
    );

    let result = store
        .recover_account(
            &ProviderAccountId::new("acct_recovery").expect("account ID"),
            &MutationContext {
                actor: MutationActor::System,
                request_id: "request_account_recovery".to_owned(),
            },
        )
        .await
        .expect("recover account");

    assert_eq!(result.config_revision.get(), initial_revision + 2);
    let current = sqlx::query_as::<_, RecoveredAccountRow>(
        "select enabled, credential_state, quota_access_state, quota_evidence,
                last_error_message, provider_quota_json, concurrency_limit, weight,
                provider_credentials_json, credential_revision, access_token_expires_at
         from provider_accounts where id = 'acct_recovery'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load recovered account");
    assert!(current.enabled);
    assert_eq!(current.credential_state, "ready");
    assert_eq!(current.quota_access_state, "allowed");
    assert!(current.quota_evidence.is_none());
    assert!(current.last_error_message.is_none());
    assert!(current.provider_quota_json.is_none());
    assert_eq!((current.concurrency_limit, current.weight), (Some(7), 25));
    assert_eq!(
        (
            current.provider_credentials_json,
            current.credential_revision,
        ),
        before
    );
    assert!(current.access_token_expires_at.is_none());
    assert_eq!(
        account_group_ids(&database.pool, "acct_recovery").await,
        [GROUP_ID]
    );
    assert_eq!(
        audit_count(&database.pool, "request_account_recovery").await,
        1
    );

    database.close().await;
}

#[tokio::test]
async fn transport_edit_only_changes_preference_and_rejects_stale_forms_atomically() {
    use gateway_admin::model::accounts::{AccountConnection, AccountTransport};
    let Some(database) = TestDatabase::create("account_transport").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let store = admin_account_store(&database.pool);
    for id in ["acct_transport_a", "acct_transport_b"] {
        let seed = account(id, id);
        let original = seed.provider_credentials_json.clone();
        repository.insert_provider_account(seed).await.unwrap();
        let initial = AccountConnection {
            transport: AccountTransport::PreferWebsocket,
            credential_revision: 1,
        };
        let selected = AccountConnection {
            transport: AccountTransport::Http,
            credential_revision: 2,
        };
        let command = UpdateAccount {
            connection: Some(AccountConnection {
                transport: AccountTransport::Http,
                ..initial
            }),
            account_id: id.to_owned(),
            enabled: true,
            turn_state_injection_enabled: None,
            platform_icon: None,
            credential_proxy_id: None,
            purchase_cost: None,
            egress_mode: None,
            model_access: None,
            custom_name: None,
            request_proxy_source: None,
            rpm_limit: None,
            concurrency_limit: None,
            weight: gateway_core::account::AccountWeight::DEFAULT,
            group_ids: vec![],
            outbound_proxy: None,
        };
        let context = MutationContext {
            actor: MutationActor::System,
            request_id: format!("transport-{id}"),
        };
        let load = || async {
            store
                .load_account(id, Default::default())
                .await
                .unwrap()
                .unwrap()
                .connection
        };
        assert_eq!(load().await, Some(initial));
        store
            .update_account(command.clone(), &context)
            .await
            .unwrap();
        assert_eq!(load().await, Some(selected));
        let page = store
            .list_accounts(
                AccountListQuery {
                    page: 1,
                    page_size: PageSize::new(20).unwrap(),
                    provider_kind: None,
                    group_filter: None,
                    search: None,
                    status: None,
                    plan_type: None,
                    sort: Vec::new(),
                },
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            page.items
                .iter()
                .find(|item| item.account.id == id)
                .unwrap()
                .connection,
            Some(selected)
        );
        let fields: Vec<String> = sqlx::query_scalar(
            "select changed_fields from admin_audit_events where admin_request_id=$1",
        )
        .bind(&context.request_id)
        .fetch_one(&database.pool)
        .await
        .unwrap();
        assert_eq!(fields, ["transport"]);
        let before = current_revision(&database.pool).await;
        assert!(
            store
                .update_account(
                    UpdateAccount {
                        enabled: false,
                        ..command.clone()
                    },
                    &context
                )
                .await
                .is_err()
        );
        assert_eq!(current_revision(&database.pool).await, before);
        assert_eq!(audit_count(&database.pool, &context.request_id).await, 1);
        let row = repository.load_provider_account(id).await.unwrap().unwrap();
        assert!(row.summary.enabled);
        let mut saved = row.provider_credentials_json.as_value();
        assert_eq!(
            saved.as_object_mut().unwrap().remove("transport"),
            Some(json!("http"))
        );
        assert_eq!(saved, original.as_value());
        store
            .update_account(
                UpdateAccount {
                    connection: Some(selected),
                    ..command.clone()
                },
                &context,
            )
            .await
            .unwrap();
        assert_eq!(load().await, Some(selected));
        store
            .update_account(
                UpdateAccount {
                    connection: Some(AccountConnection {
                        credential_revision: 2,
                        ..initial
                    }),
                    ..command
                },
                &context,
            )
            .await
            .unwrap();
        assert_eq!(
            load().await,
            Some(AccountConnection {
                credential_revision: 3,
                ..initial
            })
        );
        assert_eq!(
            repository
                .load_provider_account(id)
                .await
                .unwrap()
                .unwrap()
                .provider_credentials_json
                .as_value(),
            original.as_value()
        );
    }
    database.close().await;
}

#[tokio::test]
async fn terminal_batch_update_replaces_state_and_groups_once_or_rolls_back_everything() {
    const GROUP_ID: &str = "grp_00000000000000000000000000000071";
    let Some(database) = TestDatabase::create("provider_account_batch_update").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for (account_id, upstream_user_id) in [
        ("acct_batch_a", "user-batch-a"),
        ("acct_batch_b", "user-batch-b"),
    ] {
        repository
            .insert_provider_account(account(account_id, upstream_user_id))
            .await
            .expect("insert batch account");
    }
    sqlx::query(
        "insert into account_groups (id, name, description, color, enabled, created_at, updated_at)
         values ($1, 'Batch group', null, '#2563EBFF', true, now(), now())",
    )
    .bind(GROUP_ID)
    .execute(&database.pool)
    .await
    .expect("insert batch account group");
    let store = admin_account_store(&database.pool);
    let account_ids = vec!["acct_batch_a".to_owned(), "acct_batch_b".to_owned()];
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "request_batch_update".to_owned(),
    };
    let original_identity: Vec<serde_json::Value> = sqlx::query_scalar(
        "select to_jsonb(a) - array['enabled','concurrency_limit','weight','turn_state_injection_enabled','updated_at']
         from provider_accounts a where id=any($1::text[]) order by id",
    ).bind(&account_ids).fetch_all(&database.pool).await.unwrap();

    let result = store
        .batch_update_accounts(
            BatchUpdateAccounts {
                platform_icon: None,
                credential_proxy_id: None,
                quota_settings: Default::default(),
                auto_use_quota_credits: None,
                purchase_cost: None,
                egress_mode: None,
                model_access: Default::default(),
                custom_name: None,
                outbound_proxy: None,
                account_ids: account_ids.clone(),
                enabled: Some(false),
                turn_state_injection_enabled: Some(true),
                request_proxy_source: Default::default(),
                rpm_limit: None,
                concurrency_limit: Some(gateway_core::account::AccountConcurrencyLimit::new(7)),
                weight: Some(gateway_core::account::AccountWeight::new(25).expect("weight")),
                group_ids: Some(vec![AccountGroupId::new(GROUP_ID).expect("group ID")]),
            },
            Default::default(),
            &context,
        )
        .await
        .expect("batch update accounts");

    assert_eq!(result.config_revision.get(), initial_revision + 1);
    assert_eq!(result.account_ids.len(), 2);
    let scheduling: Vec<(bool, Option<i64>, i16, bool)> = sqlx::query_as(
        "select enabled, concurrency_limit, weight, turn_state_injection_enabled
         from provider_accounts where id = any($1::text[]) order by id",
    )
    .bind(&account_ids)
    .fetch_all(&database.pool)
    .await
    .expect("load batch account state");
    assert_eq!(
        scheduling,
        [(false, Some(7), 25, true), (false, Some(7), 25, true)]
    );
    for account_id in &account_ids {
        assert_eq!(
            account_group_ids(&database.pool, account_id).await,
            [GROUP_ID]
        );
    }
    assert_eq!(audit_count(&database.pool, &context.request_id).await, 1);

    let revision_before_failure = current_revision(&database.pool).await;
    let audit_before_failure = audit_count(&database.pool, &context.request_id).await;
    store
        .batch_update_accounts(
            BatchUpdateAccounts {
                platform_icon: None,
                credential_proxy_id: None,
                quota_settings: Default::default(),
                auto_use_quota_credits: None,
                purchase_cost: None,
                egress_mode: None,
                model_access: Default::default(),
                custom_name: None,
                outbound_proxy: None,
                account_ids: account_ids.clone(),
                enabled: Some(true),
                turn_state_injection_enabled: Some(false),
                request_proxy_source: Default::default(),
                rpm_limit: None,
                concurrency_limit: None,
                weight: Some(gateway_core::account::AccountWeight::DEFAULT),
                group_ids: Some(vec![
                    AccountGroupId::new("grp_00000000000000000000000000000072")
                        .expect("missing group ID"),
                ]),
            },
            Default::default(),
            &context,
        )
        .await
        .expect_err("missing group must roll back the batch");

    assert_eq!(
        current_revision(&database.pool).await,
        revision_before_failure
    );
    assert_eq!(
        audit_count(&database.pool, &context.request_id).await,
        audit_before_failure
    );
    let scheduling: Vec<(bool, Option<i64>, i16, bool)> = sqlx::query_as(
        "select enabled, concurrency_limit, weight, turn_state_injection_enabled
         from provider_accounts where id = any($1::text[]) order by id",
    )
    .bind(&account_ids)
    .fetch_all(&database.pool)
    .await
    .expect("load rolled back account state");
    assert_eq!(
        scheduling,
        [(false, Some(7), 25, true), (false, Some(7), 25, true)]
    );
    for account_id in &account_ids {
        assert_eq!(
            account_group_ids(&database.pool, account_id).await,
            [GROUP_ID]
        );
    }

    let final_identity: Vec<serde_json::Value> = sqlx::query_scalar(
        "select to_jsonb(a) - array['enabled','concurrency_limit','weight','turn_state_injection_enabled','updated_at']
         from provider_accounts a where id=any($1::text[]) order by id",
    ).bind(&account_ids).fetch_all(&database.pool).await.unwrap();
    assert_eq!(final_identity, original_identity);
    database.close().await;
}

#[tokio::test]
async fn terminal_admin_delete_removes_enabled_accounts_in_one_transaction() {
    let Some(database) = TestDatabase::create("provider_account_enabled_delete").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for (account_id, upstream_user_id) in [
        ("acct_enabled_delete_a", "user-enabled-delete-a"),
        ("acct_enabled_delete_b", "user-enabled-delete-b"),
    ] {
        repository
            .insert_provider_account(account(account_id, upstream_user_id))
            .await
            .expect("insert enabled account");
    }

    let revision = admin_account_store(&database.pool)
        .delete_accounts(
            DeleteAccounts {
                delete_relogin: false,
                account_ids: vec![
                    "acct_enabled_delete_a".to_owned(),
                    "acct_enabled_delete_b".to_owned(),
                ],
            },
            &MutationContext {
                actor: MutationActor::System,
                request_id: "request_enabled_delete".to_owned(),
            },
        )
        .await
        .expect("delete enabled account atomically");

    assert_eq!(revision.get(), initial_revision + 1);
    assert_eq!(
        account_count(&database.pool, "acct_enabled_delete_a").await
            + account_count(&database.pool, "acct_enabled_delete_b").await,
        0
    );
    database.close().await;
}

#[tokio::test]
async fn admin_import_updates_the_same_verified_identity_without_rebinding_it() {
    let Some(database) = TestDatabase::create("provider_account_admin_upsert").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let scope = ProviderAccountAdminScope {
        provider_kind: "openai".to_owned(),
    };
    let imported = repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![account("acct_admin_upsert", "user-admin-upsert")],
            audit: audit("audit_admin_upsert_create", "import", "acct_admin_upsert"),
        })
        .await
        .expect("create imported account");
    assert_eq!(imported.account_ids, ["acct_admin_upsert"]);
    assert!(imported.created_ids.contains("acct_admin_upsert"));
    sqlx::query(
        "update provider_accounts
         set provider_quota_json = '{}'::jsonb, quota_observed_at = now(), updated_at = now()
         where id = 'acct_admin_upsert'",
    )
    .execute(&database.pool)
    .await
    .expect("seed stale quota");

    let mut updated = account("acct_admin_reimport", "user-admin-upsert");
    updated.name = "updated import".to_owned();
    updated.provider_credentials_json = credential_json("updated-import-secret");
    updated.credential_state = CredentialState::Banned;
    let imported = repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![updated],
            audit: audit("audit_admin_upsert_update", "import", "acct_admin_upsert"),
        })
        .await
        .expect("update the same imported identity");
    assert_eq!(imported.account_ids, ["acct_admin_upsert"]);
    assert!(imported.created_ids.is_empty());
    let revision = imported.config_revision;
    assert_eq!(revision.get(), initial_revision + 2);
    let row: (
        String,
        serde_json::Value,
        i64,
        Option<serde_json::Value>,
        String,
    ) = sqlx::query_as(
        "select name, provider_credentials_json, credential_revision, provider_quota_json,
                credential_state
         from provider_accounts where id = 'acct_admin_upsert'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load updated import");
    assert_eq!(row.0, "updated import");
    assert_eq!(row.1["access_token"], "updated-import-secret");
    assert_eq!(row.2, 2);
    assert!(
        row.3.is_none(),
        "credential replacement must clear stale quota"
    );
    assert_eq!(row.4, "banned");

    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope,
            accounts: vec![account("acct_admin_upsert", "another-user")],
            audit: audit("audit_admin_upsert_rebind", "import", "acct_admin_upsert"),
        })
        .await
        .expect_err("an existing account ID must not be rebound");
    assert_eq!(current_revision(&database.pool).await, initial_revision + 2);

    database.close().await;
}

#[tokio::test]
async fn authorization_create_returns_existing_account_id_when_identity_is_upserted() {
    let Some(database) = TestDatabase::create("provider_account_authorization_upsert").await else {
        return;
    };
    PgProviderAccountRepository::new(database.pool.clone())
        .insert_provider_account(account(
            "acct_authorization_existing",
            "user-authorization-upsert",
        ))
        .await
        .expect("seed existing authorized identity");
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "request_authorization_upsert".to_owned(),
    };
    let provider_kind = ProviderKind::new("openai").expect("OpenAI Provider kind");
    let serde_json::Value::Object(provider_material) =
        json!({ "access_token": "authorized-secret" })
    else {
        unreachable!("credential fixture must be an object");
    };

    let proxy_url = "socks5h://proxy.example.invalid:1080";
    let proxy_id = "proxy_synthetic";
    let proxy = gateway_core::account::OutboundProxy::parse(proxy_url)
        .unwrap()
        .with_max_websocket_connections(16);
    sqlx::query("insert into outbound_proxies (id, name, proxy_url, enabled, max_websocket_connections) values ($1, 'Synthetic proxy', $2, true, 16)")
        .bind(proxy_id).bind(proxy_url).execute(&database.pool).await.unwrap();
    let pending = PendingAuthorizationMutation::new(
        provider_kind.clone(),
        AuthorizationMutationTarget::Create {
            name: "authorized account".to_owned(),
        },
        AuthorizationOwnerBinding::from_context(&context),
    )
    .with_outbound_proxy(Some(proxy.clone()))
    .with_outbound_proxy_id(Some(proxy_id.into()));
    let command = AuthorizationCommit {
        key: AuthorizationReceiptKey::new(provider_kind.clone(), "flow-saved-proxy", &context)
            .unwrap(),
        settings: Some(gateway_admin::model::accounts::AccountImportSettings {
            platform_icon: Some("Gemini".into()),
            credential_proxy_id: None,
            template_proxy_mode: None,
            purchase_cost: None,
            clear_outbound_proxy: false,
            egress_mode: None,
            model_access: Default::default(),
            custom_name: None,
            enabled: false,
            turn_state_injection_enabled: Some(true),
            request_proxy_source: Default::default(),
            rpm_limit: None,
            concurrency_limit: Some(None),
            weight: gateway_core::account::AccountWeight::new(9),
            group_ids: Vec::new(),
        }),
        pending: PendingAuthorizationMutation::from_storage_v1(serde_json::Value::Object(
            pending.to_storage_v1(),
        ))
        .unwrap(),
        credential: AuthorizationCredentialCommit::Create(PreparedCredentialCreate {
            preserve_catalog_etag: None,
            model_access: Default::default(),
            outbound_proxy: Some(proxy),
            account_id: ProviderAccountId::new("acct_authorization_candidate")
                .expect("candidate account ID"),
            provider_kind,
            name: "authorized account".to_owned(),
            email: Some("authorized@example.invalid".to_owned()),
            upstream_user_id: Some("user-authorization-upsert".to_owned()),
            upstream_account_id: None,
            plan_type: Some("free".to_owned()),
            authentication_kind: "oauth".to_owned(),
            provider_material: ProviderDocument::new(OpaqueProviderData::new(provider_material)),
            has_refresh_token: true,
            access_token_expires_at: Some(Utc::now() + TimeDelta::hours(1)),
            next_refresh_at: None,
            enabled: true,
            credential_state: CredentialState::Ready,
            credential_observed_at: Utc::now(),
        }),
    };
    let store = admin_account_store(&database.pool);
    for (url, limit, enabled, expected) in [
        (
            "socks5h://other.example.invalid:1080",
            16_i64,
            true,
            gateway_admin::ports::store::AdminStoreErrorKind::StaleRevision,
        ),
        (
            proxy_url,
            17,
            true,
            gateway_admin::ports::store::AdminStoreErrorKind::StaleRevision,
        ),
        (
            proxy_url,
            16,
            false,
            gateway_admin::ports::store::AdminStoreErrorKind::Conflict,
        ),
    ] {
        sqlx::query("update outbound_proxies set proxy_url=$2, max_websocket_connections=$3, enabled=$4 where id=$1")
            .bind(proxy_id).bind(url).bind(limit).bind(enabled).execute(&database.pool).await.unwrap();
        let error = store
            .commit_authorization(command.clone(), &context)
            .await
            .expect_err("changed proxy must still be rejected");
        assert_eq!(error.kind(), expected);
    }
    sqlx::query("update outbound_proxies set proxy_url=$2, max_websocket_connections=16, enabled=true where id=$1")
        .bind(proxy_id).bind(proxy_url).execute(&database.pool).await.unwrap();
    let result = store
        .commit_authorization(command, &context)
        .await
        .expect("unchanged saved proxy survives pending storage")
        .result;
    let saved_proxy: Option<String> =
        sqlx::query_scalar("select outbound_proxy_id from provider_accounts where id=$1")
            .bind(result.account_id.as_str())
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(saved_proxy.as_deref(), Some(proxy_id));

    assert_eq!(
        (
            result.account_id.as_str(),
            result.credential_revision.map(|revision| revision.get()),
        ),
        ("acct_authorization_existing", Some(2)),
    );
    let settings: (bool, Option<i64>, i16, bool) = sqlx::query_as("select enabled, concurrency_limit, weight, turn_state_injection_enabled from provider_accounts where id = 'acct_authorization_existing'").fetch_one(&database.pool).await.expect("OAuth settings");
    assert_eq!(settings, (false, None, 9, true));
    let icon: Option<String> = sqlx::query_scalar(
        "select platform_icon from provider_accounts where id='acct_authorization_existing'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(icon.as_deref(), Some("Gemini"));
    let changed_fields: Vec<String> = sqlx::query_scalar(
        "select changed_fields from admin_audit_events where action = 'authorize'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("import audit");
    assert!(
        changed_fields
            .iter()
            .any(|field| field == "turn_state_injection_enabled")
    );
    database.close().await;
}

#[tokio::test]
async fn authorization_import_rejects_a_saved_proxy_changed_during_oauth() {
    use gateway_admin::{
        model::proxies::{NewProxy, ProxyTestResult, UpdateProxy},
        ports::proxy::ProxyStore,
    };
    let Some(database) = TestDatabase::create("oauth_proxy_guard").await else {
        return;
    };
    let proxies = gateway_store::postgres::PgProxyRepository::new(database.pool.clone());
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "oauth-proxy".to_owned(),
    };
    let original = gateway_core::account::OutboundProxy::parse("http://127.0.0.1:8080").unwrap();
    let saved = proxies
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "OAuth".to_owned(),
                proxy: original.clone(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    let success = ProxyTestResult {
        location: Default::default(),
        success: true,
        latency_ms: 1,
        exit_ip: Some("203.0.113.5".parse().unwrap()),
        exit_ipv4: Some("203.0.113.5".parse().unwrap()),
        exit_ipv6: None,
        message: "Connected".to_owned(),
    };
    proxies
        .record_test(&saved.id, saved.revision, success.clone(), &context)
        .await
        .unwrap();
    let replacement = gateway_core::account::OutboundProxy::parse("http://127.0.0.1:9090").unwrap();
    let edited = proxies
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: None,
                test: None,
                request_location: None,
                id: saved.id.clone(),
                revision: saved.revision,
                name: saved.name,
                proxy: Some(replacement.clone()),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    proxies
        .record_test(&edited.id, edited.revision, success, &context)
        .await
        .unwrap();
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let mut candidate = account("acct_oauth_proxy", "oauth-user");
    candidate.outbound_proxy = Some(original);
    let command = |candidate: NewProviderAccount| ImportProviderAccounts {
        settings: None,
        outbound_proxy: Some(gateway_admin::model::proxies::ImportProxyBinding {
            id: saved.id.clone(),
            proxy: candidate.outbound_proxy.clone().unwrap(),
        }),
        scope: ProviderAccountAdminScope {
            provider_kind: "openai".to_owned(),
        },
        accounts: vec![candidate],
        audit: audit("audit_oauth_proxy", "authorize", "acct_oauth_proxy"),
    };
    assert!(
        repository
            .import_provider_accounts(command(candidate.clone()))
            .await
            .is_err()
    );
    assert_eq!(account_count(&database.pool, "acct_oauth_proxy").await, 0);
    candidate.outbound_proxy = Some(replacement);
    repository
        .import_provider_accounts(command(candidate))
        .await
        .unwrap();
    assert_eq!(
        proxies
            .list_accounts(gateway_admin::model::proxies::ProxyAccountListQuery {
                proxy_id: saved.id.clone(),
                page: 1,
                page_size: gateway_admin::model::PageSize::new(20).unwrap(),
                search: String::new(),
            })
            .await
            .unwrap()
            .items[0]
            .id,
        "acct_oauth_proxy"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from outbound_proxies")
            .fetch_one(&database.pool)
            .await
            .unwrap(),
        1
    );
    database.close().await;
}

#[tokio::test]
async fn core_refresh_cas_updates_profile_and_credential_under_one_revision() {
    let Some(database) = TestDatabase::create("provider_account_core_refresh").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    repository
        .insert_provider_account(NewProviderAccount {
            preserve_catalog_etag: None,
            model_access: Default::default(),
            outbound_proxy: None,
            id: "acct_core_refresh".to_owned(),
            provider_kind: "xai".to_owned(),
            name: "before refresh".to_owned(),
            email: Some("before@example.invalid".to_owned()),
            upstream_user_id: Some("upstream-core-refresh".to_owned()),
            upstream_account_id: None,
            plan_type: Some("free".to_owned()),
            authentication_kind: "oauth".to_owned(),
            provider_credentials_json: credential_json("before-secret"),
            has_refresh_token: false,
            access_token_expires_at: Some(Utc::now() + TimeDelta::minutes(5)),
            next_refresh_at: None,
            enabled: true,
            rpm_limit: None,
            concurrency_limit: None,
            weight: gateway_core::account::AccountWeight::DEFAULT,
            credential_state: CredentialState::Ready,
            credential_observed_at: Utc::now(),
        })
        .await
        .expect("seed provider account");
    sqlx::query(
        "update provider_accounts
         set last_error_reason = 'access_token_expired',
             last_error_message = 'stale refresh failure'
         where id = 'acct_core_refresh'",
    )
    .execute(&database.pool)
    .await
    .expect("seed refresh failure details");

    let account_id = ProviderAccountId::new("acct_core_refresh").expect("account ID");
    let quota_observed_at = SystemTime::now();
    let quota_reset_at = quota_observed_at
        .checked_add(Duration::from_secs(3_600))
        .expect("quota reset time");
    assert_eq!(
        repository
            .apply_quota_access(QuotaAccessChange {
                account_id: account_id.clone(),
                expected_revision: CredentialRevision::new(1).expect("credential revision"),
                state: QuotaState::exhausted(
                    QuotaEvidence::UsageLimitReached,
                    quota_observed_at,
                    Some(quota_reset_at),
                ),
            })
            .await
            .expect("seed quota exhaustion"),
        QuotaWriteOutcome::Updated
    );
    let state_observed_at = SystemTime::now();
    let refreshed = CredentialCasUpdate::new(
        account_id.clone(),
        CredentialRevision::new(1).expect("credential revision"),
        ProviderAccountUpdate {
            account_id: account_id.clone(),
            name: "after refresh".to_owned(),
            email: Some("after@example.invalid".to_owned()),
            plan_type: Some("premium".to_owned()),
        },
        plaintext_credential("after-secret"),
        true,
        Some(SystemTime::now() + Duration::from_secs(3_600)),
        Some(SystemTime::now() + Duration::from_secs(1_800)),
    )
    .expect("valid refresh update")
    .with_account_state(CredentialState::Ready, state_observed_at, None, None);
    assert_eq!(
        repository
            .compare_and_swap_credential(refreshed)
            .await
            .expect("refresh credential"),
        CredentialCasOutcome::Updated(
            CredentialRevision::new(2).expect("updated credential revision")
        )
    );

    let row = sqlx::query_as::<_, CoreRefreshRow>(
        "select name, email, plan_type, provider_credentials_json, credential_revision,
                credential_state, last_error_reason, last_error_message,
                quota_access_state, quota_evidence, quota_access_observed_at, quota_reset_at
         from provider_accounts where id = 'acct_core_refresh'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load refreshed account");
    assert_eq!(row.name, "after refresh");
    assert_eq!(row.email.as_deref(), Some("after@example.invalid"));
    assert_eq!(row.plan_type.as_deref(), Some("premium"));
    assert_eq!(
        row.provider_credentials_json["access_token"],
        "after-secret"
    );
    assert_eq!(row.credential_revision, 2);
    assert_eq!(row.credential_state, "ready");
    assert_eq!(row.last_error_reason, None);
    assert_eq!(row.last_error_message, None);
    assert_eq!(row.quota_access_state, "exhausted");
    assert_eq!(row.quota_evidence.as_deref(), Some("usage_limit_reached"));
    assert_eq!(
        row.quota_access_observed_at
            .map(|value| value.timestamp_micros()),
        Some(chrono::DateTime::<Utc>::from(quota_observed_at).timestamp_micros())
    );
    assert_eq!(
        row.quota_reset_at.map(|value| value.timestamp_micros()),
        Some(chrono::DateTime::<Utc>::from(quota_reset_at).timestamp_micros())
    );

    assert!(
        repository
            .load_credential(
                &account_id,
                CredentialRevision::new(1).expect("stale credential revision"),
            )
            .await
            .is_err()
    );
    let current = repository
        .load_current_credential(&account_id)
        .await
        .expect("load current credential without a caller revision");
    assert_eq!(current.account.revision().get(), 2);
    assert_eq!(
        current.credential.expose_to_provider()["access_token"],
        "after-secret"
    );

    let stale = CredentialCasUpdate::new(
        account_id.clone(),
        CredentialRevision::new(1).expect("stale credential revision"),
        ProviderAccountUpdate {
            account_id,
            name: "must not persist".to_owned(),
            email: None,
            plan_type: None,
        },
        plaintext_credential("must-not-persist"),
        false,
        Some(SystemTime::now() + Duration::from_secs(3_600)),
        None,
    )
    .expect("valid stale update");
    assert_eq!(
        repository
            .compare_and_swap_credential(stale)
            .await
            .expect("stale CAS is an outcome"),
        CredentialCasOutcome::Conflict
    );
    let unchanged: (String, serde_json::Value, i64) = sqlx::query_as(
        "select name, provider_credentials_json, credential_revision
         from provider_accounts where id = 'acct_core_refresh'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load account after stale CAS");
    assert_eq!(unchanged.0, "after refresh");
    assert_eq!(unchanged.1["access_token"], "after-secret");
    assert_eq!(unchanged.2, 2);
    assert_eq!(
        current_revision(&database.pool).await,
        initial_revision,
        "credential refresh advances only credential_revision"
    );

    database.close().await;
}

#[tokio::test]
async fn provider_account_admin_mutations_are_scoped_audited_and_atomic() {
    let Some(database) = TestDatabase::create("provider_account_admin").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let scope = ProviderAccountAdminScope {
        provider_kind: "openai".to_owned(),
    };

    let imported = repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![
                account("acct_admin_a", "user-admin-a"),
                account("acct_admin_b", "user-admin-b"),
            ],
            audit: audit("audit_account_batch", "import_batch", "provider_accounts"),
        })
        .await
        .expect("import provider accounts");
    assert_eq!(imported.config_revision.get(), initial_revision + 1);
    let ready: (bool, String) =
        sqlx::query_as("select enabled, credential_state from provider_accounts where id = $1")
            .bind("acct_admin_a")
            .fetch_one(&database.pool)
            .await
            .expect("load ready imported account");
    assert_eq!(ready, (true, "ready".to_owned()));
    let second: (bool, String) =
        sqlx::query_as("select enabled, credential_state from provider_accounts where id = $1")
            .bind("acct_admin_b")
            .fetch_one(&database.pool)
            .await
            .expect("load cooldown imported account");
    assert_eq!(second, (true, "ready".to_owned()));

    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![
                account("acct_admin_transient", "user-admin-transient"),
                account("acct_admin_a", "user-admin-duplicate"),
            ],
            audit: audit(
                "audit_account_failed_batch",
                "import_batch",
                "provider_accounts",
            ),
        })
        .await
        .expect_err("duplicate batch row must roll back the entire import");
    assert_eq!(current_revision(&database.pool).await, initial_revision + 1);
    assert_eq!(
        account_count(&database.pool, "acct_admin_transient").await,
        0
    );

    let wrong_scope = ProviderAccountAdminScope {
        provider_kind: "xai".to_owned(),
    };
    let wrong_scope_error = repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope: wrong_scope,
            profile: profile("acct_admin_a", "wrong scope"),
            replacement_identity: None,
            credential: credential_update("acct_admin_a", 1, "wrong-scope-secret"),
            audit: audit("audit_wrong_scope", "rotate", "acct_admin_a"),
        })
        .await
        .expect_err("Provider endpoint must not rotate another Provider account");
    assert!(matches!(
        wrong_scope_error,
        StoreError::Conflict {
            kind: ConflictKind::StaleRevision,
            ..
        }
    ));
    assert_eq!(current_revision(&database.pool).await, initial_revision + 1);

    sqlx::query(
        "update provider_accounts
         set credential_state = 'expired'
         where id = $1",
    )
    .bind("acct_admin_a")
    .execute(&database.pool)
    .await
    .expect("seed stale credential state");

    let rotation = repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope: scope.clone(),
            profile: profile("acct_admin_a", "rotated account"),
            replacement_identity: Some(ProviderAccountIdentity::new(
                "user-admin-rebound".to_owned(),
                Some("workspace-admin-rebound".to_owned()),
            )),
            credential: credential_update("acct_admin_a", 1, "rotated-secret"),
            audit: audit("audit_account_rotate", "rotate", "acct_admin_a"),
        })
        .await
        .expect("rotate provider account");
    assert_eq!(rotation.config_revision.get(), initial_revision + 2);
    assert_eq!(rotation.credential_revision.get(), 2);
    let restored: (String, String, Option<String>) = sqlx::query_as(
        "select credential_state, upstream_user_id, upstream_account_id
         from provider_accounts where id = $1",
    )
    .bind("acct_admin_a")
    .fetch_one(&database.pool)
    .await
    .expect("load restored account state");
    assert_eq!(
        restored,
        (
            "ready".to_owned(),
            "user-admin-rebound".to_owned(),
            Some("workspace-admin-rebound".to_owned()),
        )
    );

    let identity_conflict = repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope: scope.clone(),
            profile: profile("acct_admin_a", "must roll back"),
            replacement_identity: Some(ProviderAccountIdentity::new(
                "user-admin-b".to_owned(),
                None,
            )),
            credential: credential_update("acct_admin_a", 2, "must-not-persist"),
            audit: audit(
                "audit_account_identity_conflict",
                "reauthorize",
                "acct_admin_a",
            ),
        })
        .await
        .expect_err("upstream identity collision must roll back rotation");
    assert!(matches!(
        identity_conflict,
        StoreError::Conflict {
            kind: ConflictKind::InvalidTransition,
            ..
        }
    ));
    assert_eq!(current_revision(&database.pool).await, initial_revision + 2);
    let unchanged: (String, serde_json::Value, i64, String, Option<String>) = sqlx::query_as(
        "select name, provider_credentials_json, credential_revision,
                upstream_user_id, upstream_account_id
         from provider_accounts where id = $1",
    )
    .bind("acct_admin_a")
    .fetch_one(&database.pool)
    .await
    .expect("load account after identity collision");
    assert_eq!(unchanged.0, "rotated account");
    assert_eq!(unchanged.1["access_token"], "rotated-secret");
    assert_eq!(unchanged.2, 2);
    assert_eq!(unchanged.3, "user-admin-rebound");
    assert_eq!(unchanged.4.as_deref(), Some("workspace-admin-rebound"));

    let revision = repository
        .batch_update_provider_accounts_admin(BatchUpdateProviderAccountsAdmin {
            connection: None,
            platform_icon: None,
            credential_proxy_id: None,
            pauses: Default::default(),
            quota_settings: Default::default(),
            auto_use_quota_credits: None,
            purchase_cost: None,
            egress_mode: None,
            explicit_scheduling_intent: true,
            model_access: Default::default(),
            custom_name: None,
            outbound_proxy: None,
            account_ids: vec!["acct_admin_a".to_owned()],
            enabled: Some(false),
            turn_state_injection_enabled: None,
            request_proxy_source: Default::default(),
            rpm_limit: None,
            concurrency_limit: None,
            weight: Some(gateway_core::account::AccountWeight::DEFAULT),
            group_ids: Some(Vec::new()),
            audit: audit("audit_account_disable", "disable", "acct_admin_a"),
        })
        .await
        .expect("disable provider account");
    assert_eq!(revision.get(), initial_revision + 3);
    let exports = repository
        .export_provider_accounts(
            scope.clone(),
            vec!["acct_admin_b".to_owned(), "acct_admin_a".to_owned()],
        )
        .await
        .expect("export selected provider accounts");
    assert_eq!(exports[0].summary.id, "acct_admin_b");
    assert_eq!(exports[1].summary.id, "acct_admin_a");
    assert!(!format!("{exports:?}").contains("rotated-secret"));

    let revision = repository
        .delete_provider_accounts_admin(DeleteProviderAccounts {
            delete_relogin: false,
            scope,
            account_ids: vec!["acct_admin_a".to_owned(), "acct_admin_b".to_owned()],
            audit: audit("audit_account_delete", "delete", "provider_accounts"),
        })
        .await
        .expect("delete selected accounts regardless of enabled state");
    assert_eq!(revision.get(), initial_revision + 4);
    assert_eq!(account_count(&database.pool, "acct_admin_a").await, 0);
    assert_eq!(account_count(&database.pool, "acct_admin_b").await, 0);
    let audit_count: i64 = sqlx::query_scalar("select count(*) from admin_audit_events")
        .fetch_one(&database.pool)
        .await
        .expect("count provider account audits");
    assert_eq!(audit_count, 4);

    database.close().await;
}

#[tokio::test]
async fn provider_account_import_and_reauthorization_preserve_existing_memberships() {
    const GROUP_ID: &str = "grp_00000000000000000000000000000091";
    let Some(database) = TestDatabase::create("provider_account_group_assignment").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    sqlx::query(
        "insert into account_groups
         (id, name, description, color, enabled, created_at, updated_at)
         values ($1, 'Credential group', null, '#2563EBFF', true, now(), now())",
    )
    .bind(GROUP_ID)
    .execute(&database.pool)
    .await
    .expect("seed account group");
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let scope = ProviderAccountAdminScope {
        provider_kind: "openai".to_owned(),
    };
    let imported = repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![account("acct_grouped_import", "user-grouped-import")],
            audit: audit("audit_grouped_import", "import", "acct_grouped_import"),
        })
        .await
        .expect("import account without a group");
    assert_eq!(imported.config_revision.get(), initial_revision + 1);
    assert!(
        account_group_ids(&database.pool, "acct_grouped_import")
            .await
            .is_empty()
    );
    assert_eq!(
        audit_count(&database.pool, "request:audit_grouped_import").await,
        1
    );

    sqlx::query(
        "insert into account_group_accounts (account_group_id, provider_account_id, created_at)
         values ($1, $2, now())",
    )
    .bind(GROUP_ID)
    .bind("acct_grouped_import")
    .execute(&database.pool)
    .await
    .expect("assign existing account group");
    sqlx::query("update provider_accounts set concurrency_limit = 9, weight = 40 where id = $1")
        .bind("acct_grouped_import")
        .execute(&database.pool)
        .await
        .expect("set account scheduling before reimport");
    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![account("acct_reimport_candidate", "user-grouped-import")],
            audit: audit("audit_grouped_reimport", "import", "acct_grouped_import"),
        })
        .await
        .expect("reimport existing identity");
    let scheduling: (Option<i64>, i16) =
        sqlx::query_as("select concurrency_limit, weight from provider_accounts where id = $1")
            .bind("acct_grouped_import")
            .fetch_one(&database.pool)
            .await
            .expect("load preserved scheduling");
    assert_eq!(scheduling, (Some(9), 40));
    assert_eq!(
        account_group_ids(&database.pool, "acct_grouped_import").await,
        [GROUP_ID]
    );

    let revision_before_reauthorization = current_revision(&database.pool).await;
    let reauthorized = repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope,
            profile: profile("acct_grouped_import", "reauthorized"),
            replacement_identity: None,
            credential: credential_update("acct_grouped_import", 2, "reauthorized-secret"),
            audit: audit(
                "audit_clear_groups_reauthorize",
                "reauthorize",
                "acct_grouped_import",
            ),
        })
        .await
        .expect("reauthorization preserves groups atomically");
    assert_eq!(
        reauthorized.config_revision.get(),
        revision_before_reauthorization + 1
    );
    assert_eq!(
        account_group_ids(&database.pool, "acct_grouped_import").await,
        [GROUP_ID]
    );
    assert_eq!(
        audit_count(&database.pool, "request:audit_clear_groups_reauthorize").await,
        1
    );
    let scheduling: (Option<i64>, i16) =
        sqlx::query_as("select concurrency_limit, weight from provider_accounts where id = $1")
            .bind("acct_grouped_import")
            .fetch_one(&database.pool)
            .await
            .expect("load scheduling after reauthorization");
    assert_eq!(scheduling, (Some(9), 40));

    database.close().await;
}

#[tokio::test]
async fn verified_credential_rotation_preserves_quota_exhaustion() {
    let Some(database) = TestDatabase::create("provider_account_rotation_quota").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let scope = ProviderAccountAdminScope {
        provider_kind: "openai".to_owned(),
    };
    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![account("acct_rotation_quota", "user-rotation-quota")],
            audit: audit(
                "audit_rotation_quota_import",
                "import",
                "acct_rotation_quota",
            ),
        })
        .await
        .expect("import exhausted account");
    let observed_at = SystemTime::now();
    repository
        .apply_quota_access(QuotaAccessChange {
            account_id: ProviderAccountId::new("acct_rotation_quota").expect("account ID"),
            expected_revision: CredentialRevision::new(1).expect("credential revision"),
            state: QuotaState::exhausted(QuotaEvidence::ProviderDenied, observed_at, None),
        })
        .await
        .expect("persist quota exhaustion");

    repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope,
            profile: profile("acct_rotation_quota", "reauthorized account"),
            replacement_identity: None,
            credential: credential_update("acct_rotation_quota", 1, "reauthorized-secret"),
            audit: audit(
                "audit_rotation_quota_rotate",
                "reauthorize",
                "acct_rotation_quota",
            ),
        })
        .await
        .expect("rotate exhausted account credential");

    let quota_access_state: String =
        sqlx::query_scalar("select quota_access_state from provider_accounts where id = $1")
            .bind("acct_rotation_quota")
            .fetch_one(&database.pool)
            .await
            .expect("load exhausted account after credential rotation");
    assert_eq!(quota_access_state, "exhausted".to_owned());

    database.close().await;
}

#[tokio::test]
async fn xai_free_quota_exhaustion_state_is_persisted() {
    let Some(database) = TestDatabase::create("provider_account_xai_free_quota").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let account_id = ProviderAccountId::new("acct_xai_free_quota").expect("account ID");
    let mut imported = account(account_id.as_str(), "user-xai-free-quota");
    imported.provider_kind = "xai".to_owned();
    repository
        .insert_provider_account(imported)
        .await
        .expect("insert xAI account");

    let observed_at = SystemTime::now();
    repository
        .apply_quota_access(QuotaAccessChange {
            account_id: account_id.clone(),
            expected_revision: CredentialRevision::new(1).expect("credential revision"),
            state: QuotaState::exhausted(QuotaEvidence::AccountLimitReached, observed_at, None),
        })
        .await
        .expect("persist xAI free quota exhaustion");

    let current: (String, String) = sqlx::query_as(
        "select provider_kind, quota_access_state
         from provider_accounts where id = $1",
    )
    .bind(account_id.as_str())
    .fetch_one(&database.pool)
    .await
    .expect("load persisted xAI quota state");
    assert_eq!(current, ("xai".to_owned(), "exhausted".to_owned()),);

    database.close().await;
}

#[tokio::test]
async fn xai_resettable_usage_limit_state_is_persisted() {
    let Some(database) = TestDatabase::create("provider_account_xai_usage_limit").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let account_id = ProviderAccountId::new("acct_xai_usage_limit").expect("account ID");
    let mut imported = account(account_id.as_str(), "user-xai-usage-limit");
    imported.provider_kind = "xai".to_owned();
    repository
        .insert_provider_account(imported)
        .await
        .expect("insert xAI account");

    let observed_at = SystemTime::now();
    repository
        .apply_quota_access(QuotaAccessChange {
            account_id: account_id.clone(),
            expected_revision: CredentialRevision::new(1).expect("credential revision"),
            state: QuotaState::exhausted(
                QuotaEvidence::UsageLimitReached,
                observed_at,
                Some(observed_at + Duration::from_secs(60)),
            ),
        })
        .await
        .expect("persist xAI resettable usage limit");

    let current: (String, String, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "select provider_kind, quota_access_state, quota_reset_at
         from provider_accounts where id = $1",
    )
    .bind(account_id.as_str())
    .fetch_one(&database.pool)
    .await
    .expect("load persisted xAI usage limit state");
    assert_eq!(current.0, "xai");
    assert_eq!(current.1, "exhausted");
    assert!(current.2.is_some());

    database.close().await;
}

#[tokio::test]
async fn disabled_account_preserves_user_state_during_refresh_writes() {
    let Some(database) = TestDatabase::create("provider_account_disabled_refresh").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let scope = ProviderAccountAdminScope {
        provider_kind: "openai".to_owned(),
    };
    let account_id = ProviderAccountId::new("acct_disabled_refresh").expect("account ID");
    let mut disabled = account(account_id.as_str(), "user-disabled-refresh");
    disabled.enabled = false;
    disabled.credential_state = CredentialState::Expired;
    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: scope.clone(),
            accounts: vec![disabled],
            audit: audit(
                "audit_disabled_refresh_import",
                "import",
                account_id.as_str(),
            ),
        })
        .await
        .expect("import disabled account");

    repository
        .apply_state_change(AccountStateChange {
            message: None,
            account_id: account_id.clone(),
            expected_revision: CredentialRevision::new(1).expect("credential revision"),
            credential_state: CredentialState::Ready,
            observed_at: SystemTime::now(),
            error_reason: None,
        })
        .await
        .expect("disabled account health can be refreshed");
    repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope,
            profile: profile(account_id.as_str(), "refreshed disabled account"),
            replacement_identity: None,
            credential: credential_update(account_id.as_str(), 1, "disabled-refreshed-secret"),
            audit: audit(
                "audit_disabled_refresh_rotate",
                "refresh",
                account_id.as_str(),
            ),
        })
        .await
        .expect("refresh disabled account credential");

    let current: (bool, String, serde_json::Value, i64) = sqlx::query_as(
        "select enabled, credential_state, provider_credentials_json, credential_revision
         from provider_accounts where id = $1",
    )
    .bind(account_id.as_str())
    .fetch_one(&database.pool)
    .await
    .expect("load disabled account after refresh writes");
    assert!(!current.0);
    assert_eq!(current.1, "ready");
    assert_eq!(current.2["access_token"], "disabled-refreshed-secret");
    assert_eq!(current.3, 2);

    database.close().await;
}

// Seed pre-0133 schemas without running the current account writer against old tables.
async fn insert_historical_account(
    db: &TestDatabase,
    account: NewProviderAccount,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into provider_accounts (id, provider_kind, name, email, upstream_user_id,
         upstream_account_id, plan_type, authentication_kind, provider_credentials_json,
         credential_revision, has_refresh_token, access_token_expires_at, enabled, weight,
         credential_state, credential_observed_at, created_at, updated_at)
         values ($1,$2,$1,$3,$4,$5,$6,$7,$8,1,false,$9,true,1,
         case when $4::text is null then 'unknown' else 'ready' end,now(),now(),now())",
    )
    .bind(account.id)
    .bind(account.provider_kind)
    .bind(account.email)
    .bind(account.upstream_user_id)
    .bind(account.upstream_account_id)
    .bind(account.plan_type)
    .bind(account.authentication_kind)
    .bind(account.provider_credentials_json.as_value())
    .bind(account.access_token_expires_at)
    .execute(&db.pool)
    .await?;
    Ok(())
}

pub(super) fn account(id: &str, upstream_user_id: &str) -> NewProviderAccount {
    NewProviderAccount {
        preserve_catalog_etag: None,
        model_access: Default::default(),
        outbound_proxy: None,
        id: id.to_owned(),
        provider_kind: "openai".to_owned(),
        name: id.to_owned(),
        email: Some(format!("{id}@example.invalid")),
        upstream_user_id: Some(upstream_user_id.to_owned()),
        upstream_account_id: None,
        plan_type: Some("pro".to_owned()),
        authentication_kind: "oauth".to_owned(),
        provider_credentials_json: credential_json("initial-secret"),
        has_refresh_token: false,
        access_token_expires_at: Some(Utc::now() + TimeDelta::hours(1)),
        next_refresh_at: None,
        enabled: true,
        rpm_limit: None,
        concurrency_limit: None,
        weight: gateway_core::account::AccountWeight::DEFAULT,
        credential_state: CredentialState::Ready,
        credential_observed_at: Utc::now(),
    }
}

pub(super) fn credential_update(
    account_id: &str,
    revision: u64,
    marker: &str,
) -> ProviderCredentialUpdate {
    ProviderCredentialUpdate {
        preserve_catalog_etag: None,
        preserve_credential_state: false,
        preserve_access_token_expiry: Default::default(),

        preserve_profile: false,
        account_id: account_id.to_owned(),
        expected_revision: Revision::new(revision).expect("credential revision"),
        provider_credentials_json: credential_json(marker),
        has_refresh_token: false,
        access_token_expires_at: Some(Utc::now() + TimeDelta::hours(2)),
        next_refresh_at: None,
    }
}

pub(super) fn profile(account_id: &str, name: &str) -> UpdateProviderAccount {
    UpdateProviderAccount {
        id: account_id.to_owned(),
        name: name.to_owned(),
        email: Some(format!("{account_id}@rotated.example.invalid")),
        plan_type: Some("team".to_owned()),
    }
}

fn credential_json(marker: &str) -> JsonObject {
    JsonObject::try_from_value(
        "provider_credentials_json",
        json!({ "access_token": marker }),
        256 * 1024,
    )
    .expect("credential JSON")
}

fn plaintext_credential(marker: &str) -> PlaintextCredential {
    PlaintextCredential::new(
        [("access_token".to_owned(), json!(marker))]
            .into_iter()
            .collect(),
    )
}

pub(super) fn audit(id: &str, action: &str, entity_ref: &str) -> AdminAuditEvent {
    AdminAuditEvent {
        id: id.to_owned(),
        actor_kind: AdminAuditActorKind::System,
        actor_admin_user_id: None,
        actor_ref: "system:provider-test".to_owned(),
        admin_request_id: Some(format!("request:{id}")),
        action: action.to_owned(),
        entity_kind: "provider_account".to_owned(),
        entity_ref: entity_ref.to_owned(),
        config_revision: None,
        changed_fields: vec!["provider_account".to_owned()],
        created_at: Utc::now(),
    }
}

struct ModelRequestSeed<'a> {
    request_id: &'a str,
    account_id: &'a str,
    provider_kind: &'a str,
    model: &'a str,
    total_tokens: i64,
    cost_amount: &'a str,
    started_at: chrono::DateTime<Utc>,
}

async fn seed_model_request(
    pool: &sqlx::PgPool,
    seed: ModelRequestSeed<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id,
           provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, upstream_transport, attempt_count,
           upstream_send_state, downstream_committed_at, outcome, client_status_code,
           upstream_status_code,
           input_tokens, output_tokens, cached_tokens, cache_write_tokens, reasoning_tokens,
           total_tokens, cost_source, cost_amount, cost_currency,
           started_at, deadline_at, completed_at,
           routing_scope, routing_group_refs, routing_group_names_snapshot
         ) values (
           $1, 'key-provider-account-test', 1, 'openai', 'responses', '/v1/responses',
           'http_sse', $4, $3, $2, $2, $4, 'http_sse', 1,
           'sent', $7 + interval '1 second', 'succeeded', 200, 200, $5, 0, 0, 0, 0,
           $5, 'provider_reported', $6::numeric, 'USD', $7,
           $7 + interval '5 minutes', $7 + interval '1 second',
           'all', '{}'::text[], '[]'::jsonb
         )",
    )
    .bind(seed.request_id)
    .bind(seed.account_id)
    .bind(seed.provider_kind)
    .bind(seed.model)
    .bind(seed.total_tokens)
    .bind(seed.cost_amount)
    .bind(seed.started_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_legacy_cancelled_caller_errors(pool: &sqlx::PgPool, expected_rows: u64) {
    for table in ["request_analytics_1h", "request_analytics_15m"] {
        let sql = format!(
            "update {table} set counts=jsonb_set(counts,'{{caller_error_count}}','1')
             where collection='account_model' and outcome='cancelled'
             and coalesce(counts->>'caller_error_count','0')='0'"
        );
        let updated = sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(updated.rows_affected(), expected_rows, "{table}");
    }
}

async fn current_revision(pool: &sqlx::PgPool) -> u64 {
    let revision: i64 =
        sqlx::query_scalar("select config_revision from runtime_settings where id = 1")
            .fetch_one(pool)
            .await
            .expect("load config revision");
    u64::try_from(revision).expect("valid config revision")
}

async fn account_count(pool: &sqlx::PgPool, account_id: &str) -> i64 {
    sqlx::query_scalar("select count(*) from provider_accounts where id = $1")
        .bind(account_id)
        .fetch_one(pool)
        .await
        .expect("count provider account")
}

async fn account_group_ids(pool: &sqlx::PgPool, account_id: &str) -> Vec<String> {
    sqlx::query_scalar(
        "select account_group_id from account_group_accounts
         where provider_account_id = $1 order by account_group_id",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await
    .expect("load account groups")
}

async fn audit_count(pool: &sqlx::PgPool, request_id: &str) -> i64 {
    sqlx::query_scalar("select count(*) from admin_audit_events where admin_request_id = $1")
        .bind(request_id)
        .fetch_one(pool)
        .await
        .expect("count audit events")
}

#[test]
fn provider_credentials_are_redacted_from_debug() {
    let secret = "secret-access-token";
    let object =
        JsonObject::try_from_value("credentials", json!({ "access_token": secret }), 256 * 1024)
            .expect("object is valid");
    assert!(!format!("{object:?}").contains(secret));
}

#[test]
fn imported_ready_account_passes_validation() {
    let imported = account("acct_ready_import", "user-ready-import");
    assert!(imported.validate().is_ok());
}

#[tokio::test]
async fn proxy_edit_preserves_an_inflight_token_refresh() {
    let Some(database) = TestDatabase::create("review_proxy_refresh").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let id = ProviderAccountId::new("acct_review_proxy").unwrap();
    let mut seed = account(id.as_str(), "review-proxy-user");
    seed.has_refresh_token = true;
    repository.insert_provider_account(seed).await.unwrap();
    let loaded = repository.load_current_credential(&id).await.unwrap();
    let refreshed = CredentialCasUpdate::new(
        id.clone(),
        loaded.account.revision(),
        ProviderAccountUpdate {
            account_id: id.clone(),
            name: loaded.account.name().to_owned(),
            email: loaded.account.email().map(str::to_owned),
            plan_type: loaded.account.plan_type().map(str::to_owned),
        },
        plaintext_credential("refreshed-marker"),
        true,
        Some(SystemTime::now() + Duration::from_secs(3600)),
        None,
    )
    .unwrap();
    admin_account_store(&database.pool)
        .update_account(
            UpdateAccount {
                connection: None,
                platform_icon: None,
                credential_proxy_id: None,
                purchase_cost: None,
                egress_mode: None,
                model_access: Default::default(),
                custom_name: None,
                account_id: id.as_str().to_owned(),
                enabled: true,
                turn_state_injection_enabled: Some(false),
                request_proxy_source: Default::default(),
                rpm_limit: None,
                concurrency_limit: None,
                weight: gateway_core::account::AccountWeight::DEFAULT,
                group_ids: vec![],
                outbound_proxy: Some(gateway_admin::model::proxies::AccountProxySelection::Url(
                    gateway_core::account::OutboundProxy::parse("http://127.0.0.1:18080").unwrap(),
                )),
            },
            &MutationContext {
                actor: MutationActor::System,
                request_id: "review-proxy-change".to_owned(),
            },
        )
        .await
        .unwrap();
    let result = repository
        .compare_and_swap_credential(refreshed)
        .await
        .unwrap();
    let saved = repository.load_current_credential(&id).await.unwrap();
    let saved_new_token =
        saved.credential.expose_to_provider()["access_token"] == "refreshed-marker";
    database.close().await;
    assert!(
        matches!(result, CredentialCasOutcome::Updated(_)),
        "Changing only egress must preserve a refresh of unchanged OAuth credentials"
    );
    assert!(saved_new_token);
    assert_eq!(
        saved.account.outbound_proxy().unwrap().expose_url(),
        "http://127.0.0.1:18080/"
    );
}

#[tokio::test]
async fn account_import_settings_apply_atomically_to_new_and_existing_identities() {
    use gateway_admin::model::accounts::AccountImportSettings;
    use gateway_core::account::{AccountConcurrencyLimit, AccountWeight};
    const GROUP_ID: &str = "grp_00000000000000000000000000000091";
    let Some(database) = TestDatabase::create("import_settings").await else {
        return;
    };
    let initial_revision = current_revision(&database.pool).await;
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    repository
        .insert_provider_account(account("acct_existing_settings", "existing-settings-user"))
        .await
        .expect("seed account");
    sqlx::query(
        "insert into account_groups (id, name, color, created_at, updated_at) values ($1, 'Import settings', '#2563EBFF', now(), now())",
    )
    .bind(GROUP_ID)
    .execute(&database.pool)
    .await
    .expect("seed group");
    let policy = gateway_core::account::AccountModelAccess::new(
        gateway_core::account::AccountModelAccessMode::Allowlist,
        vec!["model-import".into()],
    )
    .unwrap();
    let settings = AccountImportSettings {
        platform_icon: Some("DeepSeek".to_owned()),
        credential_proxy_id: None,
        template_proxy_mode: None,
        purchase_cost: None,
        clear_outbound_proxy: false,
        egress_mode: None,
        model_access: Some(policy.clone()),
        custom_name: None,
        enabled: false,
        turn_state_injection_enabled: Some(true),
        request_proxy_source: Default::default(),
        rpm_limit: Some(Some(0)),
        concurrency_limit: Some(AccountConcurrencyLimit::new(3)),
        weight: AccountWeight::new(7),
        group_ids: vec![AccountGroupId::new(GROUP_ID).expect("group ID")],
    };
    let result = repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: Some(settings.clone()),
            outbound_proxy: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".to_owned(),
            },
            accounts: vec![
                account("acct_new_settings", "new-settings-user"),
                account("acct_existing_candidate", "existing-settings-user"),
                account("acct_duplicate_candidate", "existing-settings-user"),
            ],
            audit: audit("audit_import_settings", "import", "provider_accounts"),
        })
        .await
        .expect("import with settings");
    assert_eq!(result.config_revision.get(), initial_revision + 1);
    for id in ["acct_new_settings", "acct_existing_settings"] {
        let row: (bool, Option<i64>, i16, bool, Option<String>) = sqlx::query_as(
            "select enabled, concurrency_limit, weight, turn_state_injection_enabled, platform_icon from provider_accounts where id = $1",
        )
        .bind(id)
        .fetch_one(&database.pool)
        .await
        .expect("saved settings");
        assert_eq!(row, (false, Some(3), 7, true, Some("DeepSeek".to_owned())));
        assert_eq!(
            repository
                .load_provider_account(id)
                .await
                .unwrap()
                .unwrap()
                .summary
                .rpm_limit,
            Some(0)
        );
        assert_eq!(account_group_ids(&database.pool, id).await, [GROUP_ID]);
        assert_eq!(
            repository
                .load_provider_account(id)
                .await
                .unwrap()
                .unwrap()
                .summary
                .model_access,
            policy,
        );
    }
    let before = repository
        .load_provider_account("acct_existing_settings")
        .await
        .expect("existing account");
    let failed = repository
        .import_provider_accounts(ImportProviderAccounts {
            outbound_proxy: None,
            settings: Some(AccountImportSettings {
                platform_icon: Some("Gemini".to_owned()),
                purchase_cost: None,
                turn_state_injection_enabled: Some(false),
                request_proxy_source: Default::default(),
                group_ids: vec![
                    AccountGroupId::new("grp_00000000000000000000000000000092")
                        .expect("missing group"),
                ],
                ..settings
            }),
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".to_owned(),
            },
            accounts: vec![
                account("acct_rollback_settings", "rollback-settings-user"),
                account("acct_rollback_candidate", "existing-settings-user"),
            ],
            audit: audit(
                "audit_import_settings_failed",
                "import",
                "provider_accounts",
            ),
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(current_revision(&database.pool).await, initial_revision + 1);
    assert_eq!(
        account_count(&database.pool, "acct_rollback_settings").await,
        0
    );
    assert_eq!(
        repository
            .load_provider_account("acct_existing_settings")
            .await
            .expect("unchanged account"),
        before
    );
    assert_eq!(
        account_group_ids(&database.pool, "acct_existing_settings").await,
        [GROUP_ID]
    );
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>(
            "select platform_icon from provider_accounts where id='acct_existing_settings'"
        )
        .fetch_one(&database.pool)
        .await
        .unwrap()
        .as_deref(),
        Some("DeepSeek")
    );
    database.close().await;
}

#[tokio::test]
async fn account_import_state_setting_preserves_omission_and_applies_explicit_values() {
    use gateway_admin::model::accounts::AccountImportSettings;
    let Some(database) = TestDatabase::create("import_state_option").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for (index, (state, expected)) in [
        (None, false),
        (Some(true), true),
        (None, true),
        (Some(false), false),
        (None, false),
    ]
    .into_iter()
    .enumerate()
    {
        let settings = AccountImportSettings {
            platform_icon: None,
            credential_proxy_id: None,
            template_proxy_mode: None,
            purchase_cost: None,
            clear_outbound_proxy: false,
            egress_mode: None,
            model_access: Default::default(),
            custom_name: None,
            enabled: true,
            turn_state_injection_enabled: state,
            request_proxy_source: Default::default(),
            rpm_limit: None,
            concurrency_limit: Some(None),
            weight: Some(gateway_core::account::AccountWeight::DEFAULT),
            group_ids: vec![],
        };
        let imported = repository
            .import_provider_accounts(ImportProviderAccounts {
                settings: Some(settings),
                outbound_proxy: None,
                scope: ProviderAccountAdminScope {
                    provider_kind: "openai".to_owned(),
                },
                accounts: vec![account("acct_import_state", "import-state-user")],
                audit: audit(
                    &format!("audit_state_option_{index}"),
                    "import",
                    "provider_accounts",
                ),
            })
            .await
            .expect("atomic import");
        assert_eq!(imported.account_ids, ["acct_import_state"]);
        assert_eq!(
            repository
                .load_provider_account("acct_import_state")
                .await
                .expect("saved account")
                .expect("account exists")
                .summary
                .turn_state_injection_enabled,
            expected
        );
    }
    database.close().await;
}

#[tokio::test]
async fn disabling_quota_credits_revokes_credit_only_access_even_with_a_late_observation() {
    let Some(database) = TestDatabase::create("quota_credit_policy").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let input = account("acct_credit_policy", "user-credit-policy");
    repository
        .insert_provider_account(input.clone())
        .await
        .expect("insert");
    let id = ProviderAccountId::new(input.id.clone()).expect("id");
    let before = repository.get_account(&id).await.unwrap().unwrap();
    assert!(!before.auto_use_quota_credits());
    let admin = admin_account_store(&database.pool);
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "quota_credits".into(),
    };
    let set_policy = async |enabled| {
        let command = BatchUpdateAccounts {
            platform_icon: None,
            credential_proxy_id: None,
            quota_settings: Default::default(),
            auto_use_quota_credits: Some(enabled),
            purchase_cost: None,
            egress_mode: None,
            custom_name: None,
            account_ids: vec![input.id.clone()],
            enabled: None,
            turn_state_injection_enabled: None,
            request_proxy_source: None,
            rpm_limit: None,
            concurrency_limit: None,
            weight: None,
            model_access: None,
            group_ids: None,
            outbound_proxy: None,
        };
        admin
            .batch_update_accounts(command, Default::default(), &context)
            .await
            .unwrap();
    };
    let observe = async |state: QuotaState| {
        let observation = QuotaObservation {
            merge_base: None,
            quota_pause: Default::default(),
            plan_type: None,
            account_id: id.clone(),
            expected_revision: before.revision(),
            quota: OpaqueProviderData::new(Default::default()),
            observed_at: state.observed_at().unwrap(),
            state,
        };
        assert_eq!(
            repository
                .compare_and_swap_quota(observation)
                .await
                .unwrap(),
            QuotaWriteOutcome::Updated
        );
    };
    let access = async || {
        repository
            .get_account(&id)
            .await
            .unwrap()
            .unwrap()
            .quota()
            .access()
    };

    set_policy(true).await;
    observe(QuotaState::credits_only(SystemTime::now(), None)).await;
    assert_eq!(access().await, QuotaAccessState::Allowed);

    set_policy(false).await;
    assert_eq!(access().await, QuotaAccessState::Exhausted);
    observe(QuotaState::credits_only(SystemTime::now(), None)).await;
    assert_eq!(access().await, QuotaAccessState::Exhausted);

    set_policy(true).await;
    assert_eq!(access().await, QuotaAccessState::Exhausted);
    observe(QuotaState::allowed(SystemTime::now())).await;
    set_policy(false).await;
    assert_eq!(access().await, QuotaAccessState::Allowed);
    database.close().await;
}

#[tokio::test]
async fn quota_warmup_claim_is_persistent_and_fenced_by_configuration_usage_and_account_state() {
    use gateway_core::account::QuotaWarmupStateUpdate;
    let Some(database) = TestDatabase::create("quota_warmup_claim").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    repository
        .insert_provider_account(account("acct_warmup", "fixture"))
        .await
        .unwrap();
    let id = ProviderAccountId::new("acct_warmup").unwrap();
    let current = repository.get_account(&id).await.unwrap().unwrap();
    let initial = repository
        .load_quota_warmup_state(&current)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(initial.version, 0);
    let claim = || QuotaWarmupStateUpdate {
        account: &current,
        expected_version: 0,
        expected_quota_observed_at: None,
        data: json!({"claimed": true}).as_object().unwrap().clone(),
    };
    let (one, two) = tokio::join!(
        repository.compare_and_swap_quota_warmup_state(claim()),
        repository.compare_and_swap_quota_warmup_state(claim())
    );
    assert_ne!(one.unwrap(), two.unwrap());
    let reloaded = PgProviderAccountRepository::new(database.pool.clone());
    let state = reloaded
        .load_quota_warmup_state(&current)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.version, 1);
    assert_eq!(state.data["claimed"], true);
    for mutation in [
        "update provider_accounts set auto_use_quota_credits = true where id = 'acct_warmup'",
        "update provider_accounts set quota_settings = '{\"codex:604800s\":{\"warmup\":{\"model\":\"test-model\"}}}' where id = 'acct_warmup'",
        "update provider_accounts set quota_observed_at = now(), updated_at = now(), provider_quota_json = '{}' where id = 'acct_warmup'",
        "update provider_accounts set enabled = false where id = 'acct_warmup'",
        "update provider_accounts set credential_state = 'invalid' where id = 'acct_warmup'",
        "update provider_accounts set credential_revision = credential_revision + 1 where id = 'acct_warmup'",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(mutation))
            .execute(&database.pool)
            .await
            .unwrap();
        assert!(
            !reloaded
                .compare_and_swap_quota_warmup_state(QuotaWarmupStateUpdate {
                    expected_version: 1,
                    ..claim()
                })
                .await
                .unwrap()
        );
        sqlx::query("update provider_accounts set auto_use_quota_credits = false, quota_settings = '{}', quota_observed_at = null, provider_quota_json = null, enabled = true, credential_state = $1, credential_revision = $2 where id = 'acct_warmup'")
            .bind(current.credential_state().as_str()).bind(i64::try_from(current.revision().get()).unwrap())
            .execute(&database.pool).await.unwrap();
    }
    database.close().await;
}

#[tokio::test]
async fn reimport_reuses_only_observations_matching_the_verified_catalog() {
    let Some(database) = TestDatabase::create("reimport_catalog").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(database.pool.clone());
    let provider = ProviderKind::new("antigravity").unwrap();
    let id = ProviderAccountId::new("acct_import_catalog").unwrap();
    let seed = || {
        let mut row = account(id.as_str(), "verified-subject");
        row.provider_kind = provider.to_string();
        row
    };
    repo.insert_provider_account(seed()).await.unwrap();
    let observed_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1234);
    let catalog = gateway_core::account::AccountCatalogObservation {
        account_id: id.clone(),
        revision: CredentialRevision::new(1).unwrap(),
        plan: Some("pro".into()),
        etag: Some("verified-registration".into()),
        observed_at,
    };
    assert!(
        repo.save_account_catalog(&catalog, b"models")
            .await
            .unwrap()
    );
    let quota = QuotaObservation {
        account_id: id.clone(),
        expected_revision: catalog.revision,
        quota: OpaqueProviderData::new(json!({"remaining":0}).as_object().unwrap().clone()),
        observed_at,
        state: QuotaState::exhausted(QuotaEvidence::UsageLimitReached, observed_at, None)
            .with_group_limited_until(Some(observed_at + Duration::from_secs(3600))),
        merge_base: None,
        quota_pause: None,
        plan_type: None,
    };
    repo.compare_and_swap_quota(quota.clone()).await.unwrap();
    for (expected_revision, etag, paused, proxy) in [
        (2, "verified-registration", false, None),
        (
            3,
            "verified-registration",
            true,
            Some("http://proxy.example:8080"),
        ),
        (
            4,
            "verified-registration",
            false,
            Some("http://proxy.example:8081"),
        ),
        (5, "different-registration", true, None),
    ] {
        let mut reimport = seed();
        reimport.id = "acct_import_candidate".into();
        reimport.plan_type = None;
        reimport.preserve_catalog_etag = Some(etag.into());
        if etag == "different-registration" {
            let mut fresh = quota.clone();
            fresh.expected_revision = CredentialRevision::new(expected_revision - 1).unwrap();
            assert_eq!(
                repo.compare_and_swap_quota(fresh).await.unwrap(),
                QuotaWriteOutcome::Updated
            );
        }
        sqlx::query("update provider_accounts set quota_paused=$2 where id=$1")
            .bind(id.as_str())
            .bind(paused)
            .execute(&database.pool)
            .await
            .unwrap();
        reimport.outbound_proxy =
            proxy.map(|url| gateway_core::account::OutboundProxy::parse(url).unwrap());
        let result = repo
            .import_provider_accounts(ImportProviderAccounts {
                settings: None,
                outbound_proxy: None,
                scope: ProviderAccountAdminScope {
                    provider_kind: provider.to_string(),
                },
                accounts: vec![reimport],
                audit: audit(
                    &format!("import-{expected_revision}"),
                    "import",
                    id.as_str(),
                ),
            })
            .await
            .unwrap();
        assert!(result.created_ids.is_empty());
        let current = repo.get_account(&id).await.unwrap().unwrap();
        assert_eq!(current.revision().get(), expected_revision);
        let catalogs = repo.load_account_catalogs(&provider).await.unwrap();
        let snapshots = repo.get_quotas(std::slice::from_ref(&id)).await.unwrap();
        if etag == "verified-registration" {
            assert_eq!(current.plan_type(), Some("pro"));
            assert_eq!(catalogs[0].document.as_ref(), b"models");
            assert_eq!(catalogs[0].accounts[0].revision, current.revision());
            assert_eq!(catalogs[0].accounts[0].observed_at, observed_at);
            assert_eq!(current.quota_paused(), paused);
            assert!(current.quota().is_exhausted());
            if paused || proxy.is_none() {
                assert_eq!(
                    current.quota().group_limited_until(),
                    quota.state.group_limited_until()
                );
                assert_eq!(snapshots[0].quota, quota.quota);
                assert_eq!(snapshots[0].expected_revision, current.revision());
            } else {
                assert!(snapshots.is_empty());
                assert_eq!(current.quota().group_limited_until(), None);
            }
        } else {
            assert!(catalogs.is_empty() && snapshots.is_empty());
            assert_eq!(current.plan_type(), None);
            assert!(!current.quota_paused());
            assert_eq!(current.quota().group_limited_until(), None);
        }
    }
    database.close().await;
}

#[tokio::test]
async fn catalog_carry_rejects_a_different_revision_plan_registration_or_identity() {
    let Some(database) = TestDatabase::create("catalog_carry_fences").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let provider = ProviderKind::new("antigravity").unwrap();
    for case in ["revision", "plan", "registration", "identity", "explicit"] {
        let id = ProviderAccountId::new(format!("acct_{case}")).unwrap();
        let mut seed = account(id.as_str(), case);
        seed.provider_kind = provider.as_str().into();
        repository.insert_provider_account(seed).await.unwrap();
        let original = repository.get_account(&id).await.unwrap().unwrap();
        let observation = gateway_core::account::AccountCatalogObservation {
            account_id: id.clone(),
            revision: original.revision(),
            plan: original.plan_type().map(str::to_owned),
            etag: Some("registration".into()),
            observed_at: SystemTime::now(),
        };
        assert!(
            repository
                .save_account_catalog(&observation, b"previous")
                .await
                .unwrap()
        );
        if case == "revision" {
            sqlx::query("update provider_accounts set credential_revision=credential_revision+1 where id=$1")
                .bind(id.as_str()).execute(&database.pool).await.unwrap();
        }
        let current = repository.get_account(&id).await.unwrap().unwrap();
        let mut credential = credential_update(id.as_str(), current.revision().get(), "renewed");
        credential.preserve_profile = case != "plan";
        credential.preserve_catalog_etag = match case {
            "registration" => Some("new-registration".into()),
            "explicit" => None,
            _ => observation.etag,
        };
        repository
            .rotate_provider_account(RotateProviderAccount {
                relogin_operation_id: None,
                scope: ProviderAccountAdminScope {
                    provider_kind: provider.as_str().into(),
                },
                profile: profile(id.as_str(), "updated"),
                replacement_identity: (case == "identity")
                    .then(|| ProviderAccountIdentity::new("replacement".into(), None)),
                credential,
                audit: audit(&format!("audit_{case}"), "refresh", id.as_str()),
            })
            .await
            .unwrap();
        assert!(
            repository
                .load_account_catalogs(&provider)
                .await
                .unwrap()
                .is_empty(),
            "{case}"
        );
    }
    database.close().await;
}
