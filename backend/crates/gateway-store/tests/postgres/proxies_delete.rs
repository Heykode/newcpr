//! 代理删除必须按确认过的关联集合执行。

use gateway_admin::{
    model::{
        MutationActor, MutationContext,
        proxies::{DeleteProxy, NewProxy, ProxyRecord},
    },
    ports::{proxy::ProxyStore, store::AdminStoreErrorKind},
};
use gateway_core::account::OutboundProxy;
use gateway_store::postgres::{
    PgProviderAccountRepository, PgProxyRepository, ProviderAccountRepository,
};

use super::{TestDatabase, provider_accounts::account};

async fn create_proxy(
    proxies: &PgProxyRepository,
    name: &str,
    context: &MutationContext,
) -> ProxyRecord {
    proxies
        .create(
            NewProxy {
                auto_location: false,
                test: None,
                request_location: None,
                name: name.into(),
                proxy: OutboundProxy::parse(&format!("http://{name}.example:8080")).unwrap(),
            },
            context,
        )
        .await
        .unwrap()
        .record
}

#[tokio::test]
async fn changed_bindings_require_new_confirmation_even_at_the_same_count() {
    let Some(db) = TestDatabase::create("proxy_delete").await else {
        return;
    };
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "delete-preview".into(),
    };
    let proxies = PgProxyRepository::new(db.pool.clone());
    let accounts = PgProviderAccountRepository::new(db.pool.clone());
    for id in ["acct_a", "acct_b"] {
        accounts
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
    }
    let proxy = create_proxy(&proxies, "first", &context).await;
    let assign = |id: &'static str| {
        sqlx::query(
            "update provider_accounts set outbound_proxy_id=case when id=$1 then $2 end,
             outbound_proxy_url=case when id=$1 then $3 end",
        )
        .bind(id)
        .bind(&proxy.id)
        .bind(proxy.proxy.expose_url())
        .execute(&db.pool)
    };
    assign("acct_a").await.unwrap();
    let shown = proxies.get(&proxy.id).await.unwrap();
    let ids = std::slice::from_ref(&proxy.id);
    let preview = proxies.preview_delete(ids).await.unwrap();
    assert_eq!(
        (preview.business, preview.maintenance, preview.pending),
        (1, 0, 0)
    );
    let mut command = DeleteProxy {
        id: proxy.id.clone(),
        revision: shown.revision,
        binding_snapshot: Some(preview.snapshots[&proxy.id].clone()),
    };
    assign("acct_b").await.unwrap();
    let current = proxies.get(&proxy.id).await.unwrap();
    assert_eq!(shown.revision, current.revision);
    assert_eq!(shown.business_account_count, current.business_account_count);
    assert_eq!(
        proxies
            .delete_checked(&command, &context)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::Conflict
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "select id from provider_accounts where outbound_proxy_id=$1"
        )
        .bind(&proxy.id)
        .fetch_one(&db.pool)
        .await
        .unwrap(),
        "acct_b"
    );
    command.binding_snapshot =
        Some(proxies.preview_delete(ids).await.unwrap().snapshots[&proxy.id].clone());
    sqlx::query("update provider_accounts set credential_proxy_id=$1 where id='acct_b'")
        .bind(&proxy.id)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        proxies
            .delete_checked(&command, &context)
            .await
            .unwrap_err()
            .kind(),
        AdminStoreErrorKind::Conflict
    );
    let fresh = proxies.preview_delete(ids).await.unwrap();
    assert_eq!((fresh.business, fresh.maintenance), (1, 1));
    command.binding_snapshot = Some(fresh.snapshots[&proxy.id].clone());
    proxies.delete_checked(&command, &context).await.unwrap();
    let routes = sqlx::query_as::<_, (Option<String>, String)>(
        "select outbound_proxy_id, credential_proxy_id from provider_accounts where id='acct_b'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(routes, (None, proxy.id));
    db.close().await;
}

