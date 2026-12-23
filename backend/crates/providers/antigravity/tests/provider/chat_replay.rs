//! 验证真实 Chat 转换与发送边界的签名回放、终态和会话隔离

use super::execution::frozen_profile;
use crate::support::{Fixture, context, context_with_request, model_request};
use futures::StreamExt;
use gateway_core::{
    account::{CredentialRevision, CredentialState, ProviderAccount, QuotaState},
    engine::{
        AttemptContext, ModelRequestId, RequestAttemptContext,
        provider::{Provider, ProviderRequest},
    },
    event::GatewayEvent,
    lifecycle::CancellationToken,
    operation::{GenerateRequest, Operation, ProtocolPayload},
    policy::ClientApiKeyId,
};
use gateway_protocol::chat_completions::ChatAccumulator;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

const MODEL: &str = "gemini-test";

fn setup(fixture: Fixture) -> Fixture {
    {
        let mut catalog = fixture.store.primary().catalog.lock().unwrap();
        let (_, bytes) = catalog.as_mut().unwrap();
        let mut value: Value = serde_json::from_slice(bytes).unwrap();
        value["models"][MODEL] = json!({"displayName":"Gemini"});
        *bytes = value.to_string().into();
    }
    fixture
}

async fn turn(fixture: &Fixture, messages: &[Value], stream: bool, session: &str) -> Option<Value> {
    turn_with_context(
        fixture,
        messages,
        stream,
        session,
        context(frozen_profile(), CancellationToken::new()),
    )
    .await
}

async fn turn_with_context(
    fixture: &Fixture,
    messages: &[Value],
    stream: bool,
    session: &str,
    ctx: AttemptContext,
) -> Option<Value> {
    let body = json!({"model":MODEL,"messages":messages,"stream":stream});
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("chat_completions", body.as_object().unwrap().clone())
            .unwrap()
            .with_context(
                json!({"headers":{"x-session-id":session}})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
    ));
    let mut upstream = fixture
        .provider
        .clone()
        .execute(
            ProviderRequest::new(operation, model_request(stream, MODEL).candidate().clone()),
            ctx,
        )
        .await
        .unwrap();
    let mut projected = ChatAccumulator::default();
    let mut reply = None;
    while let Some(event) = upstream.next().await {
        let event = event.ok()?;
        let terminal = event
            .canonical_facts()
            .iter()
            .any(|f| matches!(f, GatewayEvent::Completed(_)));
        for event in upstream.translate_native_response(event, terminal).unwrap() {
            if let Some(wire) = event.wire_event() {
                if let Some(raw) = wire.raw_json_body() {
                    reply = Some(serde_json::from_slice::<Value>(raw).unwrap());
                } else {
                    projected.push(wire.data()).unwrap();
                }
            }
        }
    }
    Some(reply.unwrap_or_else(|| projected.finish().unwrap())["choices"][0]["message"].clone())
}

async fn last_contents(server: &MockServer) -> Value {
    let request = server.received_requests().await.unwrap().pop().unwrap();
    let mut body = request.body_json::<Value>().unwrap();
    if request.url.path().starts_with("/v1internal:") {
        body["request"]["contents"].take()
    } else {
        assert!(request.url.path().starts_with("/v1alpha:"));
        body["contents"].take()
    }
}

