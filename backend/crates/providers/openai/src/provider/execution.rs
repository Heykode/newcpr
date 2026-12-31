//! OpenAI attempt 的选择、发送与响应流执行。

use crate::transport::client::{EndpointBody, EndpointResponse};
use gateway_protocol::openai::OPENAI_PROTOCOL;

use super::*;
use crate::transport::{CodexTransportDecision, ModelRefreshHint, ResponseChunk};

impl CodexProvider {
    pub(super) async fn resolve_turn_affinity(
        &self,
        affinity: Option<CodexSessionAffinity>,
        context: &AttemptContext,
    ) -> Result<Option<CodexSessionAffinity>, ProviderError> {
        let Some(affinity) = affinity else {
            return Ok(None);
        };
        let affinity = affinity.with_policy(context.account_selection_policy().account_affinity());
        if context.is_diagnostic_required_account() {
            return Ok(Some(affinity));
        }
        let Some(alias_key) = affinity.turn_alias_key() else {
            return Ok(Some(affinity));
        };
        let Some(alias) = self
            .selector
            .lookup_session_alias(alias_key)
            .await
            .map_err(|()| {
                map_selection_error(CredentialSelectionError::SessionBound(Box::new(
                    CredentialSelectionError::Coordinator(None),
                )))
            })?
        else {
            return Ok(Some(affinity));
        };
        if !affinity.accepts_turn_alias(&alias) {
            return Err(provider_error(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::NotSent,
            )
            .with_retry_prohibited());
        }
        let affinity = affinity.with_resolved_turn_alias(&alias);
        self.selector
            .validate_followed_turn_alias(&affinity)
            .await
            .map_err(map_selection_error)?;
        Ok(Some(affinity))
    }

    pub(super) async fn execute_image(
        &self,
        image: &ImageRequest,
        candidate: &ProviderCandidate,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        if image.payload().protocol() != OPENAI_PROTOCOL || candidate.upstream_model().is_some() {
            return Err(provider_error(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::NotSent,
            ));
        }
        let (endpoint_path, response_origin) = match image.kind() {
            ImageRequestKind::Generation => (
                CODEX_IMAGE_GENERATIONS_PATH,
                self.image_generations_url.clone(),
            ),
            ImageRequestKind::Edit => (CODEX_IMAGE_EDITS_PATH, self.image_edits_url.clone()),
        };
        let image_turn_id = image
            .payload()
            .context()
            .get("image_turn_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let session_affinity = derive_codex_endpoint_session_affinity(
            image.payload(),
            context.client_api_key_ref(),
            "session_id",
        );
        self.execute_raw_json_endpoint(
            context,
            RawJsonEndpointRequest {
                response_origin,
                target: JsonTarget::Native(endpoint_path),
                body: image.payload().body().clone(),
                passthrough_headers: crate::transport::request::decode_passthrough_headers(
                    image.payload().context(),
                ),
                image_turn_id,
                turn_metadata: image
                    .payload()
                    .context()
                    .get("turn_metadata")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                session_affinity,
                upstream_model: None,
            },
        )
        .await
    }

    pub(super) async fn execute_search(
        &self,
        search: &StandaloneSearchRequest,
        candidate: &ProviderCandidate,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        if search.payload().protocol() != OPENAI_PROTOCOL || candidate.upstream_model().is_some() {
            return Err(provider_error(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::NotSent,
            ));
        }
        let turn_metadata = search
            .payload()
            .context()
            .get("turn_metadata")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let session_affinity = derive_codex_endpoint_session_affinity(
            search.payload(),
            context.client_api_key_ref(),
            "id",
        );
        self.execute_raw_json_endpoint(
            context,
            RawJsonEndpointRequest {
                response_origin: self.search_url.clone(),
                target: JsonTarget::Native(CODEX_ALPHA_SEARCH_PATH),
                body: search.payload().body().clone(),
                passthrough_headers: crate::transport::request::decode_passthrough_headers(
                    search.payload().context(),
                ),
                image_turn_id: None,
                turn_metadata,
                session_affinity,
                upstream_model: None,
            },
        )
        .await
    }

    pub(super) async fn execute_transcription(
        &self,
        request: &gateway_core::operation::ProviderHttpRequest,
        mut context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        context.require_group_feature(gateway_core::account::GroupFeature::Transcription)?;
        let payload = request.payload();
        let invalid = || {
            provider_error(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::NotSent,
            )
        };
        if request.method() != gateway_core::operation::ProviderHttpMethod::Post
            || request.query().is_some()
            || payload.protocol() != OPENAI_PROTOCOL
            || payload.body().is_empty()
        {
            return Err(invalid());
        }
        let upload = crate::transport::Transcription::from_request(request).ok_or_else(invalid)?;
        let response_origin = self
            .client
            .media_url(crate::transport::endpoints::TRANSCRIBE_PATH)
            .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
        let fields = payload.context();
        let session_affinity = crate::credential::derive_video_session_affinity(
            fields,
            None,
            context.client_api_key_ref(),
        );
        self.execute_raw_json_endpoint(
            context,
            RawJsonEndpointRequest {
                response_origin,
                body: payload.body().clone(),
                target: JsonTarget::Transcription(upload),
                passthrough_headers: crate::transport::request::decode_passthrough_headers(fields),
                image_turn_id: None,
                turn_metadata: fields
                    .get("turn_metadata")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                session_affinity,
                upstream_model: None,
            },
        )
        .await
    }

    pub(super) async fn execute_media(
        &self,
        request: &gateway_core::operation::ProviderHttpRequest,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        let media = self
            .resources
            .prepare_media(
                request,
                context.client_api_key_ref(),
                context
                    .account_scope()
                    .map(|scope| scope.permissions())
                    .unwrap_or_default(),
            )
            .await?;
        let mut context = context;
        if let Some(feature) = media.feature() {
            context.require_group_feature(feature)?;
        }
        self.discover_or_execute_media(request, context, media)
            .await
    }

    pub(super) async fn execute_media_request(
        &self,
        request: &gateway_core::operation::ProviderHttpRequest,
        context: AttemptContext,
        media: media::MediaRequest,
    ) -> Result<ProviderStream, ProviderError> {
        let session_affinity = media.affinity(request, context.client_api_key_ref());
        let response_origin = self
            .client
            .media_url(&media.path)
            .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
        self.execute_raw_json_endpoint(
            context,
            RawJsonEndpointRequest {
                response_origin,
                body: Bytes::new(),
                target: JsonTarget::Media(Box::new(media)),
                passthrough_headers: crate::transport::request::decode_passthrough_headers(
                    request.payload().context(),
                ),
                image_turn_id: None,
                turn_metadata: request
                    .payload()
                    .context()
                    .get("turn_metadata")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                session_affinity,
                upstream_model: None,
            },
        )
        .await
    }

