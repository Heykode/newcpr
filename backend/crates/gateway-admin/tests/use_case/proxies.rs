use async_trait::async_trait;
use gateway_admin::{
    model::{MutationContext, Revision, proxies::*},
    ports::{
        proxy::{ProbeRoute, ProxyProbe, ProxyStore},
        store::AdminStoreResult,
    },
};
use gateway_core::account::{OutboundProxy, ProviderAccountId};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

struct ControlledProbe {
    entered: Semaphore,
    release: Semaphore,
    success: bool,
}

#[async_trait]
impl ProxyProbe for ControlledProbe {
    async fn test_target(&self, _: &OutboundProxy, _: &str) -> TargetProbeResult {
        unreachable!("this fixture only probes exit information")
    }

    async fn test(&self, proxy: ProbeRoute<'_>, _: bool) -> ProxyTestResult {
        let ProbeRoute::Proxy(proxy) = proxy else {
            panic!("expected explicit proxy")
        };
        assert_eq!(proxy.endpoint(), "http://proxy.example:8080/");
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        ProxyTestResult {
            location: Default::default(),
            success: self.success,
            latency_ms: 12,
            exit_ip: self.success.then(|| "203.0.113.2".parse().unwrap()),
            exit_ipv4: self.success.then(|| "203.0.113.2".parse().unwrap()),
            exit_ipv6: None,
            message: if self.success {
                "连接成功"
            } else {
                "代理连接超时"
            }
            .to_owned(),
        }
    }
}

async fn wait_for_probes(probe: &ControlledProbe, count: u32) {
    tokio::time::timeout(Duration::from_secs(5), probe.entered.acquire_many(count))
        .await
        .expect("probes should start")
        .unwrap()
        .forget();
}

#[tokio::test]
async fn unsaved_proxy_probe_returns_success_and_failure_without_store_access() {
    for success in [true, false] {
        let probe = Arc::new(ControlledProbe {
            entered: Semaphore::new(0),
            release: Semaphore::new(1),
            success,
        });
        let services = super::AdminHarness::new().proxy_probe(probe).build().await;
        let result = services
            .proxies()
            .probe(
                ProbeRoute::Proxy(&OutboundProxy::parse("http://proxy.example:8080").unwrap()),
                false,
            )
            .await
            .expect("probe must not access unavailable store");
        assert_eq!(result.success, success);
        assert_eq!(result.exit_ip.is_some(), success);
        assert_eq!(result.latency_ms, 12);
    }
}

#[tokio::test]
async fn unsaved_proxy_probe_shares_test_limit_and_releases_slot_on_cancellation() {
    use gateway_admin::model::AdminErrorKind;

    let probe = Arc::new(ControlledProbe {
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
        success: true,
    });
    let services = Arc::new(
        super::AdminHarness::new()
            .proxy_probe(probe.clone())
            .build()
            .await,
    );
    let mut tasks = Vec::new();
    for detect_location in [false, true, false, true] {
        let service = services.clone();
        tasks.push(tokio::spawn(async move {
            service
                .proxies()
                .probe(
                    ProbeRoute::Proxy(&OutboundProxy::parse("http://proxy.example:8080").unwrap()),
                    detect_location,
                )
                .await
        }));
    }
    wait_for_probes(&probe, 4).await;
    let proxy = OutboundProxy::parse("http://proxy.example:8080").unwrap();
    assert_eq!(
        services
            .proxies()
            .probe(ProbeRoute::Proxy(&proxy), true)
            .await
            .unwrap_err()
            .kind(),
        AdminErrorKind::RateLimited
    );
    assert_eq!(
        services
            .proxies()
            .test(
                "saved",
                Revision::new(1).unwrap(),
                false,
                &super::accounts::context("probe-limit")
            )
            .await
            .unwrap_err()
            .kind(),
        AdminErrorKind::RateLimited
    );
    let cancelled = tasks.pop().unwrap();
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    let service = services.clone();
    tasks.push(tokio::spawn(async move {
        service
            .proxies()
            .probe(ProbeRoute::Proxy(&proxy), false)
            .await
    }));
    wait_for_probes(&probe, 1).await;
    probe.release.add_permits(4);
    for task in tasks {
        assert!(
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .success
        );
    }
}