#[tokio::test]
async fn profile_counts_span_targets_but_snapshots_only_cover_their_own_bindings() {
    let Some(db) = TestDatabase::create("delete_refs").await else {
        return;
    };
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "delete-refs".into(),
    };
    let proxies = PgProxyRepository::new(db.pool.clone());
    let first = create_proxy(&proxies, "first", &context).await;
    let second = create_proxy(&proxies, "second", &context).await;
    let ids = [first.id.clone(), second.id.clone()];
    let before = proxies.preview_delete(&ids).await.unwrap();
    let mut command = DeleteProxy {
        id: first.id.clone(),
        revision: first.revision,
        binding_snapshot: Some(before.snapshots[&first.id].clone()),
    };
    let mut write = db.pool.begin().await.unwrap();
    sqlx::query("insert into account_relogin_entries(id,email,revision,material) values
        ('one','one@example.invalid',1,jsonb_build_object('maintenance',jsonb_build_object(
            'import_egress',jsonb_build_object('proxy_id',$1::text,'credential_proxy_id',$2::text),
            'team',jsonb_build_object('proxy_id',$1::text)))),
        ('done','done@example.invalid',1,jsonb_build_object('enrollment_plan',jsonb_build_object(
            'state','done','enrollment',jsonb_build_object('config',jsonb_build_object('outboundProxyId',$1::text)))))")
        .bind(&first.id).bind(&second.id).execute(&mut *write).await.unwrap();
    // 等待删除真正阻塞于本次资料写入，不依赖具体锁类型或固定延时。
    let commit = async {
        loop {
            let blocked = sqlx::query_scalar::<_, bool>(
                "select exists(select 1 from pg_locks
                 where not granted and pg_backend_pid() = any(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *write)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        write.commit().await.unwrap();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(proxies.delete_checked(&command, &context), commit)
    })
    .await
    .expect("guarded delete must wait for concurrent profile writes");
    assert_eq!(result.unwrap_err().kind(), AdminStoreErrorKind::Conflict);
    let preview = proxies.preview_delete(&ids).await.unwrap();
    assert_eq!(preview.pending, 1);
    assert_eq!(preview.snapshots.len(), 2);
    assert_ne!(preview.snapshots[&second.id], before.snapshots[&second.id]);
    command.binding_snapshot = Some(preview.snapshots[&first.id].clone());
    proxies.delete_checked(&command, &context).await.unwrap();
    let other = DeleteProxy {
        id: second.id.clone(),
        revision: second.revision,
        binding_snapshot: Some(preview.snapshots[&second.id].clone()),
    };
    proxies.delete_checked(&other, &context).await.unwrap();
    db.close().await;
}

#[tokio::test]
async fn unrelated_profile_writes_do_not_block_checked_deletion() {
    let Some(db) = TestDatabase::create("proxy_independent").await else {
        return;
    };
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "delete-independent".into(),
    };
    let proxies = PgProxyRepository::new(db.pool.clone());
    let target = create_proxy(&proxies, "target", &context).await;
    let other = create_proxy(&proxies, "other", &context).await;
    sqlx::query(
        "insert into account_relogin_entries(id,email,revision,material)
         values ('same','same@example.invalid',1,jsonb_build_object('enrollment',
             jsonb_build_object('config',jsonb_build_object('outboundProxyId',$1::text))))",
    )
    .bind(&target.id)
    .execute(&db.pool)
    .await
    .unwrap();
    let preview = proxies
        .preview_delete(std::slice::from_ref(&target.id))
        .await
        .unwrap();
    assert_eq!(preview.pending, 1);
    let command = DeleteProxy {
        binding_snapshot: Some(preview.snapshots[&target.id].clone()),
        id: target.id,
        revision: target.revision,
    };
    let mut write = db.pool.begin().await.unwrap();
    sqlx::query("select id from provider_egress_settings where id=1 for share")
        .execute(&mut *write)
        .await
        .unwrap();
    sqlx::query(
        "update account_relogin_entries set revision=revision+1,
         material=material || jsonb_build_object('maintenance',jsonb_build_object(
             'team',jsonb_build_object('proxy_id',$1::text))) where id='same'",
    )
    .bind(other.id)
    .execute(&mut *write)
    .await
    .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        proxies.delete_checked(&command, &context),
    )
    .await
    .expect("editing another slot must not serialize all profile writes")
    .unwrap();
    write.commit().await.unwrap();
    db.close().await;
}