    pub(super) async fn execute_raw_json_endpoint(
        &self,
        context: AttemptContext,
        mut request: RawJsonEndpointRequest,
    ) -> Result<ProviderStream, ProviderError> {
        let (image_request, search_request, endpoint_model, file_account) = match &request.target {
            JsonTarget::Native(path) => {
                let image = crate::transport::endpoints::is_image_path(path);
                let search = *path == CODEX_ALPHA_SEARCH_PATH;
                let model = (image || search)
                    .then(|| observation::endpoint_requested_model_body(&request.body))
                    .flatten();
                (image, search, model, None)
            }
            JsonTarget::Media(media) => (false, false, media.model.clone(), media.owner()),
            JsonTarget::Transcription(_) => (false, false, None, None),
        };
        if !context.is_diagnostic_required_account()
            && matches!(request.target, JsonTarget::Media(_))
            && let Some(model) = &endpoint_model
            && context
                .account_scope()
                .is_some_and(|scope| scope.groups_deny_model(Some(model.as_str())))
        {
            return Err(provider_error(
                ProviderErrorKind::RequestPolicyDenied,
                UpstreamSendState::NotSent,
            )
            .with_retry_prohibited());
        }
        let selection_started_at = Instant::now();
        let session_affinity = self
            .resolve_turn_affinity(request.session_affinity, &context)
            .await?;
        let lease = match request.upstream_model.as_ref() {
            Some(model) => {
                self.selector
                    .select_with_cyber_policy(
                        &SelectCodexCredential {
                            upstream_model: model.as_str(),
                            request_url: &request.response_origin,
                            attempt: &context,
                            session_affinity_key: session_affinity
                                .as_ref()
                                .and_then(CodexSessionAffinity::key),
                            guardian: false,
                        },
                        None,
                        session_affinity.as_ref(),
                        // Compact needs model eligibility but uses a Codex-only JSON endpoint.
                        ResponsesEligibility::FullInput,
                        None,
                    )
                    .await
            }
            None => {
                self.selector
                    .select_for_provider_endpoint(&SelectCodexProviderEndpointCredential {
                        request_url: &request.response_origin,
                        attempt: &context,
                        session_affinity: session_affinity.as_ref(),
                        upstream_model: endpoint_model.as_ref().map(|model| model.as_str()),
                        image_request,
                        search_request,
                        media_access: match &request.target {
                            JsonTarget::Media(media) => Some(media.access()),
                            JsonTarget::Transcription(_) => {
                                Some(crate::credential::MediaAccess::OAuth)
                            }
                            JsonTarget::Native(_) => None,
                        },
                        file_account,
                        // Live 的 requires_oauth 还会排除免费套餐；听写只要求 OAuth。
                        requires_oauth: false,
                    })
                    .await
            }
        }
        .map_err(map_selection_error)?;
        if matches!(request.target, JsonTarget::Transcription(_))
            && lease.authentication().oauth().is_none()
        {
            return Err(provider_error(
                ProviderErrorKind::Unsupported,
                UpstreamSendState::NotSent,
            ));
        }
        let account_selection_wait_ms =
            u64::try_from(selection_started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        let lease = Arc::new(lease);
        let allows_account_state_mutation = lease.allows_account_state_mutation();
        let provider_kind = ProviderKind::new(PROVIDER_NAME)
            .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
        let stream = matches!(
            request.target,
            JsonTarget::Native(CODEX_IMAGE_GENERATIONS_PATH)
        ) && gateway_protocol::openai::image_generation_stream(&request.body);
        let transport = UpstreamTransport::new(if stream {
            HTTP_SSE_TRANSPORT
        } else {
            HTTP_JSON_TRANSPORT
        })
        .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
        let metadata = match request.upstream_model.as_ref() {
            Some(model) => ProviderCallMetadata::new(
                provider_kind,
                model.clone(),
                lease.account_id().clone(),
                transport,
            ),
            None => ProviderCallMetadata::for_provider_endpoint(
                provider_kind,
                lease.account_id().clone(),
                transport,
            ),
        }
        .with_credential_revision(lease.account().revision())
        .with_selection_observation(ProviderSelectionObservation::new(
            account_selection_wait_ms,
            lease.capacity_snapshot(),
        ));
        // Standalone Provider 端点没有可证明的账号 owner；Search metadata 必须按
        // 跨账号输入收敛到当前 lease，不能沿用下游声明的账号或 installation identity。
        let installation_id = self
            .client_for_request(&context)?
            .profile_state()
            .effective_installation_id(
                context.client_api_key_ref(),
                lease.account_id(),
                lease.installation_id(),
            );
        let mut turn_metadata = request.turn_metadata.as_deref().and_then(|metadata| {
            crate::transport::request::scope_raw_turn_metadata(metadata, &installation_id)
        });
        let identity = crate::transport::qx_application::AccountCorrelation::for_request(
            context.openai_request_settings().correlation_scope,
            Some(context.client_api_key_ref().as_str()),
            Some(lease.account_id().as_str()),
            Some(&installation_id),
        )
        .expect("selected account installation identity");
        let mut body = match &request.target {
            JsonTarget::Media(media) => media.scoped_body(identity)?,
            JsonTarget::Native(_) | JsonTarget::Transcription(_) => request.body,
        };
        {
            if matches!(request.target, JsonTarget::Native(_)) {
                body =
                    crate::transport::request::scope_raw_json_to_account(&body, &installation_id);
                body = crate::transport::request::scope_raw_correlations(
                    &body,
                    identity,
                    search_request,
                );
            }
            identity.scope_endpoint_headers(&mut request.passthrough_headers);
            turn_metadata = turn_metadata.and_then(|raw| identity.scope_metadata(&raw));
        }
        let session = session_affinity
            .as_ref()
            .and_then(CodexSessionAffinity::persistence_hash);
        let exit_session = match &mut request.target {
            JsonTarget::Native(_) | JsonTarget::Transcription(_) => session,
            JsonTarget::Media(media) => media.exit_session(session),
        };
        let client =
            self.account_exit_client(&context, lease.account(), exit_session)?
                .with_account_privacy(
                    context.privacy(),
                    context.cancellation().clone(),
                    lease.account(),
                    exit_session,
                )
                .with_fedramp_routing(
                    lease.authentication().oauth().is_some_and(
                        crate::credential::CodexOAuthSecret::has_fedramp_routing_claim,
                    ),
                );
        let events = cold_json_response_stream(ColdJsonResponse {
            stream,
            installation_id,
            client,
            response_origin: request.response_origin,
            target: request.target,
            body,
            image_turn_id: request.image_turn_id,
            passthrough_headers: request.passthrough_headers,
            turn_metadata,
            context,
            selector: Arc::clone(&self.selector),
            quota: Arc::clone(&self.quota),
            lease: Arc::clone(&lease),
            upstream_model: request.upstream_model,
        });
        let stream = ProviderStream::new(metadata, events, lease);
        Ok(if allows_account_state_mutation {
            stream.with_filtered_account_feedback(
                Arc::clone(&self.account_feedback),
                openai_failure_affects_account_score,
            )
        } else {
            stream
        })
    }
}

pub(super) enum JsonTarget {
    Transcription(crate::transport::Transcription),
    Native(&'static str),
    Media(Box<media::MediaRequest>),
}

pub(super) struct RawJsonEndpointRequest {
    pub(super) response_origin: Url,
    pub(super) target: JsonTarget,
    pub(super) body: Bytes,
    pub(super) passthrough_headers: reqwest::header::HeaderMap,
    pub(super) image_turn_id: Option<String>,
    pub(super) turn_metadata: Option<String>,
    pub(super) session_affinity: Option<CodexSessionAffinity>,
    pub(super) upstream_model: Option<UpstreamModelId>,
}

#[derive(Clone)]
pub(super) struct ColdResponse {
    pub(super) semantics: gateway_protocol::openai::CodexResponsesRequestSemantics,
    pub(super) encrypted_history: super::encrypted_history::InvalidEncryptedHistory,
    pub(super) client: CodexBackendClient,
    pub(super) installation_id: String,
    pub(super) response_origin: Url,
    pub(super) upstream_model: UpstreamModelId,
    pub(super) transport_policy: CodexProviderTransport,
    pub(super) context: AttemptContext,
    pub(super) selector: Arc<CodexCredentialSelector>,
    pub(super) quota: Arc<CodexCredentialQuotaService>,
    pub(super) catalog: Arc<CodexCredentialCatalogService>,
    pub(super) lease: Arc<CodexCredentialLease>,
    pub(super) session_affinity_key_hash: Option<String>,
    pub(super) transport_affinity_key: Option<ProviderSessionAffinityKey>,
    pub(super) session_transport_recovery: CodexSessionTransportRecovery,
    pub(super) guardian_routing: guardian::GuardianRouting,
    pub(super) websocket_retry_count: u32,
    pub(super) stream_max_retries: u32,
    pub(super) session_capture: Option<OpenAiSessionCapture>,
}

pub(super) struct ColdJsonResponse {
    pub(super) stream: bool,
    pub(super) client: CodexBackendClient,
    pub(super) installation_id: String,
    pub(super) response_origin: Url,
    pub(super) target: JsonTarget,
    pub(super) body: Bytes,
    pub(super) passthrough_headers: reqwest::header::HeaderMap,
    pub(super) image_turn_id: Option<String>,
    pub(super) turn_metadata: Option<String>,
    pub(super) context: AttemptContext,
    pub(super) selector: Arc<CodexCredentialSelector>,
    pub(super) quota: Arc<CodexCredentialQuotaService>,
    pub(super) lease: Arc<CodexCredentialLease>,
    pub(super) upstream_model: Option<UpstreamModelId>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct OpenAiSessionState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) reviewer_model: Option<String>,
    #[serde(default)]
    pub(super) responses_upstream: gateway_core::account::ResponsesUpstream,
    pub(super) account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) oauth_identity: Option<String>,
    pub(super) conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) reasoning_effort_override: Option<Value>,
    pub(super) continuation_scope: OpenAiContinuationScope,
    #[serde(default)]
    pub(super) client_api_key_id: Option<String>,
    #[serde(default)]
    pub(super) identity_seed: Option<crate::transport::qx_application::CodexIdentitySeed>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OpenAiContinuationScope {
    Persisted,
    ConnectionLocal,
    ReplayRequired,
}

