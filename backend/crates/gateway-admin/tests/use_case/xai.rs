use std::sync::Arc;

use gateway_core::account::ProviderAccountId;

use gateway_admin::{
    AdminServices,
    model::provider_credentials::{
        CompleteAuthorization, ImportCredentials, ProviderQuotaRequest, StartAuthorization,
    },
    ports::provider::ProviderAdminErrorKind,
};

use super::accounts::{FakeAccountStore, FakeProviderAdmin, context, document, events, recorded};

#[tokio::test]
async fn xai_import_should_prepare_before_atomic_store_commit() {
    let events = events();
    let provider = FakeProviderAdmin::new("xai", events.clone());
    let store = FakeAccountStore::new("xai", events.clone());
    let services = service(provider.clone(), store.clone()).await;

    services
        .xai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: Some(super::accounts::import_settings()),
            context: context("import-xai"),
            document: document(),
        })
        .await
        .expect("import xAI credential");
    super::openai::await_quota_requests(&provider, 1).await;

    assert_eq!(
        recorded(&events),
        [
            "provider.prepare_import",
            "store.commit_import",
            "provider.account_facts_changed",
            "store.credential_export_scopes",
            "provider.quota"
        ]
    );
    assert_eq!(
        provider.quota_requests(),
        [ProviderQuotaRequest {
            account_id: ProviderAccountId::new("acct_prepared").expect("account ID"),
            refresh: true,
            rolling_usage: None,
        }]
    );
    assert_eq!(
        store.import_settings(),
        [Some(super::accounts::import_settings())]
    );
    assert_eq!(store.audit_requests(), ["import-xai"]);
}

#[tokio::test]
async fn xai_import_should_refresh_quota_for_every_imported_account() {
    let events = events();
    let provider = FakeProviderAdmin::new("xai", events.clone());
    provider.set_import_account_ids(&["acct_first", "acct_second"]);
    let store = FakeAccountStore::new("xai", events);
    let services = service(provider.clone(), store).await;

    services
        .xai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("import-xai-batch"),
            document: document(),
        })
        .await
        .expect("import credentials");
    super::openai::await_quota_requests(&provider, 2).await;

    assert_eq!(
        provider.quota_requests(),
        [
            ProviderQuotaRequest {
                account_id: ProviderAccountId::new("acct_first").expect("first account ID"),
                refresh: true,
                rolling_usage: None,
            },
            ProviderQuotaRequest {
                account_id: ProviderAccountId::new("acct_second").expect("second account ID"),
                refresh: true,
                rolling_usage: None,
            },
        ]
    );
}

#[tokio::test]
async fn xai_import_should_remain_successful_when_quota_refresh_fails() {
    let events = events();
    let provider = FakeProviderAdmin::new("xai", events.clone());
    provider.fail_next_quota(ProviderAdminErrorKind::Unavailable);
    let store = FakeAccountStore::new("xai", events);
    let services = service(provider.clone(), store).await;

    let result = services
        .xai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("import-xai-quota-failure"),
            document: document(),
        })
        .await
        .expect("committed import remains successful");
    super::openai::await_quota_requests(&provider, 1).await;

    assert_eq!(result.credential_ids.len(), 1);
    assert_eq!(provider.quota_requests().len(), 1);
}

#[tokio::test]
async fn xai_import_store_failure_should_not_observe_quota_or_invalidate_provider_facts() {
    let events = events();
    let provider = FakeProviderAdmin::new("xai", events.clone());
    let store = FakeAccountStore::new("xai", events.clone());
    store.fail_next_commit();
    let services = service(provider.clone(), store).await;
    services
        .xai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("import-xai-store-failure"),
            document: document(),
        })
        .await
        .expect_err("store commit fails");
    tokio::task::yield_now().await;
    assert_eq!(
        recorded(&events),
        ["provider.prepare_import", "store.commit_import"]
    );
    assert!(provider.quota_requests().is_empty());
}

#[tokio::test]
async fn xai_first_authorization_commits_before_refreshing_quota_and_survives_refresh_failure() {
    for fail in [false, true] {
        let events = events();
        let provider = FakeProviderAdmin::new("xai", events.clone());
        if fail {
            provider.fail_next_quota(ProviderAdminErrorKind::Unavailable);
        }
        let store = FakeAccountStore::new("xai", events.clone());
        let services = service(provider.clone(), store.clone()).await;
        let started = services
            .xai()
            .start_authorization(StartAuthorization {
                agent_name: None,
                authentication_kind: None,
                credential_proxy_id: None,
                outbound_proxy: None,
                context: context("oauth-create-xai"),
                name: "new xAI credential".into(),
                reauthorization: None,
            })
            .await
            .expect("start authorization");
        let result = services
            .xai()
            .complete_authorization(CompleteAuthorization {
                settings: None,
                context: context("oauth-create-xai"),
                flow_id: started.flow_id,
                callback_url: "http://localhost/callback?code=test&state=test".into(),
            })
            .await
            .expect("quota observation must not fail authorization");
        super::openai::await_quota_requests(&provider, 1).await;
        assert_eq!(
            recorded(&events),
            [
                "provider.start_authorization",
                "provider.complete_authorization",
                "store.commit_authorization",
                "provider.account_facts_changed",
                "store.credential_export_scopes",
                "provider.quota",
            ]
        );
        assert_eq!(result.account_id.as_str(), "acct_prepared");
        assert_eq!(
            provider.quota_requests(),
            [ProviderQuotaRequest {
                account_id: result.account_id,
                refresh: true,
                rolling_usage: None,
            }]
        );
        assert_eq!(store.import_settings(), [None]);
        assert_eq!(store.audit_requests(), ["oauth-create-xai"]);
    }
}

async fn service(provider: Arc<FakeProviderAdmin>, store: Arc<FakeAccountStore>) -> AdminServices {
    super::AdminHarness::new()
        .provider(provider)
        .accounts(store)
        .build()
        .await
}
