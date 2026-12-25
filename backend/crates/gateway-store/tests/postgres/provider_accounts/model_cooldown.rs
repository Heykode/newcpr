//! 验证管理账号查询的容量投影、分页筛选与授权提交

use super::*;

#[tokio::test]
async fn quota_group_limit_backfills_latest_deadline_and_clears_with_snapshot() {
    let old = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 131)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("quota_group_limit", &old).await else {
        return;
    };
    let now = Utc::now().trunc_subsecs(6);
    let until = now + TimeDelta::hours(1);
    let id = "acct_group_limit";
    sqlx::query("insert into provider_accounts (id, provider_kind, name, upstream_user_id,
        authentication_kind, provider_credentials_json, credential_revision, has_refresh_token,
        access_token_expires_at, enabled, credential_state, quota_access_state,
        quota_access_observed_at, credential_observed_at, created_at, updated_at, quota_observed_at, provider_quota_json)
        values ($1,'antigravity',$1,$1,'oauth','{}',1,false,$2 + interval '1 day',true,
        'ready','allowed',$2,$2,$2,$2,$2,$3)")
        .bind(id).bind(now)
        .bind(json!({"group_denials": {
            "first":{"until":SystemTime::from(now)},
            "second":{"until":SystemTime::from(until)}
        }})).execute(&db.pool).await.unwrap();
    super::super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    let store = admin_account_store(&db.pool);
    for (step, deadline) in [Some(until), Some(now), Some(until), None]
        .into_iter()
        .enumerate()
    {
        if step > 0 {
            let observed_at = SystemTime::from(now + TimeDelta::seconds(step as i64));
            let outcome = repository
                .compare_and_swap_quota(QuotaObservation {
                    account_id: ProviderAccountId::new(id).unwrap(),
                    expected_revision: CredentialRevision::new(1).unwrap(),
                    merge_base: None,
                    quota_pause: None,
                    plan_type: None,
                    quota: OpaqueProviderData::new(Default::default()),
                    observed_at,
                    state: QuotaState::allowed(observed_at)
                        .with_group_limited_until(deadline.map(Into::into)),
                })
                .await
                .unwrap();
            assert_eq!(outcome, QuotaWriteOutcome::Updated);
        }
        let limited = deadline == Some(until);
        let status = if limited {
            AccountStatus::RateLimited
        } else {
            AccountStatus::Normal
        };
        let stored = repository.load_provider_account(id).await.unwrap().unwrap();
        assert_eq!(
            stored.summary.quota.group_limited_until(),
            deadline.map(Into::into)
        );
        let runtime = AccountRuntimeSnapshot::default();
        let page = store
            .list_accounts(
                AccountListQuery {
                    page: 1,
                    page_size: PageSize::new(20).unwrap(),
                    provider_kind: None,
                    group_filter: None,
                    search: None,
                    status: Some(status),
                    plan_type: None,
                    sort: Vec::new(),
                },
                runtime.clone().into(),
            )
            .await
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.summary.rate_limited, if limited { 1 } else { 0 });
        let detail = store.load_account(id, runtime).await.unwrap().unwrap();
        assert_eq!(detail.projection.status, status);
        assert_eq!(detail.projection, page.items[0].projection);
        assert!(detail.projection.rate_limited_until.is_none());
    }
    db.close().await;
}

