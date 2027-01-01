//! 使用账号授权范围内的目标模型和重写后的 Messages 输入做本地 BPE 估算。

use std::sync::OnceLock;

use gateway_core::operation::TokenCountRequest;
use gateway_protocol::anthropic::ANTHROPIC_PROTOCOL;

use super::*;

impl CodexProvider {
    pub(super) async fn execute_count_tokens(
        &self,
        request: &TokenCountRequest,
        candidate: &ProviderCandidate,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        if request.payload().protocol() != ANTHROPIC_PROTOCOL || request.requires_native_protocol()
        {
            return Err(provider_error(
                ProviderErrorKind::Unsupported,
                UpstreamSendState::NotSent,
            ));
        }
        let model = candidate
            .upstream_model()
            .cloned()
            .ok_or_else(chat::request_error)?;
        let started = Instant::now();
        let lease = self
            .selector
            .select_with_cyber_policy(
                &SelectCodexCredential {
                    upstream_model: model.as_str(),
                    request_url: &self.responses_url,
                    attempt: &context,
                    session_affinity_key: None,
                    guardian: false,
                },
                None,
                None,
                ResponsesEligibility::LocalCount,
                None,
            )
            .await
            .map_err(map_selection_error)?;
        let wait_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut body: Map<String, Value> =
            serde_json::from_slice(request.payload().body()).map_err(|_| chat::request_error())?;
        context.rewrite_count_prompt(ANTHROPIC_PROTOCOL, &mut body);
        body.insert("model".to_owned(), Value::String(model.as_str().to_owned()));
        gateway_protocol::anthropic::validate_count_request(&body)
            .map_err(|_| chat::request_error())?;
        self.local_count_stream(body, model, context, lease, wait_ms)
    }

    fn local_count_stream(
        &self,
        body: Map<String, Value>,
        model: UpstreamModelId,
        context: AttemptContext,
        lease: CodexCredentialLease,
        account_selection_wait_ms: u64,
    ) -> Result<ProviderStream, ProviderError> {
        let metadata = ProviderCallMetadata::new(
            ProviderKind::new(PROVIDER_NAME).map_err(|_| chat::request_error())?,
            model.clone(),
            lease.account_id().clone(),
            UpstreamTransport::new("local_tokenizer").map_err(|_| chat::request_error())?,
        )
        .with_credential_revision(lease.account().revision())
        .with_selection_observation(ProviderSelectionObservation::new(
            account_selection_wait_ms,
            lease.capacity_snapshot(),
        ));
        let events: EventStream = Box::pin(async_stream::try_stream! {
            // BPE 是 CPU 密集任务，按可用核数限制进程内并发；断开后由工作线程持有名额直到退出
            static WORKERS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
            let workers = WORKERS.get_or_init(|| tokio::sync::Semaphore::new(
                std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
            ));
            let permit = tokio::select! {
                biased;
                _ = context.cancellation().cancelled() => Err(provider_error(ProviderErrorKind::Cancelled, UpstreamSendState::NotSent)),
                _ = context.deadline().wait() => Err(provider_error(ProviderErrorKind::Timeout, UpstreamSendState::NotSent)),
                result = workers.acquire() => result.map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent)),
            }?;
            let cancellation = context.cancellation().clone();
            let deadline = context.deadline();
            let count = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let check = || {
                    if cancellation.is_cancelled() { Err(provider_error(ProviderErrorKind::Cancelled, UpstreamSendState::NotSent)) }
                    else if deadline.is_elapsed() { Err(provider_error(ProviderErrorKind::Timeout, UpstreamSendState::NotSent)) }
                    else { Ok(()) }
                };
                check()?;
                let segments = messages_segments(&body);
                static O200K: OnceLock<Result<tiktoken_rs::CoreBPE, ()>> = OnceLock::new();
                let encoder = O200K.get_or_init(|| tiktoken_rs::o200k_base().map_err(|_| ()))
                    .as_ref().map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
                check()?;
                Ok::<u64, ProviderError>(u64::try_from(encoder.encode_ordinary(&segments.join("\n")).len()).unwrap_or(u64::MAX))
            });
            let count = tokio::select! {
                biased;
                _ = context.cancellation().cancelled() => Err(provider_error(ProviderErrorKind::Cancelled, UpstreamSendState::NotSent)),
                _ = context.deadline().wait() => Err(provider_error(ProviderErrorKind::Timeout, UpstreamSendState::NotSent)),
                result = count => result.map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent)).and_then(std::convert::identity),
            }?;
            let meta = ResponseMeta::new(context.request_id().as_str(), model.as_str());
            yield ProviderEvent::canonical(GatewayEvent::Started(meta.clone()));
            let wire = ProtocolWireEvent::raw_json(ANTHROPIC_PROTOCOL, serde_json::to_vec(&serde_json::json!({"input_tokens":count})).map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?.into()).map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
            yield ProviderEvent::wire(wire).with_fact(GatewayEvent::Completed(meta.with_finish_reason(FinishReason::Stop)));
        });
        // 估算没有发送上游请求，不能计入账号响应成功率或上游用量
        Ok(ProviderStream::local(metadata, events, lease))
    }
}

