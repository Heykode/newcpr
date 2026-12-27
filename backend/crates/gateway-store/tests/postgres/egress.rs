use gateway_admin::{
    model::{
        MutationActor, MutationContext, Revision,
        egress::{ReplaceProviderEgress, SetProviderAccountEgress},
    },
    ports::store::ProviderEgressStore,
};
use gateway_core::{
    account::{OutboundProxy, ProviderAccountId},
    provider_ports::egress::{
        EgressMode, ProviderEgressAddress, ProviderEgressConfig, ProviderEgressStorePort,
    },
};
use gateway_store::postgres::{
    PgProviderAccountRepository, PgProviderEgressRepository, ProviderAccountRepository,
};

use super::{TestDatabase, provider_accounts::account};

fn context() -> MutationContext {
    MutationContext {
        actor: MutationActor::System,
        request_id: "ipv6-test".to_owned(),
    }
}

fn batch(ids: &[&str]) -> gateway_admin::model::accounts::BatchUpdateAccounts {
    gateway_admin::model::accounts::BatchUpdateAccounts {
        platform_icon: None,
        credential_proxy_id: None,
        quota_settings: Default::default(),
        auto_use_quota_credits: None,
        purchase_cost: None,
        account_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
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
    }
}

fn batch_account(id: &str) -> gateway_store::postgres::NewProviderAccount {
    let mut seed = account(id, id);
    seed.upstream_account_id = Some("workspace-batch".into());
    seed
}

