use gateway_admin::{
    model::{
        MutationActor, MutationContext, PageSize,
        accounts::{BatchUpdateAccounts, UpdateAccount},
        proxies::*,
    },
    ports::{
        proxy::ProxyStore,
        store::{AccountStore, AdminStoreErrorKind},
    },
};
use gateway_core::account::{
    AccountConcurrencyLimit, AccountWeight, OutboundProxy, ProviderAccountId,
};
use gateway_store::postgres::{
    PgProviderAccountRepository, PgProxyRepository, ProviderAccountRepository,
};

use super::{TestDatabase, admin_account_store, provider_accounts::account};

fn context() -> MutationContext {
    MutationContext {
        actor: MutationActor::System,
        request_id: "managed-proxy-test".to_owned(),
    }
}

fn success() -> ProxyTestResult {
    ProxyTestResult {
        location: Default::default(),
        success: true,
        latency_ms: 10,
        exit_ip: Some("203.0.113.5".parse().unwrap()),
        exit_ipv4: Some("203.0.113.5".parse().unwrap()),
        exit_ipv6: None,
        message: "Connected".to_owned(),
    }
}

fn update(account_id: &str, selection: AccountProxySelection) -> UpdateAccount {
    UpdateAccount {
        connection: None,
        platform_icon: None,
        credential_proxy_id: None,
        purchase_cost: None,
        egress_mode: None,
        model_access: Default::default(),
        custom_name: None,
        account_id: account_id.to_owned(),
        enabled: true,
        turn_state_injection_enabled: Some(false),
        request_proxy_source: Default::default(),
        rpm_limit: None,
        concurrency_limit: None,
        weight: AccountWeight::DEFAULT,
        group_ids: vec![],
        outbound_proxy: Some(selection),
    }
}

