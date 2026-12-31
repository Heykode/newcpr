//! 验证账号用量窗口在历史汇总、跨桶修改与待处理删除之间保持一致。

use super::super::drain_analytics;
use super::*;

#[tokio::test]
async fn quota_windows_reconcile_moved_requests_and_pending_deletions_without_waiting_for_worker() {
    let Some(database) = TestDatabase::create("account_window_source_reconciliation").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for id in ["acct_usage_before", "acct_usage_after"] {
        repository
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
    }
    let start = chrono::DateTime::from_timestamp(Utc::now().timestamp().div_euclid(3600) * 3600, 0)
        .unwrap()
        - TimeDelta::hours(2);
    for (id, offset, tokens, cost) in [
        ("usage_stays", 5, 11, "0"),
        ("usage_cancelled", 20, 0, "0"),
        ("usage_moves", 40, 23, "2.5"),
    ] {
        seed_model_request(
            &database.pool,
            ModelRequestSeed {
                request_id: id,
                account_id: "acct_usage_before",
                provider_kind: "openai",
                model: "old-model",
                total_tokens: tokens,
                cost_amount: cost,
                started_at: start + TimeDelta::minutes(offset),
            },
        )
        .await
        .unwrap();
    }
    sqlx::query("update model_requests set cached_tokens=null,reasoning_tokens=null where id in ('usage_stays','usage_moves')")
        .execute(&database.pool).await.unwrap();
    sqlx::query("update model_requests set outcome='cancelled',client_status_code=408 where id='usage_cancelled'")
        .execute(&database.pool).await.unwrap();
    drain_analytics(&database.pool).await;
    let windows = [
        AccountUsageWindowQuery {
            models: None,
            account_id: "acct_usage_before".to_owned(),
            key: "old".to_owned(),
            range: TimeRange {
                start,
                end: start + TimeDelta::hours(1),
            },
        },
        AccountUsageWindowQuery {
            models: None,
            account_id: "acct_usage_after".to_owned(),
            key: "new".to_owned(),
            range: TimeRange {
                start: start + TimeDelta::hours(1),
                end: start + TimeDelta::hours(2),
            },
        },
    ];
    let store = admin_account_store(&database.pool);
    let before = store.load_account_usage_by_windows(&windows).await.unwrap();
    let initial = before.iter().find(|usage| usage.key == "old").unwrap();
    assert_eq!(initial.usage.total_tokens, Some(34));
    assert_eq!(initial.usage.models[0].health.cancelled_requests, 1);
    assert_eq!(initial.usage.models[0].health.caller_error_requests, 0);
    assert_eq!(initial.usage.cached_tokens, None);
    assert_eq!(initial.usage.costs[0].amount.as_str(), "2.5");
    let ranked_query = |field| AccountListQuery {
        page: 1,
        page_size: PageSize::new(1).unwrap(),
        provider_kind: None,
        group_filter: None,
        search: None,
        status: None,
        plan_type: None,
        sort: vec![AccountSort {
            field,
            direction: SortDirection::Desc,
        }],
    };
    let ranked = store
        .list_accounts(ranked_query(AccountSortField::Usage), Default::default())
        .await
        .unwrap();
    assert_eq!(ranked.items[0].account.id, "acct_usage_before");

    sqlx::query(
        "update model_requests set provider_account_ref='acct_usage_after',provider_account_id='acct_usage_after',
         upstream_model_id='new-model',
         total_tokens=null,input_tokens=7,output_tokens=8,cached_tokens=0,cost_amount=4.75,
         started_at=$1,completed_at=$1+interval '1 minute',downstream_committed_at=$1+interval '1 minute',
         deadline_at=$1+interval '2 minutes' where id='usage_moves'",
    )
    .bind(start + TimeDelta::minutes(70))
    .execute(&database.pool)
    .await
    .unwrap();
    let changed = store.load_account_usage_by_windows(&windows).await.unwrap();
    let old = changed.iter().find(|usage| usage.key == "old").unwrap();
    let new = changed.iter().find(|usage| usage.key == "new").unwrap();
    assert_eq!(old.usage.request_count, 1);
    assert_eq!(old.usage.total_tokens, Some(11));
    assert_eq!(old.usage.last_used_at, Some(start + TimeDelta::minutes(5)));
    assert_eq!(old.usage.costs[0].amount.as_str(), "0");
    assert_eq!(new.usage.request_count, 1);
    assert_eq!(new.usage.total_tokens, Some(15));
    assert_eq!(new.usage.cached_tokens, Some(0));
    assert_eq!(new.usage.reasoning_tokens, None);
    assert_eq!(new.usage.models[0].model, "new-model");
    assert_eq!(new.usage.costs[0].amount.as_str(), "4.75");
    sqlx::query("update runtime_settings set usage_retention_days=$1")
        .bind(i64::from(u32::MAX))
        .execute(&database.pool)
        .await
        .unwrap();
    for field in [AccountSortField::Usage, AccountSortField::LastUsedAt] {
        let ranked = store
            .list_accounts(ranked_query(field), Default::default())
            .await
            .unwrap();
        assert_eq!(ranked.items[0].account.id, "acct_usage_after");
    }

    // 从源表独立计算，不以两个共用聚合逻辑的读取结果互相验证。
    let truth: (i64, i64, String) = sqlx::query_as(
        "select count(*)::bigint,sum(coalesce(total_tokens,input_tokens+output_tokens))::bigint,
         sum(cost_amount)::text from model_requests where provider_account_ref='acct_usage_after'
         and started_at >= $1 and started_at < $2",
    )
    .bind(windows[1].range.start)
    .bind(windows[1].range.end)
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(truth.0, new.usage.request_count as i64);
    assert_eq!(truth.1, new.usage.total_tokens.unwrap() as i64);
    assert_eq!(
        truth
            .2
            .parse::<gateway_admin::model::observability::DecimalAmount>()
            .unwrap(),
        new.usage.costs[0].amount
    );
    // 撤销已汇总的取消请求时，408 不能从为零的调用方错误数中再扣一次。
    sqlx::query("delete from model_requests where id in ('usage_stays','usage_cancelled')")
        .execute(&database.pool)
        .await
        .unwrap();
    let deleted = store.load_account_usage_by_windows(&windows).await.unwrap();
    let old = deleted.iter().find(|usage| usage.key == "old").unwrap();
    assert_eq!(old.usage.request_count, 0);
    assert_eq!(old.usage.last_used_at, None);
    assert!(old.usage.models.is_empty());
    assert!(old.usage.costs.is_empty());
    drain_analytics(&database.pool).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        deleted
    );
    database.close().await;
}