#[derive(Default)]
pub(super) struct TestProxies {
    pub records: Option<Vec<ProxyRecord>>,
    pub delete_conflicts: std::collections::BTreeMap<String, &'static str>,
    pub events: Option<super::accounts::EventLog>,
    pub accounts: Option<Vec<ProxyAccountRef>>,
}

struct ImportGuard(super::accounts::EventLog);

impl gateway_admin::ports::proxy::ProxyImportGuard for ImportGuard {}

impl Drop for ImportGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap().push("proxy.release");
    }
}

#[async_trait]
impl ProxyStore for TestProxies {
    async fn test_targets(
        &self,
    ) -> gateway_admin::ports::store::AdminStoreResult<
        gateway_admin::model::proxies::ProxyTestTargets,
    > {
        unreachable!()
    }
    async fn replace_test_targets(
        &self,
        _: &gateway_admin::model::proxies::ProxyTestTargets,
        _: &gateway_admin::model::MutationContext,
    ) -> gateway_admin::ports::store::AdminStoreResult<gateway_admin::model::Revision> {
        unreachable!()
    }

    async fn remove_account(
        &self,
        _: &str,
        _: &ProviderAccountId,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        Err(super::unavailable("proxy"))
    }

    async fn reserve_import_pair(
        &self,
        id: &str,
        additional: Option<&str>,
    ) -> AdminStoreResult<gateway_admin::ports::proxy::ProxyImportReservation> {
        let events = self
            .events
            .as_ref()
            .ok_or_else(|| super::unavailable("proxy"))?;
        events.lock().unwrap().push("proxy.reserve");
        Ok(gateway_admin::ports::proxy::ProxyImportReservation {
            additional: match additional {
                Some(id) => {
                    let record = self.get(id).await?;
                    if !record.enabled {
                        return Err(super::unavailable("proxy"));
                    }
                    Some(ImportProxyBinding {
                        id: id.to_owned(),
                        proxy: record.proxy,
                    })
                }
                None => None,
            },
            binding: ImportProxyBinding {
                id: id.to_owned(),
                proxy: if self.records.is_some() {
                    let record = self.get(id).await?;
                    if !record.enabled {
                        return Err(super::unavailable("proxy"));
                    }
                    record.proxy
                } else {
                    OutboundProxy::parse("http://127.0.0.1:8080").unwrap()
                },
            },
            guard: Box::new(ImportGuard(events.clone())),
        })
    }
    async fn list(&self, _: ProxyListQuery) -> AdminStoreResult<ProxyPage> {
        Err(super::unavailable("proxy"))
    }
    async fn list_accounts(
        &self,
        query: ProxyAccountListQuery,
    ) -> AdminStoreResult<ProxyAccountPage> {
        let items = self
            .accounts
            .clone()
            .ok_or_else(|| super::unavailable("proxy"))?;
        Ok(ProxyAccountPage {
            total: items.len() as u64,
            items,
            page: query.page,
            page_size: query.page_size.get(),
        })
    }
    async fn get(&self, id: &str) -> AdminStoreResult<ProxyRecord> {
        self.records
            .as_ref()
            .and_then(|rows| rows.iter().find(|row| row.id == id))
            .cloned()
            .ok_or_else(|| super::unavailable("proxy"))
    }
    async fn create(&self, _: NewProxy, _: &MutationContext) -> AdminStoreResult<ProxyMutation> {
        Err(super::unavailable("proxy"))
    }
    async fn update(&self, _: UpdateProxy, _: &MutationContext) -> AdminStoreResult<ProxyMutation> {
        Err(super::unavailable("proxy"))
    }
    async fn preview_delete(&self, _: &[String]) -> AdminStoreResult<ProxyDeletePreview> {
        unreachable!("this fixture only tests ordered deletion")
    }
    async fn delete_checked(
        &self,
        command: &DeleteProxy,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        let id = &command.id;
        let revision = command.revision;
        assert!(command.binding_snapshot.is_none());
        if let Some(events) = &self.events {
            events.lock().unwrap().push("proxy.delete");
        }
        if let Some(&resource) = self.delete_conflicts.get(id) {
            return Err(gateway_admin::ports::store::AdminStoreError::new(
                gateway_admin::ports::store::AdminStoreErrorKind::Conflict,
                resource,
                "private conflict",
            ));
        }
        let record = self.get(id).await?;
        if record.revision != revision {
            return Err(gateway_admin::ports::store::AdminStoreError::new(
                gateway_admin::ports::store::AdminStoreErrorKind::StaleRevision,
                "proxy",
                "stale proxy",
            ));
        }
        Revision::new(revision.get() + 1).map_err(|_| super::unavailable("proxy"))
    }
    async fn record_test(
        &self,
        _: &str,
        _: Revision,
        _: ProxyTestResult,
        _: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation> {
        Err(super::unavailable("proxy"))
    }
}

fn proxy_records() -> Vec<ProxyRecord> {
    (0..4)
        .map(|index| ProxyRecord {
            enabled: true,
            auto_location: false,
            detected_location: None,
            request_location: None,
            id: format!("proxy_{index}"),
            name: format!("Proxy {index}"),
            proxy: OutboundProxy::parse("http://proxy.example:8080").unwrap(),
            revision: Revision::new(index + 1).unwrap(),
            account_count: 0,
            business_account_count: 0,
            maintenance_account_count: 0,
            pending_profile_count: None,
            last_test_at: None,
            last_test: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        })
        .collect()
}

struct RecordingProxyPublication(super::accounts::EventLog);

impl gateway_core::runtime::SnapshotControl for RecordingProxyPublication {
    fn publish_committed(
        &self,
        revision: gateway_core::routing::ConfigRevision,
    ) -> futures::future::BoxFuture<'_, ()> {
        Box::pin(async move {
            assert_eq!(revision.get(), 4);
            self.0.lock().unwrap().push("snapshot.publish_committed");
        })
    }
}