#[tokio::test]
async fn principal_routes_propagate_without_changing_workspace_settings() {
    use gateway_core::account::ProviderAccountStore as _;
    let Some(db) = TestDatabase::create("principal_routes").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    let proxies = PgProxyRepository::new(db.pool.clone());
    let admin = admin_account_store(&db.pool);
    for (id, user) in [
        ("acct_ws_a", "u1"),
        ("acct_ws_b", "u1"),
        ("acct_ws_c", "u2"),
    ] {
        let mut row = account(id, user);
        row.upstream_account_id = Some(id.into());
        row.enabled = false;
        repo.insert_provider_account(row).await.unwrap();
    }
    let mut ids = Vec::new();
    for name in ["business", "maintenance"] {
        let saved = proxies
            .create(
                NewProxy {
                    auto_location: false,
                    test: Some(success()),
                    request_location: None,
                    name: name.to_owned(),
                    proxy: OutboundProxy::parse(&format!("http://{name}.example:8080")).unwrap(),
                },
                &context(),
            )
            .await
            .unwrap();
        ids.push(saved.record.id);
    }
    let mut edit = update("acct_ws_a", AccountProxySelection::Saved(ids[0].clone()));
    edit.credential_proxy_id = Some(Some(ids[1].clone()));
    let stale = repo
        .get_account(&ProviderAccountId::new("acct_ws_b").unwrap())
        .await
        .unwrap()
        .unwrap();
    admin
        .update_account(edit.clone(), &context())
        .await
        .unwrap();
    assert_eq!(
        repo.credential_refresh_proxy(&stale)
            .await
            .unwrap()
            .unwrap()
            .endpoint(),
        proxies.get(&ids[1]).await.unwrap().proxy.endpoint()
    );
    let mut added = account("acct_ws_d", "u1");
    added.upstream_account_id = Some("workspace-d".into());
    repo.insert_provider_account(added).await.unwrap();
    let inherited = repo
        .load_provider_account("acct_ws_d")
        .await
        .unwrap()
        .unwrap()
        .summary;
    assert_eq!(inherited.outbound_proxy_id.as_ref(), Some(&ids[0]));
    assert_eq!(inherited.credential_proxy_id.as_ref(), Some(&ids[1]));
    let other = repo
        .load_provider_account("acct_ws_b")
        .await
        .unwrap()
        .unwrap()
        .summary;
    assert_eq!(other.outbound_proxy_id.as_ref(), Some(&ids[0]));
    assert_eq!(other.credential_proxy_id.as_ref(), Some(&ids[1]));
    assert!(!other.enabled);
    let unrelated = repo
        .load_provider_account("acct_ws_c")
        .await
        .unwrap()
        .unwrap()
        .summary;
    assert!(unrelated.outbound_proxy_id.is_none() && unrelated.credential_proxy_id.is_none());
    sqlx::query("update provider_accounts set credential_proxy_id=null where id='acct_ws_b'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        admin
            .update_account(edit.clone(), &context())
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::Conflict
    );
    assert!(repo.credential_refresh_proxy(&stale).await.is_err());
    let reconcile = BatchUpdateAccounts {
        account_ids: vec!["acct_ws_a".into(), "acct_ws_b".into(), "acct_ws_d".into()],
        credential_proxy_id: Some(Some(ids[1].clone())),
        platform_icon: None,
        quota_settings: None,
        auto_use_quota_credits: None,
        purchase_cost: None,
        egress_mode: None,
        custom_name: None,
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
        .batch_update_accounts(reconcile, Default::default(), &context())
        .await
        .unwrap();
    for enabled in [false, true] {
        sqlx::query("update outbound_proxies set enabled=$2 where id=$1")
            .bind(&ids[1])
            .bind(enabled)
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(repo.credential_refresh_proxy(&stale).await.is_ok(), enabled);
    }
    let maintenance = proxies.get(&ids[1]).await.unwrap();
    proxies
        .delete(&maintenance.id, maintenance.revision, &context())
        .await
        .unwrap();
    assert!(repo.credential_refresh_proxy(&stale).await.is_err());
    edit.credential_proxy_id = Some(None);
    admin.update_account(edit, &context()).await.unwrap();
    assert_eq!(
        repo.credential_refresh_proxy(&stale)
            .await
            .unwrap()
            .unwrap()
            .endpoint(),
        proxies.get(&ids[0]).await.unwrap().proxy.endpoint()
    );
    proxies
        .remove_account(
            &ids[0],
            &ProviderAccountId::new("acct_ws_b").unwrap(),
            &context(),
        )
        .await
        .unwrap();
    let original = repo
        .load_provider_account("acct_ws_a")
        .await
        .unwrap()
        .unwrap()
        .summary;
    assert!(original.outbound_proxy_id.is_none());
    assert!(original.credential_proxy_id.is_none());
    assert!(
        repo.credential_refresh_proxy(&stale)
            .await
            .unwrap()
            .is_none()
    );
    db.close().await;
}

#[tokio::test]
async fn credential_maintenance_binding_is_independent_preserved_and_explicitly_clearable() {
    let Some(database) = TestDatabase::create("credential_route").await else {
        return;
    };
    let proxies = PgProxyRepository::new(database.pool.clone());
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let admin = admin_account_store(&database.pool);
    let proxy = proxies
        .create(
            NewProxy {
                auto_location: false,
                test: Some(success()),
                request_location: None,
                name: "Maintenance proxy".into(),
                proxy: OutboundProxy::parse("http://maintenance.example:8080").unwrap(),
            },
            &context(),
        )
        .await
        .unwrap()
        .record;
    repository
        .insert_provider_account(account("acct_maintenance_route", "maintenance-route-user"))
        .await
        .unwrap();
    let mut command = update("acct_maintenance_route", AccountProxySelection::Direct);
    command.outbound_proxy = None;
    command.credential_proxy_id = Some(Some(proxy.id.clone()));
    admin
        .update_account(command.clone(), &context())
        .await
        .unwrap();
    let stored = repository
        .load_provider_account("acct_maintenance_route")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.summary.credential_proxy_id.as_deref(),
        Some(proxy.id.as_str())
    );
    assert!(stored.summary.outbound_proxy.is_none());
    let page = proxies
        .list_accounts(ProxyAccountListQuery {
            proxy_id: proxy.id.clone(),
            page: 1,
            page_size: PageSize::new(20).unwrap(),
            search: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert!(page.items[0].maintenance_bound && !page.items[0].business_bound);
    sqlx::query("insert into account_relogin_entries(id,email,revision,material)
        values ('pending','pending@example.invalid',1,jsonb_build_object('maintenance',
            jsonb_build_object('import_egress',jsonb_build_object('proxy_id',$1::text,'credential_proxy_id',$1::text))))")
        .bind(&proxy.id).execute(&database.pool).await.unwrap();
    let catalog = proxies
        .list(ProxyListQuery {
            page: 1,
            page_size: PageSize::new(20).unwrap(),
            search: String::new(),
        })
        .await
        .unwrap();
    let item = &catalog.items[0];
    assert_eq!(
        (
            item.account_count,
            item.business_account_count,
            item.maintenance_account_count,
            item.pending_profile_count
        ),
        (1, 0, 1, Some(1))
    );
    sqlx::query("update provider_accounts set outbound_proxy_id=$1,outbound_proxy_url=$2 where id='acct_maintenance_route'")
        .bind(&proxy.id).bind(proxy.proxy.expose_url()).execute(&database.pool).await.unwrap();
    let both = proxies.get(&proxy.id).await.unwrap();
    assert_eq!(
        (
            both.account_count,
            both.business_account_count,
            both.maintenance_account_count
        ),
        (1, 1, 1)
    );
    proxies
        .remove_account(
            &proxy.id,
            &ProviderAccountId::new("acct_maintenance_route").unwrap(),
            &context(),
        )
        .await
        .unwrap();
    let remaining = proxies.get(&proxy.id).await.unwrap();
    assert_eq!(
        (
            remaining.account_count,
            remaining.business_account_count,
            remaining.maintenance_account_count
        ),
        (1, 0, 1)
    );
    let credential_revision = stored.summary.credential_revision;
    command.credential_proxy_id = None;
    command.custom_name = Some(Some("Preserved account name".into()));
    admin
        .update_account(command.clone(), &context())
        .await
        .unwrap();
    let stored = repository
        .load_provider_account("acct_maintenance_route")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.summary.credential_proxy_id.as_deref(),
        Some(proxy.id.as_str())
    );
    assert_eq!(stored.summary.credential_revision, credential_revision);
    command.credential_proxy_id = Some(Some("missing-proxy".into()));
    assert!(
        admin
            .update_account(command.clone(), &context())
            .await
            .is_err()
    );
    let stored = repository
        .load_provider_account("acct_maintenance_route")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.summary.credential_proxy_id.as_deref(),
        Some(proxy.id.as_str())
    );
    command.credential_proxy_id = Some(None);
    admin.update_account(command, &context()).await.unwrap();
    let stored = repository
        .load_provider_account("acct_maintenance_route")
        .await
        .unwrap()
        .unwrap();
    assert!(stored.summary.credential_proxy_id.is_none());
    assert_eq!(
        stored.summary.custom_name.as_deref(),
        Some("Preserved account name")
    );
    database.close().await;
}

#[tokio::test]
async fn business_proxy_changes_invalidate_only_unpaused_quota_snapshots() {
    use gateway_core::account::{
        OpaqueProviderData, ProviderAccountStore as _, QuotaEvidence, QuotaObservation, QuotaState,
        QuotaWriteOutcome,
    };
    use std::time::{Duration, SystemTime};

    let Some(db) = TestDatabase::create("proxy_quota").await else {
        return;
    };
    let proxies = PgProxyRepository::new(db.pool.clone());
    let accounts = PgProviderAccountRepository::new(db.pool.clone());
    let admin = admin_account_store(&db.pool);
    let mut proxy = proxies
        .create(
            NewProxy {
                auto_location: false,
                test: Some(success()),
                request_location: None,
                name: "Quota".into(),
                proxy: OutboundProxy::parse("http://proxy.example:8080").unwrap(),
            },
            &context(),
        )
        .await
        .unwrap()
        .record;
    let id = ProviderAccountId::new("acct_proxy_quota").unwrap();
    let paused = ProviderAccountId::new("acct_proxy_paused").unwrap();
    for key in [&id, &paused] {
        let mut row = account(key.as_str(), key.as_str());
        row.provider_kind = "antigravity".into();
        row.outbound_proxy = Some(proxy.proxy.clone());
        accounts.insert_provider_account(row).await.unwrap();
    }
    let now = SystemTime::now();
    let observation = |key: &ProviderAccountId, expected_revision| QuotaObservation {
        account_id: key.clone(),
        expected_revision,
        merge_base: None,
        quota_pause: None,
        plan_type: None,
        quota: OpaqueProviderData::new(Default::default()),
        observed_at: now,
        state: QuotaState::exhausted(QuotaEvidence::UsageLimitReached, now, None)
            .with_group_limited_until(Some(now + Duration::from_secs(3600))),
    };
    let initial = accounts.get_account(&paused).await.unwrap().unwrap();
    accounts
        .compare_and_swap_quota(observation(&paused, initial.revision()))
        .await
        .unwrap();
    sqlx::query("update provider_accounts set quota_paused=true where id=$1")
        .bind(paused.as_str())
        .execute(&db.pool)
        .await
        .unwrap();
    for change in [
        "rename", "disable", "enable", "url", "unbind", "bind", "delete",
    ] {
        let before = accounts.get_account(&id).await.unwrap().unwrap();
        let snapshot = observation(&id, before.revision());
        assert_eq!(
            accounts
                .compare_and_swap_connected_quota(&before, snapshot.clone())
                .await
                .unwrap(),
            QuotaWriteOutcome::Updated
        );
        match change {
            "unbind" => {
                proxies
                    .remove_account(&proxy.id, &id, &context())
                    .await
                    .unwrap();
            }
            "bind" => {
                admin
                    .update_account(
                        update(id.as_str(), AccountProxySelection::Saved(proxy.id.clone())),
                        &context(),
                    )
                    .await
                    .unwrap();
            }
            "delete" => {
                proxies
                    .delete(&proxy.id, proxy.revision, &context())
                    .await
                    .unwrap();
            }
            _ => {
                proxy = proxies
                    .update(
                        UpdateProxy {
                            id: proxy.id.clone(),
                            revision: proxy.revision,
                            name: "Renamed".into(),
                            proxy: Some(if change == "url" {
                                OutboundProxy::parse("http://proxy.example:8081").unwrap()
                            } else {
                                proxy.proxy.clone()
                            }),
                            enabled: Some(change != "disable"),
                            auto_location: None,
                            request_location: None,
                            max_websocket_connections: None,
                            test: None,
                        },
                        &context(),
                    )
                    .await
                    .unwrap()
                    .record;
            }
        }
        for key in [&id, &paused] {
            let after = accounts.get_account(key).await.unwrap().unwrap();
            let keep = key == &paused || change == "rename";
            assert_eq!(after.revision(), before.revision());
            assert!(after.quota().is_exhausted());
            assert_eq!(after.quota_paused(), key == &paused);
            assert_eq!(
                after.quota().group_limited_until().is_some(),
                keep,
                "{change}"
            );
            let rows = accounts
                .get_quotas(std::slice::from_ref(key))
                .await
                .unwrap();
            assert_eq!(rows.len(), usize::from(keep), "{change}");
        }
        if change != "rename" {
            assert_eq!(
                accounts
                    .compare_and_swap_connected_quota(&before, snapshot)
                    .await
                    .unwrap(),
                QuotaWriteOutcome::Conflict,
                "{change}"
            );
        }
    }
    db.close().await;
}

#[tokio::test]
async fn proxy_disable_projects_direct_and_reenable_restores_unchanged_accounts() {
    use gateway_core::{
        account::{ProviderAccountStore as _, ProviderRefreshQuery, RequestLocation},
        routing::ProviderKind,
    };
    use std::{
        num::NonZeroU32,
        time::{Duration, SystemTime},
    };

    let Some(database) = TestDatabase::create("proxy_enabled").await else {
        return;
    };
    let proxies = PgProxyRepository::new(database.pool.clone());
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let admin = admin_account_store(&database.pool);
    let location = RequestLocation::default();
    let mut saved = proxies
        .create(
            NewProxy {
                auto_location: false,
                test: Some(success()),
                request_location: Some(location.clone()),
                name: "Enabled fixture".into(),
                proxy: OutboundProxy::parse("http://127.0.0.1:8080")
                    .unwrap()
                    .with_max_websocket_connections(7),
            },
            &context(),
        )
        .await
        .unwrap()
        .record;
    assert!(saved.enabled);
    for (id, provider) in [("acct_proxy_openai", "openai"), ("acct_proxy_xai", "xai")] {
        let mut seed = account(id, id);
        seed.provider_kind = provider.into();
        seed.outbound_proxy = Some(saved.proxy.clone());
        seed.has_refresh_token = true;
        seed.access_token_expires_at = Some(chrono::Utc::now());
        accounts.insert_provider_account(seed).await.unwrap();
    }
    let original: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    for enabled in [false, true] {
        let stale = saved.revision;
        saved = proxies
            .update(
                UpdateProxy {
                    max_websocket_connections: None,
                    enabled: Some(enabled),
                    auto_location: None,
                    test: None,
                    request_location: None,
                    id: saved.id.clone(),
                    revision: saved.revision,
                    name: saved.name.clone(),
                    proxy: None,
                },
                &context(),
            )
            .await
            .unwrap()
            .record;
        assert_eq!(saved.account_count, 2);
        assert_eq!(saved.last_test, Some(success()));
        let current: Vec<serde_json::Value> =
            sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
                .fetch_all(&database.pool)
                .await
                .unwrap();
        assert_eq!(current, original, "enablement must not mutate accounts");
        let mut projected = accounts.list_accounts().await.unwrap();
        for (id, provider) in [("acct_proxy_openai", "openai"), ("acct_proxy_xai", "xai")] {
            let id = ProviderAccountId::new(id).unwrap();
            let kind = ProviderKind::new(provider).unwrap();
            let detail = admin
                .load_account(id.as_str(), Default::default())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                detail.account.outbound_proxy_id.as_deref(),
                Some(saved.id.as_str())
            );
            let summary = detail.outbound_proxy_summary.unwrap();
            assert_eq!(summary.name, saved.name);
            assert_eq!(summary.enabled, enabled);
            assert_eq!(summary.last_test_success, Some(true));
            assert_eq!(summary.exit_ipv4.as_deref(), Some("203.0.113.5"));
            assert!(summary.exit_ipv6.is_none());
            projected.push(accounts.get_account(&id).await.unwrap().unwrap());
            projected.push(accounts.load_current_credential(&id).await.unwrap().account);
            projected.extend(accounts.list_for_provider(&kind, false).await.unwrap());
            let now = SystemTime::now();
            projected.extend(
                accounts
                    .list_refresh_candidates(ProviderRefreshQuery::new(
                        kind.clone(),
                        now + Duration::from_secs(300),
                        now - Duration::from_secs(7200),
                        now,
                        vec![],
                        NonZeroU32::new(10).unwrap(),
                    ))
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|item| item.account),
            );
            let configured = admin
                .credential_details(&kind, &id)
                .await
                .unwrap()
                .unwrap()
                .credential;
            assert_eq!(configured.outbound_proxy.as_ref(), Some(&saved.proxy));
            assert_eq!(
                configured.effective_outbound_proxy(),
                enabled.then_some(&saved.proxy)
            );
        }
        assert!(projected.iter().all(|account| account.enabled()
            && account.outbound_proxy() == enabled.then_some(&saved.proxy)
            && account.request_location() == enabled.then_some(&location)));
        assert_eq!(
            proxies
                .update(
                    UpdateProxy {
                        max_websocket_connections: None,
                        enabled: Some(!enabled),
                        auto_location: None,
                        test: None,
                        request_location: None,
                        id: saved.id.clone(),
                        revision: stale,
                        name: saved.name.clone(),
                        proxy: None,
                    },
                    &context()
                )
                .await
                .unwrap_err()
                .kind(),
            AdminStoreErrorKind::Conflict
        );
        let reservation = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            proxies.reserve_import(&saved.id),
        )
        .await
        .expect("stale update must release its import lock before returning");
        assert_eq!(reservation.is_ok(), enabled);
        if let Ok(reservation) = &reservation {
            assert_eq!(reservation.binding.proxy.max_websocket_connections(), 7);
        }
        drop(reservation);
        if !enabled {
            assert_eq!(
                admin
                    .update_account(
                        update(
                            "acct_proxy_openai",
                            AccountProxySelection::Saved(saved.id.clone())
                        ),
                        &context()
                    )
                    .await
                    .unwrap_err()
                    .kind(),
                AdminStoreErrorKind::Conflict
            );
        }
    }
    database.close().await;
}