#[tokio::test]
async fn account_windows_ignore_legacy_caller_errors_on_cancelled_rows() {
    let Some(database) = TestDatabase::create("account_legacy_caller_errors").await else {
        return;
    };
    let id = "acct_legacy";
    PgProviderAccountRepository::new(database.pool.clone())
        .insert_provider_account(account(id, id))
        .await
        .unwrap();
    let start = chrono::DateTime::from_timestamp(Utc::now().timestamp().div_euclid(3600) * 3600, 0)
        .unwrap()
        - TimeDelta::hours(2);
    for (request_id, outcome, status) in [
        ("legacy_success", "succeeded", 200),
        ("legacy_cancelled", "cancelled", 499),
        ("legacy_failed", "failed", 502),
        ("legacy_caller", "failed", 400),
    ] {
        seed_model_request(
            &database.pool,
            ModelRequestSeed {
                request_id,
                account_id: id,
                provider_kind: "openai",
                model: "legacy",
                total_tokens: 11,
                cost_amount: "2.5",
                started_at: start + TimeDelta::minutes(5),
            },
        )
        .await
        .unwrap();
        sqlx::query("update model_requests set outcome=$2,client_status_code=$3 where id=$1")
            .bind(request_id)
            .bind(outcome)
            .bind(status)
            .execute(&database.pool)
            .await
            .unwrap();
    }
    drain_analytics(&database.pool).await;
    let windows = [15, 60].map(|minutes| AccountUsageWindowQuery {
        account_id: id.to_owned(),
        key: minutes.to_string(),
        models: None,
        range: TimeRange {
            start,
            end: start + TimeDelta::minutes(minutes),
        },
    });
    let store = admin_account_store(&database.pool);
    let clean = store.load_account_usage_by_windows(&windows).await.unwrap();
    for result in &clean {
        let health = result.usage.models[0].health;
        assert_eq!(health.cancelled_requests, 1);
        assert_eq!(health.caller_error_requests, 1);
        assert_eq!(health.success_rate(), Some(50.0));
    }
    seed_legacy_cancelled_caller_errors(&database.pool, 1).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        clean
    );
    let rolling = store
        .load_account_usage(windows[1].range, &[id.to_owned()])
        .await
        .unwrap();
    assert_eq!(rolling[0].models[0].health, clean[0].usage.models[0].health);
    database.close().await;
}