#[tokio::test]
async fn profile_changes_fence_both_sides_of_rebinding_until_commit() {
    let Some(db) = TestDatabase::create("proxy_rebind").await else {
        return;
    };
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "delete-rebind".into(),
    };
    let proxies = PgProxyRepository::new(db.pool.clone());
    let first = create_proxy(&proxies, "first", &context).await;
    let second = create_proxy(&proxies, "second", &context).await;
    sqlx::query(
        "insert into account_relogin_entries(id,email,revision,material)
         values ('entry','entry@example.invalid',1,jsonb_build_object('maintenance',
             jsonb_build_object('team',jsonb_build_object('proxy_id',$1::text))))",
    )
    .bind(&first.id)
    .execute(&db.pool)
    .await
    .unwrap();
    // 直接检查并发删除能锁定哪些行，避免用等待时长推断互斥。
    let available = || {
        sqlx::query_scalar::<_, String>(
            "select id from outbound_proxies order by name for update skip locked",
        )
        .fetch_all(&db.pool)
    };
    let mut write = db.pool.begin().await.unwrap();
    sqlx::query(
        "update account_relogin_entries set material=material || '{\"status\":\"pending\"}'",
    )
    .execute(&mut *write)
    .await
    .unwrap();
    assert_eq!(
        available().await.unwrap(),
        [first.id.as_str(), second.id.as_str()]
    );
    sqlx::query(
        "update account_relogin_entries set material=jsonb_set(
         material,'{maintenance,team,proxy_id}',to_jsonb($1::text))",
    )
    .bind(&second.id)
    .execute(&mut *write)
    .await
    .unwrap();
    assert!(available().await.unwrap().is_empty());
    write.commit().await.unwrap();
    let mut remove = db.pool.begin().await.unwrap();
    sqlx::query("delete from account_relogin_entries where id='entry'")
        .execute(&mut *remove)
        .await
        .unwrap();
    assert_eq!(available().await.unwrap(), [first.id.as_str()]);
    remove.rollback().await.unwrap();
    assert_eq!(available().await.unwrap(), [first.id, second.id]);
    db.close().await;
}

#[tokio::test]
async fn profile_proxy_refs_upgrade_preserves_material_and_tracks_each_slot() {
    let previous = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 126)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("refs_upgrade", &previous).await else {
        return;
    };
    let material = serde_json::json!({
        "maintenance": {
            "import_egress": {"proxy_id": "a", "credential_proxy_id": "b"},
            "team": {"proxy_id": "c"}
        },
        "enrollment": {"config": {"outboundProxyId": "d", "credentialProxyId": "e"}},
        "enrollment_plan": {
            "state": "scheduled",
            "enrollment": {"config": {"outboundProxyId": "f", "credentialProxyId": "g"}}
        }
    });
    let before: serde_json::Value = sqlx::query_scalar(
        "insert into account_relogin_entries as r(id,email,revision,material)
         values('existing','existing@example.invalid',7,$1) returning to_jsonb(r)",
    )
    .bind(material)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    let (after, slots): (serde_json::Value, Vec<String>) = sqlx::query_as(
        "select to_jsonb(r)-'proxy_ref_slots',proxy_ref_slots from account_relogin_entries r",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(before, after);
    assert_eq!(slots, ["a", "b", "c", "d", "e", "f", "g"]);
    let proxies = PgProxyRepository::new(db.pool.clone());
    let preview = proxies.preview_delete(&slots).await.unwrap();
    assert_eq!(preview.pending, 1);
    for state in ["done", "completed_early"] {
        sqlx::query(
            "update account_relogin_entries set material=jsonb_set(
             material,'{enrollment_plan,state}',to_jsonb($1::text))",
        )
        .bind(state)
        .execute(&db.pool)
        .await
        .unwrap();
        let current = proxies.preview_delete(&slots).await.unwrap();
        for (index, id) in slots.iter().enumerate() {
            assert_eq!(current.snapshots[id] == preview.snapshots[id], index < 5);
        }
        assert_eq!(
            proxies.preview_delete(&slots[5..]).await.unwrap().pending,
            0
        );
    }
    db.close().await;
}

#[tokio::test]
async fn checked_deletion_with_sparse_profile_references() {
    let Some(db) = TestDatabase::create("proxy_sparse").await else {
        return;
    };
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "delete-sparse".into(),
    };
    let proxies = PgProxyRepository::new(db.pool.clone());
    let mut targets = Vec::new();
    for index in 0..100 {
        targets.push(create_proxy(&proxies, &format!("sample-{index}"), &context).await);
    }
    let ids: Vec<_> = targets.iter().map(|row| row.id.clone()).collect();
    sqlx::query(
        "insert into account_relogin_entries(id,email,revision,material)
         select n::text,n||'@example.invalid',1,jsonb_build_object('maintenance',
           jsonb_build_object('team',jsonb_build_object('proxy_id',
             coalesce(($1::text[])[n],'other-'||n))))
         from generate_series(1,10000) n",
    )
    .bind(&ids)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("analyze account_relogin_entries")
        .execute(&db.pool)
        .await
        .unwrap();
    let preview = proxies.preview_delete(&ids).await.unwrap();
    assert_eq!(preview.pending, 100);
    let start = std::time::Instant::now();
    for target in targets {
        let command = DeleteProxy {
            binding_snapshot: Some(preview.snapshots[&target.id].clone()),
            id: target.id,
            revision: target.revision,
        };
        proxies.delete_checked(&command, &context).await.unwrap();
    }
    eprintln!("checked deletion of 100 targets: {:?}", start.elapsed());
    db.close().await;
}