#[tokio::test]
async fn proxy_location_updates_preserve_credentials_and_scheduling() {
    use gateway_core::account::RequestLocation;
    let Some(database) = TestDatabase::create("proxy_location").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let context = context();
    let location = RequestLocation::default();
    let saved = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                name: "Location fixture".into(),
                proxy: OutboundProxy::parse("http://127.0.0.1:8080").unwrap(),
                request_location: Some(location.clone()),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    let mut candidate = account("acct_proxy_location", "user_proxy_location");
    candidate.outbound_proxy = Some(saved.proxy.clone());
    accounts.insert_provider_account(candidate).await.unwrap();
    let before: serde_json::Value = sqlx::query_scalar(
        "select to_jsonb(a) from provider_accounts a where id = 'acct_proxy_location'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        accounts
            .load_provider_account("acct_proxy_location")
            .await
            .unwrap()
            .unwrap()
            .summary
            .request_location,
        Some(location.clone())
    );
    assert!(
        accounts
            .list_provider_accounts(None, true)
            .await
            .unwrap()
            .iter()
            .any(|account| account.id == "acct_proxy_location"
                && account.request_location == Some(location.clone()))
    );

    let renamed = store
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: None,
                test: None,
                id: saved.id.clone(),
                revision: saved.revision,
                name: "Renamed fixture".into(),
                proxy: None,
                request_location: None,
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert_eq!(renamed.request_location, Some(location));
    let changed_location = RequestLocation {
        country: "JP".into(),
        region: "Tokyo".into(),
        city: "Tokyo".into(),
        timezone: "Asia/Tokyo".parse().unwrap(),
    };
    let changed = store
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: None,
                test: None,
                id: saved.id.clone(),
                revision: renamed.revision,
                name: renamed.name,
                proxy: None,
                request_location: Some(Some(changed_location.clone())),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert_eq!(
        accounts
            .load_provider_account("acct_proxy_location")
            .await
            .unwrap()
            .unwrap()
            .summary
            .request_location,
        Some(changed_location)
    );
    let cleared = store
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: None,
                test: None,
                id: saved.id,
                revision: changed.revision,
                name: changed.name,
                proxy: None,
                request_location: Some(None),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert_eq!(cleared.request_location, None);
    assert_eq!(
        accounts
            .load_provider_account("acct_proxy_location")
            .await
            .unwrap()
            .unwrap()
            .summary
            .request_location,
        None
    );
    let after: serde_json::Value = sqlx::query_scalar(
        "select to_jsonb(a) from provider_accounts a where id = 'acct_proxy_location'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        before, after,
        "location-only changes must not rewrite the account"
    );
    database.close().await;
}

