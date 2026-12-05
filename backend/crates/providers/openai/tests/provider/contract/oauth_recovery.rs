use super::*;
use gateway_core::operation::CompactRequest;

fn endpoint_request(kind: &str) -> ProviderRequest {
    let payload =
        |value: Value| RawJsonPayload::new("openai", Bytes::from(value.to_string())).unwrap();
    match kind {
        "responses" => planned_request("openai", http_generate_operation()),
        "compact" => planned_request(
            "openai",
            Operation::Compact(CompactRequest::from_raw_json(payload(
                json!({"model":"gpt-5.4","input":[]}),
            ))),
        ),
        "search" => planned_provider_endpoint_request(
            "openai",
            Operation::Search(StandaloneSearchRequest::from_raw_json(payload(
                json!({"model":"gpt-search","commands":{}}),
            ))),
        ),
        "images" | "images-edit" => planned_provider_endpoint_request(
            "openai",
            Operation::GenerateImage(ImageRequest::from_raw_json(
                if kind == "images" {
                    ImageRequestKind::Generation
                } else {
                    ImageRequestKind::Edit
                },
                payload(json!({"model":"gpt-image-2.6-flare","prompt":"test"})),
            )),
        ),
        "live" => crate::provider::live::live_request(),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn native_endpoint_success_rearms_oauth_recovery_after_token_rotation() {
    for (kind, endpoint, success) in [
        ("responses", "/codex/responses", ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string("event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_recovery\",\"model\":\"gpt-5.4\"}}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_recovery\",\"model\":\"gpt-5.4\",\"status\":\"completed\",\"output\":[]}}\n\n")),
        ("compact", "/codex/responses/compact", ResponseTemplate::new(200).set_body_json(json!({"id":"cmp_recovery","object":"response.compaction","output":[{"type":"compaction","encrypted_content":"synthetic-compaction"}]}))),
        ("search", "/codex/alpha/search", ResponseTemplate::new(200).set_body_json(json!({"output":[]}))),
        ("images", "/codex/images/generations", ResponseTemplate::new(200).set_body_json(json!({"data":[]}))),
        ("images-edit", "/codex/images/edits", ResponseTemplate::new(200).set_body_json(json!({"data":[]}))),
        ("live", "/codex/realtime/calls", ResponseTemplate::new(201)
            .insert_header("location", "/v1/live/call_recovery")
            .insert_header("content-type", "application/sdp").set_body_string("v=0\r\n")),
    ] {
        let server = MockServer::start().await;
        let store = Arc::new(MemoryAccountStore::default());
        let id = "acct_provider_contract";
        create_account(&store, id).await;
        let provider = provider_with_base_url_and_retry_budget(&store, server.uri(), 0);
        for step in 0..3 {
            server.reset().await;
            let response = if step == 1 { success.clone() } else {
                ResponseTemplate::new(401).set_body_json(json!({"error":{"code":"token_revoked","message":"rejected access token"}}))
            };
            Mock::given(method("POST")).and(path(endpoint)).respond_with(response).expect(1).mount(&server).await;
            let mut stream = provider.execute(endpoint_request(kind), fallback_transport_context("req_oauth_recovery")).await.unwrap();
            let mut errors = Vec::new();
            let mut completed = false;
            while let Some(event) = stream.next().await {
                match event {
                    Ok(event) => completed |= event.canonical_facts().iter().any(|fact| matches!(fact, GatewayEvent::Completed(_))),
                    Err(error) => errors.push(error),
                }
            }
            assert_eq!(errors.is_empty(), step == 1, "{kind}, step {step}: {errors:?}");
            assert_eq!(completed, step == 1, "{kind}, step {step}");
            server.verify().await;
            if step != 1 {
                let account = store.account(id).unwrap();
                assert_eq!(account.credential_state(), CredentialState::Ready, "{kind}, step {step}");
                assert!(account.access_token_expires_at().unwrap() <= SystemTime::now());
            }
            if step == 0 {
                store.repository().rotate_refreshed_oauth_secret(&store.account(id).unwrap(), secret("renewed-access"), Some(SystemTime::now()+Duration::from_secs(3600)), None).await.unwrap();
            }
        }
    }
}