#[tokio::test]
async fn signed_replay_isolated_by_client_key_project_and_credential_revision() {
    let server = MockServer::start().await;
    let fixture = setup(Fixture::with_project(&server.uri()));
    let parts = json!([{"text":"Hello","thoughtSignature":"signed-owner"}]);
    Mock::given(path("/v1internal:generateContent"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "response":{"candidates":[{"content":{"parts":parts},"finishReason":"STOP"}]}
        })))
        .mount(&server)
        .await;
    let first = json!({"role":"user","content":"Start"});
    turn(
        &fixture,
        std::slice::from_ref(&first),
        false,
        "same-session",
    )
    .await
    .unwrap();
    let history = [
        first,
        json!({"role":"assistant","content":"Hello"}),
        json!({"role":"user","content":"Continue"}),
    ];
    let plain = json!([{"text":"Hello"}]);
    // 同一 Provider 实例和会话名；另一 Client Key 不得取到首个 Key 的签名。
    let other_client = context_with_request(
        RequestAttemptContext::new(
            ModelRequestId::new("req_other_client").unwrap(),
            ClientApiKeyId::new("key_other_client").unwrap(),
        )
        .with_request_profile(Some(frozen_profile().into())),
        CancellationToken::new(),
    );
    turn_with_context(&fixture, &history, false, "same-session", other_client)
        .await
        .unwrap();
    assert_eq!(last_contents(&server).await[1]["parts"], plain);
    turn(&fixture, &history, false, "same-session")
        .await
        .unwrap();
    assert_eq!(last_contents(&server).await[1]["parts"], parts);

    for (project, expected) in [("other-project", &plain), ("fixture-project", &parts)] {
        {
            let mut catalog = fixture.store.primary().catalog.lock().unwrap();
            let (_, bytes) = catalog.as_mut().unwrap();
            let mut value: Value = serde_json::from_slice(bytes).unwrap();
            value["project"] = project.into();
            *bytes = value.to_string().into();
        }
        fixture.catalog.invalidate();
        turn(&fixture, &history, false, "same-session")
            .await
            .unwrap();
        assert_eq!(&last_contents(&server).await[1]["parts"], expected);
    }

    // 同一账号重新授权，目录可延续，但旧凭据版本的签名不能续用。
    let revision = CredentialRevision::new(2).unwrap();
    {
        let mut loaded = fixture.store.primary().loaded.lock().unwrap();
        let account = &loaded.account;
        loaded.account = ProviderAccount::new(
            account.id().clone(),
            account.provider().clone(),
            account.name().to_owned(),
            account.upstream_user_id().map(str::to_owned),
            account.authentication_kind().to_owned(),
            revision,
            account.access_token_expires_at(),
        )
        .with_profile(None, None, account.plan_type().map(str::to_owned))
        .with_account_facts(
            true,
            CredentialState::Ready,
            QuotaState::unknown(),
            None,
            None,
        );
        fixture
            .store
            .primary()
            .catalog
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .0
            .revision = revision;
    }
    fixture.catalog.invalidate();
    turn(&fixture, &history, false, "same-session")
        .await
        .unwrap();
    assert_eq!(last_contents(&server).await[1]["parts"], plain);
    assert_eq!(fixture.store.active_leases(), 0);
}

