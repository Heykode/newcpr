use super::*;

#[tokio::test]
async fn platform_icons_are_account_owned_and_survive_native_credential_changes() {
    let Some(db) = TestDatabase::create("platform_icons").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    for (id, provider) in [
        ("acct_icon_a", "openai"),
        ("acct_icon_b", "openai"),
        ("acct_icon_g", "antigravity"),
        ("acct_icon_x", "xai"),
    ] {
        let mut record = account(id, id);
        record.provider_kind = provider.to_owned();
        record.email = Some("shared@example.invalid".to_owned());
        repository.insert_provider_account(record).await.unwrap();
    }
    let store = admin_account_store(&db.pool);
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "platform-icon".into(),
    };
    let before: serde_json::Value = sqlx::query_scalar("select jsonb_agg(to_jsonb(a)-array['platform_icon','updated_at'] order by id) from provider_accounts a")
        .fetch_one(&db.pool).await.unwrap();
    let mut edit = BatchUpdateAccounts {
        platform_icon: Some("DeepSeek".into()),
        credential_proxy_id: None,
        quota_settings: None,
        auto_use_quota_credits: None,
        purchase_cost: None,
        egress_mode: None,
        custom_name: None,
        account_ids: vec!["acct_icon_a".into()],
        enabled: None,
        turn_state_injection_enabled: None,
        request_proxy_source: None,
        concurrency_limit: None,
        weight: None,
        model_access: None,
        group_ids: None,
        outbound_proxy: None,
    };
    store
        .batch_update_accounts(edit.clone(), Default::default(), &context)
        .await
        .unwrap();
    let after: serde_json::Value = sqlx::query_scalar("select jsonb_agg(to_jsonb(a)-array['platform_icon','updated_at'] order by id) from provider_accounts a")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(
        before, after,
        "icon-only edits preserve identity, scheduling, egress and credentials"
    );
    store
        .batch_update_accounts(edit.clone(), Default::default(), &context)
        .await
        .unwrap();
    let changes: Vec<Vec<String>> = sqlx::query_scalar(
        "select changed_fields from admin_audit_events where admin_request_id='platform-icon' order by config_revision",
    ).fetch_all(&db.pool).await.unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0], ["platform_icon"]);
    assert!(changes[1].is_empty());
    for id in ["acct_icon_a", "acct_icon_b", "acct_icon_g", "acct_icon_x"] {
        assert_eq!(
            store
                .load_account(id, Default::default())
                .await
                .unwrap()
                .unwrap()
                .platform_icon
                .as_deref(),
            (id == "acct_icon_a").then_some("DeepSeek")
        );
    }
    edit.account_ids = vec!["acct_icon_g".into(), "acct_icon_x".into()];
    edit.platform_icon = Some("Gemini".into());
    store
        .batch_update_accounts(edit.clone(), Default::default(), &context)
        .await
        .unwrap();
    for id in ["acct_icon_g", "acct_icon_x"] {
        assert_eq!(
            store
                .load_account(id, Default::default())
                .await
                .unwrap()
                .unwrap()
                .platform_icon
                .as_deref(),
            Some("Gemini")
        );
    }
    // Reimport and relogin retain display metadata on the canonical account identity.
    repository
        .import_provider_accounts(ImportProviderAccounts {
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![account("acct_icon_candidate", "acct_icon_a")],
            settings: None,
            outbound_proxy: None,
            audit: audit("icon_reimport", "import", "accounts"),
        })
        .await
        .unwrap();
    repository
        .rotate_provider_account(RotateProviderAccount {
            relogin_operation_id: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            profile: profile("acct_icon_a", "Relogin fixture"),
            replacement_identity: None,
            credential: credential_update("acct_icon_a", 2, "synthetic-rotation"),
            audit: audit("icon_rotate", "reauthorize", "acct_icon_a"),
        })
        .await
        .unwrap();
    assert_eq!(
        store
            .load_account("acct_icon_a", Default::default())
            .await
            .unwrap()
            .unwrap()
            .platform_icon
            .as_deref(),
        Some("DeepSeek")
    );
    edit.account_ids = vec!["acct_icon_a".into()];
    edit.platform_icon = None;
    store
        .batch_update_accounts(edit.clone(), Default::default(), &context)
        .await
        .unwrap();
    assert_eq!(
        store
            .load_account("acct_icon_a", Default::default())
            .await
            .unwrap()
            .unwrap()
            .platform_icon
            .as_deref(),
        Some("DeepSeek")
    );
    edit.platform_icon = Some(String::new());
    store
        .batch_update_accounts(edit, Default::default(), &context)
        .await
        .unwrap();
    assert_eq!(
        store
            .load_account("acct_icon_a", Default::default())
            .await
            .unwrap()
            .unwrap()
            .platform_icon,
        None
    );
    db.close().await;
}

#[tokio::test]
async fn icon_and_storage_upgrade_preserves_existing_data_and_exact_pending_versions() {
    let old = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 109)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("icon_upgrade", &old).await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    repository
        .insert_provider_account(account("acct_upgrade_icon", "upgrade-icon-owner"))
        .await
        .unwrap();
    let before: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    sqlx::query("insert into request_analytics_pending_requests(request_id,change_version,oldest_pending_at) values('upgrade_pending',42,now())")
        .execute(&db.pool).await.unwrap();
    let pending: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(p) from request_analytics_pending_requests p")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    // Freeze this historical upgrade at its original endpoint. Migration 0114 has its own preservation test.
    let target = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= 113)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for _ in 0..2 {
        target.run(&db.pool).await.unwrap();
        let mut after: serde_json::Value =
            sqlx::query_scalar("select to_jsonb(a) from provider_accounts a")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(
            after.as_object_mut().unwrap().remove("platform_icon"),
            Some(serde_json::Value::Null)
        );
        assert_eq!(after, before);
        let after_pending: serde_json::Value =
            sqlx::query_scalar("select to_jsonb(p) from request_analytics_pending_requests p")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(after_pending, pending);
        let source_version_exists: bool = sqlx::query_scalar("select exists(select 1 from information_schema.columns where table_schema=current_schema() and table_name='request_analytics_facts' and column_name='source_version')")
            .fetch_one(&db.pool).await.unwrap();
        assert!(!source_version_exists);
    }
    db.close().await;
}
