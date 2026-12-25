use super::*;

#[tokio::test]
async fn credential_export_checks_selected_scopes_and_audits_every_existing_account() {
    use gateway_admin::ports::store::AdminStoreErrorKind;

    let Some(db) = TestDatabase::create("account_export").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    let store = admin_account_store(&db.pool);
    let provider = ProviderKind::new("openai").unwrap();
    let ids = ["acct_b", "acct_a"].map(|id| ProviderAccountId::new(id).unwrap());
    for id in &ids {
        repository
            .insert_provider_account(account(id.as_str(), id.as_str()))
            .await
            .unwrap();
    }
    let scopes = store.credential_export_scopes(&ids).await.unwrap();
    let selected = ids.clone().map(|id| {
        let scope = &scopes[id.as_str()];
        assert_eq!(scope.provider_kind, provider);
        (id, scope.authentication_kind.clone())
    });
    let inputs = store
        .load_credentials_for_export(&provider, &selected)
        .await
        .unwrap();
    assert_eq!(
        inputs
            .iter()
            .map(|input| input.account.id.as_str())
            .collect::<Vec<_>>(),
        ["acct_b", "acct_a"]
    );

    let mut stale = selected.clone();
    stale[0].1 = "api_key".to_string();
    assert_eq!(
        store
            .load_credentials_for_export(&provider, &stale)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::NotFound
    );
    assert_eq!(
        store
            .load_credentials_for_export(&ProviderKind::new("other").unwrap(), &selected)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::NotFound
    );

    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "audit_batch_export".into(),
    };
    store
        .record_credential_export(&ids, &context)
        .await
        .unwrap();
    let rows: Vec<(String,i64)> = sqlx::query_as("select entity_ref, config_revision from admin_audit_events where admin_request_id=$1 and action='export_credentials' order by entity_ref")
        .bind(&context.request_id).fetch_all(&db.pool).await.unwrap();
    let revision = i64::try_from(current_revision(&db.pool).await).unwrap();
    assert_eq!(
        rows,
        [("acct_a".into(), revision), ("acct_b".into(), revision)]
    );

    // Provider 准备好导出文档后账号被删，整批审计失败
    sqlx::query("delete from provider_accounts where id=$1")
        .bind(ids[0].as_str())
        .execute(&db.pool)
        .await
        .unwrap();
    let context = MutationContext {
        request_id: "audit_deleted_export".into(),
        ..context
    };
    assert_eq!(
        store
            .record_credential_export(&ids, &context)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::NotFound
    );
    assert_eq!(audit_count(&db.pool, &context.request_id).await, 0);
    db.close().await;
}

