use super::*;
use gateway_admin::model::accounts::AccountPlanFilter;
use gateway_admin::ports::{
    provider::{AccountPlan, AccountPlanSort, ProviderAdminRegistry, QuotaPlanFields},
    store::{AccountListContext, AdminStoreErrorKind},
};

struct Plans(ProviderAdminRegistry);

impl AccountPlanSort for Plans {
    fn quota_fields(&self) -> BTreeMap<String, QuotaPlanFields> {
        BTreeMap::from([(
            "openai".to_owned(),
            QuotaPlanFields {
                authentication: "oauth",
                plan: &["plan_type"],
                display: None,
            },
        )])
    }

    fn label(&self, plan: AccountPlan) -> String {
        self.0.label(plan)
    }
}

#[tokio::test]
async fn directory_sorts_by_visible_identity_before_secondary_order_and_paging() {
    let Some(database) = TestDatabase::create("directory_visible_name").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let store = admin_account_store(&database.pool);
    for (id, custom, email, name, count) in [
        ("z", Some("Alpha"), "z@example.com", "last", 1),
        ("y", None, "alpha@example.org", "omega", 2),
        ("x", None, "Beta@example.org", "a", 0),
        ("w", None, "", "charlie", 0),
        ("v", Some("delta@work"), "a@example.org", "b", 0),
    ] {
        repository
            .insert_provider_account(account(id, id))
            .await
            .unwrap();
        sqlx::query("update provider_accounts set custom_name=$2,email=nullif($3,''),name=$4,relogin_count=$5 where id=$1")
            .bind(id).bind(custom).bind(email).bind(name).bind(count)
            .execute(&database.pool).await.unwrap();
    }
    for (direction, expected) in [
        (SortDirection::Asc, ["y", "z", "x", "w", "v"]),
        (SortDirection::Desc, ["v", "w", "x", "y", "z"]),
    ] {
        let mut ids = Vec::new();
        for page in 1..=3 {
            let query = AccountListQuery {
                page,
                page_size: PageSize::new(2).unwrap(),
                provider_kind: None,
                group_filter: None,
                search: None,
                status: None,
                plan_type: None,
                sort: vec![
                    AccountSort {
                        field: AccountSortField::Name,
                        direction,
                    },
                    AccountSort {
                        field: AccountSortField::ReloginCount,
                        direction: SortDirection::Desc,
                    },
                ],
            };
            let result = store
                .list_accounts(query, Default::default())
                .await
                .unwrap();
            ids.extend(result.items.into_iter().map(|item| item.account.id));
        }
        assert_eq!(ids, expected);
    }
    database.close().await;
}

