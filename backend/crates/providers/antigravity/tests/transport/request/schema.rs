//! 在实际出站边界检查缺失类型推导、原始数据保真及非原生 Gemini 入口隔离。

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

fn field(body: &str, name: &str) -> Box<RawValue> {
    let fields: std::collections::BTreeMap<String, Box<RawValue>> =
        serde_json::from_str(body).unwrap();
    fields[name].clone()
}

fn assert_unchanged_before_platform_prompt(sent: &RawValue, original: &str) {
    // 原生生成/计数会追加平台提示词，独立搜索会追加搜索提示词；这些是既有行为。
    assert!(
        sent.get()
            .starts_with(original[..original.len() - 1].trim_end())
    );
}

#[tokio::test]
async fn native_gemini_schema_infers_nested_types_and_preserves_nullable_unions() {
    let (client, server) = setup().await;
    let schema = json!({"properties":{
        "assets":{
            "anyOf":[{"properties":{},"type":"OBJECT"},{"nullable":true}],
            "properties":{"entries":{"items":{"properties":{"label":{"type":"STRING"}}}}}
        },
        "choice":{"oneOf":[{"properties":{}},{"type":"STRING"}]},
        "intersection":{"allOf":[{"properties":{}},{"description":"preserved"}]},
        "properties":{"properties":{"items":{"type":"STRING"},"type":{"items":{}}}}
    },"required":["assets"]});
    let mut expected = schema.clone();
    expected["type"] = json!("OBJECT");
    expected["properties"]["assets"]["type"] = json!("OBJECT");
    expected["properties"]["assets"]["properties"]["entries"]["type"] = json!("ARRAY");
    expected["properties"]["assets"]["properties"]["entries"]["items"]["type"] = json!("OBJECT");
    expected["properties"]["choice"]["oneOf"][0]["type"] = json!("OBJECT");
    expected["properties"]["intersection"]["allOf"][0]["type"] = json!("OBJECT");
    expected["properties"]["properties"]["type"] = json!("OBJECT");
    expected["properties"]["properties"]["properties"]["type"]["type"] = json!("ARRAY");
    for spelling in ["functionDeclarations", "function_declarations"] {
        for mode in [GenerateMode::Json, GenerateMode::Stream] {
            for mixed in [false, true] {
                let mut body = json!({"tools":[{spelling:[
                    {"name":"save_assets","parameters":schema},
                    {"name":"save_list","parameters":{"items":{"type":"STRING"}}}
                ]}],"toolConfig":{"functionCallingConfig":{"mode":"ANY"}}});
                if mixed {
                    body["tools"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"googleSearch":{}}));
                }
                client
                    .generate(
                        &project(),
                        None,
                        Generation {
                            model: "gemini-fixture",
                            token: "fixture",
                            body: body.to_string().as_bytes(),
                            mode,
                            headers: &[],
                        },
                    )
                    .await
                    .unwrap();
                let sent: Value = serde_json::from_str(received(&server).await.get()).unwrap();
                assert_eq!(sent["tools"].as_array().unwrap().len(), 1);
                assert_eq!(sent["tools"][0][spelling][0]["parameters"], expected);
                assert_eq!(
                    sent["tools"][0][spelling][1]["parameters"],
                    json!({"items":{"type":"STRING"},"type":"ARRAY"})
                );
                assert_eq!(sent["toolConfig"], body["toolConfig"]);
            }
        }
    }
}