#[tokio::test]
async fn quota_deadline_agrees_across_account_filters_summary_and_detail() {
    let Some(database) = TestDatabase::create("quota_deadline").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let store = admin_account_store(&database.pool);
    let now = SystemTime::now();
    let observed = now - Duration::from_secs(300);
    let id = "acct_quota_window";
    repository
        .insert_provider_account(account(id, id))
        .await
        .unwrap();
    for (deadline, status) in [
        (now + Duration::from_secs(60), AccountStatus::QuotaExhausted),
        (now, AccountStatus::Normal),
    ] {
        repository
            .apply_quota_access(QuotaAccessChange {
                account_id: ProviderAccountId::new(id).unwrap(),
                expected_revision: CredentialRevision::new(1).unwrap(),
                state: QuotaState::exhausted(QuotaEvidence::UsageLimitReached, observed, None)
                    .with_exhaustion_deadline(Some(deadline)),
            })
            .await
            .unwrap();
        let page = store
            .list_accounts(
                AccountListQuery {
                    page: 1,
                    page_size: PageSize::new(20).unwrap(),
                    provider_kind: None,
                    group_filter: None,
                    search: None,
                    status: Some(status),
                    sort: Vec::new(),
                    plan_type: None,
                },
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(
            page.summary.normal,
            u64::from(status == AccountStatus::Normal)
        );
        assert_eq!(
            page.summary.quota_exhausted,
            u64::from(status == AccountStatus::QuotaExhausted)
        );
        assert_eq!(page.items[0].projection.status, status);
        let detail = store
            .load_account(id, Default::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.projection.status, status);
        assert!(detail.account.quota.is_exhausted());
        assert!(detail.account.quota.reset_at().is_none());
    }
    database.close().await;
}

#[tokio::test]
async fn registered_schedule_store_preserves_drafts_conflicts_and_runtime_snapshot() {
    use gateway_admin::model::account_schedules::{ScheduleChange, ScheduleQuery};
    use gateway_admin::ports::store::AdminStoreErrorKind;
    use gateway_store::postgres::{PgRuntimeSnapshotRepository, RuntimeSnapshotRepository};
    let Some((db, bundle)) = super::super::pricing::pricing_store("account_schedules").await else {
        return;
    };
    let schedules = bundle
        .admin_ports()
        .schedules()
        .expect("registered schedule store");
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    for id in ["acct_shift_a", "acct_shift_b", "acct_unscheduled"] {
        repository
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
    }
    let group = "grp_00000000000000000000000000000031";
    sqlx::query("insert into account_groups(id,name,color,created_at,updated_at) values($1,'Shift group','#2563EBFF',now(),now())")
        .bind(group)
        .execute(&db.pool)
        .await
        .unwrap();
    for id in ["acct_shift_a", "acct_shift_b"] {
        sqlx::query("insert into account_group_accounts(account_group_id,provider_account_id,created_at) values($1,$2,now())")
            .bind(group).bind(id).execute(&db.pool).await.unwrap();
    }
    let query = |targets: serde_json::Value| -> ScheduleQuery {
        serde_json::from_value(json!({
            "scope":"roster", "page":1, "pageSize":20, "summaryMinute":30, "targets":targets
        }))
        .unwrap()
    };
    let before = schedules.query(&query(json!([]))).await.unwrap();
    assert_eq!(before.total, 0);
    assert_eq!(before.summary.as_ref().unwrap().available, 3);
    let targets = json!([
        {"kind":"account","id":"acct_shift_a","action":{"set":[{"id":"00000000-0000-4000-8000-000000000001","start":1320,"end":120}]}},
        {"kind":"group","id":group,"action":{"set":[{"id":"00000000-0000-4000-8000-000000000002","start":600,"end":720}]}},
        {"kind":"account","id":"acct_shift_b","action":{"set":[]}}
    ]);
    let draft = schedules.query(&query(targets.clone())).await.unwrap();
    assert_eq!(draft.total, 3);
    let summary = draft.summary.unwrap();
    assert_eq!(
        (
            summary.target_count,
            summary.pool_count,
            summary.available,
            summary.visible,
            summary.current
        ),
        (3, 3, 2, 2, 1)
    );
    assert_eq!(
        schedules.query(&query(json!([]))).await.unwrap().total,
        0,
        "preview must not write"
    );
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "schedule-save".into(),
    };
    let change = |revision| -> ScheduleChange {
        serde_json::from_value(json!({"revision":revision,"targets":targets})).unwrap()
    };
    let saved = schedules
        .save(change(before.revision), &context)
        .await
        .unwrap();
    assert_eq!(
        schedules
            .save(change(before.revision), &context)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::StaleRevision
    );
    let page = schedules.query(&query(json!([]))).await.unwrap();
    assert_eq!(page.revision, saved.get());
    assert_eq!(page.total, 3);
    let snapshot = PgRuntimeSnapshotRepository::new(db.pool.clone())
        .load_runtime_snapshot()
        .await
        .unwrap();
    assert_eq!(snapshot.schedules.accounts["acct_shift_a"][0].start, 1320);
    assert!(snapshot.schedules.accounts["acct_shift_b"].is_empty());
    assert_eq!(snapshot.schedules.groups[group][0].end, 720);
    let mut filtered = query(json!([]));
    filtered.search = "Shift group".into();
    assert_eq!(
        schedules.query(&filtered).await.unwrap().total,
        3,
        "group name matches its accounts"
    );
    filtered.page = 4;
    assert!(schedules.query(&filtered).await.unwrap().items.is_empty());
    let missing = query(json!([{"kind":"account","id":"acct_deleted","action":{"set":[]}}]));
    assert_eq!(
        schedules.query(&missing).await.unwrap_err().kind(),
        AdminStoreErrorKind::StaleRevision
    );
    let clear =
        serde_json::from_value(json!({"revision":saved.get(),"clear":true,"targets":[]})).unwrap();
    schedules.save(clear, &context).await.unwrap();
    assert_eq!(schedules.query(&query(json!([]))).await.unwrap().total, 0);
    drop(schedules);
    drop(bundle);
    db.close().await;
}