#[tokio::test]
async fn batch_delete_keeps_distinct_proxy_conflicts_and_their_sources() {
    use gateway_admin::ports::proxy::{PROXY_BINDINGS, PROXY_BUSY, PROXY_REFERENCE, PROXY_STALE};
    let cases = [
        (PROXY_BUSY, "账号导入"),
        (PROXY_REFERENCE, "仍在使用"),
        (PROXY_BINDINGS, "关联已变化"),
        (PROXY_STALE, "已被修改或删除"),
    ];
    let services = super::AdminHarness::new()
        .proxies(Arc::new(TestProxies {
            delete_conflicts: cases
                .iter()
                .map(|&(name, _)| (name.to_owned(), name))
                .collect(),
            ..Default::default()
        }))
        .build()
        .await;
    let commands = cases.map(|(id, _)| {
        Ok(DeleteProxy {
            id: id.to_owned(),
            binding_snapshot: None,
            revision: Revision::new(1).unwrap(),
        })
    });
    let results = services
        .proxies()
        .delete_batch(
            commands.into(),
            &super::accounts::context("delete-conflicts"),
        )
        .await
        .unwrap();
    assert_eq!(results.len(), cases.len());
    for (result, (_, hint)) in results.into_iter().zip(cases) {
        let ProxyBatchResult::Completed(Err(error)) = result else {
            panic!("expected a conflict")
        };
        assert!(error.message().contains(hint));
        assert!(!error.message().contains("private conflict"));
        assert!(error.error_details().is_some());
    }
}