#[tokio::test]
async fn unified_single_save_clears_proxy_atomically_and_preserves_identity() {
    use gateway_admin::{
        model::{accounts::UpdateAccount, proxies::AccountProxySelection},
        ports::store::AccountStore,
    };
    let Some(database) = TestDatabase::create("unified_single_egress").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let egress = PgProviderEgressRepository::new(database.pool.clone());
    let accounts = super::admin_account_store(&database.pool);
    let mut seed = batch_account("acct_unified");
    seed.outbound_proxy = Some(OutboundProxy::parse("http://proxy.example:8080").unwrap());
    repository.insert_provider_account(seed).await.unwrap();
    egress
        .replace(
            replace(&load(&egress).await, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let identity = || {
        sqlx::query_scalar::<_, serde_json::Value>(
        "select jsonb_build_array(provider_credentials_json,credential_revision,upstream_user_id,upstream_account_id) from provider_accounts where id='acct_unified'"
    ).fetch_one(&database.pool)
    };
    let before = identity().await.unwrap();
    let bindings = load(&egress).await.fixed_bindings;
    let mut command = UpdateAccount {
        connection: None,
        platform_icon: None,
        credential_proxy_id: None,
        purchase_cost: None,
        account_id: "acct_unified".into(),
        egress_mode: Some(Some(EgressMode::FixedIpv6Reuse)),
        outbound_proxy: Some(AccountProxySelection::Direct),
        request_proxy_source: Some(gateway_core::account::RequestProxySource::Account),
        custom_name: None,
        enabled: true,
        turn_state_injection_enabled: None,
        rpm_limit: None,
        concurrency_limit: None,
        weight: gateway_core::account::AccountWeight::DEFAULT,
        model_access: None,
        group_ids: vec![],
    };
    accounts
        .update_account(command.clone(), &context())
        .await
        .unwrap();
    assert_eq!(identity().await.unwrap(), before);
    assert_eq!(load(&egress).await.fixed_bindings, bindings);
    let proxy: Option<String> = sqlx::query_scalar(
        "select outbound_proxy_url from provider_accounts where id='acct_unified'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert!(proxy.is_none());
    let snapshot: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_unified'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let revision = load(&egress).await.revision;
    command.outbound_proxy = Some(AccountProxySelection::Url(
        OutboundProxy::parse("http://proxy.example:8080").unwrap(),
    ));
    command.weight = gateway_core::account::AccountWeight::new(9).unwrap();
    assert!(accounts.update_account(command, &context()).await.is_err());
    let after: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_unified'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(after, snapshot);
    assert_eq!(load(&egress).await.revision, revision);
    database.close().await;
}

#[tokio::test]
async fn unified_reimport_explicitly_clears_old_proxy_but_legacy_import_does_not() {
    use gateway_admin::model::relogin_templates::ReloginTemplateConfig;
    use gateway_store::postgres::{
        ImportProviderAccounts, ProviderAccountAdminRepository, ProviderAccountAdminScope,
    };
    let Some(database) = TestDatabase::create("unified_import_egress").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let egress = PgProviderEgressRepository::new(database.pool.clone());
    egress
        .replace(
            replace(&load(&egress).await, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let mut seed = batch_account("acct_import_proxy");
    seed.outbound_proxy = Some(OutboundProxy::parse("http://proxy.example:8080").unwrap());
    repository.insert_provider_account(seed).await.unwrap();
    let config: ReloginTemplateConfig = serde_json::from_value(serde_json::json!({
        "name": "Import",
        "enabled": true,
        "weight": 1,
        "groupIds": [],
        "preserveOutboundProxy": true
    }))
    .unwrap();
    for clear in [false, true] {
        let mut settings = config.settings().unwrap();
        settings.clear_outbound_proxy = clear;
        settings.egress_mode = clear.then_some(Some(EgressMode::FixedIpv6Reuse));
        repository
            .import_provider_accounts(ImportProviderAccounts {
                accounts: vec![batch_account("acct_import_proxy")],
                scope: ProviderAccountAdminScope {
                    provider_kind: "openai".into(),
                },
                settings: Some(settings),
                outbound_proxy: None,
                audit: super::provider_accounts::audit(
                    &format!("unified-import-{clear}"),
                    "import",
                    "acct_import_proxy",
                ),
            })
            .await
            .unwrap();
        let proxy: Option<String> = sqlx::query_scalar(
            "select outbound_proxy_url from provider_accounts where id='acct_import_proxy'",
        )
        .fetch_one(&database.pool)
        .await
        .unwrap();
        assert_eq!(proxy.is_none(), clear);
    }
    database.close().await;
}

#[tokio::test]
async fn implicit_default_exit_only_applies_to_new_identities_and_duplicate_imports_preserve_routes()
 {
    use gateway_admin::{
        model::{accounts::ImportTemplateProxyMode, relogin_templates::ReloginTemplateConfig},
        ports::store::AccountStore,
    };
    use gateway_store::postgres::{
        ImportProviderAccounts, NewProviderAccount, ProviderAccountAdminRepository,
        ProviderAccountAdminScope,
    };

    let Some(database) = TestDatabase::create("default_exit_for_new").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let egress = PgProviderEgressRepository::new(database.pool.clone());
    egress
        .replace(
            replace(
                &load(&egress).await,
                EgressMode::RandomIpv6Reuse,
                pool(true),
            ),
            &context(),
        )
        .await
        .unwrap();

    let config: ReloginTemplateConfig = serde_json::from_value(serde_json::json!({
        "name": "Import",
        "enabled": true,
        "weight": 1,
        "groupIds": [],
        "preserveOutboundProxy": true
    }))
    .unwrap();
    let mut audit_sequence = 0_u8;
    let mut command = |candidate: NewProviderAccount| {
        audit_sequence += 1;
        let id = candidate.id.clone();
        let mut settings = config.settings().unwrap();
        settings.template_proxy_mode = Some(ImportTemplateProxyMode::DefaultForNew);
        ImportProviderAccounts {
            accounts: vec![candidate],
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            settings: Some(settings),
            outbound_proxy: None,
            audit: super::provider_accounts::audit(
                &format!("default-exit-import-{audit_sequence}"),
                "import",
                &id,
            ),
        }
    };

    let mut fresh = account("acct_default_fresh", "fresh-user");
    fresh.upstream_account_id = Some("workspace-fresh".into());
    repository
        .import_provider_accounts(command(fresh))
        .await
        .expect("a new identity should use the deployment default");
    let fresh_modes = load(&egress).await;
    assert_eq!(
        fresh_modes.account_overrides[&ProviderAccountId::new("acct_default_fresh").unwrap()],
        Some(EgressMode::Unchanged)
    );
    egress
        .replace(
            replace(&fresh_modes, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();

    let mut existing = account("acct_default_existing", "existing-user");
    existing.upstream_account_id = Some("workspace-existing".into());
    repository.insert_provider_account(existing).await.unwrap();
    let mut added = account("acct_default_added", "existing-user");
    added.upstream_account_id = Some("workspace-added".into());
    repository
        .import_provider_accounts(command(added))
        .await
        .expect("a new workspace must inherit an existing identity's route");
    let inherited = load(&egress).await;
    assert_eq!(
        inherited.account_overrides[&ProviderAccountId::new("acct_default_added").unwrap()],
        None,
        "an existing null override must remain inherited"
    );

    let inherited = load(&egress).await;
    egress
        .replace(
            replace(&inherited, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let proxy = OutboundProxy::parse("http://proxy.example:8080").unwrap();
    let mut routed = account("acct_default_routed", "routed-user");
    routed.upstream_account_id = Some("workspace-routed".into());
    routed.outbound_proxy = Some(proxy.clone());
    repository
        .insert_provider_account(routed.clone())
        .await
        .unwrap();
    let admin = super::admin_account_store(&database.pool);
    let mut routed_workspace = account("acct_default_routed_workspace", "routed-user");
    routed_workspace.upstream_account_id = Some("workspace-routed-b".into());
    repository
        .import_provider_accounts(command(routed_workspace))
        .await
        .expect("a new workspace must inherit the existing proxy");
    let inherited_proxy: Option<String> = sqlx::query_scalar(
        "select outbound_proxy_url from provider_accounts where id='acct_default_routed_workspace'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(inherited_proxy.as_deref(), Some(proxy.expose_url()));
    assert_eq!(
        load(&egress).await.account_overrides
            [&ProviderAccountId::new("acct_default_routed_workspace").unwrap()],
        None
    );
    routed.outbound_proxy = None;
    repository
        .import_provider_accounts(command(routed))
        .await
        .expect("a repeated credential import must not clear the saved proxy");
    let proxy_url: Option<String> = sqlx::query_scalar(
        "select outbound_proxy_url from provider_accounts where id='acct_default_routed'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(proxy_url.as_deref(), Some(proxy.expose_url()));
    let routed_modes = load(&egress).await;
    assert_eq!(
        routed_modes.account_overrides[&ProviderAccountId::new("acct_default_routed").unwrap()],
        None,
        "reimport must leave the existing account override untouched"
    );

    let mut mode_account = account("acct_default_mode", "mode-user");
    mode_account.upstream_account_id = Some("workspace-mode".into());
    repository
        .insert_provider_account(mode_account.clone())
        .await
        .unwrap();
    let mut update = batch(&["acct_default_mode"]);
    update.egress_mode = Some(Some(EgressMode::FixedIpv6Reuse));
    admin
        .batch_update_accounts(update, Default::default(), &context())
        .await
        .unwrap();
    repository
        .import_provider_accounts(command(mode_account))
        .await
        .expect("a repeated import must preserve the existing IPv6 strategy");
    assert_eq!(
        load(&egress).await.account_overrides
            [&ProviderAccountId::new("acct_default_mode").unwrap()],
        Some(EgressMode::FixedIpv6Reuse)
    );
    database.close().await;
}

#[tokio::test]
async fn ipv6_batch_modes_preserve_identity_and_fixed_bindings_and_support_inheritance() {
    use gateway_admin::ports::store::AccountStore;
    let Some(database) = TestDatabase::create("ipv6_batch_modes").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let egress = PgProviderEgressRepository::new(database.pool.clone());
    let accounts = super::admin_account_store(&database.pool);
    for id in ["acct_a", "acct_b"] {
        repository
            .insert_provider_account(batch_account(id))
            .await
            .unwrap();
    }
    let initial = load(&egress).await;
    egress
        .replace(
            replace(&initial, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let initial = load(&egress).await;
    let before: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a)-'updated_at' from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    for mode in [
        EgressMode::Unchanged,
        EgressMode::FixedIpv6Reuse,
        EgressMode::RandomIpv6Reuse,
        EgressMode::FixedIpv6Fresh,
        EgressMode::RandomIpv6Fresh,
    ] {
        let mut command = batch(&["acct_a", "acct_b"]);
        command.egress_mode = Some(Some(mode));
        accounts
            .batch_update_accounts(command, Default::default(), &context())
            .await
            .unwrap();
        let current = load(&egress).await;
        assert!(current.revision > initial.revision);
        assert!(
            current
                .account_overrides
                .values()
                .all(|value| *value == Some(mode))
        );
        assert_eq!(current.fixed_bindings, initial.fixed_bindings);
        let detail = accounts
            .load_account("acct_a", Default::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.effective_egress_mode, Some(mode));
        let after: Vec<serde_json::Value> = sqlx::query_scalar(
            "select to_jsonb(a)-'updated_at' from provider_accounts a order by id",
        )
        .fetch_all(&database.pool)
        .await
        .unwrap();
        assert_eq!(
            before, after,
            "mode selection must not change credentials, profile or scheduling"
        );
    }
    let before = load(&egress).await;
    let mut omitted = batch(&["acct_a"]);
    omitted.enabled = Some(false);
    accounts
        .batch_update_accounts(omitted, Default::default(), &context())
        .await
        .unwrap();
    assert_eq!(
        load(&egress).await.account_overrides,
        before.account_overrides
    );
    let mut inherit = batch(&["acct_a", "acct_b"]);
    inherit.egress_mode = Some(None);
    accounts
        .batch_update_accounts(inherit, Default::default(), &context())
        .await
        .unwrap();
    let current = load(&egress).await;
    assert!(current.account_overrides.values().all(Option::is_none));
    assert_eq!(current.fixed_bindings, initial.fixed_bindings);
    egress
        .replace(
            replace(&current, EgressMode::RandomIpv6Fresh, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let page = accounts
        .list_accounts(
            gateway_admin::model::accounts::AccountListQuery {
                page: 1,
                page_size: gateway_admin::model::PageSize::new(10).unwrap(),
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
    assert_eq!(page.items.len(), 2);
    assert!(page.items.iter().all(|item| {
        item.effective_egress_mode == Some(EgressMode::RandomIpv6Fresh)
            && item.outbound_proxy_summary.is_none()
    }));
    database.close().await;
}

#[tokio::test]
async fn ipv6_batch_final_proxy_conflicts_and_mixed_providers_roll_back_every_change() {
    use gateway_admin::{model::proxies::AccountProxySelection, ports::store::AccountStore};
    let Some(database) = TestDatabase::create("ipv6_batch_conflicts").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let egress = PgProviderEgressRepository::new(database.pool.clone());
    let accounts = super::admin_account_store(&database.pool);
    let mut proxied = batch_account("acct_proxy");
    proxied.outbound_proxy =
        Some(OutboundProxy::parse("http://proxy.example.invalid:8080").unwrap());
    repository.insert_provider_account(proxied).await.unwrap();
    repository
        .insert_provider_account(batch_account("acct_direct"))
        .await
        .unwrap();
    let mut other = batch_account("acct_xai");
    other.provider_kind = "xai".into();
    repository.insert_provider_account(other).await.unwrap();
    let initial = load(&egress).await;
    egress
        .replace(
            replace(&initial, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let initial = load(&egress).await;
    let before: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    let mut conflict = batch(&["acct_direct", "acct_proxy"]);
    conflict.egress_mode = Some(Some(EgressMode::FixedIpv6Reuse));
    conflict.enabled = Some(false);
    conflict.custom_name = Some(Some("must-roll-back".into()));
    assert!(
        accounts
            .batch_update_accounts(conflict.clone(), Default::default(), &context())
            .await
            .is_err()
    );
    let after: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    assert_eq!(initial.revision, load(&egress).await.revision);
    let mut mixed = batch(&["acct_direct", "acct_xai"]);
    mixed.egress_mode = Some(Some(EgressMode::Unchanged));
    mixed.enabled = Some(false);
    assert!(
        accounts
            .batch_update_accounts(mixed, Default::default(), &context())
            .await
            .is_err()
    );
    assert_eq!(initial.revision, load(&egress).await.revision);
    conflict.outbound_proxy = Some(AccountProxySelection::Direct);
    accounts
        .batch_update_accounts(conflict, Default::default(), &context())
        .await
        .unwrap();
    let current = load(&egress).await;
    for id in ["acct_direct", "acct_proxy"] {
        assert_eq!(
            current.account_overrides[&ProviderAccountId::new(id).unwrap()],
            Some(EgressMode::FixedIpv6Reuse)
        );
    }
    assert_eq!(current.fixed_bindings, initial.fixed_bindings);
    let mut common = batch(&["acct_direct", "acct_xai"]);
    common.egress_mode = Some(Some(EgressMode::Unchanged));
    common.request_proxy_source = Some(gateway_core::account::RequestProxySource::Account);
    common.outbound_proxy = Some(AccountProxySelection::Direct);
    accounts
        .batch_update_accounts(common, Default::default(), &context())
        .await
        .unwrap();
    let current = load(&egress).await;
    assert_eq!(
        current.account_overrides[&ProviderAccountId::new("acct_direct").unwrap()],
        Some(EgressMode::Unchanged)
    );
    assert!(
        !current
            .account_overrides
            .contains_key(&ProviderAccountId::new("acct_xai").unwrap())
    );
    database.close().await;
}

#[tokio::test]
async fn ipv6_template_import_persists_mode_and_legacy_import_preserves_it() {
    use gateway_admin::model::relogin_templates::ReloginTemplateConfig;
    use gateway_store::postgres::{
        ImportProviderAccounts, ProviderAccountAdminRepository, ProviderAccountAdminScope,
    };
    let Some(database) = TestDatabase::create("ipv6_template_import").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let egress = PgProviderEgressRepository::new(database.pool.clone());
    let initial = load(&egress).await;
    egress
        .replace(
            replace(&initial, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let mut config: ReloginTemplateConfig = serde_json::from_value(serde_json::json!({
        "name": "IPv6 template", "enabled": true, "weight": 1, "groupIds": [],
        "egressMode": "fixed_ipv6_reuse"
    }))
    .unwrap();
    for index in 0..2 {
        repository
            .import_provider_accounts(ImportProviderAccounts {
                accounts: vec![batch_account("acct_import")],
                scope: ProviderAccountAdminScope {
                    provider_kind: "openai".into(),
                },
                settings: Some(config.settings().unwrap()),
                outbound_proxy: None,
                audit: super::provider_accounts::audit(
                    &format!("ipv6-import-{index}"),
                    "import",
                    "acct_import",
                ),
            })
            .await
            .unwrap();
        let current = load(&egress).await;
        assert_eq!(
            current.account_overrides[&ProviderAccountId::new("acct_import").unwrap()],
            Some(EgressMode::FixedIpv6Reuse)
        );
        assert!(
            current
                .fixed_bindings
                .contains_key(&ProviderAccountId::new("acct_import").unwrap())
        );
        config.egress_mode = None;
    }
    database.close().await;
}

fn pool(enabled: bool) -> Vec<ProviderEgressAddress> {
    ["2001:db8::1", "2001:db8::2"]
        .into_iter()
        .enumerate()
        .map(|(index, address)| ProviderEgressAddress {
            id: format!("ipv6_{index}"),
            address: address.parse().unwrap(),
            enabled,
        })
        .collect()
}

async fn load(store: &PgProviderEgressRepository) -> ProviderEgressConfig {
    ProviderEgressStore::load(store).await.unwrap()
}

fn replace(
    config: &ProviderEgressConfig,
    mode: EgressMode,
    addresses: Vec<ProviderEgressAddress>,
) -> ReplaceProviderEgress {
    ReplaceProviderEgress {
        expected_revision: Revision::new(config.revision).unwrap(),
        default_mode: mode,
        addresses,
    }
}

#[tokio::test]
async fn fixed_ipv6_legacy_split_blocks_until_explicit_full_batch() {
    use gateway_admin::ports::store::AccountStore;
    let Some(db) = TestDatabase::create("ipv6_legacy_split").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(db.pool.clone());
    let store = PgProviderEgressRepository::new(db.pool.clone());
    store
        .replace(
            replace(&load(&store).await, EgressMode::FixedIpv6Reuse, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    for id in ["acct_a", "acct_b"] {
        let mut seed = account(id, "shared-user");
        seed.upstream_account_id = Some(id.to_owned());
        accounts.insert_provider_account(seed).await.unwrap();
    }
    sqlx::query("update provider_egress_fixed_affinity set address='2001:db8::2' where upstream_account_key='acct_b'")
        .execute(&db.pool).await.unwrap();
    let a = ProviderAccountId::new("acct_a").unwrap();
    let b = ProviderAccountId::new("acct_b").unwrap();
    assert!(load(&store).await.fixed_bindings.is_empty());
    assert!(
        ProviderEgressStorePort::ensure_fixed_affinity(&store, &a)
            .await
            .is_err()
    );
    let admin = super::admin_account_store(&db.pool);
    for ids in [vec!["acct_a"], vec!["acct_a", "acct_b"]] {
        let mut command = batch(&ids);
        command.egress_mode = Some(Some(EgressMode::FixedIpv6Fresh));
        let result = admin
            .batch_update_accounts(command, Default::default(), &context())
            .await;
        assert_eq!(result.is_ok(), ids.len() == 2);
    }
    let config = load(&store).await;
    assert_eq!(config.fixed_bindings[&a], config.fixed_bindings[&b]);
    assert_eq!(config.fixed_bindings[&a], pool(true)[0].address);
    db.close().await;
}

#[tokio::test]
async fn fixed_ipv6_workspace_creation_reuses_the_principal_binding_and_mode() {
    let Some(db) = TestDatabase::create("principal_ipv6").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(db.pool.clone());
    let store = PgProviderEgressRepository::new(db.pool.clone());
    store
        .replace(
            replace(&load(&store).await, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let original = ProviderAccountId::new("acct_first").unwrap();
    let next = ProviderAccountId::new("acct_next").unwrap();
    for id in [&original, &next] {
        let mut seed = account(id.as_str(), "shared-user");
        seed.upstream_account_id = Some(id.to_string());
        accounts.insert_provider_account(seed).await.unwrap();
        if id == &original {
            store
                .set_account(
                    SetProviderAccountEgress {
                        account_id: original.clone(),
                        expected_revision: Revision::new(load(&store).await.revision).unwrap(),
                        mode: Some(EgressMode::FixedIpv6Reuse),
                    },
                    &context(),
                )
                .await
                .unwrap();
        }
    }
    let saved = load(&store).await;
    assert_eq!(saved.fixed_bindings[&original], saved.fixed_bindings[&next]);
    assert_eq!(
        saved.account_overrides[&next],
        Some(EgressMode::FixedIpv6Reuse)
    );
    let updated = store
        .set_account(
            SetProviderAccountEgress {
                account_id: next,
                expected_revision: Revision::new(saved.revision).unwrap(),
                mode: Some(EgressMode::RandomIpv6Reuse),
            },
            &context(),
        )
        .await
        .unwrap();
    assert_eq!(
        updated.config.account_overrides[&original],
        Some(EgressMode::RandomIpv6Reuse)
    );
    assert_eq!(updated.config.revision, saved.revision + 1);
    db.close().await;
}

#[tokio::test]
async fn fixed_affinity_prefers_vacant_then_rotates_and_survives_deletion_and_disabled_history() {
    let Some(database) = TestDatabase::create("ipv6_affinity").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let store = PgProviderEgressRepository::new(database.pool.clone());
    for (id, user) in [
        ("acct_a", "user-a"),
        ("acct_b", "user-b"),
        ("acct_c", "user-c"),
    ] {
        let mut seed = account(id, user);
        seed.upstream_account_id = Some("workspace-shared".to_owned());
        accounts.insert_provider_account(seed).await.unwrap();
    }
    let initial = load(&store).await;
    assert_eq!(initial.default_mode, EgressMode::Unchanged);
    assert!(initial.addresses.is_empty());
    assert!(initial.fixed_bindings.is_empty());
    assert_eq!(initial.account_overrides.len(), 3);
    assert!(initial.account_overrides.values().all(Option::is_none));
    let before: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    let configured = store
        .replace(
            replace(&initial, EgressMode::FixedIpv6Reuse, pool(true)),
            &context(),
        )
        .await
        .unwrap()
        .config;
    let address = |config: &ProviderEgressConfig, id: &str| {
        config
            .fixed_bindings
            .get(&ProviderAccountId::new(id).unwrap())
            .copied()
            .unwrap()
    };
    assert_eq!(address(&configured, "acct_a"), pool(true)[0].address);
    assert_eq!(address(&configured, "acct_b"), pool(true)[1].address);
    assert_eq!(address(&configured, "acct_c"), pool(true)[0].address);
    let after: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    assert_eq!(
        before, after,
        "egress changes must not rotate credentials or profile"
    );
    assert!(
        store
            .replace(replace(&initial, EgressMode::Unchanged, vec![]), &context())
            .await
            .is_err()
    );
    assert_eq!(
        load(&store).await,
        configured,
        "stale writes must be atomic"
    );
    sqlx::query("delete from provider_accounts where id = 'acct_b'")
        .execute(&database.pool)
        .await
        .unwrap();
    let mut restored = account("acct_b_restored", "user-b");
    restored.upstream_account_id = Some("workspace-shared".to_owned());
    accounts.insert_provider_account(restored).await.unwrap();
    let binding = ProviderEgressStorePort::ensure_fixed_affinity(
        &store,
        &ProviderAccountId::new("acct_b_restored").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(binding, Some(pool(true)[1].address));
    let restored_config = load(&store).await;
    assert!(
        !restored_config
            .account_overrides
            .contains_key(&ProviderAccountId::new("acct_b").unwrap())
    );
    let disabled = store
        .replace(
            replace(&restored_config, EgressMode::FixedIpv6Reuse, pool(false)),
            &context(),
        )
        .await
        .unwrap()
        .config;
    assert_eq!(address(&disabled, "acct_b_restored"), pool(true)[1].address);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from provider_egress_fixed_affinity")
            .fetch_one(&database.pool)
            .await
            .unwrap(),
        3
    );
    database.close().await;
}

#[tokio::test]
async fn empty_pool_and_incomplete_identity_do_not_block_import_or_create_history() {
    let Some(database) = TestDatabase::create("ipv6_incomplete").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let store = PgProviderEgressRepository::new(database.pool.clone());
    store
        .replace(
            replace(&load(&store).await, EgressMode::FixedIpv6Fresh, vec![]),
            &context(),
        )
        .await
        .unwrap();
    let mut complete = account("acct_empty_pool", "complete-user");
    complete.upstream_account_id = Some("workspace".to_owned());
    accounts.insert_provider_account(complete).await.unwrap();
    assert!(
        ProviderEgressStorePort::ensure_fixed_affinity(
            &store,
            &ProviderAccountId::new("acct_empty_pool").unwrap()
        )
        .await
        .unwrap()
        .is_none()
    );
    let mut incomplete = account("acct_incomplete", "user-only");
    incomplete.upstream_account_id = None;
    accounts.insert_provider_account(incomplete).await.unwrap();
    let configured = store
        .replace(
            replace(&load(&store).await, EgressMode::FixedIpv6Fresh, pool(true)),
            &context(),
        )
        .await
        .unwrap()
        .config;
    assert!(
        configured
            .fixed_bindings
            .contains_key(&ProviderAccountId::new("acct_empty_pool").unwrap())
    );
    assert!(
        !configured
            .fixed_bindings
            .contains_key(&ProviderAccountId::new("acct_incomplete").unwrap())
    );
    database.close().await;
}

#[tokio::test]
async fn account_inheritance_is_distinct_from_unchanged_and_proxy_conflicts_roll_back() {
    let Some(database) = TestDatabase::create("ipv6_proxy_conflict").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let store = PgProviderEgressRepository::new(database.pool.clone());
    let id = ProviderAccountId::new("acct_proxy").unwrap();
    let mut seed = account(id.as_str(), "proxy-user");
    seed.upstream_account_id = Some("workspace".to_owned());
    seed.outbound_proxy = Some(OutboundProxy::parse("http://127.0.0.1:1080").unwrap());
    accounts.insert_provider_account(seed).await.unwrap();
    let initial = load(&store).await;
    assert!(
        store
            .replace(
                replace(&initial, EgressMode::RandomIpv6Reuse, pool(true)),
                &context()
            )
            .await
            .is_err()
    );
    assert_eq!(load(&store).await, initial);
    let direct = store
        .set_account(
            SetProviderAccountEgress {
                account_id: id.clone(),
                expected_revision: Revision::new(initial.revision).unwrap(),
                mode: Some(EgressMode::Unchanged),
            },
            &context(),
        )
        .await
        .unwrap()
        .config;
    let active = store
        .replace(
            replace(&direct, EgressMode::RandomIpv6Reuse, pool(true)),
            &context(),
        )
        .await
        .unwrap()
        .config;
    assert_eq!(
        active.account_overrides.get(&id),
        Some(&Some(EgressMode::Unchanged))
    );
    assert!(
        store
            .set_account(
                SetProviderAccountEgress {
                    account_id: id.clone(),
                    expected_revision: Revision::new(active.revision).unwrap(),
                    mode: None,
                },
                &context()
            )
            .await
            .is_err()
    );
    assert_eq!(load(&store).await, active);
    let disabled = store
        .replace(
            replace(&active, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap()
        .config;
    let inherited = store
        .set_account(
            SetProviderAccountEgress {
                account_id: id.clone(),
                expected_revision: Revision::new(disabled.revision).unwrap(),
                mode: None,
            },
            &context(),
        )
        .await
        .unwrap()
        .config;
    assert_eq!(inherited.account_overrides.get(&id), Some(&None));
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "select outbound_proxy_url from provider_accounts where id = 'acct_proxy'"
        )
        .fetch_one(&database.pool)
        .await
        .unwrap(),
        "http://127.0.0.1:1080/"
    );
    database.close().await;
}

#[tokio::test]
async fn inactive_modes_preallocate_without_egress_and_deleted_identities_release_vacancy() {
    let Some(database) = TestDatabase::create("ipv6_preallocation").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let store = PgProviderEgressRepository::new(database.pool.clone());
    for (id, user) in [("acct_first", "user-first"), ("acct_second", "user-second")] {
        let mut seed = account(id, user);
        seed.upstream_account_id = Some("workspace".to_owned());
        accounts.insert_provider_account(seed).await.unwrap();
    }
    let initial = load(&store).await;
    let configured = store
        .replace(
            replace(&initial, EgressMode::Unchanged, pool(true)),
            &context(),
        )
        .await
        .unwrap()
        .config;
    assert_eq!(configured.fixed_bindings.len(), 2);
    assert_eq!(configured.default_mode, EgressMode::Unchanged);
    sqlx::query("delete from provider_accounts where id = 'acct_first'")
        .execute(&database.pool)
        .await
        .unwrap();
    // If old history still occupied the address, the next rotating slot would be address 2.
    sqlx::query("update provider_egress_settings set rotation_cursor = 1 where id = 1")
        .execute(&database.pool)
        .await
        .unwrap();
    let mut seed = account("acct_new", "user-new");
    seed.upstream_account_id = Some("workspace".to_owned());
    accounts.insert_provider_account(seed).await.unwrap();
    let allocated = ProviderEgressStorePort::ensure_fixed_affinity(
        &store,
        &ProviderAccountId::new("acct_new").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(allocated, Some(pool(true)[0].address));
    let mut restored = account("acct_restored", "user-first");
    restored.upstream_account_id = Some("workspace".to_owned());
    accounts.insert_provider_account(restored).await.unwrap();
    let previous = ProviderEgressStorePort::ensure_fixed_affinity(
        &store,
        &ProviderAccountId::new("acct_restored").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        previous, allocated,
        "restoring history permits sharing without rotation"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "select rotation_cursor from provider_egress_settings where id = 1"
        )
        .fetch_one(&database.pool)
        .await
        .unwrap(),
        1
    );
    database.close().await;
}

#[tokio::test]
async fn fixed_affinity_balances_by_active_occupancy_and_ignores_disabled_accounts() {
    let Some(database) = TestDatabase::create("ipv6_least_occupied").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let store = PgProviderEgressRepository::new(database.pool.clone());
    let configured = store
        .replace(
            replace(&load(&store).await, EgressMode::FixedIpv6Reuse, pool(true)),
            &context(),
        )
        .await
        .unwrap()
        .config;
    assert_eq!(configured.fixed_bindings.len(), 0);

    for (id, user) in [
        ("acct_one", "user-one"),
        ("acct_two", "user-two"),
        ("acct_three", "user-three"),
        ("acct_four", "user-four"),
    ] {
        let mut seed = account(id, user);
        seed.upstream_account_id = Some("workspace".to_owned());
        accounts.insert_provider_account(seed).await.unwrap();
    }
    let after_four = load(&store).await;
    let address = |config: &ProviderEgressConfig, id: &str| {
        config
            .fixed_bindings
            .get(&ProviderAccountId::new(id).unwrap())
            .copied()
            .unwrap()
    };
    assert_eq!(address(&after_four, "acct_one"), pool(true)[0].address);
    assert_eq!(address(&after_four, "acct_two"), pool(true)[1].address);
    assert_eq!(address(&after_four, "acct_three"), pool(true)[0].address);
    assert_eq!(address(&after_four, "acct_four"), pool(true)[1].address);

    accounts
        .set_provider_account_enabled("acct_one", false)
        .await
        .unwrap();
    let mut fifth = account("acct_five", "user-five");
    fifth.upstream_account_id = Some("workspace".to_owned());
    accounts.insert_provider_account(fifth).await.unwrap();
    assert_eq!(
        address(&load(&store).await, "acct_five"),
        pool(true)[0].address
    );

    database.close().await;
}

#[tokio::test]
async fn affinity_fills_least_occupied_address_before_using_position_tiebreaker() {
    for mode in [EgressMode::FixedIpv6Reuse, EgressMode::Unchanged] {
        let Some(database) = TestDatabase::create("ipv6_uneven_occupancy").await else {
            return;
        };
        let accounts = PgProviderAccountRepository::new(database.pool.clone());
        let store = PgProviderEgressRepository::new(database.pool.clone());
        let addresses: Vec<_> = (1..=4)
            .map(|index| ProviderEgressAddress {
                id: format!("ipv6_{index}"),
                address: format!("2001:db8::{index}").parse().unwrap(),
                enabled: true,
            })
            .collect();
        store
            .replace(
                replace(&load(&store).await, mode, addresses.clone()),
                &context(),
            )
            .await
            .unwrap();
        for index in 0..16 {
            let mut seed = account(&format!("acct_{index:02}"), &format!("user-{index}"));
            seed.upstream_account_id = Some("workspace".to_owned());
            accounts.insert_provider_account(seed).await.unwrap();
        }
        let initial = load(&store).await;
        for index in 0..16 {
            assert_eq!(
                initial.fixed_bindings
                    [&ProviderAccountId::new(format!("acct_{index:02}")).unwrap()],
                addresses[index % 4].address,
            );
        }

        // Leave occupancy at 4/4/4/2 without discarding either disabled identity's history.
        for id in ["acct_03", "acct_07"] {
            accounts
                .set_provider_account_enabled(id, false)
                .await
                .unwrap();
        }
        for (index, expected_address) in [(16, 3), (17, 3), (18, 0)] {
            let id = format!("acct_{index:02}");
            let mut seed = account(&id, &format!("user-{index}"));
            seed.upstream_account_id = Some("workspace".to_owned());
            accounts.insert_provider_account(seed).await.unwrap();
            assert_eq!(
                load(&store).await.fixed_bindings[&ProviderAccountId::new(id).unwrap()],
                addresses[expected_address].address,
            );
        }
        accounts
            .set_provider_account_enabled("acct_03", true)
            .await
            .unwrap();
        let restored = load(&store).await;
        for id in ["acct_03", "acct_07"] {
            assert_eq!(
                restored.fixed_bindings[&ProviderAccountId::new(id).unwrap()],
                addresses[3].address,
                "reenabling or remaining disabled must preserve historical affinity",
            );
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("select count(*) from provider_egress_fixed_affinity")
                .fetch_one(&database.pool)
                .await
                .unwrap(),
            19,
        );
        database.close().await;
    }
}

#[tokio::test]
async fn concurrent_imports_balance_affinity_using_committed_occupancy() {
    let Some(database) = TestDatabase::create("ipv6_concurrent_occupancy").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let store = PgProviderEgressRepository::new(database.pool.clone());
    store
        .replace(
            replace(&load(&store).await, EgressMode::FixedIpv6Fresh, pool(true)),
            &context(),
        )
        .await
        .unwrap();
    let results = futures::future::join_all((0..8).map(|index| {
        let accounts = &accounts;
        async move {
            let mut seed = account(&format!("acct_{index}"), &format!("user-{index}"));
            seed.upstream_account_id = Some("workspace".to_owned());
            accounts.insert_provider_account(seed).await
        }
    }))
    .await;
    for result in results {
        result.expect("concurrent import");
    }
    let configured = load(&store).await;
    assert_eq!(configured.fixed_bindings.len(), 8);
    for address in pool(true) {
        assert_eq!(
            configured
                .fixed_bindings
                .values()
                .filter(|&&bound| bound == address.address)
                .count(),
            4,
        );
    }
    database.close().await;
}
