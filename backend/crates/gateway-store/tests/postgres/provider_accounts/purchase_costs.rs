use super::*;
use chrono::{Datelike, NaiveDate};
use gateway_admin::model::account_purchase::{AccountPurchaseUpdate, AccountPurchaseView};

fn identified(id: &str, user: &str, workspace: &str) -> NewProviderAccount {
    let mut value = account(id, user);
    value.upstream_account_id = Some(workspace.into());
    value
}

fn siwc_account(id: &str, subject: &str) -> NewProviderAccount {
    let mut value = account(id, subject);
    value.authentication_kind = "siwc".into();
    value.plan_type = None;
    value
}

fn month_start() -> NaiveDate {
    (Utc::now() + TimeDelta::hours(8))
        .date_naive()
        .with_day(1)
        .unwrap()
}

fn patch(ids: &[&str], amount: Option<&str>, date: Option<NaiveDate>) -> BatchUpdateAccounts {
    BatchUpdateAccounts {
        platform_icon: None,
        credential_proxy_id: None,
        quota_settings: Default::default(),
        auto_use_quota_credits: None,
        purchase_cost: Some(AccountPurchaseUpdate {
            amount_cny: Some(amount.map(str::to_owned)),
            sale_price_cny_per_usd: None,
            cycle_start: date,
        }),
        account_ids: ids.iter().map(|id| (*id).into()).collect(),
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

fn context() -> MutationContext {
    MutationContext {
        actor: MutationActor::System,
        request_id: "purchase-cost-test".into(),
    }
}

#[tokio::test]
async fn purchase_import_applies_per_account_preserves_omission_and_rolls_back_invalid_identity() {
    use gateway_admin::model::accounts::AccountImportSettings;
    let Some(db) = TestDatabase::create("purchase_import_costs").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    let mut settings = AccountImportSettings {
        platform_icon: None,
        credential_proxy_id: None,
        template_proxy_mode: None,
        purchase_cost: Some(AccountPurchaseUpdate {
            amount_cny: Some(Some("50.125".into())),
            sale_price_cny_per_usd: Some(Some("0.40".into())),
            cycle_start: Some(month_start()),
        }),
        clear_outbound_proxy: false,
        egress_mode: None,
        custom_name: None,
        enabled: true,
        turn_state_injection_enabled: None,
        request_proxy_source: None,
        rpm_limit: None,
        concurrency_limit: Some(None),
        weight: Some(gateway_core::account::AccountWeight::DEFAULT),
        model_access: None,
        group_ids: vec![],
    };
    let import = |settings, accounts| ImportProviderAccounts {
        settings: Some(settings),
        accounts,
        outbound_proxy: None,
        scope: ProviderAccountAdminScope {
            provider_kind: "openai".into(),
        },
        audit: audit(
            &format!("purchase_import_{}", uuid::Uuid::new_v4().simple()),
            "import",
            "provider_accounts",
        ),
    };
    let created = repo
        .import_provider_accounts(import(
            settings.clone(),
            vec![
                identified("acct_purchase_import_a", "import_user_a", "workspace_a"),
                identified("acct_purchase_import_b", "import_user_b", "workspace_b"),
                identified("acct_purchase_peer", "import_user_a", "workspace_c"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(created.account_ids.len(), 3);
    for id in &created.account_ids {
        assert_eq!(
            view(&db.pool, id).await.amount_cny.as_deref(),
            Some("50.1250000000")
        );
    }
    usage(
        &db.pool,
        "purchase_import_usage",
        "acct_purchase_import_a",
        "10",
        Utc::now(),
    )
    .await;
    settings.purchase_cost = None;
    let peer = view(&db.pool, "acct_purchase_peer").await;
    assert_eq!(peer.sale_price_cny_per_usd.as_deref(), Some("0.4000000000"));
    assert_eq!(peer.profit_cny, None);
    assert_eq!(peer.usage_usd, "0", "usage must not cross workspaces");
    let repeated = repo
        .import_provider_accounts(import(
            settings.clone(),
            vec![identified(
                "acct_peer_duplicate",
                "import_user_a",
                "workspace_c",
            )],
        ))
        .await
        .unwrap();
    assert_eq!(repeated.account_ids, ["acct_purchase_peer"]);
    assert_eq!(view(&db.pool, "acct_purchase_peer").await, peer);
    repo.import_provider_accounts(import(
        settings.clone(),
        vec![identified(
            "acct_purchase_duplicate",
            "import_user_a",
            "workspace_a",
        )],
    ))
    .await
    .unwrap();
    let preserved = view(&db.pool, "acct_purchase_import_a").await;
    assert_eq!(preserved.amount_cny.as_deref(), Some("50.1250000000"));
    assert_eq!(
        preserved.sale_price_cny_per_usd.as_deref(),
        Some("0.4000000000")
    );
    assert_eq!(preserved.profit_cny.as_deref(), Some("-46.13"));
    assert_eq!(preserved.usage_usd, "10.0000000000");
    settings.purchase_cost = Some(AccountPurchaseUpdate {
        amount_cny: Some(Some("60".into())),
        sale_price_cny_per_usd: None,
        cycle_start: None,
    });
    assert!(
        repo.import_provider_accounts(import(
            settings.clone(),
            vec![
                identified("acct_purchase_duplicate", "import_user_a", "workspace_a"),
                account("acct_purchase_unverified_import", "unverified_import"),
            ]
        ))
        .await
        .is_err()
    );
    assert_eq!(view(&db.pool, "acct_purchase_import_a").await, preserved);
    assert!(
        repo.load_provider_account("acct_purchase_unverified_import")
            .await
            .unwrap()
            .is_none()
    );
    repo.import_provider_accounts(import(
        settings,
        vec![
            identified("acct_purchase_duplicate", "import_user_a", "workspace_a"),
            identified(
                "acct_purchase_duplicate_again",
                "import_user_a",
                "workspace_a",
            ),
        ],
    ))
    .await
    .unwrap();
    assert_eq!(
        view(&db.pool, "acct_purchase_import_a")
            .await
            .amount_cny
            .as_deref(),
        Some("60.0000000000")
    );
    assert_eq!(
        view(&db.pool, "acct_purchase_import_a").await.usage_usd,
        "10.0000000000"
    );
    assert_eq!(view(&db.pool, "acct_purchase_peer").await, peer);
    assert_eq!(
        view(&db.pool, "acct_purchase_import_a")
            .await
            .profit_cny
            .as_deref(),
        Some("-56.00")
    );
    db.close().await;
}

async fn view(pool: &sqlx::PgPool, id: &str) -> AccountPurchaseView {
    admin_account_store(pool)
        .load_account_purchase_costs(&[id.into()])
        .await
        .unwrap()
        .remove(id)
        .unwrap()
}

async fn usage(
    pool: &sqlx::PgPool,
    request: &str,
    id: &str,
    amount: &str,
    at: chrono::DateTime<Utc>,
) {
    seed_model_request(
        pool,
        ModelRequestSeed {
            request_id: request,
            account_id: id,
            provider_kind: "openai",
            model: "model-purchase",
            total_tokens: 10,
            cost_amount: amount,
            started_at: at,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn purchase_cost_survives_reimport_delete_quota_reset_and_log_cleanup() {
    let Some(db) = TestDatabase::create("purchase_continuity").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    repo.insert_provider_account(identified(
        "acct_purchase_old",
        "purchase_user",
        "workspace_one",
    ))
    .await
    .unwrap();
    let store = admin_account_store(&db.pool);
    store
        .batch_update_accounts(
            patch(&["acct_purchase_old"], Some("50"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    usage(
        &db.pool,
        "purchase_request",
        "acct_purchase_old",
        "200",
        Utc::now(),
    )
    .await;
    let before = view(&db.pool, "acct_purchase_old").await;
    assert_eq!(before.usage_usd, "200.0000000000");
    assert!(
        before
            .breakeven_cny_per_usd
            .as_deref()
            .unwrap()
            .starts_with("0.25")
    );
    let imported = repo
        .import_provider_accounts(ImportProviderAccounts {
            settings: None,
            outbound_proxy: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![identified(
                "acct_purchase_candidate",
                "purchase_user",
                "workspace_one",
            )],
            audit: audit("purchase_import", "import", "acct_purchase_old"),
        })
        .await
        .unwrap();
    assert_eq!(imported.account_ids, ["acct_purchase_old"]);
    assert_eq!(view(&db.pool, "acct_purchase_old").await, before);
    sqlx::query("update provider_accounts set provider_quota_json=null,quota_reset_at=null where id='acct_purchase_old'").execute(&db.pool).await.unwrap();
    repo.delete_provider_accounts_admin(DeleteProviderAccounts {
        delete_relogin: false,
        scope: ProviderAccountAdminScope {
            provider_kind: "openai".into(),
        },
        account_ids: vec!["acct_purchase_old".into()],
        audit: audit("purchase_delete", "delete", "acct_purchase_old"),
    })
    .await
    .unwrap();
    repo.insert_provider_account(identified(
        "acct_purchase_readded",
        "purchase_user",
        "workspace_one",
    ))
    .await
    .unwrap();
    assert_eq!(view(&db.pool, "acct_purchase_readded").await, before);
    sqlx::query("delete from model_requests")
        .execute(&db.pool)
        .await
        .unwrap();
    usage(
        &db.pool,
        "purchase_request",
        "acct_purchase_readded",
        "200",
        Utc::now(),
    )
    .await;
    assert_eq!(view(&db.pool, "acct_purchase_readded").await, before);
    usage(
        &db.pool,
        "purchase_new",
        "acct_purchase_readded",
        "5",
        Utc::now(),
    )
    .await;
    assert_eq!(
        view(&db.pool, "acct_purchase_readded").await.usage_usd,
        "205.0000000000"
    );
    store
        .batch_update_accounts(
            patch(&["acct_purchase_readded"], None, None),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    let cleared = view(&db.pool, "acct_purchase_readded").await;
    assert!(cleared.amount_cny.is_none());
    assert!(cleared.breakeven_cny_per_usd.is_none());
    assert_eq!(cleared.usage_usd, "205.0000000000");
    store
        .batch_update_accounts(
            patch(&["acct_purchase_readded"], Some("0"), None),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    let free = view(&db.pool, "acct_purchase_readded").await;
    assert_eq!(free.cycle_anchor, Some(month_start()));
    assert!(free.breakeven_cny_per_usd.unwrap().parse::<f64>().unwrap() == 0.0);
    db.close().await;
}

#[tokio::test]
async fn purchase_months_clamp_without_drifting_and_exclude_prior_cycles() {
    let Some(db) = TestDatabase::create("purchase_months").await else {
        return;
    };
    for (anchor, today, start, end) in [
        ("2026-01-31", "2026-02-28", "2026-02-28", "2026-03-31"),
        ("2026-01-31", "2026-03-30", "2026-02-28", "2026-03-31"),
        ("2026-01-31", "2026-03-31", "2026-03-31", "2026-04-30"),
        ("2024-01-31", "2024-02-29", "2024-02-29", "2024-03-31"),
        ("2025-12-30", "2026-01-30", "2026-01-30", "2026-02-28"),
    ] {
        let result: (String,String)=sqlx::query_as("select period_start::text,period_end::text from account_purchase_period($1::text::date,$2::text::date)")
            .bind(anchor).bind(today).fetch_one(&db.pool).await.unwrap();
        assert_eq!(result, (start.into(), end.into()));
    }
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    repo.insert_provider_account(identified(
        "acct_purchase_month",
        "month_user",
        "workspace_one",
    ))
    .await
    .unwrap();
    admin_account_store(&db.pool)
        .batch_update_accounts(
            patch(&["acct_purchase_month"], Some("10"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    let boundary = month_start().and_hms_opt(0, 0, 0).unwrap().and_utc() - TimeDelta::hours(8);
    usage(
        &db.pool,
        "purchase_prior",
        "acct_purchase_month",
        "100",
        boundary - TimeDelta::seconds(1),
    )
    .await;
    usage(
        &db.pool,
        "purchase_current",
        "acct_purchase_month",
        "20",
        boundary,
    )
    .await;
    assert_eq!(
        view(&db.pool, "acct_purchase_month").await.usage_usd,
        "20.0000000000"
    );
    db.close().await;
}

#[tokio::test]
async fn purchase_batch_is_atomic_and_does_not_mutate_account_configuration() {
    let Some(db) = TestDatabase::create("purchase_atomic").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    repo.insert_provider_account(identified("acct_purchase_a", "same_user", "workspace_a"))
        .await
        .unwrap();
    repo.insert_provider_account(identified("acct_purchase_b", "same_user", "workspace_b"))
        .await
        .unwrap();
    repo.insert_provider_account(account("acct_purchase_unverified", "unknown_user"))
        .await
        .unwrap();
    let before: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a)-'updated_at' from provider_accounts a order by id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    let store = admin_account_store(&db.pool);
    store
        .batch_update_accounts(
            patch(
                &["acct_purchase_a", "acct_purchase_b"],
                Some("50"),
                Some(month_start()),
            ),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    assert!(
        store
            .batch_update_accounts(
                patch(
                    &["acct_purchase_a", "acct_purchase_unverified"],
                    Some("999"),
                    None
                ),
                Default::default(),
                &context()
            )
            .await
            .is_err()
    );
    assert_eq!(
        view(&db.pool, "acct_purchase_a")
            .await
            .amount_cny
            .as_deref(),
        Some("50.0000000000")
    );
    let after: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a)-'updated_at' from provider_accounts a order by id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    usage(
        &db.pool,
        "purchase_a_usage",
        "acct_purchase_a",
        "200",
        Utc::now(),
    )
    .await;
    assert_eq!(view(&db.pool, "acct_purchase_b").await.usage_usd, "0");
    assert!(
        view(&db.pool, "acct_purchase_b")
            .await
            .breakeven_cny_per_usd
            .is_none()
    );
    let mut sale = patch(&["acct_purchase_a", "acct_purchase_b"], None, None);
    sale.purchase_cost = Some(AccountPurchaseUpdate {
        amount_cny: None,
        sale_price_cny_per_usd: Some(Some("0.40".into())),
        cycle_start: None,
    });
    store
        .batch_update_accounts(sale, Default::default(), &context())
        .await
        .unwrap();
    let a = view(&db.pool, "acct_purchase_a").await;
    assert_eq!(a.amount_cny.as_deref(), Some("50.0000000000"));
    assert_eq!(a.cycle_anchor, Some(month_start()));
    assert_eq!(a.profit_cny.as_deref(), Some("30.00"));
    assert_eq!(view(&db.pool, "acct_purchase_b").await.profit_cny, None);
    for (price, profit) in [("0.25", "0.00"), ("0", "-50.00"), ("0.250025", "0.01")] {
        let mut update = patch(&["acct_purchase_a"], None, None);
        update.purchase_cost = Some(AccountPurchaseUpdate {
            amount_cny: None,
            sale_price_cny_per_usd: Some(Some(price.into())),
            cycle_start: None,
        });
        store
            .batch_update_accounts(update, Default::default(), &context())
            .await
            .unwrap();
        assert_eq!(
            view(&db.pool, "acct_purchase_a")
                .await
                .profit_cny
                .as_deref(),
            Some(profit)
        );
    }
    let mut clear = patch(&["acct_purchase_a"], None, None);
    clear.purchase_cost = Some(AccountPurchaseUpdate {
        amount_cny: None,
        sale_price_cny_per_usd: Some(None),
        cycle_start: None,
    });
    store
        .batch_update_accounts(clear, Default::default(), &context())
        .await
        .unwrap();
    let cleared = view(&db.pool, "acct_purchase_a").await;
    assert_eq!(cleared.sale_price_cny_per_usd, None);
    assert_eq!(cleared.profit_cny, None);
    assert_eq!(cleared.amount_cny, a.amount_cny);
    assert_eq!(cleared.usage_usd, a.usage_usd);
    assert_eq!(
        view(&db.pool, "acct_purchase_b")
            .await
            .sale_price_cny_per_usd,
        a.sale_price_cny_per_usd
    );
    db.close().await;
}

#[tokio::test]
async fn purchase_usage_is_exact_under_concurrent_requests_and_rollback() {
    let Some(db) = TestDatabase::create("purchase_concurrent").await else {
        return;
    };
    PgProviderAccountRepository::new(db.pool.clone())
        .insert_provider_account(identified(
            "acct_purchase_parallel",
            "parallel_user",
            "workspace_one",
        ))
        .await
        .unwrap();
    admin_account_store(&db.pool)
        .batch_update_accounts(
            patch(&["acct_purchase_parallel"], Some("1"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    futures::future::join_all((0..20).map(|i| {
        let pool = db.pool.clone();
        async move {
            usage(
                &pool,
                &format!("purchase_parallel_{i}"),
                "acct_purchase_parallel",
                "0.1",
                Utc::now(),
            )
            .await;
        }
    }))
    .await;
    assert_eq!(
        view(&db.pool, "acct_purchase_parallel").await.usage_usd,
        "2.0000000000"
    );
    usage(
        &db.pool,
        "purchase_rollback_source",
        "acct_purchase_parallel",
        "1",
        Utc::now(),
    )
    .await;
    sqlx::query("update model_requests set outcome='failed',downstream_committed_at=null where id='purchase_rollback_source'")
        .execute(&db.pool).await.unwrap();
    sqlx::query(
        "delete from account_cumulative_cost_entries where request_id='purchase_rollback_source'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query("update model_requests set outcome='succeeded',downstream_committed_at=now(),cost_amount=10 where id='purchase_rollback_source'")
        .execute(&mut *tx).await.unwrap();
    let during: String =
        sqlx::query_scalar("select sum(amount_usd)::text from account_purchase_daily_usage")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(
        during, "13.0000000000",
        "the transaction must actually write a daily cost before rollback"
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        view(&db.pool, "acct_purchase_parallel").await.usage_usd,
        "3.0000000000"
    );
    db.close().await;
}

#[tokio::test]
async fn purchase_inflight_snapshot_survives_workspace_change_and_deleted_account() {
    let Some(db) = TestDatabase::create("purchase_snapshot").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    repo.insert_provider_account(identified(
        "acct_purchase_inflight",
        "snapshot_user",
        "workspace_a",
    ))
    .await
    .unwrap();
    admin_account_store(&db.pool)
        .batch_update_accounts(
            patch(&["acct_purchase_inflight"], Some("50"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    usage(
        &db.pool,
        "purchase_inflight",
        "acct_purchase_inflight",
        "0",
        Utc::now(),
    )
    .await;
    // Reuse the complete synthetic row as a selected, not-yet-billed request.
    sqlx::query("update model_requests set outcome='failed',downstream_committed_at=null where id='purchase_inflight'")
        .execute(&db.pool).await.unwrap();
    sqlx::query("delete from account_cumulative_cost_entries where request_id='purchase_inflight'")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("update provider_accounts set upstream_account_id='workspace_b' where id='acct_purchase_inflight'")
        .execute(&db.pool).await.unwrap();
    repo.insert_provider_account(identified(
        "acct_purchase_original",
        "snapshot_user",
        "workspace_a",
    ))
    .await
    .unwrap();
    sqlx::query("delete from provider_accounts where id='acct_purchase_inflight'")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("update model_requests set provider_account_ref=provider_account_ref,outcome='succeeded',downstream_committed_at=now(),cost_amount=25 where id='purchase_inflight'")
        .execute(&db.pool).await.unwrap();
    assert_eq!(
        view(&db.pool, "acct_purchase_original").await.usage_usd,
        "25.0000000000"
    );
    assert_eq!(
        view(&db.pool, "acct_purchase_inflight").await.amount_cny,
        None
    );
    assert_eq!(
        view(&db.pool, "acct_purchase_inflight").await.usage_usd,
        "0"
    );
    db.close().await;
}

#[tokio::test]
async fn purchase_upgrade_does_not_assign_an_old_workspace_history_to_a_new_one() {
    let old = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 57)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("purchase_upgrade_identity", &old).await
    else {
        return;
    };
    insert_historical_account(
        &db,
        identified("acct_purchase_rotated", "rotated_user", "workspace_old"),
    )
    .await
    .unwrap();
    usage(
        &db.pool,
        "purchase_old_workspace",
        "acct_purchase_rotated",
        "100",
        Utc::now() - TimeDelta::hours(2),
    )
    .await;
    sqlx::query("update provider_accounts set upstream_account_id='workspace_new',credential_revision=2,credential_observed_at=now()-interval '1 hour',updated_at=now() where id='acct_purchase_rotated'")
        .execute(&db.pool).await.unwrap();
    usage(
        &db.pool,
        "purchase_between_observation_and_commit",
        "acct_purchase_rotated",
        "100",
        Utc::now() - TimeDelta::minutes(30),
    )
    .await;
    usage(
        &db.pool,
        "purchase_new_workspace",
        "acct_purchase_rotated",
        "5",
        Utc::now(),
    )
    .await;
    super::super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    admin_account_store(&db.pool)
        .batch_update_accounts(
            patch(&["acct_purchase_rotated"], Some("50"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    let result = view(&db.pool, "acct_purchase_rotated").await;
    assert_eq!(result.usage_usd, "5.0000000000");
    assert!(!result.history_complete);
    db.close().await;
}

#[tokio::test]
async fn purchase_new_attempt_snapshots_new_workspace_even_when_local_id_is_unchanged() {
    let Some(db) = TestDatabase::create("purchase_retry_identity").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    repo.insert_provider_account(identified(
        "acct_purchase_retry",
        "retry_user",
        "workspace_before",
    ))
    .await
    .unwrap();
    let store = admin_account_store(&db.pool);
    store
        .batch_update_accounts(
            patch(&["acct_purchase_retry"], Some("50"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    usage(
        &db.pool,
        "purchase_retry",
        "acct_purchase_retry",
        "0",
        Utc::now(),
    )
    .await;
    sqlx::query("update model_requests set outcome='failed',downstream_committed_at=null where id='purchase_retry'").execute(&db.pool).await.unwrap();
    sqlx::query("delete from account_cumulative_cost_entries where request_id='purchase_retry'")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("update provider_accounts set upstream_account_id='workspace_after' where id='acct_purchase_retry'").execute(&db.pool).await.unwrap();
    repo.insert_provider_account(identified(
        "acct_purchase_before",
        "retry_user",
        "workspace_before",
    ))
    .await
    .unwrap();
    store
        .batch_update_accounts(
            patch(&["acct_purchase_retry"], Some("50"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    sqlx::query("update model_requests set provider_account_ref=provider_account_ref,attempt_count=2 where id='purchase_retry'").execute(&db.pool).await.unwrap();
    sqlx::query("update model_requests set outcome='succeeded',downstream_committed_at=now(),cost_amount=25 where id='purchase_retry'").execute(&db.pool).await.unwrap();
    assert_eq!(
        view(&db.pool, "acct_purchase_retry").await.usage_usd,
        "25.0000000000"
    );
    assert_eq!(
        view(&db.pool, "acct_purchase_before").await.usage_usd,
        "0.0000000000"
    );
    db.close().await;
}

#[tokio::test]
async fn purchase_late_identity_does_not_claim_unknown_history_is_complete() {
    let Some(db) = TestDatabase::create("purchase_late_identity").await else {
        return;
    };
    PgProviderAccountRepository::new(db.pool.clone())
        .insert_provider_account(account("acct_purchase_unknown", "later_user"))
        .await
        .unwrap();
    usage(
        &db.pool,
        "purchase_unidentified_usage",
        "acct_purchase_unknown",
        "10",
        Utc::now(),
    )
    .await;
    sqlx::query("update provider_accounts set upstream_account_id='workspace_verified' where id='acct_purchase_unknown'")
        .execute(&db.pool).await.unwrap();
    admin_account_store(&db.pool)
        .batch_update_accounts(
            patch(&["acct_purchase_unknown"], Some("50"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    let result = view(&db.pool, "acct_purchase_unknown").await;
    assert_eq!(result.usage_usd, "0");
    assert!(!result.history_complete);
    usage(
        &db.pool,
        "purchase_identified_usage",
        "acct_purchase_unknown",
        "2",
        Utc::now(),
    )
    .await;
    assert_eq!(
        view(&db.pool, "acct_purchase_unknown").await.usage_usd,
        "2.0000000000"
    );
    db.close().await;
}

#[tokio::test]
async fn purchase_upgrade_backfills_only_proven_history_and_marks_missing_records() {
    let old = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 57)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("purchase_upgrade", &old).await else {
        return;
    };
    insert_historical_account(
        &db,
        identified("acct_purchase_legacy", "legacy_user", "workspace_one"),
    )
    .await
    .unwrap();
    usage(
        &db.pool,
        "purchase_kept",
        "acct_purchase_legacy",
        "20",
        Utc::now(),
    )
    .await;
    usage(
        &db.pool,
        "purchase_pruned",
        "acct_purchase_legacy",
        "100",
        Utc::now(),
    )
    .await;
    sqlx::query("delete from model_requests where id='purchase_pruned'")
        .execute(&db.pool)
        .await
        .unwrap();
    super::super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    admin_account_store(&db.pool)
        .batch_update_accounts(
            patch(&["acct_purchase_legacy"], Some("50"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    let result = view(&db.pool, "acct_purchase_legacy").await;
    assert_eq!(result.usage_usd, "20.0000000000");
    assert!(!result.history_complete);
    assert!(result.history_complete_from.is_some());
    sqlx::query("delete from model_requests where id='purchase_kept'")
        .execute(&db.pool)
        .await
        .unwrap();
    usage(
        &db.pool,
        "purchase_kept",
        "acct_purchase_legacy",
        "20",
        Utc::now(),
    )
    .await;
    assert_eq!(
        view(&db.pool, "acct_purchase_legacy").await.usage_usd,
        "20.0000000000"
    );
    db.close().await;
}

fn google_account(id: &str, subject: Option<&str>) -> NewProviderAccount {
    let mut value = account(id, "google-subject-fixture");
    value.provider_kind = "antigravity".into();
    value.upstream_user_id = subject.map(str::to_owned);
    value.upstream_account_id = None;
    value
}

#[tokio::test]
async fn google_purchase_import_uses_verified_subject_without_codex_workspace() {
    use gateway_admin::model::accounts::AccountImportSettings;
    let Some(db) = TestDatabase::create("google_purchase_import").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    let settings = AccountImportSettings {
        platform_icon: None,
        credential_proxy_id: None,
        template_proxy_mode: None,
        purchase_cost: Some(AccountPurchaseUpdate {
            amount_cny: Some(Some("50.125".into())),
            sale_price_cny_per_usd: Some(Some("0.40".into())),
            cycle_start: Some(month_start()),
        }),
        clear_outbound_proxy: false,
        egress_mode: None,
        custom_name: None,
        enabled: true,
        turn_state_injection_enabled: None,
        request_proxy_source: None,
        rpm_limit: None,
        concurrency_limit: Some(None),
        weight: Some(gateway_core::account::AccountWeight::DEFAULT),
        model_access: None,
        group_ids: vec![],
    };
    let import = |accounts| ImportProviderAccounts {
        settings: Some(settings.clone()),
        accounts,
        outbound_proxy: None,
        scope: ProviderAccountAdminScope {
            provider_kind: "antigravity".into(),
        },
        audit: audit(
            &format!("google_purchase_{}", uuid::Uuid::new_v4().simple()),
            "import",
            "provider_accounts",
        ),
    };
    let result = repo
        .import_provider_accounts(import(vec![google_account(
            "acct_google_cost",
            Some("google-subject-a"),
        )]))
        .await
        .unwrap();
    let id = &result.account_ids[0];
    assert_eq!(
        view(&db.pool, id).await.amount_cny.as_deref(),
        Some("50.1250000000")
    );
    assert_eq!(
        repo.load_provider_account(id)
            .await
            .unwrap()
            .unwrap()
            .summary
            .upstream_account_id,
        None
    );
    let identity: i64 = sqlx::query_scalar(
        "select identity_id from account_purchase_bindings where provider_account_ref=$1",
    )
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(
        repo.import_provider_accounts(import(vec![google_account("acct_google_unknown", None)]))
            .await
            .is_err()
    );
    assert!(
        repo.load_provider_account("acct_google_unknown")
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("delete from provider_accounts where id=$1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    repo.insert_provider_account(google_account(
        "acct_google_again",
        Some("google-subject-a"),
    ))
    .await
    .unwrap();
    let rebound: i64 = sqlx::query_scalar("select identity_id from account_purchase_bindings where provider_account_ref='acct_google_again'").fetch_one(&db.pool).await.unwrap();
    assert_eq!(identity, rebound);
    assert_eq!(
        view(&db.pool, "acct_google_again")
            .await
            .amount_cny
            .as_deref(),
        Some("50.1250000000")
    );
    // Identical email is not a verified identity and must not merge purchase ledgers.
    repo.insert_provider_account(google_account(
        "acct_google_other",
        Some("google-subject-b"),
    ))
    .await
    .unwrap();
    assert!(
        view(&db.pool, "acct_google_other")
            .await
            .amount_cny
            .is_none()
    );
    db.close().await;
}

#[tokio::test]
async fn siwc_purchase_upgrade_preserves_history_and_isolates_authentication_kinds() {
    let through = |version| sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version <= version)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("siwc_purchase_upgrade", &through(117)).await
    else {
        return;
    };
    let id = "acct_siwc_existing";
    let subject = "siwc-existing";
    insert_historical_account(&db, siwc_account(id, subject))
        .await
        .unwrap();
    insert_historical_account(&db, identified("acct_oauth_peer", subject, "workspace"))
        .await
        .unwrap();
    insert_historical_account(&db, google_account("acct_google_peer", Some(subject)))
        .await
        .unwrap();
    let store = admin_account_store(&db.pool);
    let peers_set = sqlx::query("update account_purchase_identities set monthly_cost_cny=40,
        cycle_anchor=$1, sale_price_cny_per_usd=0.40 where id in (select identity_id from
        account_purchase_bindings where provider_account_ref in ('acct_oauth_peer','acct_google_peer'))")
        .bind(month_start()).execute(&db.pool).await.unwrap();
    assert_eq!(peers_set.rows_affected(), 2);
    usage(&db.pool, "oauth_prior", "acct_oauth_peer", "10", Utc::now()).await;
    usage(&db.pool, "siwc_prior", id, "15", Utc::now()).await;
    let peers = ["acct_oauth_peer".to_owned(), "acct_google_peer".to_owned()];
    let original = store.load_account_purchase_costs(&peers).await.unwrap();
    assert_eq!(original.len(), 2);
    assert_eq!(
        original["acct_oauth_peer"].profit_cny.as_deref(),
        Some("-36.00")
    );
    assert_eq!(original["acct_google_peer"].profit_cny, None);
    through(120).run(&db.pool).await.unwrap();
    assert!(
        store
            .load_account_purchase_costs(&[id.to_owned()])
            .await
            .unwrap()
            .is_empty()
    );
    through(121).run(&db.pool).await.unwrap();
    through(121).run(&db.pool).await.unwrap();
    let bound = sqlx::query(
        "update account_purchase_identities set monthly_cost_cny=25,
        cycle_anchor=$1 where id=(select identity_id from account_purchase_bindings
        where provider_account_ref=$2)",
    )
    .bind(month_start())
    .bind(id)
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(bound.rows_affected(), 1);
    let upstream_account_id: Option<String> =
        sqlx::query_scalar("select upstream_account_id from provider_accounts where id=$1")
            .bind(id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(upstream_account_id.is_none());
    let before = view(&db.pool, id).await;
    assert_eq!(before.usage_usd, "0");
    assert_eq!(before.sale_price_cny_per_usd, None);
    assert!(!before.history_complete);
    usage(&db.pool, "siwc_new", id, "3", Utc::now()).await;
    let after = view(&db.pool, id).await;
    assert_eq!(after.usage_usd, "3.0000000000");
    assert_eq!(after.amount_cny.as_deref(), Some("25.0000000000"));
    assert_eq!(
        store.load_account_purchase_costs(&peers).await.unwrap(),
        original
    );
    sqlx::query("update provider_accounts set authentication_kind='oauth' where id=$1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        store
            .load_account_purchase_costs(&[id.to_owned()])
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query("delete from provider_accounts where id=$1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    insert_historical_account(&db, siwc_account("acct_siwc_again", subject))
        .await
        .unwrap();
    assert_eq!(view(&db.pool, "acct_siwc_again").await, after);
    let group = "grp_00000000000000000000000000000abc";
    sqlx::query("insert into account_groups (id,name,color,created_at,updated_at) values ($1,'Archived','#112233FF',now(),now())")
        .bind(group).execute(&db.pool).await.unwrap();
    sqlx::query("insert into client_api_keys(id,name,key,created_at,updated_at) values ('key_upgrade','Upgrade fixture',$1,now(),now())")
        .bind(format!("sk_{}", "u".repeat(43))).execute(&db.pool).await.unwrap();
    sqlx::query("insert into client_api_key_groups(client_api_key_id,account_group_id,created_at) values ('key_upgrade',$1,now())")
        .bind(group).execute(&db.pool).await.unwrap();
    sqlx::query("insert into account_group_accounts (account_group_id,provider_account_id,created_at) values ($1,'acct_siwc_again',now())")
        .bind(group).execute(&db.pool).await.unwrap();
    sqlx::query("insert into account_schedules (account_id, shifts) values ('acct_siwc_again','[]'), ('acct_oauth_peer','[]')")
        .execute(&db.pool).await.unwrap();
    let revision = sqlx::query_scalar::<_, i64>("select config_revision from runtime_settings")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    through(122).run(&db.pool).await.unwrap();
    through(122).run(&db.pool).await.unwrap();
    let archived = sqlx::query_scalar::<_,bool>(
        "select account->>'authentication_kind'='siwc'
             and memberships->0->>'account_group_id'=$1 and schedule->>'account_id'=account_id
             and exists (select 1 from account_groups where id=$1)
             and exists (select 1 from client_api_key_groups where client_api_key_id='key_upgrade' and account_group_id=$1)
             and not exists (select 1 from account_group_accounts where account_group_id=$1)
             and not exists (select 1 from provider_accounts where authentication_kind='siwc')
             and exists (select 1 from account_schedules where account_id='acct_oauth_peer')
             and exists (select 1 from account_purchase_bindings where provider_account_ref=account_id)
             and (select config_revision from runtime_settings)=$2
           from retired_openai_siwc_accounts where account_id='acct_siwc_again'"
    ).bind(group).bind(revision+1).fetch_one(&db.pool).await.unwrap();
    assert!(archived);
    assert_eq!(
        store.load_account_purchase_costs(&peers).await.unwrap(),
        original
    );
    assert!(
        insert_historical_account(&db, siwc_account("acct_retired", subject))
            .await
            .unwrap_err()
            .as_database_error()
            .is_some_and(|error| error.is_check_violation())
    );
    db.close().await;
}

#[tokio::test]
async fn google_purchase_upgrade_binds_existing_accounts_and_preserves_codex_ledgers() {
    let old = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 108)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("google_purchase_upgrade", &old).await else {
        return;
    };
    insert_historical_account(
        &db,
        identified("acct_codex_existing", "codex-subject", "workspace-a"),
    )
    .await
    .unwrap();
    insert_historical_account(
        &db,
        google_account("acct_google_existing", Some("google-existing")),
    )
    .await
    .unwrap();
    insert_historical_account(&db, google_account("acct_google_unverified", None))
        .await
        .unwrap();
    // Seed the historical schema directly: the current store requires migration 0117.
    sqlx::query("update account_purchase_identities set monthly_cost_cny=70, cycle_anchor=$1 where provider_kind='openai'")
        .bind(month_start())
        .execute(&db.pool)
        .await
        .unwrap();
    usage(
        &db.pool,
        "codex_upgrade_usage",
        "acct_codex_existing",
        "10",
        Utc::now(),
    )
    .await;
    usage(
        &db.pool,
        "google_upgrade_usage",
        "acct_google_existing",
        "5",
        Utc::now(),
    )
    .await;
    let ledger =
        "select to_jsonb(d) from account_purchase_daily_usage d order by identity_id,usage_date";
    let codex_before: Vec<serde_json::Value> = sqlx::query_scalar(ledger)
        .fetch_all(&db.pool)
        .await
        .unwrap();
    let accounts_before: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    let identity_before: Vec<serde_json::Value> = sqlx::query_scalar("select to_jsonb(p) from account_purchase_identities p where provider_kind='openai' order by id").fetch_all(&db.pool).await.unwrap();
    // Verify the historical migration without applying unrelated later schemas.
    let target = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version <= 108)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    target.run(&db.pool).await.unwrap();
    let codex_after: Vec<serde_json::Value> = sqlx::query_scalar(ledger)
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(codex_after, codex_before);
    let accounts_after: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a order by id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    let identity_after: Vec<serde_json::Value> = sqlx::query_scalar("select to_jsonb(p) from account_purchase_identities p where provider_kind='openai' order by id").fetch_all(&db.pool).await.unwrap();
    assert_eq!(accounts_before, accounts_after);
    assert_eq!(identity_before, identity_after);
    super::super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    let codex = view(&db.pool, "acct_codex_existing").await;
    assert_eq!(codex.amount_cny.as_deref(), Some("70.0000000000"));
    assert_eq!(codex.usage_usd, "10.0000000000");
    assert_eq!(codex.sale_price_cny_per_usd, None);
    assert_eq!(codex.profit_cny, None);
    let store = admin_account_store(&db.pool);
    store
        .batch_update_accounts(
            patch(&["acct_google_existing"], Some("30"), Some(month_start())),
            Default::default(),
            &context(),
        )
        .await
        .unwrap();
    let google = view(&db.pool, "acct_google_existing").await;
    assert_eq!(google.amount_cny.as_deref(), Some("30.0000000000"));
    assert_eq!(
        google.usage_usd, "0",
        "unknown historical request identities must not be fabricated"
    );
    let incomplete: bool = sqlx::query_scalar("select history_complete_from is not null from account_purchase_identities where provider_kind='antigravity' and upstream_user_id='google-existing'").fetch_one(&db.pool).await.unwrap();
    assert!(incomplete);
    assert!(
        store
            .batch_update_accounts(
                patch(&["acct_google_unverified"], Some("30"), None),
                Default::default(),
                &context()
            )
            .await
            .is_err()
    );
    let unknown_snapshot: Option<i64> = sqlx::query_scalar(
        "select purchase_identity_id from model_requests where id='google_upgrade_usage'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(unknown_snapshot.is_none());
    db.close().await;
}
