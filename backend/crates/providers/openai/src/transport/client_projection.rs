//! HTTP 与 WS 临时移出整份正文，发送、回退、报错和取消都按修改顺序的逆序恢复

use super::{
    correlation::{self, AccountCorrelation},
    edits::BodyEdits,
    profile::CodexWireProfile,
    protocol::responses::CodexResponsesRequest,
};
use crate::automatic_context::{is_complete, locate_contexts, rewrite_git_context};
use gateway_core::settings::privacy::{PrivacyError, PrivacyProjection, PrivacyScope};
use serde_json::Value;

pub(super) struct BodyProjection<'a> {
    pub(super) original: &'a mut CodexResponsesRequest,
    pub(super) body: Value,
    pub(super) prefix: Option<Vec<Value>>,
    pub(super) input_edits: crate::compat::OutboundInputEdits,
    pub(super) edits: BodyEdits,
    pub(super) privacy: PrivacyProjection,
}

impl<'a> BodyProjection<'a> {
    pub(super) fn new(original: &'a mut CodexResponsesRequest) -> Self {
        let body = Value::Object(std::mem::take(original.body_mut()));
        Self {
            original,
            body,
            prefix: None,
            input_edits: Default::default(),
            edits: Default::default(),
            privacy: Default::default(),
        }
    }
}

pub(super) fn project_context(
    body: &mut Value,
    profile: Option<&CodexWireProfile>,
    scope: Option<AccountCorrelation<'_>>,
    guardian: Option<gateway_protocol::openai::CodexGuardianRole>,
    edits: &mut BodyEdits,
    privacy: &mut PrivacyProjection,
    cancellation: Option<&gateway_core::lifecycle::CancellationToken>,
) -> Result<(), PrivacyError> {
    let profile = profile.filter(|p| !p.passthrough);
    if let Some(profile) = profile
        && let Some(Value::String(originator)) = body.pointer_mut("/client_metadata/originator")
        && originator != &profile.originator
    {
        edits.save_text(
            "/client_metadata/originator".into(),
            std::mem::replace(originator, profile.originator.clone()),
        );
    }

    if let Some(scope) = scope
        && let Some(fields) = body.as_object_mut()
    {
        super::qx_application::project_identity_fields(fields, scope, guardian, "", edits);
        if let Some(Value::Object(metadata)) = fields.get_mut("client_metadata") {
            super::qx_application::project_identity_fields(
                metadata,
                scope,
                None,
                "/client_metadata",
                edits,
            );
        }
    }
    if profile.is_none() && scope.is_none() {
        return Ok(());
    }
    let targets = locate_contexts(body, || {
        if cancellation.is_some_and(|token| token.is_cancelled()) {
            return Err("请求已取消或超时");
        }
        Ok(())
    })
    .map_err(|reason| PrivacyError {
        rule_index: 0,
        reason,
    })?;
    for target in targets
        .iter()
        .filter(|t| t.scope == PrivacyScope::DesktopGitContext)
    {
        let Some(Value::String(text)) = body.pointer_mut(&target.path) else {
            continue;
        };
        if text.len() > 1024 * 1024 || !is_complete(target, text) {
            continue;
        }
        // 画像与隔离独立校验编码上限，某步无法写回时仍保留另一方的有效修改
        let mut next = None;
        if let Some(profile) = profile
            && let Ok(Some((updated, _))) = rewrite_git_context(text, 1024 * 1024, |value| {
                Ok(profile.apply_git_versions(value))
            })
        {
            next = Some(updated);
        }
        if let Some(scope) = scope
            && let Ok(Some((updated, _))) =
                rewrite_git_context(next.as_deref().unwrap_or(text), 1024 * 1024, |value| {
                    Ok(correlation::scope_git_fields(value, scope))
                })
        {
            next = Some(updated);
        }
        if let Some(updated) = next {
            edits.save_text(target.path.clone(), std::mem::replace(text, updated));
        }
    }

    if cancellation.is_some() {
        privacy.targets = Some(targets);
    }
    Ok(())
}

impl Drop for BodyProjection<'_> {
    fn drop(&mut self) {
        // 续接可以省略空前缀，此时同样要移除连接临时写入的上一轮 ID
        if self.prefix.is_some()
            && let Some(fields) = self.body.as_object_mut()
        {
            fields.shift_remove("previous_response_id");
        }
        if let Some(Value::Array(tail)) = self.body.get_mut("input") {
            std::mem::take(&mut self.input_edits).restore(tail);
            if let Some(mut prefix) = self.prefix.take() {
                prefix.append(tail);
                *tail = prefix;
            }
        }
        if let Some(restore) = self.privacy.restore.take() {
            restore(&mut self.body);
        }
        self.edits.restore(&mut self.body);
        if let Value::Object(fields) = self.body.take() {
            *self.original.body_mut() = fields;
        }
    }
}

pub(super) struct WebSocketProjection<'a> {
    pub(super) projection: BodyProjection<'a>,
    pub(super) frame: CodexResponsesRequest,
}

impl<'a> WebSocketProjection<'a> {
    pub(super) fn new(original: &'a mut CodexResponsesRequest) -> Self {
        // 先移出正文，只为 WS 握手复制传输上下文
        let mut projection = BodyProjection::new(original);
        let mut frame = projection.original.clone();
        if let Value::Object(body) = projection.body.take() {
            *frame.body_mut() = body;
        }
        Self { projection, frame }
    }
}

impl Drop for WebSocketProjection<'_> {
    fn drop(&mut self) {
        // 先从帧取回发送部分，再由 BodyProjection 恢复改写项和增量续接省略的前缀
        if self.projection.body.is_null() {
            self.projection.body = Value::Object(std::mem::take(self.frame.body_mut()));
        }
    }
}
