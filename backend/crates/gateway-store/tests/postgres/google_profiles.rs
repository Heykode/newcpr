use super::TestDatabase;
use gateway_admin::{
    model::{MutationActor, MutationContext, google_profiles::*},
    ports::google_profiles::GoogleProfilesStore,
};
use gateway_store::postgres::PgGoogleProfilesStore;

fn context() -> MutationContext {
    MutationContext {
        actor: MutationActor::System,
        request_id: "google-profile-test".into(),
    }
}
fn inputs(password: &str) -> Vec<GoogleProfileInput> {
    parse_google_profiles(&format!(
        "profile@example.invalid----{password}----JBSWY3DPEHPK3PXP"
    ))
    .unwrap()
}

#[tokio::test]
async fn google_profiles_persist_separately_skip_replace_and_fence_stale_changes() {
    let Some(db) = TestDatabase::create("google_profiles").await else {
        return;
    };
    let store = PgGoogleProfilesStore::new(db.pool.clone());
    let result = store
        .import(inputs("synthetic-password"), false, &context())
        .await
        .unwrap();
    assert_eq!(result.imported, 1);
    let row = store.list().await.unwrap().pop().unwrap();
    assert!(!row.in_pool);
    let safe = serde_json::to_value(&row).unwrap();
    assert!(safe.get("password").is_none());
    assert!(safe.get("mfaSecret").is_none());
    for query in [
        "select count(*) from provider_accounts",
        "select count(*) from account_relogin_entries",
    ] {
        let count: i64 = sqlx::query_scalar(query).fetch_one(&db.pool).await.unwrap();
        assert_eq!(count, 0);
    }
    assert_eq!(
        store
            .import(inputs("different"), false, &context())
            .await
            .unwrap()
            .skipped,
        1
    );
    let reopened = PgGoogleProfilesStore::new(db.pool.clone());
    let material = reopened.material(&row.id, false, &context()).await.unwrap();
    assert_eq!(material.password, "synthetic-password");
    let minimal = reopened.material(&row.id, true, &context()).await.unwrap();
    assert!(minimal.password.is_empty() && minimal.notes.is_empty());
    let update = || GoogleProfileUpdate {
        id: row.id.clone(),
        revision: row.revision,
        password: "updated".into(),
        mfa_secret: material.mfa_secret.clone(),
        notes: "preserved note".into(),
    };
    let ctx = context();
    let (first, second) = tokio::join!(
        store.update(update(), &ctx),
        reopened.update(update(), &ctx)
    );
    assert_ne!(first.is_ok(), second.is_ok());
    assert!(
        store
            .delete(&row.id, row.revision, &context())
            .await
            .is_err()
    );
    assert_eq!(
        store
            .import(inputs("replacement"), true, &context())
            .await
            .unwrap()
            .replaced,
        1
    );
    let next = store.material(&row.id, false, &context()).await.unwrap();
    assert_eq!(next.password, "replacement");
    assert_eq!(next.notes, "preserved note");
    assert_eq!(next.revision, 3);
    sqlx::query("insert into provider_accounts (id,provider_kind,name,email,authentication_kind,provider_credentials_json,has_refresh_token,upstream_user_id,credential_observed_at,created_at,updated_at) values ('acct_profile_codex','openai','Codex fixture','profile@example.invalid','oauth','{}',false,'profile-codex-user',now(),now(),now())")
        .execute(&db.pool).await.unwrap();
    assert!(!store.list().await.unwrap()[0].in_pool);
    sqlx::query("insert into provider_accounts (id,provider_kind,name,email,authentication_kind,provider_credentials_json,has_refresh_token,upstream_user_id,credential_observed_at,created_at,updated_at) values ('acct_profile_google','antigravity','Google fixture','PROFILE@example.invalid','oauth','{}',false,'profile-google-user',now(),now(),now())")
        .execute(&db.pool).await.unwrap();
    assert!(store.list().await.unwrap()[0].in_pool);
    let accounts_before: serde_json::Value =
        sqlx::query_scalar("select jsonb_agg(to_jsonb(a) order by id) from provider_accounts a")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    store.delete(&row.id, 3, &context()).await.unwrap();
    assert!(store.list().await.unwrap().is_empty());
    let accounts_after: serde_json::Value =
        sqlx::query_scalar("select jsonb_agg(to_jsonb(a) order by id) from provider_accounts a")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(accounts_before, accounts_after);
    let audit: String =
        sqlx::query_scalar("select string_agg(row_to_json(a)::text, '') from admin_audit_events a")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    for value in [
        "synthetic-password",
        "replacement",
        "JBSWY3DPEHPK3PXP",
        "profile@example.invalid",
    ] {
        assert!(!audit.contains(value));
    }
    db.close().await;
}

#[tokio::test]
async fn google_profiles_batch_and_sensitive_reads_require_successful_audit() {
    let Some(db) = TestDatabase::create("google_profiles_atomic").await else {
        return;
    };
    let store = PgGoogleProfilesStore::new(db.pool.clone());
    store
        .import(inputs("original"), false, &context())
        .await
        .unwrap();
    let row = store.list().await.unwrap().pop().unwrap();
    sqlx::query("alter table admin_audit_events add constraint reject_google_profile_test check (action not like '%google_profile%') not valid")
        .execute(&db.pool).await.unwrap();
    let batch = parse_google_profiles("new@example.invalid----new-password----JBSWY3DPEHPK3PXP\nprofile@example.invalid----changed----JBSWY3DPEHPK3PXP").unwrap();
    assert!(store.import(batch, true, &context()).await.is_err());
    assert!(store.material(&row.id, false, &context()).await.is_err());
    assert!(store.material(&row.id, true, &context()).await.is_err());
    assert!(
        store
            .delete(&row.id, row.revision, &context())
            .await
            .is_err()
    );
    assert!(
        store
            .update(
                GoogleProfileUpdate {
                    id: row.id.clone(),
                    revision: row.revision,
                    password: "changed".into(),
                    mfa_secret: "JBSWY3DPEHPK3PXP".into(),
                    notes: String::new()
                },
                &context()
            )
            .await
            .is_err()
    );
    sqlx::query("alter table admin_audit_events drop constraint reject_google_profile_test")
        .execute(&db.pool)
        .await
        .unwrap();
    let rows = store.list().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].revision, 1);
    assert_eq!(
        store
            .material(&row.id, false, &context())
            .await
            .unwrap()
            .password,
        "original"
    );
    db.close().await;
}