fn push(segments: &mut Vec<String>, value: &Value) {
    if value.is_null() {
        return;
    }
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    let text = text.trim();
    if !text.is_empty() {
        segments.push(text.to_owned());
    }
}

fn fields(segments: &mut Vec<String>, value: &Value, names: &[&str]) {
    for name in names {
        push(segments, &value[name]);
    }
}

fn messages_segments(body: &Map<String, Value>) -> Vec<String> {
    let mut segments = Vec::new();
    if let Some(system) = body.get("system") {
        content_segments(system, &mut segments);
    }
    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        push(&mut segments, &message["role"]);
        content_segments(&message["content"], &mut segments);
    }
    for tool in body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        fields(
            &mut segments,
            tool,
            &["type", "name", "description", "input_schema"],
        );
    }
    if let Some(choice) = body.get("tool_choice") {
        if choice.is_string() {
            push(&mut segments, choice);
        } else {
            fields(&mut segments, choice, &["type", "name"]);
        }
    }
    segments
}

fn content_segments(content: &Value, segments: &mut Vec<String>) {
    if content.is_string() {
        push(segments, content);
        return;
    }
    if let Some(parts) = content.as_array() {
        for part in parts {
            content_segments(part, segments);
        }
        return;
    }
    if !content.is_object() {
        return;
    }
    match content
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "text" => push(segments, &content["text"]),
        "thinking" => push(segments, &content["thinking"]),
        "tool_use" | "server_tool_use" | "mcp_tool_use" => {
            fields(segments, content, &["id", "name", "input"])
        }
        kind if kind.ends_with("tool_result") => {
            fields(segments, content, &["tool_use_id", "tool_call_id"]);
            content_segments(&content["content"], segments);
        }
        "document" if content.pointer("/source/type").and_then(Value::as_str) == Some("text") => {
            fields(segments, content, &["title", "context"]);
            fields(segments, &content["source"], &["data", "content"]);
        }
        "web_search_result" | "search_result" => {
            fields(segments, content, &["source", "title", "url", "page_age"]);
            content_segments(&content["content"], segments);
        }
        "web_fetch_result" => {
            fields(segments, content, &["url", "retrieved_at"]);
            content_segments(&content["content"], segments);
        }
        "code_execution_result"
        | "bash_code_execution_result"
        | "text_editor_code_execution_result" => {
            fields(segments, content, &["stdout", "stderr", "return_code"]);
            content_segments(&content["content"], segments);
            content_segments(&content["output"], segments);
        }
        "tool_reference" => push(segments, &content["tool_name"]),
        "image" | "input_audio" | "audio" | "video" | "redacted_thinking" | "document" => {}
        "" => push(segments, content),
        _ => push(segments, &content["text"]),
    }
}
