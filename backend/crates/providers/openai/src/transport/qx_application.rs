//! Outbound conversation identity scoped to the Client Key and selected account, independent of UA syntax.

use gateway_protocol::openai::CodexGuardianRole;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub(crate) use super::correlation::AccountCorrelation;

use super::{
    CodexClientResult, CodexRequestContext, profile::CodexWireProfile,
    protocol::responses::CodexResponsesRequest,
};

/// Only original opaque anchors are saved, never a transcript or authentication material.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct CodexIdentitySeed {
    session: String,
    thread: String,
}

pub(crate) fn identity_seed(
    request: &CodexResponsesRequest,
    request_id: &str,
) -> CodexIdentitySeed {
    let session = [
        request.client_session_id.as_deref(),
        request.client_conversation_id.as_deref(),
        request.prompt_cache_key(),
        request
            .client_metadata()
            .and_then(|value| value.get("session_id"))
            .and_then(Value::as_str),
    ]
    .into_iter()
    .find_map(nonblank)
    .map(str::to_owned)
    .or_else(|| super::request::derive_stable_conversation_key(request))
    .unwrap_or_else(|| format!("request:{request_id}"));
    let thread = [
        request.client_thread_id.as_deref(),
        request.client_conversation_id.as_deref(),
    ]
    .into_iter()
    .find_map(nonblank)
    .unwrap_or(&session)
    .to_owned();
    CodexIdentitySeed { session, thread }
}

pub(crate) fn has_explicit_identity(request: &CodexResponsesRequest) -> bool {
    [
        request.client_session_id.as_deref(),
        request.client_conversation_id.as_deref(),
        request.client_thread_id.as_deref(),
        request.prompt_cache_key(),
    ]
    .into_iter()
    .any(|value| nonblank(value).is_some())
}

struct WireIdentity {
    session: String,
    thread: String,
    window: String,
    parent: Option<String>,
}

fn wire_identity(
    request: &CodexResponsesRequest,
    context: CodexRequestContext<'_>,
) -> Option<WireIdentity> {
    nonblank(request.client_api_key_id.as_deref())?;
    nonblank(context.installation_id)?;
    let scope = correlation_scope(request, context)?;
    let seed = request
        .identity_seed
        .clone()
        .unwrap_or_else(|| identity_seed(request, context.request_id));
    let session = scope.derive(&seed.session);
    let thread = scope.derive(&seed.thread);
    let window = [context.codex_window_id, request.codex_window_id.as_deref()]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .and_then(|value| scope.field("x-codex-window-id", value))
        .unwrap_or_else(|| format!("{thread}:0"));
    let parent = [
        context.parent_thread_id,
        request.parent_thread_id.as_deref(),
    ]
    .into_iter()
    .find_map(nonblank)
    .map(|parent| scope.derive(parent));
    Some(WireIdentity {
        session,
        window,
        thread,
        parent,
    })
}

/// Project only the outbound copy; account selection and continuation anchors remain original.
pub fn project_response_request(
    request: &CodexResponsesRequest,
    context: CodexRequestContext<'_>,
) -> CodexResponsesRequest {
    let mut projected = request.clone();
    project_response_copy(
        &mut projected,
        context,
        None,
        &mut Default::default(),
        &mut Default::default(),
        None,
    )
    .expect("projection without cancellation");
    projected
}

pub(super) fn project_response_copy(
    projected: &mut CodexResponsesRequest,
    context: CodexRequestContext<'_>,
    profile: Option<&CodexWireProfile>,
    edits: &mut super::edits::BodyEdits,
    privacy: &mut gateway_core::settings::privacy::PrivacyProjection,
    cancellation: Option<&gateway_core::lifecycle::CancellationToken>,
) -> Result<(), gateway_core::settings::privacy::PrivacyError> {
    if projected.identity_seed.is_none() {
        projected.identity_seed = Some(identity_seed(projected, context.request_id));
    }
    let mapped = std::cell::RefCell::new(std::collections::BTreeMap::new());
    let mut body = Value::Object(std::mem::take(projected.body_mut()));
    let scope = correlation_scope(projected, context).map(|scope| scope.recording(&mapped));
    let result = super::client_projection::project_context(
        &mut body,
        profile,
        scope,
        projected.guardian_role,
        edits,
        privacy,
        cancellation,
    );
    if scope.is_some() {
        projected.correlation_originals = mapped.into_inner();
    }
    let Value::Object(body) = body else {
        unreachable!("context projection preserves the request object");
    };
    *projected.body_mut() = body;
    result
}