#[derive(Clone)]
pub(super) struct OpenAiSessionCapture {
    pub(super) reviewer_model: Option<String>,
    pub(super) responses_upstream: gateway_core::account::ResponsesUpstream,
    pub(super) account_id: String,
    pub(super) oauth_identity: Option<String>,
    pub(super) conversation_id: Option<String>,
    pub(super) reasoning_effort_override: Option<Value>,
    pub(super) response_store: bool,
    pub(super) oversized_http: bool,
    pub(super) continuation_scope: Option<OpenAiContinuationScope>,
    pub(super) client_api_key_id: Option<String>,
    pub(super) identity_seed: Option<crate::transport::qx_application::CodexIdentitySeed>,
}

pub(super) fn decode_openai_session_state(request: &GenerateRequest) -> Option<OpenAiSessionState> {
    request
        .provider_session_state(PROVIDER_NAME)
        .and_then(|state| serde_json::from_value(Value::Object(state.payload().clone())).ok())
}

pub(super) fn encode_openai_session_state(
    state: OpenAiSessionState,
) -> Result<ProviderSessionState, ProviderError> {
    let Value::Object(payload) = serde_json::to_value(state)
        .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::Sent))?
    else {
        return Err(provider_error(
            ProviderErrorKind::Protocol,
            UpstreamSendState::Sent,
        ));
    };
    ProviderSessionState::new(PROVIDER_NAME, payload)
        .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::Sent))
}

fn encode_openai_session_capture(
    capture: &OpenAiSessionCapture,
) -> Result<ProviderSessionState, ProviderError> {
    let Some(continuation_scope) = capture.continuation_scope else {
        return Err(provider_error(
            ProviderErrorKind::Protocol,
            UpstreamSendState::Sent,
        ));
    };
    encode_openai_session_state(OpenAiSessionState {
        reviewer_model: capture.reviewer_model.clone(),
        responses_upstream: capture.responses_upstream,
        account_id: capture.account_id.clone(),
        oauth_identity: capture.oauth_identity.clone(),
        conversation_id: capture.conversation_id.clone(),
        reasoning_effort_override: capture.reasoning_effort_override.clone(),
        continuation_scope,
        client_api_key_id: capture.client_api_key_id.clone(),
        identity_seed: capture.identity_seed.clone(),
    })
}

pub(super) fn attach_openai_session_update(
    events: &mut [ProviderEvent],
    capture: &mut Option<OpenAiSessionCapture>,
) {
    let Some(terminal_index) = events
        .iter()
        .position(|event| terminal_response_output(event).is_some())
    else {
        return;
    };
    let Some(capture) = capture.take() else {
        return;
    };
    let Ok(update) = encode_openai_session_capture(&capture) else {
        return;
    };
    let update = if capture.oversized_http
        && capture.continuation_scope == Some(OpenAiContinuationScope::ReplayRequired)
    {
        update.with_websocket_reconnect()
    } else {
        update
    };
    events[terminal_index].attach_session_update(update);
}

pub(super) fn terminal_response_output(event: &ProviderEvent) -> Option<&[Value]> {
    let wire = event.wire_event()?;
    if wire.protocol() != OPENAI_PROTOCOL {
        return None;
    }
    let event_type = wire
        .event_type()
        .or_else(|| wire.data().get("type").and_then(Value::as_str));
    matches!(
        event_type,
        Some("response.completed" | "response.incomplete")
    )
    .then(|| {
        wire.data()
            .pointer("/response/output")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
    })
    .flatten()
}

pub(super) enum CodexHandshakeAttemptError {
    Client(CodexClientError),
    Cancelled,
    Timeout,
}

pub(super) async fn create_response_attempt(
    client: &CodexBackendClient,
    request: &mut CodexResponsesRequest,
    request_context: CodexRequestContext<'_>,
    account_id: &str,
    deadline: Deadline,
    cancellation: &CancellationToken,
) -> Result<CodexBackendStreamingResponse, CodexHandshakeAttemptError> {
    if deadline.is_elapsed() {
        return Err(CodexHandshakeAttemptError::Timeout);
    }
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(CodexHandshakeAttemptError::Cancelled),
        _ = deadline.wait() => Err(CodexHandshakeAttemptError::Timeout),
        response = client.create_response_stream_with_pool_account(
            request,
            request_context,
            Some(account_id),
        ) => response.map_err(CodexHandshakeAttemptError::Client),
    }
}

pub(super) fn map_handshake_attempt_error(
    error: CodexHandshakeAttemptError,
    account: &ProviderAccount,
) -> MappedProviderFailure {
    match error {
        CodexHandshakeAttemptError::Client(error) => map_handshake_error(error, account),
        CodexHandshakeAttemptError::Cancelled => MappedProviderFailure::plain(provider_error(
            ProviderErrorKind::Cancelled,
            UpstreamSendState::Ambiguous,
        )),
        CodexHandshakeAttemptError::Timeout => MappedProviderFailure::plain(provider_error(
            ProviderErrorKind::Timeout,
            UpstreamSendState::Ambiguous,
        )),
    }
}