#[tokio::test]
async fn directory_orders_by_creation_and_groups_displayed_plans_before_paging() {
    let Some(database) = TestDatabase::create("account_directory_order").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let store = admin_account_store(&database.pool);
    let plans = Plans(ProviderAdminRegistry::new([]).unwrap());
    let start = Utc::now() - TimeDelta::minutes(1);
    for (id, seconds, auth, plan, observed) in [
        ("z", 1, "oauth", None, "free"),
        ("y", 2, "oauth", None, "free"),
        ("x", 3, "oauth", Some("free"), "plus"),
        ("b", 4, "oauth", Some("unknown"), "free"),
        ("a", 4, "oauth", Some("plus"), "free"),
    ] {
        let mut item = account(id, id);
        item.authentication_kind = auth.into();
        item.plan_type = plan.map(str::to_owned);
        repository.insert_provider_account(item).await.unwrap();
        sqlx::query(
            "update provider_accounts
                set created_at = $2, provider_quota_json = jsonb_build_object('plan_type', $3::text),
                    quota_observed_at = updated_at
              where id = $1",
        )
        .bind(id)
        .bind(start + TimeDelta::seconds(seconds))
        .bind(observed)
        .execute(&database.pool)
        .await
        .unwrap();
    }
    // 分组 ID 与名称顺序相反，最早入库的 z 同时属于两个分组，b 未分组
    let alpha = format!("grp_{}", "2".repeat(32));
    let beta = format!("grp_{}", "1".repeat(32));
    sqlx::query(
        "insert into account_groups (id, name, color, enabled, created_at, updated_at)
         values ($1, 'alpha', '#2563EBFF', true, now(), now()),
                ($2, 'Beta', '#16A34AFF', false, now(), now())",
    )
    .bind(&alpha)
    .bind(&beta)
    .execute(&database.pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into account_group_accounts (account_group_id, provider_account_id, created_at)
         values ($1, 'z', now()), ($2, 'z', now()), ($1, 'y', now()),
                ($1, 'x', now()), ($2, 'a', now())",
    )
    .bind(&alpha)
    .bind(&beta)
    .execute(&database.pool)
    .await
    .unwrap();

    let query = |page, direction: Option<SortDirection>| AccountListQuery {
        page,
        page_size: PageSize::new(2).unwrap(),
        provider_kind: None,
        group_filter: None,
        search: None,
        status: None,
        plan_type: None,
        sort: direction
            .map(|direction| AccountSort {
                field: AccountSortField::PlanType,
                direction,
            })
            .into_iter()
            .collect(),
    };
    let missing = store
        .list_accounts(query(1, Some(SortDirection::Asc)), Default::default())
        .await
        .unwrap_err();
    assert_eq!(missing.kind(), AdminStoreErrorKind::Invalid);
    for (direction, expected) in [
        (None, ["b", "a", "x", "y", "z"]),
        (Some(SortDirection::Asc), ["z", "y", "x", "b", "a"]),
        (Some(SortDirection::Desc), ["a", "b", "x", "y", "z"]),
    ] {
        let mut actual = Vec::new();
        for page in 1..=4 {
            let result = store
                .list_accounts(
                    query(page, direction),
                    AccountListContext {
                        plan_sort: Some(&plans),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(result.total, 5);
            assert_eq!(result.summary.total, 5);
            assert_eq!(result.items.len(), [2, 2, 1, 0][page as usize - 1]);
            actual.extend(result.items.into_iter().map(|item| item.account.id));
        }
        assert_eq!(actual, expected, "{direction:?}");
    }
    for (direction, expected) in [
        (SortDirection::Asc, ["b", "y", "x", "z", "a"]),
        (SortDirection::Desc, ["a", "z", "x", "y", "b"]),
    ] {
        let mut actual = Vec::new();
        for page in 1..=3 {
            let mut page_query = query(page, None);
            page_query.sort = vec![AccountSort {
                field: AccountSortField::Groups,
                direction,
            }];
            let result = store
                .list_accounts(page_query, Default::default())
                .await
                .unwrap();
            assert_eq!(result.total, 5);
            actual.extend(result.items.into_iter().map(|item| item.account.id));
        }
        assert_eq!(actual, expected, "{direction:?}");
    }
    let mut combined = Vec::new();
    for page in 1..=3 {
        use AccountSortField::{CreatedAt, Groups, LastUsedAt, PlanType, ReloginCount, Usage};
        use SortDirection::{Asc, Desc};
        let mut request = query(page, None);
        request.sort = [
            (Usage, Desc),
            (LastUsedAt, Asc),
            (Groups, Asc),
            (PlanType, Asc),
            (ReloginCount, Desc),
            (CreatedAt, Desc),
        ]
        .into_iter()
        .map(|(field, direction)| AccountSort { field, direction })
        .collect();
        let result = store
            .list_accounts(
                request,
                AccountListContext {
                    plan_sort: Some(&plans),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        combined.extend(result.items.into_iter().map(|item| item.account.id));
    }
    assert_eq!(combined, ["b", "x", "y", "z", "a"]);
    database.close().await;
}

#[tokio::test]
async fn plan_sort_keeps_large_equal_time_groups_stable_and_filters_on_raw_values() {
    let Some(database) = TestDatabase::create("account_plan_scale").await else {
        return;
    };
    sqlx::query(
        "insert into provider_accounts (
            id, provider_kind, name, authentication_kind, provider_credentials_json,
            has_refresh_token, credential_state, credential_observed_at, created_at, updated_at,
            plan_type, provider_quota_json, quota_observed_at
         )
         select 'sort_' || lpad(i::text, 5, '0'), 'openai', 'row ' || i, 'oauth',
                '{}', false, 'ready', now(), now(), now(),
                case when i % 2 = 1 then 'plus' end, '{\"plan_type\":\"free\"}', now()
           from generate_series(1, 10000) i",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    // 新批量导入尚无统计信息时，广泛匹配的查询也不能逐行重扫全部状态。
    let store = PgAdminAccountStore::new(
        database.pool.clone(),
        None,
        gateway_store::postgres::ObservabilityQueryBudget::try_new_with_timeout(
            1,
            Duration::from_secs(1),
            Duration::from_secs(5),
        )
        .unwrap(),
    );
    let plans = Plans(ProviderAdminRegistry::new([]).unwrap());
    let query = |page, plan_type| AccountListQuery {
        page,
        page_size: PageSize::new(100).unwrap(),
        provider_kind: Some(ProviderKind::new("openai").unwrap()),
        group_filter: None,
        search: Some("sort_".to_owned()),
        status: Some(AccountStatus::Normal),
        plan_type,
        sort: vec![AccountSort {
            field: AccountSortField::PlanType,
            direction: SortDirection::Asc,
        }],
    };
    for (page, raw, total, first) in [
        (50, None, 10000, Some(9802)),
        (51, None, 10000, Some(1)),
        (100, None, 10000, Some(9801)),
        (101, None, 10000, None),
        (1, Some("plus"), 5000, Some(1)),
        (1, Some("free"), 0, None),
    ] {
        let result = store
            .list_accounts(
                query(
                    page,
                    raw.map(|plan: &str| AccountPlanFilter::Raw(plan.to_owned())),
                ),
                AccountListContext {
                    plan_sort: Some(&plans),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(result.total, total);
        assert_eq!(result.summary.total, 10000);
        let expected = first
            .into_iter()
            .flat_map(|start| (0..100).map(move |i| format!("sort_{:05}", start + i * 2)))
            .collect::<Vec<_>>();
        assert_eq!(
            result
                .items
                .into_iter()
                .map(|item| item.account.id)
                .collect::<Vec<_>>(),
            expected
        );
    }
    database.close().await;
}

#[tokio::test]
async fn codex_plan_filters_match_aliases_before_paging_and_keep_provider_intersection() {
    let Some(database) = TestDatabase::create("codex_plan_filters").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let groups: &[&[&str]] = &[
        &["free", "free_workspace", "guest"],
        &["go"],
        &["plus"],
        &["prolite"],
        &["pro"],
        &["promax"],
        &["team", "self_serve_business_usage_based"],
        &["self_serve_business_prolite"],
        &[
            "business",
            "ent26",
            "enterprise",
            "hc",
            "enterprise_cbp_usage_based",
        ],
        &["enterprise_cbp_automation"],
        &["edu", "education"],
        &["edu_plus"],
        &["edu_pro"],
        &["sci"],
        &["sci_plus"],
    ];
    for aliases in groups {
        for raw in *aliases {
            let mut seed = account(&format!("acct_{raw}"), &format!("owner_{raw}"));
            seed.plan_type = Some((*raw).to_owned());
            repository.insert_provider_account(seed).await.unwrap();
        }
    }
    for (id, provider, raw) in [
        (
            "acct_premium_upper",
            "openai",
            "SELF_SERVE_BUSINESS_PROLITE",
        ),
        (
            "acct_premium_spaces",
            "openai",
            " self_serve_business_prolite ",
        ),
        ("acct_other_provider", "xai", "self_serve_business_prolite"),
        ("acct_future", "openai", "future-plan"),
        ("acct_unicode", "openai", "futur-étendu"),
    ] {
        let mut seed = account(id, &format!("owner_{id}"));
        seed.provider_kind = provider.to_owned();
        seed.plan_type = Some(raw.to_owned());
        repository.insert_provider_account(seed).await.unwrap();
    }
    let store = admin_account_store(&database.pool);
    let query = |filter| AccountListQuery {
        page: 1,
        page_size: PageSize::new(1).unwrap(),
        provider_kind: None,
        group_filter: None,
        search: None,
        status: None,
        plan_type: Some(filter),
        sort: vec![AccountSort {
            field: AccountSortField::CreatedAt,
            direction: SortDirection::Asc,
        }],
    };
    for aliases in groups {
        let filter = AccountPlanFilter::ProviderPlans {
            provider_kind: ProviderKind::new("openai").unwrap(),
            plan_types: aliases.iter().map(|raw| (*raw).to_owned()).collect(),
        };
        let mut expected = aliases
            .iter()
            .map(|raw| format!("acct_{raw}"))
            .collect::<Vec<_>>();
        if aliases[0] == "self_serve_business_prolite" {
            expected.extend([
                "acct_premium_upper".to_owned(),
                "acct_premium_spaces".to_owned(),
            ]);
        }
        let mut ids = Vec::new();
        for page_number in 1..=u32::try_from(expected.len()).unwrap() + 1 {
            let mut request = query(filter.clone());
            request.page = page_number;
            let result = store
                .list_accounts(request, Default::default())
                .await
                .unwrap();
            assert_eq!(result.total, expected.len() as u64, "{aliases:?}");
            ids.extend(
                result
                    .items
                    .iter()
                    .map(|item| item.account.id.as_str().to_owned()),
            );
        }
        ids.sort();
        expected.sort();
        assert_eq!(ids, expected, "{aliases:?}");
    }
    let premium = AccountPlanFilter::ProviderPlans {
        provider_kind: ProviderKind::new("openai").unwrap(),
        plan_types: vec!["self_serve_business_prolite".to_owned()],
    };
    let mut conflicting = query(premium.clone());
    conflicting.provider_kind = Some(ProviderKind::new("xai").unwrap());
    let result = store
        .list_accounts(conflicting, Default::default())
        .await
        .unwrap();
    assert_eq!(result.total, 0);
    assert!(result.items.is_empty());

    let mut searched = query(premium);
    searched.search = Some("acct_premium_upper".to_owned());
    let result = store
        .list_accounts(searched, Default::default())
        .await
        .unwrap();
    assert_eq!(result.total, 1);
    assert_eq!(result.items[0].account.id.as_str(), "acct_premium_upper");

    for raw in ["business", "team", "future-plan"] {
        let result = store
            .list_accounts(query(raw.into()), Default::default())
            .await
            .unwrap();
        assert_eq!(result.total, 1, "legacy raw filter {raw}");
        let expected = if raw == "future-plan" {
            "acct_future".to_owned()
        } else {
            format!("acct_{raw}")
        };
        assert_eq!(result.items[0].account.id.as_str(), expected);
    }
    let unicode = store
        .list_accounts(query("FUTUR-ÉTENDU".into()), Default::default())
        .await
        .unwrap();
    assert_eq!(unicode.total, 1);
    assert_eq!(unicode.items[0].account.id.as_str(), "acct_unicode");
    database.close().await;
}
