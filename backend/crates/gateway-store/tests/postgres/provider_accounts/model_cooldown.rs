//! 验证管理账号查询的容量投影、分页筛选与授权提交

use super::*;

#[tokio::test]
async fn transport_edit_keeps_pending_model_quota_and_fences_old_probes() {
    use gateway_admin::model::accounts::{AccountConnection, AccountTransport};
    use gateway_core::provider_ports::{
        ModelQuotaProbe, ProviderCooldownPort, ProviderCooldownScope, ProviderScopedCooldown,
    };
    use gateway_store::redis::RedisCredentialCooldownRepository;
    use std::sync::Arc;
    let Some(url) = crate::support::test_env("CPR_TEST_REDIS_URL") else {
        return;
    };
    let Some(database) = TestDatabase::create("transport_quota").await else {
        return;
    };
    let connection = redis::Client::open(url)
        .unwrap()
        .get_connection_manager()
        .await
        .unwrap();
    let namespace = format!("transport-quota-{}", uuid::Uuid::new_v4());
    let redis = Arc::new(RedisCredentialCooldownRepository::new(connection, &namespace).unwrap());
    let repository = PgProviderAccountRepository::new(database.pool.clone())
        .with_error_protection(redis.clone());
    let configured = PgAdminAccountStore::with_repository(
        database.pool.clone(),
        repository.clone(),
        Some(redis.clone()),
        super::super::observability_query_budget(),
    );
    let direct = PgAdminAccountStore::new(
        database.pool.clone(),
        Some(redis.clone()),
        super::super::observability_query_budget(),
    );
    let id = ProviderAccountId::new("acct_transport_quota").unwrap();
    let mut seed = account(id.as_str(), id.as_str());
    seed.authentication_kind = "siwc".into();
    repository.insert_provider_account(seed).await.unwrap();
    let scope = ProviderCooldownScope::upstream_model(
        gateway_core::routing::UpstreamModelId::new("gpt-5.4").unwrap(),
    );
    let until: SystemTime =
        chrono::DateTime::from_timestamp_millis(Utc::now().timestamp_millis() + 90_000)
            .unwrap()
            .into();
    let initial = CredentialRevision::new(1).unwrap();
    let ordinary = ProviderScopedCooldown::new(id.clone(), initial, scope.clone(), until)
        .with_rate_limited_until(Some(until));
    redis.put_scoped_if_later(ordinary.clone()).await.unwrap();
    redis
        .put_scoped_if_later(ordinary.with_quota_probe(Some(ModelQuotaProbe::schedule(
            SystemTime::now(),
            2,
            None,
        ))))
        .await
        .unwrap();
    let mut before = redis.read_scoped(&id, &scope).await.unwrap().unwrap();
    for (store, revision, transport) in [
        (&configured, 1, AccountTransport::Http),
        (&direct, 2, AccountTransport::PreferWebsocket),
    ] {
        let command = UpdateAccount {
            connection: Some(AccountConnection {
                transport,
                credential_revision: revision,
            }),
            account_id: id.to_string(),
            enabled: true,
            turn_state_injection_enabled: None,
            platform_icon: None,
            credential_proxy_id: None,
            purchase_cost: None,
            egress_mode: None,
            model_access: None,
            custom_name: None,
            request_proxy_source: None,
            concurrency_limit: None,
            weight: gateway_core::account::AccountWeight::DEFAULT,
            group_ids: vec![],
            outbound_proxy: None,
        };
        let context = MutationContext {
            actor: MutationActor::System,
            request_id: format!("transport-quota-{revision}"),
        };
        store
            .update_account(command.clone(), &context)
            .await
            .unwrap();
        let next = redis.read_scoped(&id, &scope).await.unwrap().unwrap();
        assert_eq!(next.credential_revision().get(), revision + 1);
        assert_eq!(next.rate_limited_until(), Some(until));
        let probe = next.quota_probe().unwrap();
        assert_eq!(probe.step, 2);
        assert_eq!(probe.at, before.quota_probe().unwrap().at);
        assert_ne!(probe.generation, before.quota_probe().unwrap().generation);
        assert!(store.update_account(command, &context).await.is_err());
        assert!(!redis.put_scoped_if_later(before).await.unwrap());
        assert_eq!(redis.read_scoped(&id, &scope).await.unwrap().unwrap(), next);
        before = next;
    }
    redis.clear_all(&id).await.unwrap();
    database.close().await;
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
                            sort: None,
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
                sort: None,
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
