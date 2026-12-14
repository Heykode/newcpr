use std::sync::Arc;

use gateway_core::account::ProviderAccountId;

use gateway_admin::{
    AdminServices,
    model::provider_credentials::{
        AuthorizationMutationTarget, CompleteAuthorization, CredentialDeletion, ImportCredentials,
        ProviderQuotaRequest, RotateCredential, StartAuthorization,
    },
    ports::provider::ProviderAdminErrorKind,
};

use super::accounts::{
    FakeAccountStore, FakeProviderAdmin, context, document, events, recorded, revision,
};

#[tokio::test]
async fn openai_delete_should_commit_then_release_provider_resources() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    let store = FakeAccountStore::new("openai", events.clone());
    let services = service(provider, store.clone()).await;

    services
        .openai()
        .delete(deletion("acct_test"))
        .await
        .expect("delete credential");

    assert_eq!(
        recorded(&events),
        [
            "store.credential_details",
            "store.delete",
            "provider.account_unavailable",
            "provider.account_facts_changed",
        ]
    );
    assert_eq!(store.audit_requests(), ["request-openai"]);
}

#[tokio::test]
async fn openai_import_should_prepare_before_atomic_store_commit() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    let store = FakeAccountStore::new("openai", events.clone());
    let services = service(provider.clone(), store.clone()).await;

    services
        .openai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: Some(super::accounts::import_settings()),
            context: context("import-openai"),
            document: document(),
        })
        .await
        .expect("import credential");

    await_quota_requests(&provider, 1).await;

    assert_eq!(
        recorded(&events),
        [
            "provider.prepare_import",
            "store.commit_import",
            "provider.account_facts_changed",
            "store.credential_export_scopes",
            "provider.quota",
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
    assert_eq!(store.audit_requests(), ["import-openai"]);
}

#[tokio::test]
async fn openai_import_should_expose_only_explicit_public_errors_without_committing() {
    use gateway_admin::model::AdminErrorKind;

    for (provider_kind, admin_kind) in [
        (ProviderAdminErrorKind::Invalid, AdminErrorKind::Invalid),
        (
            ProviderAdminErrorKind::Unavailable,
            AdminErrorKind::Unavailable,
        ),
        (
            ProviderAdminErrorKind::BadGateway,
            AdminErrorKind::BadGateway,
        ),
    ] {
        let events = events();
        let provider = FakeProviderAdmin::new("openai", events.clone());
        provider
            .fail_next_with_public_message(provider_kind, "Codex PAT 验证失败，请检查令牌后重试");
        let store = FakeAccountStore::new("openai", events.clone());
        let services = service(provider, store.clone()).await;
        let error = services
            .openai()
            .import_document(ImportCredentials {
                outbound_proxy_id: None,
                settings: None,
                context: context("import-openai-pat-failure"),
                document: document(),
            })
            .await
            .expect_err("validation must fail before committing accounts");
        assert_eq!(error.kind(), admin_kind);
        assert_eq!(error.to_string(), "Codex PAT 验证失败，请检查令牌后重试");
        assert!(!format!("{error:?}").contains("secret token"));
        assert_eq!(recorded(&events), ["provider.prepare_import"]);
        assert!(store.audit_requests().is_empty());
    }
}

#[tokio::test]
async fn openai_import_should_refresh_quota_for_every_imported_account() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    provider.set_import_account_ids(&["acct_first", "acct_second"]);
    let store = FakeAccountStore::new("openai", events);
    let services = service(provider.clone(), store).await;

    let result = services
        .openai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("import-openai-batch"),
            document: document(),
        })
        .await
        .expect("import credentials");

    await_quota_requests(&provider, 2).await;

    assert_eq!(
        result.credential_ids,
        [
            ProviderAccountId::new("acct_first").expect("first account ID"),
            ProviderAccountId::new("acct_second").expect("second account ID"),
        ]
    );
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
async fn openai_import_should_remain_successful_when_quota_refresh_fails() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    provider.fail_next_quota(ProviderAdminErrorKind::Unavailable);
    let store = FakeAccountStore::new("openai", events);
    let services = service(provider.clone(), store).await;

    let result = services
        .openai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("import-openai-quota-failure"),
            document: document(),
        })
        .await
        .expect("committed import remains successful");

    await_quota_requests(&provider, 1).await;

    assert_eq!(
        result.credential_ids,
        [ProviderAccountId::new("acct_prepared").expect("account ID")]
    );
    assert_eq!(provider.quota_requests().len(), 1);
}