#[tokio::test]
async fn overdraft_model_cooldown_keeps_status_filter_summary_and_detail_consistent() {
    use gateway_admin::model::codex_quota_overdraft::CodexQuotaOverdraftOutcome;
    use gateway_core::provider_ports::{ProviderCooldownScope, ProviderScopedCooldown};
    let Some(database) = TestDatabase::create("overdraft_model_status").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let id = "acct_overdraft_model";
    let mut record = account(id, id);
    record.upstream_account_id = Some("workspace-model-status".into());
    repository.insert_provider_account(record).await.unwrap();
    sqlx::query("update runtime_settings set codex_quota_overdraft_enabled=true, config_revision=config_revision+1 where id=1")
        .execute(&database.pool).await.unwrap();
    sqlx::query("update provider_accounts set quota_access_state='exhausted', quota_evidence='usage_limit_reached', quota_access_observed_at=now(), quota_reset_at=now()+interval '1 hour', updated_at=now() where id=$1")
        .bind(id).execute(&database.pool).await.unwrap();
    let store = admin_account_store(&database.pool);
    let claim = store.claim_codex_quota_overdraft().await.unwrap().unwrap();
    assert!(
        store
            .finish_codex_quota_overdraft(
                &claim,
                CodexQuotaOverdraftOutcome::Passed {
                    tested_at: Utc::now()
                }
            )
            .await
            .unwrap()
    );
    let revision = repository
        .load_provider_account(id)
        .await
        .unwrap()
        .unwrap()
        .summary
        .credential_revision;
    for enabled in [true, false] {
        sqlx::query("update runtime_settings set codex_quota_overdraft_enabled=$1 where id=1")
            .bind(enabled)
            .execute(&database.pool)
            .await
            .unwrap();
        for paused in [false, true] {
            sqlx::query("update provider_accounts set quota_paused=$1 where id=$2")
                .bind(paused)
                .bind(id)
                .execute(&database.pool)
                .await
                .unwrap();
            for limited in ["model", "none", "account"] {
                let mut runtime = AccountRuntimeSnapshot::default();
                let until = Utc::now() + TimeDelta::minutes(1);
                if limited == "model" {
                    runtime.model_cooldowns.insert(
                        id.into(),
                        vec![
                            ProviderScopedCooldown::new(
                                ProviderAccountId::new(id).unwrap(),
                                gateway_core::account::CredentialRevision::new(revision.get())
                                    .unwrap(),
                                ProviderCooldownScope::upstream_model(
                                    gateway_core::routing::UpstreamModelId::new("gpt-5.4").unwrap(),
                                ),
                                until.into(),
                            )
                            .with_rate_limited_until(Some(until.into())),
                        ],
                    );
                } else if limited == "account" {
                    runtime.rate_limited_until.insert(id.into(), until);
                }
                let expected = if !enabled {
                    AccountStatus::QuotaExhausted
                } else if limited != "none" {
                    AccountStatus::RateLimited
                } else if paused {
                    AccountStatus::QuotaPaused
                } else {
                    AccountStatus::Normal
                };
                let page = store
                    .list_accounts(
                        AccountListQuery {
                            page: 1,
                            page_size: PageSize::new(20).unwrap(),
                            provider_kind: None,
                            group_filter: None,
                            search: None,
                            status: Some(expected),
                            plan_type: None,
                            sort: Vec::new(),
                        },
                        runtime.clone().into(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    page.total, 1,
                    "filter: enabled={enabled}, paused={paused}, limited={limited}"
                );
                assert_eq!(
                    page.items[0].projection.status, expected,
                    "row: enabled={enabled}, paused={paused}, limited={limited}"
                );
                let count = match expected {
                    AccountStatus::Normal => page.summary.normal,
                    AccountStatus::RateLimited => page.summary.rate_limited,
                    AccountStatus::QuotaPaused => page.summary.quota_paused,
                    AccountStatus::QuotaExhausted => page.summary.quota_exhausted,
                    _ => unreachable!(),
                };
                assert_eq!(count, 1);
                let detail = store.load_account(id, runtime).await.unwrap().unwrap();
                assert_eq!(detail.projection, page.items[0].projection);
                assert_eq!(detail.model_cooldowns, page.items[0].model_cooldowns);
                assert_eq!(
                    repository
                        .load_provider_account(id)
                        .await
                        .unwrap()
                        .unwrap()
                        .summary
                        .quota
                        .access(),
                    QuotaAccessState::Exhausted
                );
            }
        }
    }
    database.close().await;
}

#[tokio::test]
async fn model_cooldown_status_filter_and_details_share_revision_and_expiry_rules() {
    use gateway_core::provider_ports::{ProviderCooldownScope, ProviderScopedCooldown};
    let Some(database) = TestDatabase::create("account_model_cooldown").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let ids = ["acct_active", "acct_stale", "acct_expired", "acct_disabled"];
    for id in ids {
        let mut record = account(id, id);
        record.enabled = id != "acct_disabled";
        repository.insert_provider_account(record).await.unwrap();
    }
    let mut runtime = AccountRuntimeSnapshot::default();
    for id in ids {
        let stored = repository.load_provider_account(id).await.unwrap().unwrap();
        let revision = stored.summary.credential_revision.get();
        let revision = if id == "acct_stale" {
            revision + 1
        } else {
            revision
        };
        let until = Utc::now() + TimeDelta::seconds(if id == "acct_expired" { -1 } else { 60 });
        runtime.model_cooldowns.insert(
            id.into(),
            vec![ProviderScopedCooldown::new(
                ProviderAccountId::new(id).unwrap(),
                gateway_core::account::CredentialRevision::new(revision).unwrap(),
                ProviderCooldownScope::upstream_model(
                    gateway_core::routing::UpstreamModelId::new("gpt-5.4").unwrap(),
                ),
                until.into(),
            )],
        );
    }
    let store = admin_account_store(&database.pool);
    let page = store
        .list_accounts(
            AccountListQuery {
                page: 1,
                page_size: PageSize::new(20).unwrap(),
                provider_kind: None,
                group_filter: None,
                search: None,
                status: Some(AccountStatus::RateLimited),
                plan_type: None,
                sort: Vec::new(),
            },
            runtime.clone().into(),
        )
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.summary.rate_limited, 1);
    assert_eq!(page.summary.normal, 2);
    assert_eq!(page.summary.disabled, 1);
    let item = &page.items[0];
    assert_eq!(item.account.id, "acct_active");
    assert_eq!(item.projection.status, AccountStatus::RateLimited);
    assert!(item.projection.rate_limited_until.is_none());
    assert_eq!(item.model_cooldowns.len(), 1);
    let detail = store
        .load_account("acct_active", runtime)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.projection, item.projection);
    assert_eq!(detail.model_cooldowns, item.model_cooldowns);
    database.close().await;
}