pub(super) async fn create_json_attempt(
    request: &ColdJsonResponse,
    account: &ProviderAccount,
    authorization: &SecretString,
    cookie_header: Option<&SecretString>,
    account_selection: CodexAccountSelectionTelemetry<'_>,
) -> Result<EndpointResponse, CodexHandshakeAttemptError> {
    if request.context.deadline().is_elapsed() {
        return Err(CodexHandshakeAttemptError::Timeout);
    }
    let request_id = request.context.request_id().as_str();
    let trace = request.context.trace();
    let mut request_context = CodexRequestContext::auxiliary(
        authorization.expose_secret(),
        account.upstream_account_id(),
        request_id,
        Some(&request.installation_id),
    );
    request_context.trace = Some(&trace);
    request_context.provider_account_id = Some(account.id());
    request_context.cookie_header = cookie_header.map(ExposeSecret::expose_secret);
    request_context.turn_metadata = request.turn_metadata.as_deref();
    request_context.account_selection = account_selection;
    use crate::transport::JsonEndpoint;
    let send = async {
        let endpoint = match &request.target {
            JsonTarget::Native(path) => JsonEndpoint::Native(path),
            JsonTarget::Transcription(upload) => {
                request_context.trace = None;
                return request
                    .client
                    .post_transcription(
                        upload,
                        &request.body,
                        &request.passthrough_headers,
                        request_context,
                    )
                    .await;
            }
            JsonTarget::Media(media) => {
                request_context.trace = None;
                media.endpoint(account)
            }
        };
        request
            .client
            .post_raw_json(
                endpoint,
                request.body.clone(),
                request.image_turn_id.as_deref(),
                &request.passthrough_headers,
                request.stream,
                request_context,
            )
            .await
    };
    tokio::select! {
        biased;
        _ = request.context.cancellation().cancelled() => Err(CodexHandshakeAttemptError::Cancelled),
        _ = request.context.deadline().wait() => Err(CodexHandshakeAttemptError::Timeout),
        response = send => response.map_err(CodexHandshakeAttemptError::Client),
    }
}

pub(super) fn cold_json_response_stream(mut request: ColdJsonResponse) -> EventStream {
    Box::pin(async_stream::try_stream! {
        let request_started_at = SystemTime::now();
        let allows_account_state_mutation = request.lease.allows_account_state_mutation();
        let image_endpoint = matches!(request.target, JsonTarget::Native(CODEX_IMAGE_GENERATIONS_PATH | CODEX_IMAGE_EDITS_PATH));
        let failure_context = OpenAiFailureContext {
            lease: &request.lease,
            client: &request.client,
            selector: &request.selector,
            quota: &request.quota,
            response_origin: &request.response_origin,
            cyber_policy_scope: None,
            is_diagnostic: request.lease.is_diagnostic(),
            allows_account_state_mutation,
            image_endpoint,
            upstream_model: None,
        };
        let active_account = request.lease.account().clone();
        let cookie_header = build_cookie_header(request.lease.cookies())?;
        let authorization = request
            .lease
            .authentication()
            .authorization_header()
            .map_err(|_| {
                provider_error(
                    ProviderErrorKind::Unauthorized,
                    UpstreamSendState::NotSent,
                )
            })?;
        let account_selection = CodexAccountSelectionTelemetry::new(
            request.lease.affinity_hit(),
            request.lease.escape_reason(),
            request.lease.account_switch(),
        );
        if let JsonTarget::Media(media) = &request.target {
            let ttl = request.context.account_selection_policy().session_affinity_ttl();
            tokio::select! {
                biased;
                _ = request.context.cancellation().cancelled() => Err(provider_error(
                    ProviderErrorKind::Cancelled, UpstreamSendState::NotSent,
                )),
                _ = request.context.deadline().wait() => Err(provider_error(
                    ProviderErrorKind::Timeout, UpstreamSendState::NotSent,
                )),
                result = media.admit(&active_account, ttl) => result,
            }?;
        }
        let response = create_json_attempt(
            &request,
            &active_account,
            &authorization,
            cookie_header.as_ref(),
            account_selection,
        )
        .await;
        if let Err(CodexHandshakeAttemptError::Client(error)) = &response {
            log_client_upstream_error(
                UpstreamErrorLogContext::new(&request.context, &active_account, None),
                error,
            );
        }
        let response = match response.map_err(|error| map_handshake_attempt_error(error, &active_account)) {
            Ok(response) => response,
            Err(mut failure) => {
                if let Some(observation) = failure.observation.take() {
                    yield ProviderEvent::observation(observation);
                }
                apply_failure(&failure_context, &active_account, &failure).await;
                // 单次上传无法重新读取，生成与续写在发送结果不确定时可能已消耗额度
                if matches!(&request.target, JsonTarget::Transcription(upload) if upload.is_streaming())
                    || (matches!(&request.target, JsonTarget::Media(media) if media.prohibits_replay())
                        && failure.error.send_state() != UpstreamSendState::NotSent)
                {
                    failure.error = failure.error.with_retry_prohibited();
                }
                Err(failure.error)?;
                return;
            }
        };

        let compact_metering = if matches!(request.target, JsonTarget::Native(crate::transport::endpoints::CODEX_RESPONSES_COMPACT_PATH))
        {
            let EndpointBody::Json(body) = &response.body else {
                Err(provider_error(ProviderErrorKind::Protocol, UpstreamSendState::Sent))?
            };
            Some(super::compact::compact_response_metering(
                &request.body,
                body,
                request.upstream_model.as_ref(),
                request.context.pricing(),
            )?)
        } else {
            None
        };
        let mut metrics = response.transport_metrics.clone();
        let elapsed_ms = || i64::try_from(request.context.timing_started_at().elapsed().as_millis()).unwrap_or(i64::MAX);
        let transport = match &response.body {
            EndpointBody::Json(_) | EndpointBody::Raw(_) => CodexBackendTransport::HttpJson,
            EndpointBody::Sse(_) => CodexBackendTransport::HttpSse,
        };
        let observation = |metrics: &CodexTransportMetrics| codex_response_observation(
            transport,
            &response.diagnostics,
            &response.response_metadata,
            metrics,
            None,
            openai_response_timings(metrics, &response.response_metadata),
        );
        if transport == CodexBackendTransport::HttpJson {
            metrics.first_event_ms = Some(elapsed_ms());
        }
        if let (JsonTarget::Media(media), EndpointBody::Json(body)) = (&mut request.target, &response.body) {
            media.observe(
                &active_account,
                request.context.client_api_key_ref(),
                request.context.account_selection_policy().session_affinity_ttl(),
                body,
            ).await?;
        }
        if let Some(snapshot) = observation(&metrics) {
            yield ProviderEvent::observation(snapshot);
        }
        let image_metering = match &response.body {
            EndpointBody::Json(body) if image_endpoint => {
                images::json_metering(&request.body, body, &response, request.context.pricing())?
            }
            _ => None,
        };
        if allows_account_state_mutation {
            synchronize_passive_quota_headers(
                &request.quota,
                &request.lease,
                &active_account,
                &response.rate_limit_headers,
                image_endpoint,
                response.rate_limit_observed_at,
                crate::credential::QuotaRefreshAuthority::ObserveAccess,
            )
            .await;
            if !response.set_cookie_headers.is_empty()
                && let Err(error) = request
                    .selector
                    .capture_response_cookies(
                        &active_account,
                        request.lease.cloudflare_cookies(),
                        &request.response_origin,
                        &response.set_cookie_headers,
                    )
                    .await
            {
                tracing::warn!(
                    account_id = %active_account.id(),
                    error = %error,
                    "Failed to persist OpenAI provider endpoint response cookies"
                );
            }
        }

        let response_meta = match request.upstream_model.as_ref() {
            Some(model) => ResponseMeta::new(request.context.request_id().as_str(), model.as_str()),
            None => ResponseMeta::for_provider_endpoint(request.context.request_id().as_str()),
        };
        yield ProviderEvent::canonical(GatewayEvent::Started(response_meta.clone()));
        if let Some((usage, cost)) = compact_metering {
            if let Some(usage) = usage {
                yield ProviderEvent::canonical(GatewayEvent::Usage(usage));
            }
            if let Some(cost) = cost {
                yield ProviderEvent::canonical(GatewayEvent::CalculatedCost(cost));
            }
        }
        match response.body {
            EndpointBody::Json(body) => {
                if let Some((usage, cost)) = image_metering {
                    yield ProviderEvent::canonical(GatewayEvent::Usage(usage));
                    if let Some(cost) = cost {
                        yield ProviderEvent::canonical(GatewayEvent::CalculatedCost(cost));
                    }
                }
                let wire = ProtocolWireEvent::raw_json(OPENAI_PROTOCOL, body).map_err(|_| {
                    provider_error(ProviderErrorKind::Protocol, UpstreamSendState::Sent)
                })?;
                yield ProviderEvent::wire(wire);
            }
            EndpointBody::Raw(body) => {
                let wire = ProtocolWireEvent::raw_http_body(OPENAI_PROTOCOL, body).map_err(|_| {
                    provider_error(ProviderErrorKind::Protocol, UpstreamSendState::Sent)
                })?;
                yield ProviderEvent::wire(wire);
            }
            EndpointBody::Sse(body) => {
                let mut events = images::stream(body, &request.body, &request.context);
                while let Some(event) = events.next().await {
                    let event = event?;
                    if metrics.first_event_ms.is_none() {
                        metrics.first_event_ms = Some(elapsed_ms());
                        if let Some(snapshot) = observation(&metrics) {
                            yield ProviderEvent::observation(snapshot);
                        }
                    }
                    yield event;
                }
            }
        }
        request.client.report_session_proxy_completed();
        if allows_account_state_mutation {
            if request.lease.is_diagnostic() {
                request.selector.record_diagnostic_success(&active_account, request.lease.account().revision(), request.lease.authentication(), request_started_at).await;
            } else {
                request.selector.record_success(&active_account, request.lease.account().revision(), request.lease.authentication(), request_started_at).await;
            }
        }
        yield ProviderEvent::canonical(GatewayEvent::Completed(
            response_meta.with_finish_reason(FinishReason::Stop),
        ));
    })
}

