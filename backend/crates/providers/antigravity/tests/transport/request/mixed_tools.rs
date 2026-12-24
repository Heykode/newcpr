//! 从 Cloud Code 接收端检查普通生成、独立搜索、Chat 和计数各自的工具合同。

use crate::{
    profile::Selection,
    transport::{GenerateMode, Generation, OAuthClient, Route},
};
use serde_json::{Value, json, value::RawValue};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

fn project() -> Route {
    Route::Project {
        project: "p".into(),
        prediction_tier: None,
    }
}

async fn setup() -> (OAuthClient, MockServer) {
    let server = MockServer::start().await;
    for (action, media) in [
        ("generateContent", "application/json"),
        ("streamGenerateContent", "text/event-stream"),
        ("countTokens", "application/json"),
    ] {
        Mock::given(path(format!("/v1internal:{action}")))
            .respond_with(ResponseTemplate::new(200).set_body_raw("{}", media))
            .mount(&server)
            .await;
    }
    let client = crate::transport::ClientPool::default()
        .client(
            &server.uri().parse().unwrap(),
            &super::super::client_account(None),
            &Selection::default().resolve("2.34.0", None),
            &[],
        )
        .unwrap();
    (client, server)
}

async fn received(server: &MockServer) -> Box<RawValue> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        request: Box<RawValue>,
    }
    let requests = server.received_requests().await.unwrap();
    serde_json::from_slice::<Envelope>(&requests.last().unwrap().body)
        .unwrap()
        .request
}

#[tokio::test]
async fn native_gemini_mixed_tools_keep_functions_history_and_selection() {
    let (client, server) = setup().await;
    let functions =
        r#"[{ "name":"lookup","parameters":{"x":1e+09,"x":98765432109876543210987654} }]"#;
    let history = r#"[{"parts":[{"functionResponse":{"name":"lookup","response":{"googleSearch":{}}},"thoughtSignature":"fixture"}]}]"#;
    for (decl, search, config, flag) in [
        (
            "functionDeclarations",
            "googleSearch",
            "toolConfig",
            "includeServerSideToolInvocations",
        ),
        (
            "function_declarations",
            "google_search",
            "tool_config",
            "include_server_side_tool_invocations",
        ),
    ] {
        for mode in [GenerateMode::Json, GenerateMode::Stream] {
            // 同对象和独立对象中各有搜索；config 故意位于 tools 前面。
            let body = format!(
                r#"{{"{config}":{{"{flag}":true,"functionCallingConfig":{{"mode":"ANY","allowedFunctionNames":["lookup"]}}}},"contents":{history},"tools":[{{"{search}":{{}}}},{{"{decl}":{functions},"{search}":{{}}}},{{}}]}}"#
            );
            client
                .generate(
                    &project(),
                    None,
                    Generation {
                        model: "gemini-fixture",
                        token: "fixture",
                        body: body.as_bytes(),
                        mode,
                        headers: &[],
                    },
                )
                .await
                .unwrap();
            let raw = received(&server).await;
            assert!(raw.get().contains(functions));
            assert!(raw.get().contains(history));
            let sent: Value = serde_json::from_str(raw.get()).unwrap();
            assert_eq!(sent["tools"].as_array().unwrap().len(), 2);
            assert_eq!(sent["tools"][0].as_object().unwrap().len(), 1);
            assert_eq!(sent["tools"][0][decl][0]["name"], "lookup");
            assert_eq!(sent["tools"][1], json!({}));
            assert_eq!(
                sent[config],
                json!({"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["lookup"]}})
            );
        }
    }
}

#[tokio::test]
async fn native_gemini_mixed_tools_preserve_other_tools_and_out_of_scope_requests() {
    let (client, server) = setup().await;
    let functions = json!({"functionDeclarations":[{"name":"lookup"}]});
    let search = json!({"googleSearch":{}});
    let code = json!({"codeExecution":{}});
    let flag = json!({"includeServerSideToolInvocations":true});
    for (tools, expected, config) in [
        (json!([search]), json!([search]), Some(&flag)),
        (json!([functions]), json!([functions]), Some(&flag)),
        (
            json!([{"functionDeclarations":[]},search]),
            json!([{"functionDeclarations":[]},search]),
            Some(&flag),
        ),
        (
            json!([functions, search, code]),
            json!([functions, code]),
            Some(&flag),
        ),
        (json!([functions, search]), json!([functions]), None),
    ] {
        let body = json!({"tools":tools,"toolConfig":flag}).to_string();
        client
            .generate(
                &project(),
                None,
                Generation {
                    model: "gemini-fixture",
                    token: "fixture",
                    body: body.as_bytes(),
                    mode: GenerateMode::Json,
                    headers: &[],
                },
            )
            .await
            .unwrap();
        let sent: Value = serde_json::from_str(received(&server).await.get()).unwrap();
        assert_eq!(sent["tools"], expected);
        assert_eq!(sent.get("toolConfig"), config);
    }
    let mixed = json!([functions, search]);
    let body = json!({"tools":mixed,"toolConfig":flag}).to_string();
    for (model, mode) in [
        ("other-model", GenerateMode::Json),
        ("gemini-fixture", GenerateMode::Chat { stream: false }),
        ("gemini-fixture", GenerateMode::Chat { stream: true }),
        ("gemini-fixture", GenerateMode::WebSearch),
    ] {
        client
            .generate(
                &project(),
                None,
                Generation {
                    model,
                    token: "fixture",
                    body: body.as_bytes(),
                    mode,
                    headers: &[],
                },
            )
            .await
            .unwrap();
        let sent: Value = serde_json::from_str(received(&server).await.get()).unwrap();
        assert_eq!(sent["tools"], mixed);
        assert_eq!(sent["toolConfig"], flag);
    }
    client
        .count_tokens(&project(), "fixture", body.as_bytes(), &[])
        .await
        .unwrap();
    let counted: Value = serde_json::from_str(received(&server).await.get()).unwrap();
    assert_eq!(counted["tools"], mixed);
}