#[tokio::test]
async fn native_gemini_schema_edits_only_missing_types_without_reserializing_other_values() {
    let (client, server) = setup().await;
    let schema = r#"{ "properties" : { "value" : { "type":"STRING", "default":{"properties":{}}, "examples":[{"items":{}}] } }, "x":1e+09, "x":98765432109876543210987654 }"#;
    let body = format!(
        r#"{{ "tools" : [ {{ "functionDeclarations" : [ {{ "name":"save", "description":"literal properties and items", "parameters":{schema}, "parametersJsonSchema":{{"properties":{{}}}}, "parameters_json_schema":{{"items":{{}}}} }} ], "unknown":{{"properties":{{}}}} }} ], "systemInstruction":{{"parts":[{{"text":"Keep all instructions."}}]}}, "contents":[{{"parts":[{{"functionCall":{{"name":"save","args":{{"properties":{{}},"items":{{}}}}}}}},{{"functionResponse":{{"name":"save","response":{{"properties":{{}},"type":1e+09,"type":98765432109876543210987654}}}}}},{{"thoughtSignature":"opaque"}}]}}], "generationConfig":{{"responseSchema":{{"properties":{{}}}}}} }}"#
    );
    let patched = format!("{},\"type\":\"OBJECT\"}}", &schema[..schema.len() - 1]);
    let expected = body.replace(schema, &patched);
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
    let first = received(&server).await;
    for name in ["tools", "contents", "generationConfig"] {
        assert_eq!(field(first.get(), name).get(), field(&expected, name).get());
    }
    let instruction: Value =
        serde_json::from_str(field(first.get(), "systemInstruction").get()).unwrap();
    assert_eq!(
        instruction["parts"].as_array().unwrap().last().unwrap(),
        &json!({"text":"Keep all instructions."})
    );
    client
        .generate(
            &project(),
            None,
            Generation {
                model: "gemini-fixture",
                token: "fixture",
                body: first.get().as_bytes(),
                mode: GenerateMode::Json,
                headers: &[],
            },
        )
        .await
        .unwrap();
    assert_eq!(
        field(received(&server).await.get(), "tools").get(),
        field(&expected, "tools").get()
    );
}

#[tokio::test]
async fn native_gemini_schema_keeps_explicit_types_and_ambiguous_or_invalid_shapes() {
    let (client, server) = setup().await;
    for schema in [
        r#"{"type":"STRING","properties":{}}"#,
        r#"{"type":["OBJECT","NULL"],"properties":{}}"#,
        r#"{"type":null,"properties":{}}"#,
        r#"{"type":"","properties":{}}"#,
        r#"{"type":"OBJECT","type":"STRING","properties":{}}"#,
        r#"{"properties":{},"items":{}}"#,
        r#"{"properties":{},"properties":{}}"#,
        r#"{"items":{},"items":{}}"#,
        r#"{"properties":[],"items":{}}"#,
        r#"{"properties":{},"items":null}"#,
        r#"{"properties":null}"#,
        r#"{"properties":[]}"#,
        r#"{"items":[]}"#,
        r#"{"items":true}"#,
        r#"{"required":["label"]}"#,
        r#"{"anyOf":[{"type":"STRING"},{"nullable":true}]}"#,
        r#"{"default":{"properties":{}},"examples":[{"items":{}}]}"#,
        "null",
        "true",
        "[]",
        "{}",
    ] {
        let body = format!(
            r#"{{"tools":[{{"functionDeclarations":[{{"name":"save","parameters":{schema}}}]}}]}}"#
        );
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
        assert_unchanged_before_platform_prompt(&received(&server).await, &body);
    }
    for body in [
        r#"{"tools":null}"#,
        r#"{"tools":{}}"#,
        r#"{"tools":[null,{"functionDeclarations":null},{"functionDeclarations":[null]}]}"#,
        r#"{"tools":[{"functionDeclarations":[{"parameters":{"properties":{}}}]}],"tools":[]}"#,
        r#"{"tools":[{"functionDeclarations":[{"parameters":{"properties":{}}}],"functionDeclarations":[]}]}"#,
        r#"{"tools":[{"functionDeclarations":[{"parameters":{"properties":{}}}],"function_declarations":[]}]}"#,
        r#"{"tools":[{"functionDeclarations":[{"parameters":{"properties":{}},"parameters":{}}]}]}"#,
    ] {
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
        assert_unchanged_before_platform_prompt(&received(&server).await, body);
    }
}

#[tokio::test]
async fn native_gemini_schema_does_not_change_chat_search_count_or_other_models() {
    let (client, server) = setup().await;
    let body = r#"{ "tools" : [{"functionDeclarations":[{"name":"save","parameters":{"properties":{"list":{"items":{}}}}}]}] }"#;
    for (model, mode) in [
        ("other-model", GenerateMode::Json),
        ("other-model", GenerateMode::Stream),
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
        assert_unchanged_before_platform_prompt(&received(&server).await, body);
    }
    client
        .count_tokens(&project(), "fixture", body.as_bytes(), &[])
        .await
        .unwrap();
    assert_unchanged_before_platform_prompt(&received(&server).await, body);
}