#[tokio::test]
async fn partial_batch_proxy_updates_preserve_credentials_groups_and_unselected_scheduling() {
    let Some(database) = TestDatabase::create("proxy_partial_batch").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let admin = admin_account_store(&database.pool);
    let store = PgProxyRepository::new(database.pool.clone());
    let context = context();
    let group_id = "grp_00000000000000000000000000000081";
    sqlx::query(
        "insert into account_groups (id, name, color, enabled, created_at, updated_at)
         values ($1, 'Preserved group', '#2563EBFF', true, now(), now())",
    )
    .bind(group_id)
    .execute(&database.pool)
    .await
    .unwrap();
    for (id, enabled, limit, weight) in [
        ("acct_partial_one", false, 7, 25),
        ("acct_partial_two", true, 3, 60),
    ] {
        let mut seed = account(id, id);
        seed.enabled = enabled;
        seed.concurrency_limit = AccountConcurrencyLimit::new(limit);
        seed.weight = AccountWeight::new(weight).unwrap();
        accounts.insert_provider_account(seed).await.unwrap();
        sqlx::query(
            "insert into account_group_accounts (account_group_id, provider_account_id, created_at)
             values ($1, $2, now())",
        )
        .bind(group_id)
        .bind(id)
        .execute(&database.pool)
        .await
        .unwrap();
    }
    let original = sqlx::query_scalar::<_, serde_json::Value>(
        "select to_jsonb(a) - 'outbound_proxy_id' - 'outbound_proxy_url' - 'updated_at'
         from provider_accounts a order by id",
    )
    .fetch_all(&database.pool)
    .await
    .unwrap();
    let proxy = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "Authenticated proxy".to_owned(),
                proxy: OutboundProxy::parse("http://user:$secret@127.0.0.1:8080").unwrap(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    store
        .record_test(&proxy.id, proxy.revision, success(), &context)
        .await
        .unwrap();
    let mut command = BatchUpdateAccounts {
        platform_icon: None,
        credential_proxy_id: None,
        quota_settings: Default::default(),
        auto_use_quota_credits: None,
        purchase_cost: None,
        egress_mode: None,
        model_access: Default::default(),
        custom_name: None,
        account_ids: vec!["acct_partial_one".to_owned(), "acct_partial_two".to_owned()],
        enabled: None,
        turn_state_injection_enabled: None,
        request_proxy_source: Default::default(),
        rpm_limit: None,
        concurrency_limit: None,
        weight: None,
        group_ids: None,
        outbound_proxy: Some(AccountProxySelection::Saved(proxy.id.clone())),
    };
    admin
        .batch_update_accounts(command.clone(), Default::default(), &context)
        .await
        .unwrap();
    let after_binding = sqlx::query_scalar::<_, serde_json::Value>(
        "select to_jsonb(a) - 'outbound_proxy_id' - 'outbound_proxy_url' - 'updated_at'
         from provider_accounts a order by id",
    )
    .fetch_all(&database.pool)
    .await
    .unwrap();
    assert_eq!(after_binding, original);
    assert_eq!(store.get(&proxy.id).await.unwrap().account_count, 2);

    command.outbound_proxy = None;
    command.concurrency_limit = Some(None);
    admin
        .batch_update_accounts(command.clone(), Default::default(), &context)
        .await
        .unwrap();
    let scheduling: Vec<(bool, Option<i64>, i16, String, String)> = sqlx::query_as(
        "select enabled, concurrency_limit, weight, outbound_proxy_id, outbound_proxy_url
         from provider_accounts order by id",
    )
    .fetch_all(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        scheduling,
        [(false, None, 25), (true, None, 60)].map(|(enabled, limit, weight)| (
            enabled,
            limit,
            weight,
            proxy.id.clone(),
            proxy.proxy.expose_url().to_owned()
        ))
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from account_group_accounts")
            .fetch_one(&database.pool)
            .await
            .unwrap(),
        2
    );

    command.concurrency_limit = None;
    command.group_ids = Some(vec![]);
    command.outbound_proxy = Some(AccountProxySelection::Direct);
    admin
        .batch_update_accounts(command, Default::default(), &context)
        .await
        .unwrap();
    assert_eq!(store.get(&proxy.id).await.unwrap().account_count, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from account_group_accounts")
            .fetch_one(&database.pool)
            .await
            .unwrap(),
        0
    );
    assert!(
        sqlx::query_scalar::<_, Option<String>>(
            "select outbound_proxy_url from provider_accounts order by id"
        )
        .fetch_all(&database.pool)
        .await
        .unwrap()
        .iter()
        .all(Option::is_none)
    );
    database.close().await;
}

#[tokio::test]
async fn proxy_account_removal_preserves_settings_and_rejects_changed_bindings() {
    let Some(database) = TestDatabase::create("proxy_account_remove").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let context = context();
    let saved = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "解绑测试".to_owned(),
                proxy: OutboundProxy::parse("http://user:$secret@127.0.0.1:17890").unwrap(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    sqlx::query(
        "insert into provider_accounts
         (id, provider_kind, name, email, authentication_kind, provider_credentials_json,
          has_refresh_token, enabled, concurrency_limit, weight, plan_type,
          credential_observed_at, created_at, updated_at, outbound_proxy_id, outbound_proxy_url)
         values ('acct_remove', 'openai', '解绑账号', 'remove@example.invalid', 'oauth',
          '{\"access_token\":\"preserve-test-secret\"}'::jsonb, false, false, 3, 7, 'plus',
          now(), now(), now(), $1, $2)",
    )
    .bind(&saved.id)
    .bind(saved.proxy.expose_url())
    .execute(&database.pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into account_groups (id, name, color, enabled, created_at, updated_at)
         values ('grp_00000000000000000000000000000001', '保留分组', '#123456FF', true, now(), now())",
    ).execute(&database.pool).await.unwrap();
    sqlx::query(
        "insert into account_group_accounts (account_group_id, provider_account_id, created_at)
         values ('grp_00000000000000000000000000000001', 'acct_remove', now())",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let account_id = ProviderAccountId::new("acct_remove").unwrap();
    let snapshot = "select to_jsonb(a) - 'updated_at' - 'outbound_proxy_id' - 'outbound_proxy_url'
        from provider_accounts a where id = 'acct_remove'";
    let before: serde_json::Value = sqlx::query_scalar(snapshot)
        .fetch_one(&database.pool)
        .await
        .unwrap();
    let revision: i64 =
        sqlx::query_scalar("select config_revision from runtime_settings where id = 1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let audit_count: i64 = sqlx::query_scalar("select count(*) from admin_audit_events")
        .fetch_one(&database.pool)
        .await
        .unwrap();

    assert_eq!(
        store
            .remove_account("proxy_previous", &account_id, &context)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::Conflict
    );
    assert_eq!(store.get(&saved.id).await.unwrap().account_count, 1);
    let unchanged: (Option<String>, Option<String>) = sqlx::query_as(
        "select outbound_proxy_id, outbound_proxy_url from provider_accounts where id = 'acct_remove'",
    ).fetch_one(&database.pool).await.unwrap();
    assert_eq!(
        unchanged,
        (
            Some(saved.id.clone()),
            Some(saved.proxy.expose_url().to_owned())
        )
    );
    let current_revision: i64 =
        sqlx::query_scalar("select config_revision from runtime_settings where id = 1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(current_revision, revision);

    let committed = store
        .remove_account(&saved.id, &account_id, &context)
        .await
        .unwrap();
    assert_eq!(committed.get(), u64::try_from(revision + 1).unwrap());
    let after: serde_json::Value = sqlx::query_scalar(snapshot)
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(after, before);
    let direct: (Option<String>, Option<String>) = sqlx::query_as(
        "select outbound_proxy_id, outbound_proxy_url from provider_accounts where id = 'acct_remove'",
    ).fetch_one(&database.pool).await.unwrap();
    assert_eq!(direct, (None, None));
    let group_count: i64 = sqlx::query_scalar(
        "select count(*) from account_group_accounts where provider_account_id = 'acct_remove'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(group_count, 1);
    assert_eq!(store.get(&saved.id).await.unwrap().account_count, 0);
    assert_eq!(
        store
            .list_accounts(ProxyAccountListQuery {
                proxy_id: saved.id.clone(),
                page: 1,
                page_size: PageSize::new(20).unwrap(),
                search: String::new(),
            })
            .await
            .unwrap()
            .total,
        0
    );

    assert_eq!(
        store
            .remove_account(&saved.id, &account_id, &context)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::Conflict
    );
    let current_audits: i64 = sqlx::query_scalar("select count(*) from admin_audit_events")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(current_audits, audit_count + 1);
    let current_revision: i64 =
        sqlx::query_scalar("select config_revision from runtime_settings where id = 1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(u64::try_from(current_revision).unwrap(), committed.get());
    database.close().await;
}

#[tokio::test]
async fn proxy_accounts_paginate_thousands_of_accounts_and_search_without_loading_the_catalog() {
    let Some(database) = TestDatabase::create("proxy_account_pagination").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let context = context();
    let saved = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "分页测试".to_owned(),
                proxy: OutboundProxy::parse("http://127.0.0.1:17890").unwrap(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    let empty = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "无关联账号".to_owned(),
                proxy: OutboundProxy::parse("http://127.0.0.1:17891").unwrap(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    // 相同名称验证稳定排序；账号仅写入隔离测试数据库，不接触真实账号池。
    sqlx::query(
        "insert into provider_accounts
        (id, provider_kind, name, email, authentication_kind, provider_credentials_json,
         has_refresh_token, enabled, credential_observed_at, created_at, updated_at,
         outbound_proxy_id, outbound_proxy_url)
        select 'acct_page_' || lpad(n::text, 4, '0'),
            case when n % 2 = 0 then 'xai' else 'openai' end, '共享账号',
            'page_' || lpad(n::text, 4, '0') || '@example.invalid', 'oauth',
            '{\"access_token\":\"page-test-secret\"}'::jsonb, false, n % 2 = 0,
            now(), now(), now(), $1, $2
        from generate_series(1, 1005) as n",
    )
    .bind(&saved.id)
    .bind(saved.proxy.expose_url())
    .execute(&database.pool)
    .await
    .unwrap();
    sqlx::query("update provider_accounts set plan_type = 'plus' where id = 'acct_page_0001'")
        .execute(&database.pool)
        .await
        .unwrap();
    sqlx::query(
        "insert into account_groups (id, name, color, enabled, created_at, updated_at)
         values ('grp_00000000000000000000000000000001', '工作组', '#123456FF', false, now(), now()),
                ('grp_00000000000000000000000000000002', '次页分组', '#654321FF', true, now(), now())",
    ).execute(&database.pool).await.unwrap();
    sqlx::query(
        "insert into account_group_accounts (account_group_id, provider_account_id, created_at)
         values ('grp_00000000000000000000000000000001', 'acct_page_0001', now()),
                ('grp_00000000000000000000000000000002', 'acct_page_0021', now())",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    PgProviderAccountRepository::new(database.pool.clone())
        .insert_provider_account(account("acct_unrelated", "unrelated-user"))
        .await
        .unwrap();
    let query = |page, search: &str| ProxyAccountListQuery {
        proxy_id: saved.id.clone(),
        page,
        page_size: PageSize::new(20).unwrap(),
        search: search.to_owned(),
    };
    let first = store.list_accounts(query(1, "")).await.unwrap();
    assert_eq!((first.total, first.items.len()), (1005, 20));
    assert_eq!(first.items[0].id, "acct_page_0001");
    assert_eq!(
        first.items[0].email.as_deref(),
        Some("page_0001@example.invalid")
    );
    assert_eq!(first.items[0].provider_kind, "openai");
    assert_eq!(first.items[0].authentication_kind, "oauth");
    assert_eq!(first.items[0].plan_type.as_deref(), Some("plus"));
    assert_eq!(first.items[0].groups.len(), 1);
    assert_eq!(first.items[0].groups[0].name, "工作组");
    assert_eq!(first.items[0].groups[0].color.as_str(), "#123456FF");
    assert!(!first.items[0].groups[0].enabled);
    assert!(first.items[1].groups.is_empty());
    assert!(!first.items[0].enabled);
    let second = store.list_accounts(query(2, "")).await.unwrap();
    assert_eq!(second.items[0].id, "acct_page_0021");
    assert_eq!(second.items[0].groups[0].name, "次页分组");
    assert!(
        first
            .items
            .iter()
            .all(|left| second.items.iter().all(|right| left.id != right.id))
    );
    let last = store.list_accounts(query(51, "")).await.unwrap();
    assert_eq!((last.total, last.items.len()), (1005, 5));
    assert_eq!(last.items[4].id, "acct_page_1005");
    let filtered = store.list_accounts(query(1, "PAGE_004")).await.unwrap();
    assert_eq!((filtered.total, filtered.items.len()), (10, 10));
    assert_eq!(filtered.items[0].id, "acct_page_0040");
    assert_eq!(store.list_accounts(query(1, "%")).await.unwrap().total, 0);
    assert!(
        store
            .list_accounts(query(52, ""))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        store
            .list_accounts(ProxyAccountListQuery {
                proxy_id: empty.id,
                ..query(1, "")
            })
            .await
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        store
            .list_accounts(ProxyAccountListQuery {
                proxy_id: "missing".to_owned(),
                ..query(1, "")
            })
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::NotFound
    );
    let catalog = store
        .list(ProxyListQuery {
            page: 1,
            page_size: PageSize::new(20).unwrap(),
            search: "分页测试".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(catalog.items[0].account_count, 1005);
    database.close().await;
}

#[tokio::test]
async fn stale_proxy_mutations_release_locks_before_next_update() {
    let Some(database) = TestDatabase::create("stale_proxy_mutation_lock").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let context = context();
    let mut saved = store
        .create(
            NewProxy {
                name: "过期检测结果".to_owned(),
                proxy: OutboundProxy::parse("http://127.0.0.1:19090").unwrap(),
                auto_location: true,
                request_location: None,
                test: None,
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    let stale_revision = saved.revision;
    saved = store
        .record_test(&saved.id, saved.revision, success(), &context)
        .await
        .unwrap()
        .record;

    for mutation in ["record_test", "update", "delete"] {
        // 暂停连接归还时的后台清理，确保锁由返回错误前的显式回滚释放
        let release_gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let rejected_pool = database
            .pool
            .options()
            .clone()
            .max_connections(1)
            .after_release({
                let release_gate = release_gate.clone();
                move |_, _| {
                    let release_gate = release_gate.clone();
                    Box::pin(async move {
                        let _permit = release_gate.acquire().await.unwrap();
                        Ok(true)
                    })
                }
            })
            .connect_with((*database.pool.connect_options()).clone())
            .await
            .unwrap();
        let stale_writer = PgProxyRepository::new(rejected_pool.clone());
        let command = |revision| UpdateProxy {
            max_websocket_connections: None,
            enabled: None,
            id: saved.id.clone(),
            revision,
            name: saved.name.clone(),
            proxy: None,
            auto_location: None,
            request_location: None,
            test: None,
        };
        let error = match mutation {
            "record_test" => stale_writer
                .record_test(&saved.id, stale_revision, success(), &context)
                .await
                .unwrap_err(),
            "update" => stale_writer
                .update(command(stale_revision), &context)
                .await
                .unwrap_err(),
            "delete" => stale_writer
                .delete(&saved.id, stale_revision, &context)
                .await
                .unwrap_err(),
            _ => unreachable!(),
        };
        let update = store.update(command(saved.revision), &context).await;
        release_gate.add_permits(1);
        rejected_pool.close().await;
        assert_eq!(error.kind(), AdminStoreErrorKind::Conflict);
        saved = update
            .unwrap_or_else(|error| panic!("过期 {mutation} 不应阻挡后续编辑: {error:?}"))
            .record;
    }
    database.close().await;
}

#[tokio::test]
async fn paired_import_guards_share_one_slot_and_release_both_routes() {
    let Some(database) = TestDatabase::create("paired_import_guard").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let mut ids = Vec::new();
    for port in [8080, 8081] {
        ids.push(
            store
                .create(
                    NewProxy {
                        name: format!("route {port}"),
                        proxy: OutboundProxy::parse(&format!("http://localhost:{port}")).unwrap(),
                        auto_location: false,
                        test: None,
                        request_location: None,
                    },
                    &context(),
                )
                .await
                .unwrap()
                .record
                .id,
        );
    }
    let (a, b) = (&ids[0], &ids[1]);
    // Failure on the second ID releases the first lock before returning.
    assert!(store.reserve_import_pair(a, Some("missing")).await.is_err());
    let mut exclusive = database.pool.begin().await.unwrap();
    for id in [a, b] {
        assert!(
            sqlx::query_scalar::<_, bool>(
                "select pg_try_advisory_xact_lock(hashtextextended($1,739219))"
            )
            .bind(id)
            .fetch_one(&mut *exclusive)
            .await
            .unwrap()
        );
    }
    exclusive.rollback().await.unwrap();
    let mut reservations = Vec::new();
    for other in [a, b, b, a] {
        let reservation = store.reserve_import_pair(a, Some(other)).await.unwrap();
        assert_eq!(&reservation.additional.as_ref().unwrap().id, other);
        reservations.push(reservation);
    }
    assert!(store.reserve_import(a).await.is_err());
    let mut blocked = database.pool.begin().await.unwrap();
    for id in [a, b] {
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "select pg_try_advisory_xact_lock(hashtextextended($1,739219))"
            )
            .bind(id)
            .fetch_one(&mut *blocked)
            .await
            .unwrap()
        );
    }
    blocked.rollback().await.unwrap();
    let holding = reservations.pop().unwrap();
    let task = tokio::spawn(async move {
        let _hold = holding;
        std::future::pending::<()>().await
    });
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(store.reserve_import_pair(b, Some(a)).await.is_ok());
    drop(reservations);
    database.close().await;
}

#[tokio::test]
async fn rejected_import_reservations_release_proxy_lock_before_returning() {
    let Some(database) = TestDatabase::create("rejected_proxy_import").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let other_process = PgProxyRepository::new(database.pool.clone());
    let context = context();
    let saved = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "Unchecked proxy".to_owned(),
                proxy: OutboundProxy::parse("http://127.0.0.1:8080").unwrap(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    sqlx::query("update outbound_proxies set enabled = false where id = $1")
        .bind(&saved.id)
        .execute(&database.pool)
        .await
        .unwrap();
    for _ in 0..64 {
        let error = store.reserve_import(&saved.id).await.err().unwrap();
        assert_eq!(error.kind(), AdminStoreErrorKind::Conflict);
        other_process
            .record_test(
                &saved.id,
                saved.revision,
                ProxyTestResult {
                    location: Default::default(),
                    success: false,
                    ..success()
                },
                &context,
            )
            .await
            .unwrap();
    }
    // A missing record must release the same lock and preserve NotFound.
    let error = store
        .reserve_import("missing-import-proxy")
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), AdminStoreErrorKind::NotFound);
    let mut connection = database.pool.acquire().await.unwrap();
    let acquired: bool =
        sqlx::query_scalar("select pg_try_advisory_lock(hashtextextended($1, 739219))")
            .bind("missing-import-proxy")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    assert!(acquired);
    sqlx::query("select pg_advisory_unlock(hashtextextended($1, 739219))")
        .bind("missing-import-proxy")
        .execute(&mut *connection)
        .await
        .unwrap();
    drop(connection);
    database.close().await;
}

#[tokio::test]
async fn import_reservation_blocks_proxy_mutations_until_rotated_credentials_are_committed() {
    use gateway_store::postgres::{
        ImportProviderAccounts, ProviderAccountAdminRepository, ProviderAccountAdminScope,
    };
    let Some(database) = TestDatabase::create("proxy_import_reservation").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let other_process = PgProxyRepository::new(database.pool.clone());
    let context = context();
    let saved = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "导入出口".to_owned(),
                proxy: OutboundProxy::parse("http://127.0.0.1:8080").unwrap(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert!(store.reserve_import(&saved.id).await.is_ok());
    store
        .record_test(&saved.id, saved.revision, success(), &context)
        .await
        .unwrap();
    let reservation = store.reserve_import(&saved.id).await.unwrap();
    let replacement = UpdateProxy {
        max_websocket_connections: None,
        enabled: None,
        auto_location: None,
        test: None,
        request_location: None,
        id: saved.id.clone(),
        revision: saved.revision,
        name: saved.name,
        proxy: Some(OutboundProxy::parse("http://127.0.0.1:9090").unwrap()),
    };
    assert!(
        other_process
            .update(replacement.clone(), &context)
            .await
            .is_err()
    );
    let busy = other_process
        .delete(&saved.id, saved.revision, &context)
        .await
        .unwrap_err();
    assert_eq!(busy.resource(), "proxy operation");
    assert!(
        other_process
            .record_test(
                &saved.id,
                saved.revision,
                ProxyTestResult {
                    location: Default::default(),
                    success: false,
                    ..success()
                },
                &context
            )
            .await
            .is_err()
    );

    // 模拟上游已轮换的新凭据；持有保护时，另一个连接仍能完成导入事务。
    let mut candidate = account("acct_reserved_import", "reserved-import-user");
    candidate.outbound_proxy = Some(reservation.binding.proxy.clone());
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let audit =
        super::provider_accounts::audit("audit_reserved_import", "import", "acct_reserved_import");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        repository.import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: Some(reservation.binding.clone()),
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".to_owned(),
            },
            accounts: vec![candidate],
            audit,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    drop(reservation);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if other_process
                .update(replacement.clone(), &context)
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        repository
            .load_provider_account("acct_reserved_import")
            .await
            .unwrap()
            .is_some()
    );
    database.close().await;
}

#[tokio::test]
async fn managed_proxies_persist_bind_update_all_accounts_and_protect_stale_tests() {
    let Some(database) = TestDatabase::create("managed_proxies").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    for id in ["acct_one", "acct_two"] {
        accounts
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
    }
    let store = PgProxyRepository::new(database.pool.clone());
    let admin = admin_account_store(&database.pool);
    let context = context();
    let old_proxy = OutboundProxy::parse("http://user:$secret@127.0.0.1:8080").unwrap();
    let created = store
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: "Office".to_owned(),
                proxy: old_proxy.clone(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert_eq!(store.get(&created.id).await.unwrap().proxy, old_proxy);
    assert!(
        store
            .create(
                NewProxy {
                    auto_location: false,
                    test: None,
                    request_location: None,
                    name: "Duplicate".to_owned(),
                    proxy: old_proxy.clone()
                },
                &context
            )
            .await
            .is_err()
    );
    let selection = AccountProxySelection::Saved(created.id.clone());
    let read = || async {
        sqlx::query_as::<_, (String, Option<String>, Option<String>, i64)>("select id, outbound_proxy_id, outbound_proxy_url, credential_revision from provider_accounts order by id")
            .fetch_all(&database.pool).await.unwrap()
    };
    assert!(
        read()
            .await
            .iter()
            .all(|row| row.1.is_none() && row.2.is_none() && row.3 == 1)
    );
    admin
        .update_account(update("acct_one", selection.clone()), &context)
        .await
        .unwrap();
    store
        .record_test(
            &created.id,
            created.revision,
            ProxyTestResult {
                success: false,
                ..success()
            },
            &context,
        )
        .await
        .unwrap();
    admin
        .update_account(update("acct_two", selection.clone()), &context)
        .await
        .unwrap();
    assert!(store.reserve_import(&created.id).await.is_ok());
    let tested = store
        .record_test(&created.id, created.revision, success(), &context)
        .await
        .unwrap();
    assert!(tested.record.last_test_at.is_some());
    for id in ["acct_one", "acct_two"] {
        admin
            .update_account(update(id, selection.clone()), &context)
            .await
            .unwrap();
    }
    assert_eq!(store.get(&created.id).await.unwrap().account_count, 2);
    assert!(
        read()
            .await
            .iter()
            .all(|row| row.1.as_deref() == Some(created.id.as_str())
                && row.2.as_deref() == Some(old_proxy.expose_url())
                && row.3 == 1)
    );

    let renamed = store
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: None,
                test: None,
                request_location: None,
                id: created.id.clone(),
                revision: created.revision,
                name: "Renamed".to_owned(),
                proxy: None,
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert_eq!(renamed.proxy, old_proxy);
    assert_eq!(renamed.last_test, Some(success()));
    assert!(read().await.iter().all(|row| row.3 == 1));
    let new_proxy = OutboundProxy::parse("socks5h://next:$new-secret@127.0.0.1:1080").unwrap();
    let edited = store
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: None,
                test: None,
                request_location: None,
                id: created.id.clone(),
                revision: renamed.revision,
                name: renamed.name,
                proxy: Some(new_proxy.clone()),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert!(edited.last_test.is_none());
    assert!(edited.last_test_at.is_none());
    assert!(
        read()
            .await
            .iter()
            .all(|row| row.2.as_deref() == Some(new_proxy.expose_url()) && row.3 == 1)
    );
    assert!(
        store
            .record_test(&created.id, created.revision, success(), &context)
            .await
            .is_err()
    );
    assert!(store.get(&created.id).await.unwrap().last_test.is_none());
    store
        .record_test(&created.id, edited.revision, success(), &context)
        .await
        .unwrap();

    assert_eq!(
        store
            .delete(&created.id, created.revision, &context)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::Conflict
    );
    let before: Vec<serde_json::Value> = sqlx::query_scalar("select to_jsonb(a) - 'updated_at' - 'outbound_proxy_id' - 'outbound_proxy_url' from provider_accounts a order by id")
        .fetch_all(&database.pool).await.unwrap();
    sqlx::query("create table other_binding (proxy text references outbound_proxies(id) on delete restrict)")
        .execute(&database.pool).await.unwrap();
    sqlx::query("insert into other_binding values ($1)")
        .bind(&created.id)
        .execute(&database.pool)
        .await
        .unwrap();
    let blocked = store
        .delete(&created.id, edited.revision, &context)
        .await
        .unwrap_err();
    assert_eq!(blocked.kind(), AdminStoreErrorKind::Conflict);
    assert_eq!(blocked.resource(), "proxy reference");
    assert_eq!(store.get(&created.id).await.unwrap().account_count, 2);
    assert!(
        read()
            .await
            .iter()
            .all(|row| row.1.as_ref() == Some(&created.id)
                && row.2.as_deref() == Some(new_proxy.expose_url()))
    );
    sqlx::query("delete from other_binding")
        .execute(&database.pool)
        .await
        .unwrap();
    let deleted = store
        .delete(&created.id, edited.revision, &context)
        .await
        .unwrap();
    let after: Vec<serde_json::Value> = sqlx::query_scalar("select to_jsonb(a) - 'updated_at' - 'outbound_proxy_id' - 'outbound_proxy_url' from provider_accounts a order by id")
        .fetch_all(&database.pool).await.unwrap();
    assert_eq!(
        before, after,
        "deletion preserves all account identity and scheduling fields"
    );
    let audit_count: i64 =
        sqlx::query_scalar("select count(*) from admin_audit_events where config_revision = $1")
            .bind(i64::try_from(deleted.get()).unwrap())
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(
        audit_count, 3,
        "two unbindings and one deletion commit together"
    );
    assert!(
        read()
            .await
            .iter()
            .all(|row| row.1.is_none() && row.2.is_none() && row.3 == 1)
    );
    assert!(store.get(&created.id).await.is_err());
    let audits: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from admin_audit_events a")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    assert!(!serde_json::to_string(&audits).unwrap().contains("secret"));
    database.close().await;
}

#[tokio::test]
async fn legacy_urls_join_one_catalog_entry_and_invalid_batch_rolls_back() {
    let Some(database) = TestDatabase::create("proxy_catalog_legacy").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let proxy = OutboundProxy::parse("http://user:$secret@127.0.0.1:8080").unwrap();
    for id in ["acct_one", "acct_two"] {
        let mut seed = account(id, id);
        seed.outbound_proxy = Some(proxy.clone());
        accounts.insert_provider_account(seed).await.unwrap();
    }
    let store = PgProxyRepository::new(database.pool.clone());
    let page = store
        .list(ProxyListQuery {
            page: 1,
            page_size: PageSize::new(20).unwrap(),
            search: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].account_count, 2);
    let admin = admin_account_store(&database.pool);
    assert!(
        admin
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
                    account_ids: vec!["acct_one".to_owned(), "acct_missing".to_owned()],
                    enabled: Some(false),
                    turn_state_injection_enabled: None,
                    request_proxy_source: Default::default(),
                    rpm_limit: None,
                    concurrency_limit: Some(None),
                    weight: Some(AccountWeight::DEFAULT),
                    group_ids: Some(vec![]),
                    outbound_proxy: Some(AccountProxySelection::Url(
                        OutboundProxy::parse("http://127.0.0.1:9090").unwrap()
                    )),
                },
                Default::default(),
                &context()
            )
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from outbound_proxies")
            .fetch_one(&database.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_as::<_, (bool, String)>(
            "select enabled, outbound_proxy_url from provider_accounts where id = 'acct_one'"
        )
        .fetch_one(&database.pool)
        .await
        .unwrap(),
        (true, proxy.expose_url().to_owned())
    );
    database.close().await;
}

#[tokio::test]
async fn migration_backfills_shared_proxies_without_changing_credentials() {
    let Some(database) = TestDatabase::create("proxy_backfill").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    for id in ["acct_one", "acct_two", "acct_direct"] {
        accounts
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
    }
    // Recreate the pre-0005 fixture; migration 0105 already retired the Excel trigger.
    sqlx::raw_sql("alter table runtime_settings drop column turn_state_probe_proxy_id;
        alter table provider_accounts drop column outbound_proxy_id; drop table outbound_proxies;
        update provider_accounts set outbound_proxy_url = 'http://user:$secret@127.0.0.1:8080/' where id <> 'acct_direct';")
        .execute(&database.pool).await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/0005_managed_outbound_proxies.sql"
    ))
    .execute(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from outbound_proxies")
            .fetch_one(&database.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(sqlx::query_scalar::<_, i64>("select count(*) from provider_accounts a join outbound_proxies p on a.outbound_proxy_id = p.id where a.outbound_proxy_url = p.proxy_url and a.credential_revision = 1").fetch_one(&database.pool).await.unwrap(), 2);
    assert!(
        sqlx::query_scalar::<_, Option<String>>(
            "select outbound_proxy_id from provider_accounts where id = 'acct_direct'"
        )
        .fetch_one(&database.pool)
        .await
        .unwrap()
        .is_none()
    );
    let before: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/0072_outbound_proxy_enabled.sql"
    ))
    .execute(&database.pool)
    .await
    .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("select bool_and(enabled) from outbound_proxies")
            .fetch_one(&database.pool)
            .await
            .unwrap()
    );
    let after: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    assert_eq!(
        before, after,
        "enablement migration preserves existing account bindings"
    );
    database.close().await;
}

#[tokio::test]
async fn automatic_location_projects_detected_values_without_rewriting_bound_accounts() {
    use gateway_core::account::RequestLocation;
    let Some(database) = TestDatabase::create("proxy_auto_location").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let context = context();
    let manual = RequestLocation::default();
    let detected = RequestLocation {
        country: "JP".into(),
        region: "Tokyo".into(),
        city: "Tokyo".into(),
        timezone: "Asia/Tokyo".parse().unwrap(),
    };
    let created = store
        .create(
            NewProxy {
                auto_location: true,
                request_location: Some(manual.clone()),
                test: Some(ProxyTestResult {
                    location: ProxyLocationDetection::Detected {
                        location: detected.clone(),
                    },
                    ..success()
                }),
                name: "Auto location".into(),
                proxy: OutboundProxy::parse("http://127.0.0.1:8080").unwrap(),
            },
            &context,
        )
        .await
        .unwrap();
    let saved = created.record;
    assert_eq!(saved.effective_location(), Some(&detected));
    let mut candidate = account("acct_auto_location", "user_auto_location");
    candidate.outbound_proxy = Some(saved.proxy.clone());
    candidate.concurrency_limit = AccountConcurrencyLimit::new(3);
    candidate.weight = AccountWeight::new(7).unwrap();
    accounts.insert_provider_account(candidate).await.unwrap();
    let snapshot = "select to_jsonb(a) from provider_accounts a where id = 'acct_auto_location'";
    let before: serde_json::Value = sqlx::query_scalar(snapshot)
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(
        accounts
            .load_provider_account("acct_auto_location")
            .await
            .unwrap()
            .unwrap()
            .summary
            .request_location,
        Some(detected.clone())
    );
    assert!(
        accounts
            .list_provider_accounts(None, true)
            .await
            .unwrap()
            .iter()
            .any(|item| item.id == "acct_auto_location"
                && item.request_location == Some(detected.clone()))
    );
    let same = store
        .record_test(
            &saved.id,
            saved.revision,
            ProxyTestResult {
                location: ProxyLocationDetection::Detected {
                    location: detected.clone(),
                },
                ..success()
            },
            &context,
        )
        .await
        .unwrap();
    assert!(same.record.revision > saved.revision);
    assert_eq!(
        same.config_revision, created.config_revision,
        "a successful repeat at the same location must not invalidate runtime configuration"
    );

    let conflict = store
        .record_test(
            &saved.id,
            same.record.revision,
            ProxyTestResult {
                location: ProxyLocationDetection::Conflict,
                ..success()
            },
            &context,
        )
        .await
        .unwrap();
    assert!(conflict.record.detected_location.is_none());
    assert!(conflict.config_revision > same.config_revision);
    assert!(
        accounts
            .load_provider_account("acct_auto_location")
            .await
            .unwrap()
            .unwrap()
            .summary
            .request_location
            .is_none()
    );
    assert_eq!(conflict.record.request_location, Some(manual.clone()));

    let disabled = store
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: Some(false),
                test: None,
                request_location: None,
                id: saved.id.clone(),
                revision: conflict.record.revision,
                name: saved.name,
                proxy: None,
            },
            &context,
        )
        .await
        .unwrap();
    assert_eq!(disabled.record.effective_location(), Some(&manual));
    assert_eq!(
        accounts
            .load_provider_account("acct_auto_location")
            .await
            .unwrap()
            .unwrap()
            .summary
            .request_location,
        Some(manual)
    );
    let after: serde_json::Value = sqlx::query_scalar(snapshot)
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(before, after, "only proxy metadata may change");
    database.close().await;
}

#[tokio::test]
async fn automatic_location_failures_preserve_only_the_unchanged_exit() {
    let Some(database) = TestDatabase::create("proxy_auto_location_failures").await else {
        return;
    };
    let store = PgProxyRepository::new(database.pool.clone());
    let context = context();
    let detected = ProxyLocationDetection::Detected {
        location: gateway_core::account::RequestLocation::default(),
    };
    let mut saved = store
        .create(
            NewProxy {
                auto_location: true,
                request_location: None,
                test: Some(ProxyTestResult {
                    location: detected.clone(),
                    exit_ipv6: Some("2001:db8::8".parse().unwrap()),
                    ..success()
                }),
                name: "Stable location".into(),
                proxy: OutboundProxy::parse("http://127.0.0.1:8080").unwrap(),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    let previous = saved.detected_location.clone();
    let failed = ProxyLocationDetection::Failed {
        message: "temporary lookup failure".into(),
    };
    for result in [
        ProxyTestResult {
            location: failed.clone(),
            exit_ipv6: Some("2001:db8::8".parse().unwrap()),
            ..success()
        },
        ProxyTestResult {
            location: failed.clone(),
            ..success()
        },
        ProxyTestResult {
            location: failed.clone(),
            exit_ip: Some("2001:db8::8".parse().unwrap()),
            exit_ipv4: None,
            exit_ipv6: Some("2001:db8::8".parse().unwrap()),
            ..success()
        },
        ProxyTestResult {
            location: failed.clone(),
            success: false,
            exit_ip: None,
            exit_ipv4: None,
            ..success()
        },
    ] {
        saved = store
            .record_test(&saved.id, saved.revision, result, &context)
            .await
            .unwrap()
            .record;
        assert_eq!(saved.detected_location, previous);
    }
    saved = store
        .record_test(
            &saved.id,
            saved.revision,
            ProxyTestResult {
                location: failed.clone(),
                exit_ip: Some("203.0.113.9".parse().unwrap()),
                exit_ipv4: Some("203.0.113.9".parse().unwrap()),
                ..success()
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert!(
        saved.detected_location.is_none(),
        "known changed exit cannot reuse old geography"
    );
    assert!(saved.last_test.as_ref().unwrap().success);
    saved = store
        .record_test(
            &saved.id,
            saved.revision,
            ProxyTestResult {
                location: detected.clone(),
                ..success()
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    let new_family = store
        .record_test(
            &saved.id,
            saved.revision,
            ProxyTestResult {
                location: failed,
                exit_ipv6: Some("2001:db8::9".parse().unwrap()),
                ..success()
            },
            &context,
        )
        .await
        .unwrap();
    assert!(
        new_family.record.detected_location.is_none(),
        "an observed new address cannot borrow another address's geography"
    );
    saved = store
        .record_test(
            &saved.id,
            new_family.record.revision,
            ProxyTestResult {
                location: detected,
                ..success()
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    let changed = store
        .update(
            UpdateProxy {
                max_websocket_connections: None,
                enabled: None,
                auto_location: None,
                test: None,
                request_location: None,
                id: saved.id,
                revision: saved.revision,
                name: saved.name,
                proxy: Some(OutboundProxy::parse("http://127.0.0.1:9090").unwrap()),
            },
            &context,
        )
        .await
        .unwrap()
        .record;
    assert!(changed.auto_location);
    assert!(changed.detected_location.is_none());
    assert!(changed.last_test.is_none());
    database.close().await;
}

#[tokio::test]
async fn proxy_test_targets_survive_reload_and_reject_stale_replacements() {
    let Some(database) = TestDatabase::create("proxy_targets").await else {
        return;
    };
    let repository = PgProxyRepository::new(database.pool.clone());
    let mut settings = repository.test_targets().await.unwrap();
    assert!(settings.targets.is_empty());
    settings.targets.push(ProxyTestTarget {
        name: "ChatGPT".into(),
        url: "https://chatgpt.com/cdn-cgi/trace".into(),
    });
    let revision = repository
        .replace_test_targets(&settings, &context())
        .await
        .unwrap();
    let stale = repository
        .replace_test_targets(&settings, &context())
        .await
        .unwrap_err();
    assert_eq!(stale.kind(), AdminStoreErrorKind::StaleRevision);
    let saved = PgProxyRepository::new(database.pool.clone())
        .test_targets()
        .await
        .unwrap();
    assert_eq!(saved.revision, revision);
    assert_eq!(saved.targets, settings.targets);
    database.close().await;
}