#[tokio::test]
async fn openai_authorization_create_should_observe_initial_quota() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    let store = FakeAccountStore::new("openai", events.clone());
    let services = service(provider.clone(), store.clone()).await;

    services
        .openai()
        .start_authorization(StartAuthorization {
            credential_proxy_id: None,
            outbound_proxy: None,
            context: context("oauth-start-openai-create"),
            name: "new OpenAI credential".to_owned(),
            reauthorization: None,
        })
        .await
        .expect("start authorization");
    services
        .openai()
        .complete_authorization(CompleteAuthorization {
            settings: Some(super::accounts::import_settings()),
            context: context("oauth-start-openai-create"),
            flow_id: "flow-test".to_owned(),
            callback_url: "http://localhost/callback?code=test&state=test".to_owned(),
        })
        .await
        .expect("complete authorization");

    await_quota_requests(&provider, 1).await;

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
    assert_eq!(store.audit_requests(), ["oauth-start-openai-create"]);
}

#[tokio::test]
async fn openai_authorization_create_should_remain_successful_when_initial_quota_fails() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    provider.fail_next_quota(ProviderAdminErrorKind::Unavailable);
    let store = FakeAccountStore::new("openai", events);
    let services = service(provider.clone(), store).await;

    services
        .openai()
        .start_authorization(StartAuthorization {
            credential_proxy_id: None,
            outbound_proxy: None,
            context: context("oauth-start-openai-quota-failure"),
            name: "new OpenAI credential".to_owned(),
            reauthorization: None,
        })
        .await
        .expect("start authorization");
    let result = services
        .openai()
        .complete_authorization(CompleteAuthorization {
            settings: None,
            context: context("oauth-start-openai-quota-failure"),
            flow_id: "flow-test".to_owned(),
            callback_url: "http://localhost/callback?code=test&state=test".to_owned(),
        })
        .await
        .expect("quota observation must not fail authorization");

    await_quota_requests(&provider, 1).await;

    assert_eq!(result.account_id.as_str(), "acct_prepared");
    assert_eq!(provider.quota_requests().len(), 1);
}

#[tokio::test]
async fn openai_authorization_store_failure_should_release_claim_for_retry() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    provider.retry_authorization_after_abort();
    let store = FakeAccountStore::new("openai", events.clone());
    store.fail_next_commit();
    let services = service(provider.clone(), store).await;
    let command = || CompleteAuthorization {
        settings: None,
        context: context("oauth-store-retry"),
        flow_id: "flow-test".to_owned(),
        callback_url: "http://localhost/callback?code=test&state=test".to_owned(),
    };

    services
        .openai()
        .start_authorization(StartAuthorization {
            credential_proxy_id: None,
            outbound_proxy: None,
            context: context("oauth-store-retry"),
            name: "new OpenAI credential".to_owned(),
            reauthorization: None,
        })
        .await
        .expect("start authorization");
    services
        .openai()
        .complete_authorization(command())
        .await
        .expect_err("Store commit must fail");
    services
        .openai()
        .complete_authorization(command())
        .await
        .expect("released claim must permit retry");

    await_quota_requests(&provider, 1).await;

    assert_eq!(
        recorded(&events),
        [
            "provider.start_authorization",
            "provider.complete_authorization",
            "store.commit_authorization",
            "authorization_guard.abort",
            "provider.complete_authorization",
            "store.commit_authorization",
            "authorization_guard.commit",
            "provider.account_facts_changed",
            "store.credential_export_scopes",
            "provider.quota",
        ]
    );
    assert!(provider.pending().is_none());
}

#[tokio::test]
async fn openai_import_provider_error_should_not_touch_store_transaction() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    provider.fail_next(ProviderAdminErrorKind::Invalid);
    let store = FakeAccountStore::new("openai", events.clone());
    let services = service(provider, store).await;

    services
        .openai()
        .import_document(ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("import-openai-error"),
            document: document(),
        })
        .await
        .expect_err("invalid Provider document");

    assert_eq!(recorded(&events), ["provider.prepare_import"]);
}