#[tokio::test]
async fn batch_delete_publishes_last_commit_once_and_preserves_ordered_failures() {
    use super::accounts::{context, events, recorded};
    use std::sync::Arc;

    let events = events();
    let services = super::AdminHarness::new()
        .proxies(Arc::new(TestProxies {
            events: Some(events.clone()),
            records: Some(proxy_records()),
            ..Default::default()
        }))
        .snapshot(Arc::new(RecordingProxyPublication(events.clone())))
        .build()
        .await;
    let commands = [
        Ok(DeleteProxy {
            id: "proxy_0".to_owned(),
            binding_snapshot: None,
            revision: Revision::new(1).unwrap(),
        }),
        Ok(DeleteProxy {
            id: "proxy_1".to_owned(),
            binding_snapshot: None,
            revision: Revision::new(1).unwrap(),
        }),
        Ok(DeleteProxy {
            id: "proxy_2".to_owned(),
            binding_snapshot: None,
            revision: Revision::new(3).unwrap(),
        }),
        Ok(DeleteProxy {
            id: "missing".to_owned(),
            binding_snapshot: None,
            revision: Revision::new(1).unwrap(),
        }),
        Ok(DeleteProxy {
            id: "proxy_3".to_owned(),
            binding_snapshot: None,
            revision: Revision::new(1).unwrap(),
        }),
    ];
    let results = services
        .proxies()
        .delete_batch(commands.into(), &context("proxy-delete-batch"))
        .await
        .unwrap();
    assert!(matches!(results[0], ProxyBatchResult::Completed(Ok(_))));
    assert!(matches!(results[1], ProxyBatchResult::Completed(Err(_))));
    assert!(matches!(results[2], ProxyBatchResult::Completed(Ok(_))));
    assert!(matches!(results[3], ProxyBatchResult::Completed(Err(_))));
    assert!(matches!(results[4], ProxyBatchResult::Skipped));
    assert_eq!(
        recorded(&events),
        [
            "proxy.delete",
            "proxy.delete",
            "proxy.delete",
            "proxy.delete",
            "snapshot.publish_committed"
        ]
    );
}

#[async_trait]
impl ProxyProbe for TestProxies {
    async fn test_target(&self, _: &OutboundProxy, _: &str) -> TargetProbeResult {
        unreachable!("this fixture only probes exit information")
    }

    async fn test(&self, _: ProbeRoute<'_>, _: bool) -> ProxyTestResult {
        panic!("unexpected proxy probe")
    }
}

#[tokio::test]
async fn linked_accounts_share_plan_resolution_and_only_read_cached_quota() {
    use super::accounts::{FakeProviderAdmin, events};
    use gateway_admin::model::{PageSize, provider_credentials::ProviderQuota};
    use std::sync::Arc;

    for (stored, cached, expected) in [
        (None, Some("free"), Some("free")),
        (Some("unknown"), Some("free"), Some("free")),
        (Some("plus"), Some("free"), Some("plus")),
        (None, None, None),
    ] {
        let provider = FakeProviderAdmin::new("openai", events());
        provider.set_quota(ProviderQuota {
            weekly_recovery_pending: false,
            shift_usage: None,
            paused_windows: Default::default(),
            credits: None,
            plan_type_display: None,
            plan_type: cached.map(str::to_owned),
            observed_at: None,
            refresh_token_expires_at: None,
            windows: vec![],
            limit_reached: false,
            provider_data: None,
        });
        let services = super::AdminHarness::new()
            .provider(provider.clone())
            .proxies(Arc::new(TestProxies {
                accounts: Some(vec![ProxyAccountRef {
                    business_bound: true,
                    maintenance_bound: false,
                    platform_icon: None,
                    id: "acct_plan".to_owned(),
                    name: "套餐测试".to_owned(),
                    email: None,
                    provider_kind: "openai".to_owned(),
                    authentication_kind: "oauth".to_owned(),
                    plan_type: stored.map(str::to_owned),
                    plan_type_display: None,
                    groups: vec![],
                    enabled: true,
                }]),
                ..Default::default()
            }))
            .build()
            .await;
        let result = services
            .proxies()
            .list_accounts(ProxyAccountListQuery {
                proxy_id: "proxy_plan".to_owned(),
                page: 1,
                page_size: PageSize::new(20).unwrap(),
                search: String::new(),
            })
            .await
            .unwrap();
        assert_eq!(result.items[0].plan_type.as_deref(), expected);
        assert_eq!(
            result.items[0].plan_type_display.as_deref(),
            match expected {
                Some("free") => Some("openai display: free"),
                Some("plus") => Some("openai display: plus"),
                _ => None,
            }
        );
        let requests = provider.quota_requests();
        assert_eq!(requests.len(), usize::from(stored != Some("plus")));
        assert!(requests.iter().all(|request| !request.refresh));
    }
}