#[tokio::test]
async fn quota_windows_isolate_overlapping_ranges_and_shared_model_names_across_accounts() {
    let Some(database) = TestDatabase::create("account_window_ranges").await else {
        return;
    };
    let start = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for (id, factor) in [("acct_first", 1), ("acct_second", 10)] {
        repository
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
        // 同时开始的两条请求只有一条跨过短窗口右边界
        for (seconds, tokens) in [(899, 1), (3599, 2), (3900, 4), (3599, 8)] {
            seed_model_request(
                &database.pool,
                ModelRequestSeed {
                    request_id: &format!("req_{id}_{tokens}"),
                    account_id: id,
                    provider_kind: "openai",
                    model: "shared",
                    total_tokens: tokens * factor,
                    cost_amount: "0.5",
                    started_at: start + TimeDelta::seconds(seconds),
                },
            )
            .await
            .unwrap();
        }
    }
    sqlx::query(
        "update model_requests set completed_at=started_at+interval '500 milliseconds',
          downstream_committed_at=started_at+interval '500 milliseconds'
         where id in ('req_acct_first_8','req_acct_second_8')",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let window = |id: &str, key: &str, from, to| AccountUsageWindowQuery {
        account_id: id.to_owned(),
        key: key.to_owned(),
        models: None,
        range: TimeRange {
            start: start + TimeDelta::seconds(from),
            end: start + TimeDelta::seconds(to),
        },
    };
    let windows = [
        window("acct_second", "long", 901, 7200),
        window("acct_first", "short", 900, 3600),
        window("acct_second", "short", 900, 3600),
        window("acct_first", "long", 900, 7200),
    ];
    let store = admin_account_store(&database.pool);
    let source = store.load_account_usage_by_windows(&windows).await.unwrap();
    assert_eq!(
        source
            .iter()
            .map(|row| (
                row.account_id.as_str(),
                row.key.as_str(),
                row.usage.total_tokens
            ))
            .collect::<Vec<_>>(),
        [
            ("acct_first", "long", Some(15)),
            ("acct_first", "short", Some(9)),
            ("acct_second", "long", Some(140)),
            ("acct_second", "short", Some(90)),
        ]
    );
    drain_analytics(&database.pool).await;
    assert_eq!(
        store.load_account_usage_by_windows(&windows).await.unwrap(),
        source
    );
    // 共享的待重建桶只影响覆盖它的长窗口，导入贡献按来源时间单独归属
    sqlx::query("insert into request_analytics_pending_buckets(bucket_start,oldest_pending_at) values($1,now())")
        .bind(start + TimeDelta::hours(1))
        .execute(&database.pool)
        .await
        .unwrap();
    sqlx::query(
        r#"insert into request_analytics_1h
         (bucket_start,collection,dimensions,outcome,schema_version,histogram_version,counts,costs,distributions)
         values ($1,'usage_contribution',array['openai','shared','acct_second','','','','import'],
                 '',0,0,'{"total_tokens":3}','{}','{}')"#,
    )
    .bind(start + TimeDelta::hours(1))
    .execute(&database.pool).await.unwrap();
    let adjusted = store.load_account_usage_by_windows(&windows).await.unwrap();
    assert_eq!(adjusted[2].usage.total_tokens, Some(143));
    assert_eq!(adjusted[2].usage.models[0].total_tokens, Some(143));
    for index in [0, 1, 3] {
        assert_eq!(adjusted[index], source[index]);
    }
    database.close().await;
}