#[tokio::test]
async fn openai_reauthorization_should_commit_after_credential_revision_advances() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    let store = FakeAccountStore::new("openai", events.clone());
    let services = service(provider.clone(), store.clone()).await;
    services
        .openai()
        .start_authorization(StartAuthorization {
            credential_proxy_id: None,
            outbound_proxy: None,
            context: context("oauth-start-openai"),
            name: "reauthorize".to_owned(),
            reauthorization: Some(ProviderAccountId::new("acct_test").expect("account ID")),
        })
        .await
        .expect("start reauthorization");

    let pending = provider.pending().expect("pending envelope");
    assert_eq!(pending.provider_kind().as_str(), "openai");
    assert_eq!(
        pending.owner_binding().started_request_id(),
        "oauth-start-openai"
    );
    assert!(matches!(
        pending.target(),
        AuthorizationMutationTarget::Reauthorize { account_id }
            if account_id.as_str() == "acct_test"
    ));
    assert!(!format!("{pending:?}").contains("admin-test"));

    provider.set_current_credential_revision(revision(2));

    let result = services
        .openai()
        .complete_authorization(CompleteAuthorization {
            settings: None,
            context: context("oauth-complete-openai"),
            flow_id: "flow-test".to_owned(),
            callback_url: "http://localhost/callback?code=test&state=test".to_owned(),
        })
        .await
        .expect("complete reauthorization");

    await_quota_requests(&provider, 1).await;

    assert_eq!(result.credential_revision, Some(revision(3)));

    assert_eq!(
        recorded(&events),
        [
            "store.credential_details",
            "provider.start_authorization",
            "provider.complete_authorization",
            "store.commit_authorization",
            "guard.finish",
            "provider.account_facts_changed",
            "store.credential_export_scopes",
            "provider.quota",
        ]
    );
    assert_eq!(provider.quota_requests().len(), 1);
    assert_eq!(store.audit_requests(), ["oauth-complete-openai"]);
}

#[tokio::test]
async fn principal_rejection_stops_rotation_before_commit_or_success_audit() {
    for message in [
        "新凭据的账号主体与其他新令牌或当前账号不一致，请检查账号后重试",
        "无法确认新凭据与当前账号的主体连续性，请提供完整账号资料或使用新建授权",
    ] {
        let events = events();
        let provider = FakeProviderAdmin::new("openai", events.clone());
        let store = FakeAccountStore::new("openai", events.clone());
        let services = service(provider.clone(), store.clone()).await;
        provider.fail_next_with_public_message(ProviderAdminErrorKind::Conflict, message);
        let error = services
            .openai()
            .rotate(RotateCredential {
                mutation: gateway_admin::model::provider_credentials::CredentialMutation {
                    context: context("principal-rotation-rejected"),
                    account_id: ProviderAccountId::new("acct_test").unwrap(),
                },
                provider_material: document(),
            })
            .await
            .expect_err("principal rejection must stop the mutation");
        assert_eq!(
            recorded(&events),
            ["store.credential_details", "provider.prepare_rotation"]
        );
        assert!(store.audit_requests().is_empty());
        assert!(provider.quota_requests().is_empty());
        assert_eq!(error.message(), message);
    }
}

#[tokio::test]
async fn oauth_preparation_failure_stops_reauthorization_before_commit_or_success_audit() {
    for (kind, message) in [
        (
            ProviderAdminErrorKind::Invalid,
            "OpenAI 授权返回的凭据不完整或无效",
        ),
        (
            ProviderAdminErrorKind::Conflict,
            "OpenAI 授权流程正在处理或已被更新，请先检查授权状态",
        ),
    ] {
        let events = events();
        let provider = FakeProviderAdmin::new("openai", events.clone());
        let store = FakeAccountStore::new("openai", events.clone());
        let services = service(provider.clone(), store.clone()).await;
        services
            .openai()
            .start_authorization(StartAuthorization {
                credential_proxy_id: None,
                outbound_proxy: None,
                context: context("failed-reauthorization"),
                name: "reauthorize".to_owned(),
                reauthorization: Some(ProviderAccountId::new("acct_test").unwrap()),
            })
            .await
            .unwrap();
        provider.fail_next_with_public_message(kind, message);
        let error = services
            .openai()
            .complete_authorization(CompleteAuthorization {
                settings: None,
                context: context("failed-reauthorization"),
                flow_id: "flow-test".to_owned(),
                callback_url: "http://localhost/callback?code=test&state=test".to_owned(),
            })
            .await
            .expect_err("OAuth preparation failure must stop the mutation");
        assert_eq!(
            recorded(&events),
            [
                "store.credential_details",
                "provider.start_authorization",
                "provider.complete_authorization",
            ]
        );
        assert!(store.audit_requests().is_empty());
        assert!(provider.quota_requests().is_empty());
        assert_eq!(error.message(), message);
    }
}