#[tokio::test]
async fn first_followup_replays_signed_native_parts_in_their_original_positions() {
    let server = MockServer::start().await;
    let fixture = setup(Fixture::with_project(&server.uri()));
    let parts = json!([{"thought":true,"text":"reason"},{"text":"你"},{"text":"好","thoughtSignature":"signed-text"},{"text":"","thoughtSignature":"signed-tail"}]);
    let reply =
        json!({"response":{"candidates":[{"content":{"parts":parts},"finishReason":"STOP"}]}});
    Mock::given(path("/v1internal:generateContent"))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .mount(&server)
        .await;
    let mut frames = String::new();
    for part in parts.as_array().unwrap() {
        frames.push_str(&format!(
            "data: {}\n\n",
            json!({"response":{"candidates":[{"content":{"parts":[part]}}]}})
        ));
    }
    frames.push_str("data: {\"response\":{\"candidates\":[{\"finishReason\":\"STOP\"}]}}\n\n");
    Mock::given(path("/v1internal:streamGenerateContent"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(frames, "text/event-stream"))
        .mount(&server)
        .await;
    for stream in [false, true] {
        let session = if stream { "sse" } else { "json" };
        let first = json!({"role":"user","content":"Hello"});
        let answer = turn(&fixture, std::slice::from_ref(&first), stream, session)
            .await
            .unwrap();
        assert_eq!(answer["content"], "你好");
        let follow = json!({"role":"user","content":"Continue"});
        let messages = [
            first.clone(),
            json!({"role":"assistant","content":answer["content"]}),
            follow.clone(),
        ];
        for (id, previous, expected) in [
            (session, messages.clone(), parts.clone()),
            ("other", messages.clone(), json!([{"text":"你好"}])),
            ("", messages.clone(), json!([{"text":"你好"}])),
            (
                session,
                [
                    first.clone(),
                    json!({"role":"assistant","content":"edited"}),
                    follow.clone(),
                ],
                json!([{"text":"edited"}]),
            ),
            (
                session,
                [
                    json!({"role":"user","content":"different"}),
                    messages[1].clone(),
                    follow.clone(),
                ],
                json!([{"text":"你好"}]),
            ),
        ] {
            turn(&fixture, &previous, stream, id).await.unwrap();
            assert_eq!(last_contents(&server).await[1]["parts"], expected);
        }
    }
}

#[tokio::test]
async fn tool_replay_matches_arguments_and_the_delivered_call_ids() {
    let server = MockServer::start().await;
    let fixture = setup(Fixture::new(&server.uri()));
    let first = json!({"role":"user","content":"Use tools"});
    let parts = json!([
        {"functionCall":{"name":"lookup","args":{"n":2}},"thoughtSignature":"signed-call"},
        {"functionCall":{"id":"native-id","name":"read"}}
    ]);
    let final_parts = json!([{"text":"Done"},{"text":"","thoughtSignature":"final"}]);
    for (stream, endpoint) in [(false, "generateContent"), (true, "streamGenerateContent")] {
        let calls = parts.clone();
        let text = final_parts.clone();
        Mock::given(path(format!("/v1alpha:{endpoint}")))
            .respond_with(move |request: &wiremock::Request| {
                let body: Value = request.body_json().unwrap();
                let parts = if body["contents"].as_array().unwrap().len() == 1 {
                    &calls
                } else {
                    &text
                };
                let reply =
                    json!({"candidates":[{"content":{"parts":parts},"finishReason":"STOP"}]});
                if stream {
                    ResponseTemplate::new(200)
                        .set_body_raw(format!("data: {reply}\n\n"), "text/event-stream")
                } else {
                    ResponseTemplate::new(200).set_body_json(reply)
                }
            })
            .mount(&server)
            .await;
    }
    for stream in [false, true] {
        let answer = turn(&fixture, std::slice::from_ref(&first), stream, "tools")
            .await
            .unwrap();
        let generated_id = answer["tool_calls"][0]["id"].as_str().unwrap();
        let tool = json!({"role":"tool","tool_call_id":generated_id,"content":"done"});
        let other = json!({"role":"tool","tool_call_id":"native-id","content":"read"});
        for n in [2, 3] {
            let mut answer = answer.clone();
            answer["tool_calls"][0]["function"]["arguments"] = json!({"n":n}).to_string().into();
            let mut history = vec![first.clone(), answer, tool.clone(), other.clone()];
            let reply = turn(&fixture, &history, stream, "tools").await.unwrap();
            let contents = last_contents(&server).await;
            assert_eq!(
                contents[2]["parts"][0]["functionResponse"]["name"],
                "lookup"
            );
            assert_eq!(
                contents[2]["parts"][1]["functionResponse"]["id"],
                "native-id"
            );
            if n == 2 {
                assert_eq!(contents[1]["parts"], parts);
                assert!(
                    contents[2]["parts"][0]["functionResponse"]
                        .get("id")
                        .is_none()
                );
                history.push(json!({"role":"assistant","content":reply["content"]}));
                history.push(json!({"role":"user","content":"Continue"}));
                turn(&fixture, &history, stream, "tools").await.unwrap();
                let followup = last_contents(&server).await;
                assert_eq!(followup[1]["parts"], parts);
                assert_eq!(followup[3]["parts"], final_parts);
            } else {
                assert_eq!(
                    contents[1]["parts"][0]["thoughtSignature"],
                    "skip_thought_signature_validator"
                );
                assert_eq!(
                    contents[2]["parts"][0]["functionResponse"]["id"],
                    generated_id
                );
            }
        }
    }
}

#[tokio::test]
async fn interrupted_stream_does_not_publish_signed_history() {
    let server = MockServer::start().await;
    let fixture = setup(Fixture::new(&server.uri()));
    let first = json!({"role":"user","content":"hello"});
    let candidate = json!({"candidates":[{"content":{"parts":[{"text":"partial","thoughtSignature":"lost"}]}}]});
    Mock::given(path("/v1alpha:streamGenerateContent"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(format!("data: {candidate}\n\n"), "text/event-stream"),
        )
        .mount(&server)
        .await;
    assert!(
        turn(&fixture, std::slice::from_ref(&first), true, "session")
            .await
            .is_none()
    );
    let follow = [
        first,
        json!({"role":"assistant","content":"partial"}),
        json!({"role":"user","content":"continue"}),
    ];
    assert!(turn(&fixture, &follow, true, "session").await.is_none());
    assert_eq!(
        last_contents(&server).await[1]["parts"],
        json!([{"text":"partial"}])
    );
}

#[tokio::test]
async fn identical_text_with_conflicting_signatures_keeps_the_followup_unsigned() {
    let server = MockServer::start().await;
    let fixture = setup(Fixture::new(&server.uri()));
    let first = json!({"role":"user","content":"Hello"});
    for signature in ["first", "second", "third"] {
        server.reset().await;
        let reply = json!({"candidates":[{"content":{"parts":[{"text":"Hi","thoughtSignature":signature}]},"finishReason":"STOP"}]});
        Mock::given(path("/v1alpha:generateContent"))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply))
            .mount(&server)
            .await;
        let mut history = vec![first.clone()];
        if signature == "third" {
            history.extend([
                json!({"role":"assistant","content":"Hi"}),
                json!({"role":"user","content":"Again"}),
            ]);
        }
        turn(&fixture, &history, false, "same").await.unwrap();
        if signature == "third" {
            let received = server.received_requests().await.unwrap();
            let sent: Value = serde_json::from_slice(&received[0].body).unwrap();
            assert_eq!(sent["contents"][1]["parts"], json!([{"text":"Hi"}]));
        }
    }
}