pub(super) fn cold_response_stream(
    response: ColdResponse,
    request: CodexResponsesRequest,
) -> EventStream {
    super::encrypted_history::recovering_stream(response, request)
}

pub(super) fn cold_response_stream_once<'a>(
    response: ColdResponse,
    mut body: impl std::borrow::BorrowMut<CodexResponsesRequest> + Send + 'a,
) -> futures::stream::BoxStream<'a, Result<ProviderEvent, ProviderError>> {
    let ColdResponse {
        semantics,
        installation_id,
        encrypted_history: _,
        client,
        response_origin,
        upstream_model,
        transport_policy,
        context,
        selector,
        quota,
        catalog,
        lease,
        session_affinity_key_hash,
        transport_affinity_key,
        session_transport_recovery,
        guardian_routing,
        websocket_retry_count,
        stream_max_retries,
        mut session_capture,
    } = response;
    Box::pin(async_stream::try_stream! {
        let request = body.borrow_mut();
        let cyber_policy_scope = lease.cyber_policy_scope().cloned();
        let allows_account_state_mutation = lease.allows_account_state_mutation();
        let failure_context = OpenAiFailureContext {
            lease: &lease,
            client: &client,
            image_endpoint: false,
            selector: &selector,
            quota: &quota,
            response_origin: &response_origin,
            cyber_policy_scope: cyber_policy_scope.as_ref(),
            is_diagnostic: lease.is_diagnostic(),
            allows_account_state_mutation,
            upstream_model: Some(&upstream_model),
        };
        let mut active_account = lease.account().clone();
        let cookie_header = if request.quality_probe.is_some() {
            super::quality_probe::cookie_header(request, &client, lease.account())?
        } else {
            build_cookie_header(lease.cookies())?
        };
        let authorization = lease
            .authentication()
            .authorization_header()
            .map_err(|_| {
                provider_error(
                    ProviderErrorKind::Unauthorized,
                    UpstreamSendState::NotSent,
                )
            })?;
        let request_id = context.request_id().as_str().to_owned();
        let cancellation = context.cancellation().clone();
        let account_selection = CodexAccountSelectionTelemetry::new(
            lease.affinity_hit(),
            lease.escape_reason(),
            lease.account_switch(),
        );
        let request_transport_requirement = transport_requirement(request);
        request.defer_failed_continuation = context.continuation_backoff_enabled()
            && request_transport_requirement == TransportRequirement::ExactWebSocketContinuation;
        let trace = context.trace();
        // Preserve the start of this transport attempt across streaming and replay.
        // Completion time must not let an old success erase a newer auth failure.
        let request_started_at = SystemTime::now();
        let response = create_response_attempt(
            &client,
            request,
            codex_request_context(
                &request_id,
                &active_account,
                &installation_id,
                &authorization,
                cookie_header.as_ref(),
                account_selection,
            ).with_trace(&trace).with_response_control(context.response_control()),
            active_account.id().as_str(),
            context.deadline(),
            &cancellation,
        )
        .await;
        let has_previous_response = request.previous_response_id().is_some();
        let websocket_failure_policy = match &response {
            Err(CodexHandshakeAttemptError::Client(error))
                if transport_policy == CodexProviderTransport::PreferWebSocket =>
            {
                websocket_client_failure_policy(error)
            }
            _ => None,
        };
        if let Err(CodexHandshakeAttemptError::Client(error)) = &response {
            if matches!(error, CodexClientError::WebSocket(_)) {
                client.report_session_proxy_stream_error(error);
            }
            log_client_upstream_error(
                UpstreamErrorLogContext::new(&context, &active_account, None),
                error,
            );
        }
        let response = response.map_err(|error| map_handshake_attempt_error(error, &active_account));
        let response = match response {
            Ok(response) => response,
            Err(mut failure) => {
                if client.has_connection_budget()
                    && matches!(failure.error.kind(), ProviderErrorKind::Transport | ProviderErrorKind::Timeout)
                    && failure.error.send_state() == UpstreamSendState::NotSent
                    && failure.error.replay_is_safe()
                    && matches!(failure.error.pre_delivery_retry(), Some(gateway_core::error::PreDeliveryRetry::SameAccountEndpointConnectRetry { .. }))
                {
                    failure.error = failure.error.with_connection_retry(AttemptTransport::Fallback);
                }
                if let Some(policy) = websocket_failure_policy {
                    apply_websocket_recovery_policy(
                        &mut failure,
                        WebSocketRecoveryContext {
                            policy,
                            replay_boundary: ReplayBoundary::BeforeSemanticOutput,
                            requirement: request_transport_requirement,
                            retry_count: websocket_retry_count,
                            max_retries: stream_max_retries,
                            request_id: context.request_id().as_str(),
                            attempt_index: context.attempt_index().get(),
                            account_id: active_account.id().as_str(),
                            session_affinity_key: transport_affinity_key.as_ref(),
                            session_affinity_key_hash: session_affinity_key_hash.as_deref(),
                            session_transport_recovery: &session_transport_recovery,
                        },
                    );
                }
                if let Some(step) = &request.quality_probe {
                    failure.set_cookie_headers.clear();
                    step.observe(gateway_core::operation::quality_probe::StateProbeShot {
                        status: failure.http_rejection_status.or(failure.error.upstream_status()),
                        reason: Some(gateway_core::operation::quality_probe::StateProbeReason::RequestFailed),
                        ..Default::default()
                    }, None);
                }
                if let Some(observation) = failure.observation.take() {
                    yield ProviderEvent::observation(observation);
                }
                apply_failure(&failure_context, &active_account, &failure)
                .await;
                Err(continuation_recovery_error(
                    failure.error,
                    has_previous_response,
                    ReplayBoundary::BeforeSemanticOutput,
                ))?;
                return;
            }
        };
        if !accepts_backend_transport(transport_policy, response.transport) {
            let failure = MappedProviderFailure::plain(provider_error(
                ProviderErrorKind::Protocol,
                UpstreamSendState::Sent,
            ));
            apply_failure(&failure_context, &active_account, &failure)
            .await;
            Err(failure.error)?;
            return;
        }
        super::quality_probe::observe(request, &client, &active_account, &response);
        if let Some(capture) = session_capture.as_mut() {
            capture.oversized_http = response.transport_metrics.decision
                == Some(CodexTransportDecision::Http2WebSocketMessageTooLarge);
            capture.continuation_scope = Some(if capture.response_store {
                OpenAiContinuationScope::Persisted
            } else if response.transport == CodexBackendTransport::WebSocket
                && response.connection_local_continuation
            {
                OpenAiContinuationScope::ConnectionLocal
            } else {
                OpenAiContinuationScope::ReplayRequired
            });
        }
        let mut observation_state = OpenAiResponseObservationState::from_backend_response(
            &response,
            request,
            &semantics,
        );
        drop(semantics);
        let mut decoder = CodexCanonicalDecoder::new(upstream_model.as_str())
            .with_trace(trace.clone())
            .with_pricing(context.pricing().get("openai").and_then(|models| models.get(upstream_model.as_str())).cloned())
            .with_requested_service_tier(request.service_tier())
            .with_request_tool_pricing(upstream_model.as_str(), request.tools())
            .with_raw_sse_passthrough();
        // 普通请求直接释放，按需恢复的请求仅结束借用，重试原文由外层持有。
        let defer_failed_continuation = request.defer_failed_continuation;
        let quota_overdraft = request.quota_overdraft_active();
        let capture_cookies = allows_account_state_mutation && request.quality_probe.is_none();
        drop(body);
        if let Some(observation) = observation_state.observation(None) {
            yield ProviderEvent::observation(observation);
        }
        let observe_etag = |account: &ProviderAccount, hint: ModelRefreshHint<'_>| {
            let result = match hint {
                ModelRefreshHint::Catalog(tag) => catalog.observe_response_etag(account, &tag),
                ModelRefreshHint::Model(tag) => catalog.observe_model_etag(account, &upstream_model, &tag),
            };
            if let Err(error) = result {
                tracing::warn!(%error, "OpenAI model ETag observation was rejected");
            }
        };
        if let Some(hint) = response.response_metadata.model_refresh_hint(response.transport) {
            observe_etag(&active_account, hint);
        }
        if capture_cookies
            && !response.set_cookie_headers.is_empty()
        {
            match selector
                .capture_response_cookies(
                    &active_account,
                    lease.cloudflare_cookies(),
                    &response_origin,
                    &response.set_cookie_headers,
                )
                .await
            {
                Ok(outcome) => {
                    if let Some(revision) = outcome.credential_revision
                        && let Ok(current) = selector.current_account(active_account.id()).await
                        && current.revision().get() == revision
                    {
                        active_account = current;
                    }
                }
                Err(CredentialSelectionError::AccountSnapshotChanged) => tracing::debug!(
                    request_id = %request_id,
                    account_id = %active_account.id(),
                    credential_revision = active_account.revision().get(),
                    "Skipped OpenAI response cookies after credential revision changed"
                ),
                Err(error) => tracing::warn!(
                    request_id = %request_id,
                    account_id = %active_account.id(),
                    credential_revision = active_account.revision().get(),
                    error = %error,
                    "Failed to persist OpenAI response cookies"
                ),
            }
        }
        let response_transport = response.transport;
        let routing_affinity = response.routing_affinity;
        let websocket_connection_id = response.websocket_connection_id;
        let mut body = response.body;
        let mut failure_diagnostics = response.diagnostics.clone();
        if response_transport == CodexBackendTransport::WebSocket {
            // opening ID 标识连接，不可作为缺失请求级错误头时的当前请求 ID。
            failure_diagnostics.request_id = None;
        }
        // Opening cookies were handled above; a later stream failure must not replay them.
        let failure_set_cookie_headers = Vec::new();
        let mut passive_quota_observation =
            OpenAiPassiveQuotaObservation::new(response.rate_limit_headers, response.rate_limit_observed_at);
        let rate_limit_updates = response.rate_limit_updates;
        let response_metadata_updates = response.response_metadata_updates;
        let mut pre_commit_events = PreCommitClientEvents::new(trace);
        let mut quota_success = false;
        let tail = loop {
            if context.deadline().is_elapsed() {
                if allows_account_state_mutation {
                    synchronize_passive_quota(
                        &quota,
                        &lease,
                        &active_account,
                        passive_quota_observation.rate_limits(),
                        decoder.semantic_output_seen(),
                        crate::credential::QuotaRefreshAuthority::PreserveAccess,
                    )
                    .await;
                }
                Err(provider_error(ProviderErrorKind::Timeout, UpstreamSendState::Sent))?;
                return;
            }
            let next = tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err(MappedProviderFailure::plain(provider_error(
                    ProviderErrorKind::Cancelled,
                    UpstreamSendState::Sent,
                ))),
                _ = context.deadline().wait() => Err(MappedProviderFailure::plain(provider_error(
                    ProviderErrorKind::Timeout,
                    UpstreamSendState::Sent,
                ))),
                chunk = body.next_chunk() => match chunk {
                    Some(Ok(chunk)) => Ok(Some(chunk)),
                    Some(Err(error)) => {
                        {
                            client.report_session_proxy_stream_error(&error);
                        }
                        log_client_upstream_error(
                            UpstreamErrorLogContext::new(
                                &context,
                                &active_account,
                                websocket_connection_id,
                            ),
                            &error,
                        );
                        Err(map_stream_error(error))
                    }
                    None => Ok(None),
                },
            };
            let next = match next {
                Ok(next) => next,
                Err(mut failure) => {
                    let updates = take_rate_limit_updates(rate_limit_updates.as_ref()).await;
                    let rate_limits_changed = if updates.is_empty() {
                        false
                    } else {
                        passive_quota_observation.observe(&updates);
                        let update_headers = rate_limit_update_headers(&updates);
                        observation_state.merge_rate_limit_headers(&update_headers)
                    };
                    let metadata_merge = merge_response_metadata_updates(
                        response_metadata_updates.as_ref(),
                        &mut observation_state,
                    )
                    .await;
                    let observation_event = if rate_limits_changed || metadata_merge.is_some()
                        || response_transport == CodexBackendTransport::WebSocket {
                        observation_state.observation(Some(&failure.error)).map(ProviderEvent::observation)
                    } else {
                        None
                    };
                    if failure.websocket_transport_retryable
                        && response_transport == CodexBackendTransport::WebSocket
                        && (matches!(
                            failure.error.send_state(),
                            UpstreamSendState::Sent | UpstreamSendState::Ambiguous
                        ) || !pre_commit_events.is_committed())
                    {
                        apply_websocket_recovery_policy(
                            &mut failure,
                            WebSocketRecoveryContext {
                                policy: WebSocketFailurePolicy::Budgeted,
                                replay_boundary: ReplayBoundary::from_semantic_output(pre_commit_events.is_committed()),
                                requirement: request_transport_requirement,
                                retry_count: websocket_retry_count,
                                max_retries: stream_max_retries,
                                request_id: context.request_id().as_str(),
                                attempt_index: context.attempt_index().get(),
                                account_id: active_account.id().as_str(),
                                session_affinity_key: transport_affinity_key.as_ref(),
                                session_affinity_key_hash: session_affinity_key_hash.as_deref(),
                                session_transport_recovery: &session_transport_recovery,
                            },
                        );
                    }
                    if let Some(event) = observation_event {
                        yield event;
                    }
                    if allows_account_state_mutation {
                        synchronize_passive_quota(
                            &quota,
                            &lease,
                            &active_account,
                            passive_quota_observation.rate_limits(),
                            decoder.semantic_output_seen(),
                            crate::credential::QuotaRefreshAuthority::PreserveAccess,
                        )
                        .await;
                    }
                    apply_failure(&failure_context, &active_account, &failure)
                    .await;
                    Err(continuation_recovery_error(
                        failure.error,
                        has_previous_response,
                        ReplayBoundary::from_semantic_output(pre_commit_events.is_committed()),
                    ))?;
                    return;
                }
            };
            let chunk = match next {
                Some(ResponseChunk::HttpEnd(frames)) => break frames,
                Some(chunk) => chunk,
                None => break Vec::new(),
            };
            let updates = take_rate_limit_updates(rate_limit_updates.as_ref()).await;
            let rate_limits_changed = if updates.is_empty() {
                false
            } else {
                passive_quota_observation.observe(&updates);
                observation_state.merge_rate_limit_headers(&rate_limit_update_headers(&updates))
            };
            let first_event_changed =
                observation_state.observe_stream_chunk(chunk.bytes(), context.timing_started_at());
            if let Some(hint) = chunk.model_refresh_hint() {
                observe_etag(&active_account, hint);
            }
            let decoded = decoder.push_chunk(chunk);
            let (mut events, canonical_failure) = match decoded {
                CodexCanonicalOutcome::Events(events) => (events, None),
                CodexCanonicalOutcome::Failed(failure) => {
                    let (events, error, semantic_output_seen) = failure.into_parts();
                    (events, Some((error, semantic_output_seen)))
                }
            };
            let metadata_merge = merge_response_metadata_updates(
                response_metadata_updates.as_ref(),
                &mut observation_state,
            )
            .await;
            let metadata_changed = metadata_merge.unwrap_or(false);
            let service_tier_changed = observation_state
                .observe_upstream_service_tier(decoder.response_service_tier());
            let terminal_failure = canonical_failure.map(|(error, semantic_output_seen)| {
                log_canonical_upstream_error(
                    UpstreamErrorLogContext::new(
                        &context,
                        &active_account,
                        websocket_connection_id,
                    ),
                    response_transport,
                    &error,
                );
                let atomic_upstream_failure = matches!(&error, CodexCanonicalError::Upstream(_));
                (
                    map_canonical_error(
                        error,
                        &failure_diagnostics,
                        &failure_set_cookie_headers,
                        ReplayBoundary::from_semantic_output(
                            semantic_output_seen || pre_commit_events.is_committed(),
                        ),
                        if response.automatic_continuation {
                            automatic_continuation_retry(&events, &context, websocket_retry_count)
                        } else {
                            None
                        },
                    ),
                    atomic_upstream_failure,
                )
            });
            let timing_signals = decoder.take_timing_signals();
            {
                for fact in events.iter().flat_map(ProviderEvent::canonical_facts) {
                    if let GatewayEvent::Started(meta) = fact {
                        guardian_routing.remember(context.client_api_key_ref(), &active_account, meta.response_id(), routing_affinity.as_ref());
                    }
                }
            }
            let output_timing_changed = observation_state
                .observe_timing_signals(timing_signals, context.timing_started_at());
            let upstream_timing_changed = observation_state
                .observe_upstream_timing_metrics(decoder.upstream_timing_metrics());
            let timing_changed = first_event_changed || output_timing_changed || upstream_timing_changed;
            let completed = events
                .iter()
                .flat_map(ProviderEvent::canonical_facts)
                .any(|event| matches!(event, GatewayEvent::Completed(_)));
            let quota_completed = terminal_failure.is_none() && passive_quota_success(&events);
            if completed && terminal_failure.is_none() {
                client.report_session_proxy_completed();
            }
            quota_success |= quota_completed;
            let terminal_changed = completed
                && observation_state.mark_completed(terminal_response_is_incomplete(&events));
            if completed && terminal_failure.is_none()
                && let Some(final_chunk) = &response.final_chunk
            {
                final_chunk.finish(&mut body);
            }
            if response_transport == CodexBackendTransport::WebSocket
                && completed && terminal_failure.is_none()
                && let Some(key) = transport_affinity_key.as_ref()
            {
                session_transport_recovery.websocket_succeeded(key);
            }
            if allows_account_state_mutation && (quota_completed || terminal_failure.is_some()) {
                let started = Instant::now();
                synchronize_passive_quota(
                    &quota,
                    &lease,
                    &active_account,
                    passive_quota_observation.rate_limits(),
                    quota_success && terminal_failure.is_none() || decoder.semantic_output_seen(),
                    if quota_success
                        && terminal_failure.is_none()
                        && !quota_overdraft
                    {
                        crate::credential::QuotaRefreshAuthority::ObserveAccess
                    } else {
                        crate::credential::QuotaRefreshAuthority::PreserveAccess
                    },
                )
                .await;
                context.trace().record("provider.quota_sync", serde_json::json!({
                    "durationMs": started.elapsed().as_millis(),
                }));
            }
            if let Some((failure, _)) = terminal_failure.as_ref() {
                let started = Instant::now();
                apply_failure(&failure_context, &active_account, failure)
                .await;
                context.trace().record("provider.account_failure", serde_json::json!({
                    "durationMs": started.elapsed().as_millis(),
                }));
            }
            attach_openai_session_update(&mut events, &mut session_capture);
            if allows_account_state_mutation && completed && terminal_failure.is_none() {
                let started = Instant::now();
                // 完成事件一旦交给下游，Core 可以立刻停止轮询 Provider stream；
                // 在此之前持久化亲和关系，保证成功请求不会因流被提前 drop 而丢失绑定。
                if lease.is_diagnostic() {
                    selector.record_diagnostic_success(&active_account, lease.account().revision(), lease.authentication(), request_started_at).await;
                } else {
                    selector
                        .record_success_with_parent_binding(
                            &active_account,
                            lease.account().revision(),
                            lease.authentication(),
                            request_started_at,
                            lease.guardian_parent_record_key(),
                            lease.session_binding_ttl(),
                        )
                        .await;
                }
                context.trace().record("provider.account_success", serde_json::json!({
                    "durationMs": started.elapsed().as_millis(),
                }));
                let started = Instant::now();
                selector
                    .observe_cyber_policy_success(cyber_policy_scope.as_ref())
                    .await;
                context.trace().record("provider.cyber_policy_success", serde_json::json!({
                    "durationMs": started.elapsed().as_millis(),
                }));
            }
            if (rate_limits_changed
                || service_tier_changed
                || timing_changed
                || metadata_changed
                || terminal_changed
                || (response_transport == CodexBackendTransport::WebSocket && terminal_failure.is_some()))
                && let Some(observation) = observation_state.observation(
                    terminal_failure.as_ref().map(|(failure, _)| &failure.error)
                )
            {
                yield ProviderEvent::observation(observation);
            }
            if let Some((mut failure, atomic_upstream_failure)) = terminal_failure {
                let failure_after_commit =
                    timing_signals.semantic_output || pre_commit_events.is_committed();
                if failure_after_commit {
                    for event in pre_commit_events.commit(events) {
                        yield event;
                    }
                } else if atomic_upstream_failure {
                    failure.error = super::failure::with_atomic_failure_events(failure.error, pre_commit_events.take_for_failure(events), &context);
                }
                let error = continuation_recovery_error(
                    failure.error,
                    has_previous_response,
                    ReplayBoundary::from_semantic_output(failure_after_commit),
                );
                if defer_failed_continuation
                    && let Some(updates) = &response_metadata_updates
                {
                    let held = updates.lock().await.failed_continuation.take();
                    if let Some(held) = held {
                        let retry = error.continuation_recovery_disposition() == Some(ContinuationRecoveryDisposition::ClientReplayRequired)
                            && context.allows_continuation_backoff(&error);
                        if held.resolve(retry).await {
                            Err(error.with_continuation_recovery_disposition(ContinuationRecoveryDisposition::RetryExactConnection))?;
                            return;
                        }
                    }
                }
                Err(error)?;
                return;
            }
            let events = pre_commit_events.stage(events, timing_signals, completed);
            for event in events {
                yield event;
            }
            if completed {
                return;
            }
        };
        let (mut events, canonical_failure) = match decoder.decode_frames(tail) {
            CodexCanonicalOutcome::Events(events) => (events, None),
            CodexCanonicalOutcome::Failed(failure) => {
                let (events, error, semantic_output_seen) = failure.into_parts();
                (events, Some((error, semantic_output_seen)))
            }
        };
        let terminal_failure = canonical_failure.map(|(error, semantic_output_seen)| {
            log_canonical_upstream_error(
                UpstreamErrorLogContext::new(
                    &context,
                    &active_account,
                    websocket_connection_id,
                ),
                response_transport,
                &error,
            );
            let atomic_upstream_failure = matches!(&error, CodexCanonicalError::Upstream(_));
            (
                map_canonical_error(
                    error,
                    &failure_diagnostics,
                    &failure_set_cookie_headers,
                    ReplayBoundary::from_semantic_output(
                        semantic_output_seen || pre_commit_events.is_committed(),
                    ),
                    None,
                ),
                atomic_upstream_failure,
            )
        });
        let timing_signals = decoder.take_timing_signals();
        let service_tier_changed = observation_state
            .observe_upstream_service_tier(decoder.response_service_tier());
        let timing_changed = observation_state
            .observe_timing_signals(timing_signals, context.timing_started_at())
            | observation_state.observe_upstream_timing_metrics(decoder.upstream_timing_metrics());
        let updates = take_rate_limit_updates(rate_limit_updates.as_ref()).await;
        let rate_limits_changed = if updates.is_empty() {
            false
        } else {
            passive_quota_observation.observe(&updates);
            observation_state.merge_rate_limit_headers(&rate_limit_update_headers(&updates))
        };
        let completed = events
            .iter()
            .flat_map(ProviderEvent::canonical_facts)
            .any(|event| matches!(event, GatewayEvent::Completed(_)));
        quota_success |= terminal_failure.is_none() && passive_quota_success(&events);
        if completed && terminal_failure.is_none() {
            client.report_session_proxy_completed();
        }
        if allows_account_state_mutation {
            synchronize_passive_quota(
                &quota,
                &lease,
                &active_account,
                passive_quota_observation.rate_limits(),
                quota_success && terminal_failure.is_none() || decoder.semantic_output_seen(),
                if quota_success
                    && terminal_failure.is_none()
                    && !quota_overdraft
                {
                    crate::credential::QuotaRefreshAuthority::ObserveAccess
                } else {
                    crate::credential::QuotaRefreshAuthority::PreserveAccess
                },
            )
            .await;
        }
        if let Some((failure, _)) = terminal_failure.as_ref() {
            apply_failure(&failure_context, &active_account, failure)
            .await;
        }
        let metadata_changed = merge_response_metadata_updates(
            response_metadata_updates.as_ref(),
            &mut observation_state,
        )
        .await
        .unwrap_or(false);
        attach_openai_session_update(&mut events, &mut session_capture);
        let terminal_changed = completed
            && observation_state.mark_completed(terminal_response_is_incomplete(&events));
        if response_transport == CodexBackendTransport::WebSocket
            && completed && terminal_failure.is_none()
            && let Some(key) = transport_affinity_key.as_ref()
        {
            session_transport_recovery.websocket_succeeded(key);
        }
        if allows_account_state_mutation && completed && terminal_failure.is_none() {
            // 同上：尾部 finish() 也可能产出 completed，亲和记录必须先于任何下游 yield。
            if lease.is_diagnostic() {
                selector.record_diagnostic_success(&active_account, lease.account().revision(), lease.authentication(), request_started_at).await;
            } else {
                    selector
                        .record_success_with_parent_binding(
                            &active_account,
                            lease.account().revision(),
                            lease.authentication(),
                            request_started_at,
                            lease.guardian_parent_record_key(),
                            lease.session_binding_ttl(),
                        )
                        .await;
            }
            selector
                .observe_cyber_policy_success(cyber_policy_scope.as_ref())
                .await;
        }
        if (service_tier_changed
            || timing_changed
            || rate_limits_changed
            || metadata_changed
            || terminal_changed
            || (response_transport == CodexBackendTransport::WebSocket && terminal_failure.is_some()))
            && let Some(observation) = observation_state.observation(
                terminal_failure.as_ref().map(|(failure, _)| &failure.error)
            )
        {
            yield ProviderEvent::observation(observation);
        }
        if let Some((mut failure, atomic_upstream_failure)) = terminal_failure {
            let failure_after_commit =
                timing_signals.semantic_output || pre_commit_events.is_committed();
            if failure_after_commit {
                for event in pre_commit_events.commit(events) {
                    yield event;
                }
            } else if atomic_upstream_failure {
                failure.error = super::failure::with_atomic_failure_events(failure.error, pre_commit_events.take_for_failure(events), &context);
            }
            Err(continuation_recovery_error(
                failure.error,
                has_previous_response,
                ReplayBoundary::from_semantic_output(failure_after_commit),
            ))?;
            return;
        }
        let events = pre_commit_events.finish(events, timing_signals, completed);
        for event in events {
            yield event;
        }
    })
}

async fn merge_response_metadata_updates(
    updates: Option<&CodexResponseMetadataUpdates>,
    observation_state: &mut OpenAiResponseObservationState,
) -> Option<bool> {
    let turn_state = updates?.lock().await.turn_state.take()?;
    Some(observation_state.merge_client_header("x-codex-turn-state", &turn_state))
}