async fn service(provider: Arc<FakeProviderAdmin>, store: Arc<FakeAccountStore>) -> AdminServices {
    super::AdminHarness::new()
        .provider(provider)
        .accounts(store)
        .build()
        .await
}

pub(super) async fn await_quota_requests(provider: &FakeProviderAdmin, expected: usize) {
    for _ in 0..100 {
        if provider.quota_requests().len() == expected {
            return;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(provider.quota_requests().len(), expected);
}

fn deletion(account_id: &str) -> CredentialDeletion {
    CredentialDeletion {
        delete_relogin: false,
        context: context("request-openai"),
        account_ids: vec![ProviderAccountId::new(account_id).expect("account ID")],
    }
}

#[tokio::test]
async fn reauthorization_with_import_settings_releases_claim_without_committing() {
    let events = events();
    let provider = FakeProviderAdmin::new("openai", events.clone());
    let store = FakeAccountStore::new("openai", events.clone());
    let services = service(provider, store.clone()).await;
    services
        .openai()
        .start_authorization(StartAuthorization {
            credential_proxy_id: None,
            outbound_proxy: None,
            context: context("reauthorization-settings"),
            name: "existing account".to_owned(),
            reauthorization: Some(ProviderAccountId::new("acct_test").expect("account ID")),
        })
        .await
        .expect("start reauthorization");
    let error = services
        .openai()
        .complete_authorization(CompleteAuthorization {
            settings: Some(super::accounts::import_settings()),
            context: context("reauthorization-settings"),
            flow_id: "flow-test".to_owned(),
            callback_url: "http://localhost/callback?code=test&state=test".to_owned(),
        })
        .await
        .expect_err("reauthorization must preserve settings");
    assert_eq!(error.kind(), gateway_admin::model::AdminErrorKind::Invalid);
    assert!(!recorded(&events).contains(&"store.commit_authorization"));
    assert!(store.import_settings().is_empty());
}

struct RecordingAccountPublication(super::accounts::EventLog);

impl gateway_core::runtime::SnapshotControl for RecordingAccountPublication {
    fn publish_committed(
        &self,
        revision: gateway_core::routing::ConfigRevision,
    ) -> futures::future::BoxFuture<'_, ()> {
        Box::pin(async move {
            assert_eq!(revision.get(), 2);
            self.0.lock().unwrap().push("snapshot.publish_committed");
        })
    }
}

#[tokio::test]
async fn authorization_receipt_replay_skips_exchange_commit_and_quota_even_after_cleanup_failure() {
    for kind in ["openai", "antigravity"] {
        let events = events();
        let provider = FakeProviderAdmin::new(kind, events.clone());
        provider.fail_authorization_cleanup();
        provider.fail_next_quota(ProviderAdminErrorKind::Unavailable);
        let store = FakeAccountStore::new(kind, events.clone());
        let services = super::AdminHarness::new()
            .provider(provider.clone())
            .accounts(store.clone())
            .snapshot(Arc::new(RecordingAccountPublication(events.clone())))
            .build()
            .await;
        let start = StartAuthorization {
            credential_proxy_id: None,
            outbound_proxy: None,
            context: context("receipt-start"),
            name: "synthetic account".into(),
            reauthorization: None,
        };
        if kind == "openai" {
            services.openai().start_authorization(start).await.unwrap();
        } else {
            services
                .antigravity()
                .unwrap()
                .start_authorization(start)
                .await
                .unwrap();
        }
        let command = || CompleteAuthorization {
            settings: Some(super::accounts::import_settings()),
            context: context("receipt-complete"),
            flow_id: "flow-receipt-test".into(),
            callback_url: "http://localhost/callback?code=test&state=test".into(),
        };
        let first = if kind == "openai" {
            services.openai().complete_authorization(command()).await
        } else {
            services
                .antigravity()
                .unwrap()
                .complete_authorization(command())
                .await
        }
        .unwrap();
        await_quota_requests(&provider, 1).await;
        let mut expected = vec![
            "provider.start_authorization",
            "provider.complete_authorization",
            "store.commit_authorization",
            "authorization_guard.commit",
            "provider.account_facts_changed",
            "snapshot.publish_committed",
            "store.credential_export_scopes",
            "provider.quota",
        ];
        assert_eq!(recorded(&events), expected, "{kind}");
        let second = if kind == "openai" {
            services.openai().complete_authorization(command()).await
        } else {
            services
                .antigravity()
                .unwrap()
                .complete_authorization(command())
                .await
        }
        .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(first, second);
        expected.push("snapshot.publish_committed");
        assert_eq!(
            recorded(&events),
            expected,
            "replay must not call provider or write the account again"
        );
        assert_eq!(provider.quota_requests().len(), 1);
        assert_eq!(store.import_settings().len(), 1);
    }
}

#[tokio::test]
async fn credential_import_should_return_while_initial_quota_is_pending() {
    for kind in ["openai", "xai"] {
        let provider = FakeProviderAdmin::new(kind, events());
        let release = provider.block_quota();
        let services = service(provider.clone(), FakeAccountStore::new(kind, events())).await;
        let command = ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("import-slow-quota"),
            document: document(),
        };
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            if kind == "openai" {
                services.openai().import_document(command).await
            } else {
                services.xai().import_document(command).await
            }
        })
        .await
        .expect("committed import must not wait for quota")
        .expect("import credentials");
        await_quota_requests(&provider, 1).await;
        assert_eq!(result.credential_ids.len(), 1);
        release.notify_one();
    }
}