#[tokio::test]
async fn credential_import_keeps_proxy_reserved_until_commit_and_releases_on_errors() {
    use super::accounts::{
        FakeAccountStore, FakeProviderAdmin, context, document, events, recorded,
    };
    use gateway_admin::model::provider_credentials::ImportCredentials;
    use gateway_admin::ports::provider::ProviderAdminErrorKind;
    use std::sync::Arc;

    for kind in ["openai", "xai"] {
        for failure in [None, Some("prepare"), Some("commit")] {
            let events = events();
            let provider = FakeProviderAdmin::new(kind, events.clone());
            let store = FakeAccountStore::new(kind, events.clone());
            if failure == Some("prepare") {
                provider.fail_next(ProviderAdminErrorKind::Unavailable);
            }
            if failure == Some("commit") {
                store.fail_next_commit();
            }
            let services = super::AdminHarness::new()
                .provider(provider)
                .accounts(store)
                .proxies(Arc::new(TestProxies {
                    events: Some(events.clone()),
                    ..Default::default()
                }))
                .build()
                .await;
            let command = ImportCredentials {
                outbound_proxy_id: Some("proxy_import".to_owned()),
                settings: None,
                context: context("reserved-import"),
                document: document(),
            };
            let result = if kind == "openai" {
                services.openai().import_document(command).await
            } else {
                services.xai().import_document(command).await
            };
            assert_eq!(result.is_err(), failure.is_some());
            let events = recorded(&events);
            let expected = if failure == Some("prepare") {
                vec!["proxy.reserve", "provider.prepare_import", "proxy.release"]
            } else {
                vec![
                    "proxy.reserve",
                    "provider.prepare_import",
                    "store.commit_import",
                    "proxy.release",
                ]
            };
            assert_eq!(&events[..expected.len()], expected);
        }
    }
}

#[tokio::test]
async fn linked_antigravity_accounts_preserve_google_subscription_description() {
    use super::accounts::{FakeProviderAdmin, events};
    use gateway_admin::model::{PageSize, provider_credentials::ProviderQuota};
    use std::sync::Arc;
    let provider = FakeProviderAdmin::new("antigravity", events());
    provider.set_quota(ProviderQuota {
        weekly_recovery_pending: false,
        shift_usage: None,
        paused_windows: Default::default(),
        credits: None,
        plan_type: Some("google-ai-pro".to_owned()),
        plan_type_display: Some("Google AI Pro subscription".to_owned()),
        observed_at: None,
        refresh_token_expires_at: None,
        windows: vec![],
        limit_reached: false,
        provider_data: None,
    });
    let services = super::AdminHarness::new()
        .provider(provider.clone())
        .proxies(Arc::new(TestProxies {
            accounts: Some(vec![ProxyAccountRef {
                business_bound: true,
                maintenance_bound: false,
                platform_icon: None,
                id: "acct_google_plan".to_owned(),
                name: "Google plan".to_owned(),
                email: None,
                provider_kind: "antigravity".to_owned(),
                authentication_kind: "oauth".to_owned(),
                plan_type: Some("google-ai-pro".to_owned()),
                plan_type_display: None,
                groups: vec![],
                enabled: true,
            }]),
            ..Default::default()
        }))
        .build()
        .await;
    let result = services
        .proxies()
        .list_accounts(ProxyAccountListQuery {
            proxy_id: "proxy_plan".to_owned(),
            page: 1,
            page_size: PageSize::new(20).unwrap(),
            search: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(
        result.items[0].plan_type_display.as_deref(),
        Some("Google AI Pro subscription")
    );
    assert!(
        provider
            .quota_requests()
            .iter()
            .all(|request| !request.refresh)
    );
}
