use super::*;
use gateway_admin::ports::backup::{DatabaseDumpPort, DumpRequest};
use gateway_core::lifecycle::CancellationToken;
use gateway_store::backup::{pg_dump::PgDumpAdapter, staging::StagingArea};
use std::process::Stdio;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[tokio::test]
async fn business_backup_restore_preserves_ledgers_and_global_usage_without_details() {
    let Some(db) = TestDatabase::create("business_backup_restore").await else {
        return;
    };
    sqlx::query("insert into google_account_profiles (id,email,password,mfa_secret,notes,revision) values ($1,'backup@example.invalid','synthetic-password','JBSWY3DPEHPK3PXP','Saved note',3)")
        .bind(uuid::Uuid::new_v4().to_string()).execute(&db.pool).await.unwrap();
    let saved_google_profile: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(g) from google_account_profiles g")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let hour = chrono::DateTime::from_timestamp(Utc::now().timestamp().div_euclid(3600) * 3600, 0)
        .unwrap();
    seed_observability_facts(&db.pool, hour + TimeDelta::minutes(30))
        .await
        .unwrap();
    sqlx::query("insert into client_api_keys(id,name,key,created_at,updated_at) values('backup_key','Backup key',$1,now(),now())")
        .bind(format!("sk_{}", "b".repeat(43))).execute(&db.pool).await.unwrap();
    let sharing = serde_json::json!({"enabled": false, "sharePool": true, "shareQuota": true, "sharePlans": false});
    let key_profile = serde_json::json!({"openai":{"inherit":{"installationId":"12345678-1234-4234-8234-123456789abc"}}});
    sqlx::query(
        "update client_api_keys set provider_request_profiles_json=$1, peer_sharing_json=$2 where id='backup_key'",
    )
    .bind(&key_profile)
    .bind(&sharing)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("insert into client_key_budget_windows(client_api_key_id,daily_start,daily_end,weekly_start,weekly_end,daily_used_usd,weekly_used_usd) values('backup_key',$1,$1+interval '1 day',$1,$1+interval '7 days',2.5,9.5)")
        .bind(hour).execute(&db.pool).await.unwrap();
    sqlx::query("update client_api_keys set starts_at=$1,expires_at=$1+interval '7 days' where id='backup_key'").bind(hour).execute(&db.pool).await.unwrap();
    let targets = serde_json::json!([{"name":"Example", "url":"https://example.com/health"}]);
    sqlx::query("update runtime_settings set proxy_test_targets=$1,proxy_test_targets_revision=9 where id=1").bind(&targets).execute(&db.pool).await.unwrap();
    let alignment = serde_json::json!({"period":"weekly","starts_at":hour,"ends_at":hour+TimeDelta::days(7),"resume_calendar":true});
    sqlx::query("update client_key_budget_windows set revision=7,last_operation_request=$1 where client_api_key_id='backup_key'")
        .bind(&alignment).execute(&db.pool).await.unwrap();
    sqlx::query("insert into client_key_charge_events(request_id,client_api_key_id,amount_usd,completed_at) values('charge_before_backup','backup_key',2.5,now())")
        .execute(&db.pool).await.unwrap();
    let openai_request = serde_json::json!({"requestCountry":{"mode":"custom","country":"CA"},"correlationScope":"client_key","oauthGuardianReviewModel":false,"residency":null,"accountRoutingOverride":"fixture-route"});
    let openai_pool = serde_json::json!({"enabled":false,"maxAgeMs":120000,"fastPathBudgetMs":400,"idleTimeoutMs":45000,"streamIdleTimeoutMs":0});
    sqlx::query("update runtime_settings set openai_request_settings_json=$1, openai_websocket_pool_json=$2, openai_runtime_settings_imported=true where id=1")
        .bind(&openai_request).bind(&openai_pool).execute(&db.pool).await.unwrap();
    sqlx::query("insert into provider_accounts (id,provider_kind,name,authentication_kind,provider_credentials_json,has_refresh_token,upstream_user_id,credential_observed_at,created_at,updated_at) values ('acct_google_backup','antigravity','Google fixture','oauth','{}',false,'google-backup-subject',now(),now(),now())")
        .execute(&db.pool).await.unwrap();
    sqlx::query("update account_purchase_identities set monthly_cost_cny=25,cycle_anchor='2026-11-01' where provider_kind='antigravity'")
        .execute(&db.pool).await.unwrap();
    sqlx::query("insert into provider_authorization_receipts (provider_kind,flow_digest,owner_digest,config_revision,accounts_json) values ('antigravity',$1,$2,1,$3)")
        .bind("a".repeat(64)).bind("b".repeat(64))
        .bind(serde_json::json!([{ "account_id": "acct_google_backup", "credential_revision": 1 }]))
        .execute(&db.pool).await.unwrap();
    let google_cost: serde_json::Value = sqlx::query_scalar(
        "select to_jsonb(p) from account_purchase_identities p where provider_kind='antigravity'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let receipt: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(r) from provider_authorization_receipts r")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let prompt_rules = serde_json::json!([{"name":"Backup fixture","providers":["openai"],"matchMode":"prefix","pattern":"Original","replacement":"Rewritten"}]);
    sqlx::query(
        "update runtime_settings set prompt_rewrite_rules_json=$1,
            overload_wait_action='retry_same_account',
            overload_retry_delays_seconds=ARRAY[5,0,5,4294967295]::bigint[] where id=1",
    )
    .bind(&prompt_rules)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("update provider_accounts set platform_icon='Adobe' where id='acct_observe'")
        .execute(&db.pool)
        .await
        .unwrap();
    let identity: String = sqlx::query_scalar(
        "select to_jsonb(a)::text from provider_accounts a where id='acct_observe'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let range =
        ObservabilityRange::new(hour - TimeDelta::hours(1), hour + TimeDelta::hours(1)).unwrap();
    let repo = observability_repository(&db.pool);
    let before = repo
        .usage_summary(range, UsageRecordFilter::default())
        .await
        .unwrap();
    let ledger: String = sqlx::query_scalar("select coalesce(jsonb_agg(to_jsonb(t) order by provider_account_ref,currency),'[]'::jsonb)::text from account_cumulative_costs t")
        .fetch_one(&db.pool).await.unwrap();
    let entries: i64 = sqlx::query_scalar("select count(*) from account_cumulative_cost_entries")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let mut url = url::Url::parse(&std::env::var("CPR_TEST_DATABASE_URL").unwrap()).unwrap();
    let password = url.password().unwrap().to_owned();
    url.set_password(None).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let staging = Arc::new(StagingArea::open(temp.path().to_path_buf(), 64 * 1024 * 1024).unwrap());
    let adapter = PgDumpAdapter::new(
        staging,
        url.to_string(),
        &password,
        db.pool.clone(),
        crate::postgres::observability_query_budget(),
    );
    let schema: String = sqlx::query_scalar("select current_schema()")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    for (index, id) in ["first", "second"].into_iter().enumerate() {
        drain_analytics(&db.pool).await;
        let artifact = adapter
            .dump(DumpRequest {
                backup_id: id.into(),
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        let mut sql = Vec::new();
        async_compression::tokio::bufread::GzipDecoder::new(tokio::io::BufReader::new(
            tokio::fs::File::open(artifact.path).await.unwrap(),
        ))
        .read_to_end(&mut sql)
        .await
        .unwrap();
        let sql_text = String::from_utf8_lossy(&sql);
        assert!(sql_text.contains("backup_usage_hours"));
        assert!(!sql_text.contains("req_observe_uncommitted"));
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "drop schema \"{schema}\" cascade; create schema \"{schema}\""
        )))
        .execute(&db.pool)
        .await
        .unwrap();
        let mut process = tokio::process::Command::new("psql")
            .args([
                "-X",
                "--single-transaction",
                "--set=ON_ERROR_STOP=1",
                "--dbname",
                url.as_str(),
            ])
            .env("PGPASSWORD", &password)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        process.stdin.take().unwrap().write_all(&sql).await.unwrap();
        let output = process.wait_with_output().await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let restored_google: serde_json::Value = sqlx::query_scalar("select to_jsonb(p) from account_purchase_identities p where provider_kind='antigravity'")
            .fetch_one(&db.pool).await.unwrap();
        let restored_receipt: serde_json::Value =
            sqlx::query_scalar("select to_jsonb(r) from provider_authorization_receipts r")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(restored_google, google_cost);
        assert_eq!(restored_receipt, receipt);
        let restored_google_profile: serde_json::Value =
            sqlx::query_scalar("select to_jsonb(g) from google_account_profiles g")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(restored_google_profile, saved_google_profile);
        let google_binding: i64 = sqlx::query_scalar("select b.identity_id from account_purchase_bindings b join account_purchase_identities p on p.id=b.identity_id where b.provider_account_ref='acct_google_backup' and p.provider_kind='antigravity' and p.upstream_account_id=''")
            .fetch_one(&db.pool).await.unwrap();
        assert_eq!(google_binding, google_cost["id"].as_i64().unwrap());
        let restored_profile: serde_json::Value = sqlx::query_scalar(
            "select provider_request_profiles_json from client_api_keys where id='backup_key'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(restored_profile, key_profile);
        let validity: (chrono::DateTime<Utc>, chrono::DateTime<Utc>) = sqlx::query_as(
            "select starts_at,expires_at from client_api_keys where id='backup_key'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(validity, (hour, hour + TimeDelta::days(7)));
        let restored_targets: (serde_json::Value, i64) = sqlx::query_as("select proxy_test_targets,proxy_test_targets_revision from runtime_settings where id=1").fetch_one(&db.pool).await.unwrap();
        assert_eq!(restored_targets, (targets.clone(), 9));

        let restored_sharing: serde_json::Value = sqlx::query_scalar(
            "select peer_sharing_json from client_api_keys where id='backup_key'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(restored_sharing, sharing);
        let (restored_request, restored_pool, imported): (serde_json::Value, serde_json::Value, bool) =
            sqlx::query_as("select openai_request_settings_json, openai_websocket_pool_json, openai_runtime_settings_imported from runtime_settings where id=1")
                .fetch_one(&db.pool).await.unwrap();
        let restored_rules: serde_json::Value =
            sqlx::query_scalar("select prompt_rewrite_rules_json from runtime_settings where id=1")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(restored_rules, prompt_rules);
        let (action, delays): (String, Vec<i64>) = sqlx::query_as(
            "select overload_wait_action, overload_retry_delays_seconds
             from runtime_settings where id=1",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(action, "retry_same_account");
        assert_eq!(delays, [5, 0, 5, i64::from(u32::MAX)]);
        assert_eq!(restored_request, openai_request);
        assert_eq!(restored_pool, openai_pool);
        assert!(
            imported,
            "restoration must not reimport stale YAML on next startup"
        );
        drain_analytics(&db.pool).await;
        let restored = repo
            .usage_summary(range, UsageRecordFilter::default())
            .await
            .unwrap();
        assert_eq!(
            restored.requests.request_count,
            before.requests.request_count + index as u64
        );
        assert_eq!(
            restored.requests.success_count,
            before.requests.success_count
        );
        assert_eq!(
            restored.requests.failure_count,
            before.requests.failure_count + index as u64
        );
        assert_eq!(restored.requests.total_tokens, before.requests.total_tokens);
        assert_eq!(restored.attempts.costs, before.attempts.costs);
        let dashboard = admin_observability_store(&db.pool)
            .dashboard_summary(
                admin_observability::TimeRange::new(range.start, range.end).unwrap(),
                hour,
            )
            .await
            .unwrap();
        assert_eq!(
            dashboard.totals.request_count,
            restored.requests.request_count
        );
        assert_eq!(
            dashboard.totals.total_tokens,
            restored.requests.total_tokens
        );
        assert_eq!(
            dashboard
                .trend
                .iter()
                .map(|point| point.metrics.request_count)
                .sum::<u64>(),
            restored.requests.request_count
        );
        assert_eq!(
            dashboard
                .trend
                .iter()
                .map(|point| point.metrics.total_tokens)
                .sum::<u64>(),
            restored.requests.total_tokens
        );
        assert!(dashboard.recent_requests.is_empty());
        let details: i64 = sqlx::query_scalar("select count(*) from model_requests")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(details, 0);
        let actual: String = sqlx::query_scalar("select coalesce(jsonb_agg(to_jsonb(t) order by provider_account_ref,currency),'[]'::jsonb)::text from account_cumulative_costs t")
            .fetch_one(&db.pool).await.unwrap();
        assert_eq!(actual, ledger);
        let actual_entries: i64 =
            sqlx::query_scalar("select count(*) from account_cumulative_cost_entries")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(actual_entries, entries);
        let restored_identity: String = sqlx::query_scalar(
            "select to_jsonb(a)::text from provider_accounts a where id='acct_observe'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(restored_identity, identity);
        let budgets: (String,String,i64) = sqlx::query_as("select daily_used_usd::text,weekly_used_usd::text,(select count(*) from client_key_charge_events) from client_key_budget_windows where client_api_key_id='backup_key'")
            .fetch_one(&db.pool).await.unwrap();
        assert_eq!(budgets, ("2.5000000000".into(), "9.5000000000".into(), 1));
        let restored_alignment: (i64, serde_json::Value) = sqlx::query_as("select revision,last_operation_request from client_key_budget_windows where client_api_key_id='backup_key'")
            .fetch_one(&db.pool).await.unwrap();
        assert_eq!(restored_alignment, (7, alignment.clone()));
        let filtered = repo
            .usage_summary(
                range,
                UsageRecordFilter {
                    provider_account_ref: Some("acct_observe".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(filtered.requests.request_count, 0);
        assert!(filtered.attempts.costs.is_empty());
        if index == 0 {
            seed_observability_facts_after_restore(&db.pool, hour).await;
        }
    }
    let after = repo
        .usage_summary(range, UsageRecordFilter::default())
        .await
        .unwrap();
    assert_eq!(
        after.requests.request_count,
        before.requests.request_count + 1
    );
    db.close().await;
}

async fn seed_observability_facts_after_restore(pool: &PgPool, hour: chrono::DateTime<Utc>) {
    sqlx::query("insert into model_requests(id,client_api_key_ref,config_revision,protocol,operation,endpoint,client_transport,requested_model_id,attempt_count,upstream_send_state,outcome,client_status_code,started_at,deadline_at,completed_at,routing_scope) values('req_after_restore','key_observe',1,'openai','responses','/v1/responses','http_sse','public-model',0,'not_sent','failed',502,$1,$1+interval '1 minute',$1,'all')")
        .bind(hour+TimeDelta::minutes(45)).execute(pool).await.unwrap();
}