#[tokio::test]
async fn google_initial_quota_does_not_block_import_or_authorization() {
    for oauth in [false, true] {
        let provider = FakeProviderAdmin::new("antigravity", events());
        let release = provider.block_quota();
        let store = FakeAccountStore::new("antigravity", events());
        let services = service(provider.clone(), store).await;
        let native = services.antigravity().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            if oauth {
                native
                    .start_authorization(StartAuthorization {
                        credential_proxy_id: None,
                        outbound_proxy: None,
                        context: context("quota-start"),
                        name: "google fixture".into(),
                        reauthorization: None,
                    })
                    .await
                    .unwrap();
                native
                    .complete_authorization(CompleteAuthorization {
                        settings: None,
                        context: context("quota-complete"),
                        flow_id: "quota-flow".into(),
                        callback_url: "http://localhost/callback?code=test&state=test".into(),
                    })
                    .await
                    .unwrap();
            } else {
                native
                    .import_document(ImportCredentials {
                        outbound_proxy_id: None,
                        settings: None,
                        context: context("quota-import"),
                        document: document(),
                    })
                    .await
                    .unwrap();
            }
        })
        .await
        .expect("a blocked upstream quota must not delay account creation");
        await_quota_requests(&provider, 1).await;
        release.notify_one();
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn native_import_observes_only_capable_accounts_owned_by_the_provider() {
    for (kind, capable) in [
        ("openai", true),
        ("xai", true),
        ("antigravity", true),
        ("openai", false),
    ] {
        let events = events();
        let provider = FakeProviderAdmin::new(kind, events.clone());
        provider.capabilities.lock().unwrap().quota_refresh = capable;
        provider.set_import_account_ids(&["acct_foreign", "acct_native"]);
        let store = FakeAccountStore::new(kind, events);
        let mut foreign = super::accounts::account_record("other");
        foreign.id = "acct_foreign".into();
        let mut native = super::accounts::account_record(kind);
        native.id = "acct_native".into();
        native.enabled = false;
        store.set_accounts(vec![foreign, native]);
        let services = service(provider.clone(), store).await;
        let command = ImportCredentials {
            outbound_proxy_id: None,
            settings: None,
            context: context("native-import-capabilities"),
            document: document(),
        };
        match kind {
            "openai" => services.openai().import_document(command).await,
            "xai" => services.xai().import_document(command).await,
            _ => {
                services
                    .antigravity()
                    .unwrap()
                    .import_document(command)
                    .await
            }
        }
        .unwrap();
        // The fake store and quota calls complete without I/O; let the spawned observer finish.
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        let observed = provider
            .quota_requests()
            .into_iter()
            .map(|q| q.account_id.as_str().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            observed,
            if capable {
                vec!["acct_native".to_owned()]
            } else {
                vec![]
            },
            "provider {kind}"
        );
    }
}