pub(super) fn correlation_scope<'a>(
    request: &'a CodexResponsesRequest,
    context: CodexRequestContext<'a>,
) -> Option<AccountCorrelation<'a>> {
    Some(
        AccountCorrelation::for_request(
            request.correlation_scope,
            request.client_api_key_id.as_deref(),
            context.provider_account_id.map(|id| id.as_str()),
            nonblank(context.installation_id),
        )?
        .with_originals(&request.correlation_originals),
    )
}

pub(super) fn project_identity_fields(
    fields: &mut Map<String, Value>,
    scope: AccountCorrelation<'_>,
    guardian: Option<CodexGuardianRole>,
    path: &str,
    edits: &mut super::edits::BodyEdits,
) {
    scope.project_fields(fields, guardian, path, edits);
    for key in ["turn_metadata", "turnMetadata", "x-codex-turn-metadata"] {
        match fields.get_mut(key) {
            Some(Value::Object(metadata)) => {
                scope.project_fields(metadata, None, &format!("{path}/{key}"), edits)
            }
            Some(Value::String(raw)) => {
                if let Ok(Value::Object(mut metadata)) = serde_json::from_str(raw) {
                    scope.scope_fields(&mut metadata, None);
                    if let Some(encoded) = super::request::encode_turn_metadata(&metadata)
                        && *raw != encoded
                    {
                        edits.save_text(format!("{path}/{key}"), std::mem::replace(raw, encoded));
                    }
                }
            }
            _ => {}
        }
    }
}

fn nonblank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Apply after passthrough using the frozen response identity.
///
/// Client Key and installation identities require authority from the Provider. Calls without
/// that authority retain the original header projection and cannot invent an account identity.
pub fn apply_response_headers(
    headers: &mut HeaderMap,
    request: &CodexResponsesRequest,
    context: CodexRequestContext<'_>,
) -> CodexClientResult<()> {
    let conversation = protocol_value(request.client_conversation_id.as_deref());
    let ids = wire_identity(request, context);
    let session = ids
        .as_ref()
        .map(|ids| HeaderValue::from_str(&ids.session).expect("UUID header"))
        .or_else(|| {
            [
                context.session_id,
                request.client_session_id.as_deref(),
                request.client_conversation_id.as_deref(),
            ]
            .into_iter()
            .find_map(protocol_value)
        });
    let thread = ids
        .as_ref()
        .map(|ids| HeaderValue::from_str(&ids.thread).expect("UUID header"))
        .or_else(|| {
            [
                context.thread_id,
                request.client_thread_id.as_deref(),
                request.client_conversation_id.as_deref(),
            ]
            .into_iter()
            .find_map(protocol_value)
            .or_else(|| session.clone())
        });
    let request_id = thread.clone().or_else(|| {
        [
            context.client_request_id,
            request.client_request_id.as_deref(),
            Some(context.request_id),
        ]
        .into_iter()
        .find_map(protocol_value)
    });
    let window = if let Some(ids) = &ids {
        Some(HeaderValue::from_str(&ids.window)?)
    } else {
        [context.codex_window_id, request.codex_window_id.as_deref()]
            .into_iter()
            .find_map(protocol_value)
    };
    for (name, value) in [
        ("session-id", session.clone()),
        ("session_id", session),
        ("thread-id", thread.clone()),
        ("x-client-request-id", request_id),
        ("conversation_id", conversation.and(thread)),
        ("x-codex-window-id", window),
    ] {
        headers.remove(name);
        if let Some(value) = value {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    if let Some(ids) = ids {
        let scope = correlation_scope(request, context).expect("wire identity authority");
        headers.remove("x-codex-parent-thread-id");
        if let Some(parent) = &ids.parent {
            headers.insert("x-codex-parent-thread-id", HeaderValue::from_str(parent)?);
        }
        // Do not leave original session aliases inside a JSON turn-metadata header.
        if let Some(raw) = headers
            .get("x-codex-turn-metadata")
            .and_then(|value| value.to_str().ok())
            && let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(raw)
        {
            project_identity_fields(&mut fields, scope, None, "", &mut Default::default());
            if let Some(raw) = super::request::encode_turn_metadata(&fields) {
                headers.insert("x-codex-turn-metadata", HeaderValue::from_str(&raw)?);
            }
        }
    } else if let Some(scope) = correlation_scope(request, context) {
        scope.scope_endpoint_headers(headers);
    }
    Ok(())
}

fn protocol_value(value: Option<&str>) -> Option<HeaderValue> {
    let value = value.filter(|value| !value.trim().is_empty())?;
    let header = HeaderValue::from_str(value).ok()?;
    header.to_str().ok()?;
    Some(header)
}
