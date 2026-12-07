//! HTTP 入口校验保留字段级错误；目标协议映射归 Provider 和 gateway-protocol。
use super::{
    chat_request,
    http::{Fixture, Session, json_body},
};
use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
async fn anonymous_tool_history_reaches_selected_provider_unchanged() {
    for streaming in [false, true] {
        let fixture = Fixture::new(Session::new(vec![
            super::created(),
            super::completed("answer"),
        ]))
        .await;
        let body = json!({"model":"model-a","stream":streaming,"messages":[
            {"role":"tool","content":"orphan heartbeat"},
            {"role":"assistant","tool_calls":[{"id":"call_a","type":"function","function":{"name":"lookup","arguments":"{}"}}]},
            {"role":"tool","content":"paired result"},
            {"role":"tool","tool_call_id":"call_a","content":"duplicate result"},
            {"role":"user","content":"continue"}
        ]});
        let response = fixture.post(body.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        if streaming {
            let (_, chunks) = super::delivery::sse_body(response).await;
            assert!(chunks.iter().all(|chunk| chunk.get("error").is_none()));
        } else {
            let output = json_body(response).await;
            assert_eq!(output["choices"][0]["message"]["content"], "answer");
        }
        let captured = fixture.execution.captured.lock().unwrap();
        assert_eq!(captured.as_ref().unwrap().body, body);
    }
}

#[tokio::test]
async fn refuses_known_unrepresentable_features_before_starting_execution() {
    for (name, value) in [
        ("n", json!(2)),
        ("store", json!(true)),
        ("functions", json!([{"name":"old"}])),
        ("function_call", json!("auto")),
        ("input", json!("not chat")),
        ("previous_response_id", json!("resp_previous")),
        ("audio", json!({"voice":"alloy","format":"wav"})),
    ] {
        let fixture = Fixture::new(Session::new(Vec::new())).await;
        let mut body = chat_request(false);
        body[name] = value;
        let response = fixture.post(body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{name}");
        let body = json_body(response).await;
        assert_eq!(body["error"]["param"], name, "{body}");
        assert!(
            fixture.execution.captured.lock().unwrap().is_none(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn rejects_unmapped_message_content_and_identity_fields() {
    for message in [
        json!({"role":"user","content":[{"type":"text","text":42}]}),
        json!({"role":"assistant","content":[{"type":"file","file":{"filename":"a.pdf","file_data":"data:application/pdf;base64,JVBERg=="}}]}),
        json!({"role":"tool","tool_call_id":"","content":"invalid identity"}),
    ] {
        let fixture = Fixture::new(Session::new(Vec::new())).await;
        let response = fixture
            .post(json!({"model":"model-a","messages":[message]}))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_body(response).await;
        assert!(
            body["error"]["param"]
                .as_str()
                .unwrap()
                .starts_with("messages")
        );
        assert!(fixture.execution.captured.lock().unwrap().is_none());
    }
}
