//! Isolated login runtime. Credentials are delivered through stdin, never argv.

use crate::admin::OpenAiAdminProvider;
use gateway_admin::model::provider_credentials::ProviderDocument;
use gateway_admin::{
    model::{
        provider_credentials::PrepareCredentialImport,
        relogin::{
            ReloginCredential, ReloginRequest, ReloginStopReason, ReloginWorkspaceChoice,
            validate_workspace_choices,
        },
    },
    ports::provider::{ProviderAdmin, ProviderAdminError, ProviderAdminErrorKind},
};
use gateway_core::account::OpaqueProviderData;
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

const WORKER: &str = concat!(
    include_str!("../../../../../runtime/mail_pickup.py"),
    "\n",
    include_str!("team_worker.py"),
    "\n",
    include_str!("relogin_worker.py")
);
const MAX_OUTPUT: u64 = 1024 * 1024;

fn error(message: &'static str) -> ProviderAdminError {
    ProviderAdminError::new(ProviderAdminErrorKind::Unavailable).with_public_message(message)
}

pub(crate) async fn login(
    provider: &OpenAiAdminProvider,
    request: ReloginRequest,
) -> Result<ReloginCredential, ProviderAdminError> {
    let input = serde_json::to_vec(&serde_json::json!({
        "interactive_email": request.email_input.is_some(),
        "email": request.email,
        "mailbox": request.mailbox,
        "mailbox_managed": request.mailbox_managed,
        "mailbox_unavailable": request.mailbox_unavailable,
        "password": request.password,
        "mfa_secret": request.mfa_secret,
        "workspace_id": request.workspace_id,
        "web_session": request.web_session,
        "source_ip": request.source_ip,
        "proxy": request.outbound_proxy.as_ref().map(|proxy| proxy.expose_url()),
    }))
    .map_err(|_| error("重登请求编码失败"))?;
    let payload = run_worker(input, request.email_input.as_ref()).await?;
    let session = worker_session(&payload, &request)?;
    if payload.get("ok").and_then(Value::as_bool) != Some(true) {
        if payload.get("code").and_then(Value::as_str) == Some("workspace_ambiguous") {
            // An explicitly locked workspace must never become a switching prompt.
            if request.workspace_id.is_some() {
                return Err(error("指定工作区返回了不明确的结果，请重新获取"));
            }
            let choices: Vec<ReloginWorkspaceChoice> =
                serde_json::from_value(payload.get("workspaces").cloned().unwrap_or(Value::Null))
                    .map_err(|_| error("重登工作区候选格式不合法"))?;
            validate_workspace_choices(&choices).map_err(|_| error("重登工作区候选格式不合法"))?;
            return Err(error("有多个同级工作区，请选择后继续")
                .with_relogin_workspace_choices(choices)
                .with_relogin_web_session(session));
        }
        let stop_reason = match payload.get("code").and_then(Value::as_str) {
            Some("account_banned") => Some(ReloginStopReason::AccountBanned),
            Some("workspace_unavailable") => Some(ReloginStopReason::WorkspaceUnavailable),
            _ => None,
        };
        if let Some(reason) = stop_reason {
            return Err(error(reason.message())
                .with_relogin_stop_reason(reason)
                .with_relogin_web_session(session));
        }
        let code = payload.get("code").and_then(Value::as_str);
        let failure = error(match code {
            Some("runtime_missing") => "重登运行环境缺少 curl_cffi 或 pyotp",
            Some("workspace_missing") => "工作区目录未返回原工作区，请核对最新工作区列表",
            Some("session_response_invalid") => "会话响应格式异常，未使用错误响应触发重登",
            Some("password_rejected") => "账号密码被拒绝，请检查资料或账号状态",
            Some("mfa_rejected" | "mfa_factor_missing") => "2FA 验证失败，请检查密钥和服务器时间",
            Some("invalid_material") => "请重新导入邮箱、密码和有效的 2FA 密钥",
            Some("workspace_plan_unknown" | "workspace_unknown") => {
                "无法确认工作区套餐，请指定工作区 ID"
            }
            Some("identity_mismatch" | "plan_mismatch") => "新凭据身份、套餐或工作区不符，未推送",
            Some("email_verification_required") => {
                "登录需要邮箱验证码，请在账号维护中重试并输入验证码"
            }
            Some("email_verification_cancelled") => "邮箱验证已取消",
            Some("email_verification_timeout") => "等待登录验证码超时，请检查收件邮箱后重试",
            Some("email_send_unconfirmed") => "邮箱验证码发送结果未确认，请重新登录后重试",
            Some("email_session_expired") => "邮箱验证会话已失效，请重新登录",
            Some("mailbox_changed" | "mailbox_overflow" | "mailbox_unavailable") => {
                "登录收件邮箱不可用或配置已变化，请核对后重试"
            }
            Some("interaction_required" | "login_loop") => {
                "登录需要人工交互或流程已变化，请人工重新授权"
            }
            Some("rate_limited") => "登录被限流，请稍后重试",
            Some("csrf_missing" | "session_missing" | "authorize_missing") => {
                "未能建立登录会话，请检查网络或登录页面变化"
            }
            Some("verification_failed" | "invalid_token") => "新凭据未通过验证，未推送",
            _ => "重登网络或上游验证失败，请检查代理或人工重新授权",
        })
        .with_relogin_web_session(session);
        return Err(
            if code == Some("workspace_missing")
                && request.workspace_id.is_some()
                && payload.get("uncertain").and_then(Value::as_bool) == Some(false)
            {
                failure.with_workspace_missing()
            } else if matches!(code, Some("password_rejected" | "mfa_rejected"))
                && payload
                    .get("authentication_rejected")
                    .and_then(Value::as_bool)
                    == Some(true)
                && payload.get("uncertain").and_then(Value::as_bool) == Some(false)
            {
                failure.with_authentication_rejected()
            } else {
                failure
            },
        );
    }
    prepare_credential(provider, request, payload).await
}

fn worker_session(
    payload: &Value,
    request: &ReloginRequest,
) -> Result<Option<gateway_admin::model::relogin_maintenance::WebSession>, ProviderAdminError> {
    let mut session: Option<gateway_admin::model::relogin_maintenance::WebSession> = payload
        .get("web_session")
        .filter(|value| !value.is_null())
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| error("Web 会话格式不合法"))?;
    if session
        .as_ref()
        .is_some_and(|session| !session.email.eq_ignore_ascii_case(&request.email))
    {
        return Err(error("Web 会话账号不符"));
    }
    if let Some(session) = &mut session {
        session.source_ip = request.source_ip;
        session.egress_mode = request.egress_mode;
    }
    Ok(session)
}

async fn prepare_credential(
    provider: &OpenAiAdminProvider,
    request: ReloginRequest,
    payload: Value,
) -> Result<ReloginCredential, ProviderAdminError> {
    let web_session = worker_session(&payload, &request)?;
    let document = payload
        .get("document")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| error("重登缺少凭据"))?;
    let prepared = provider
        .prepare_import(PrepareCredentialImport {
            credential_outbound_proxy: None,
            default_outbound_proxy: request.outbound_proxy,
            document: ProviderDocument::new(OpaqueProviderData::new(document.clone())),
        })
        .await?;
    if prepared.credentials.len() != 1 {
        return Err(error("重登返回了不明确的账号"));
    }
    let account = prepared
        .credentials
        .into_iter()
        .next()
        .ok_or_else(|| error("重登未返回账号"))?;
    let email = account.email.ok_or_else(|| error("凭据缺少邮箱"))?;
    let workspace_id = account
        .upstream_account_id
        .ok_or_else(|| error("凭据缺少工作区"))?;
    if !email.eq_ignore_ascii_case(&request.email)
        || request
            .workspace_id
            .as_ref()
            .is_some_and(|target| target != &workspace_id)
    {
        return Err(error("重登身份与原账号不一致"));
    }
    Ok(ReloginCredential {
        web_session,
        document,
        email,
        workspace_id,
        user_id: account
            .upstream_user_id
            .ok_or_else(|| error("凭据缺少用户身份"))?,
        plan_type: account.plan_type.ok_or_else(|| error("凭据缺少套餐"))?,
        expires_at: account
            .access_token_expires_at
            .ok_or_else(|| error("凭据缺少有效期"))?,
        verified_at: chrono::Utc::now(),
    })
}

async fn run_worker(
    input: Vec<u8>,
    interaction: Option<&gateway_admin::model::relogin_input::EmailInputContext>,
) -> Result<Value, ProviderAdminError> {
    let mut interaction = interaction
        .map(|context| context.start())
        .transpose()
        .map_err(|_| error("账号已有登录任务"))?;
    let mut child = Command::new("python3")
        .args(["-I", "-c", WORKER])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| error("未找到 Python 重登运行环境"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| error("重登进程输入不可用"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| error("重登进程输出不可用"))?;
    let io = async {
        stdin
            .write_all(&input)
            .await
            .map_err(|_| error("重登进程输入失败"))?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|_| error("重登进程输入失败"))?;
        let mut stdout = BufReader::new(stdout.take(MAX_OUTPUT + 1));
        let mut output = Vec::new();
        let mut total = 0;
        let payload = loop {
            tokio::select! {
                read = stdout.read_until(b'\n', &mut output) => {
                    let count = read.map_err(|_| error("重登进程读取失败"))?;
                    total += count as u64;
                    if total > MAX_OUTPUT {
                        return Err(error("重登结果超出大小限制"));
                    }
                    if count == 0 {
                        return Err(error("重登未返回结果"));
                    }
                    let payload: Value = serde_json::from_slice(&output)
                        .map_err(|_| error("重登返回格式不合法"))?;
                    output.clear();
                    match payload.get("event").and_then(Value::as_str) {
                        Some("email_verification") => {
                            let view = serde_json::from_value(payload["view"].clone())
                                .map_err(|_| error("邮箱验证状态格式不合法"))?;
                            interaction.as_ref().ok_or_else(|| error("邮箱验证交互不可用"))?.update(Some(view));
                        }
                        Some("email_verification_end") => {
                            if let Some(session) = &interaction { session.update(None); }
                        }
                        Some(_) => return Err(error("重登返回未知事件")),
                        None => break payload,
                    }
                }
                command = async {
                    match &mut interaction {
                        Some(session) => session.receive().await,
                        None => std::future::pending().await,
                    }
                } => {
                    let command = command.ok_or_else(|| error("邮箱验证通道已关闭"))?;
                    let mut line = serde_json::to_vec(&command).map_err(|_| error("邮箱验证请求编码失败"))?;
                    line.push(b'\n');
                    stdin.write_all(&line).await.map_err(|_| error("邮箱验证输入失败"))?;
                }
            }
        };
        if let Some(session) = &interaction {
            session.update(None);
        }
        if !child
            .wait()
            .await
            .map_err(|_| error("重登进程异常"))?
            .success()
        {
            return Err(error("重登进程异常退出"));
        }
        Ok(payload)
    };
    tokio::time::timeout(Duration::from_secs(270), io)
        .await
        .map_err(|_| error("重登超时，请检查网络或代理"))?
}

pub(crate) async fn maintain(
    provider: &OpenAiAdminProvider,
    request: gateway_admin::model::relogin_maintenance::MaintenanceRequest,
) -> Result<gateway_admin::model::relogin_maintenance::MaintenanceOutcome, ProviderAdminError> {
    use gateway_admin::model::relogin_maintenance::*;
    let input = serde_json::to_vec(&serde_json::json!({
        "interactive_email": request.login.email_input.is_some(),
        "email": request.login.email, "password": request.login.password,
        "mailbox": request.login.mailbox,
        "mailbox_managed": request.login.mailbox_managed,
        "mailbox_unavailable": request.login.mailbox_unavailable,
        "mfa_secret": request.login.mfa_secret, "workspace_id": request.login.workspace_id,
        "source_ip": request.login.source_ip,
        "proxy": request.login.outbound_proxy.as_ref().map(|proxy| proxy.expose_url()),
        "web_session": request.login.web_session, "action": request.action,
        "target": request.target, "device_id_hash": request.device_id_hash,
        "pending_totp": request.pending_totp,
    }))
    .map_err(|_| error("维护请求编码失败"))?;
    let payload = run_worker(input, request.login.email_input.as_ref()).await?;
    let succeeded = payload.get("ok").and_then(Value::as_bool) == Some(true);
    let ambiguous = payload.get("code").and_then(Value::as_str) == Some("workspace_ambiguous");
    let mut view: MaintenanceView = serde_json::from_value(
        payload
            .get("view")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
    )
    .map_err(|_| error("维护结果格式不合法"))?;
    view.action = Some(request.action);
    view.checked_at = Some(chrono::Utc::now());
    view.state = if succeeded {
        "succeeded"
    } else if payload.get("uncertain").and_then(Value::as_bool) == Some(true) {
        "uncertain"
    } else if ambiguous && request.login.workspace_id.is_none() {
        "awaiting_workspace"
    } else {
        "failed"
    }
    .to_owned();
    if !succeeded {
        let code = payload.get("code").and_then(Value::as_str).unwrap_or("");
        let uncertain = view.state == "uncertain";
        view.message = match code {
            "session_response_invalid" if uncertain => "会话响应格式异常",
            "session_missing" if uncertain => "尚无 Web 会话",
            "session_expired" if uncertain => "Web 会话已失效",
            "reauthentication_required" if uncertain => "上游要求重新验证身份",
            "rate_limited" if uncertain => "上游限流",
            "workspace_ambiguous" => "发现多个同级工作区，请选择工作区后继续授权",
            "session_response_invalid" => "会话响应格式异常，请稍后重新检测",
            "session_missing" => "尚无 Web 会话，请先重登",
            "session_expired" => "Web 会话已失效，请重新授权或强制重登",
            "reauthentication_required" => {
                "上游要求重新验证身份，操作未执行；请先强制重登，再重试此安全操作"
            }
            "identity_mismatch" => "上游返回的账号身份不符，未替换资料",
            "workspace_missing" => "工作区目录未返回目标空间，请查看最新工作区列表",
            "workspace_unavailable" => "目标工作区明确不可访问，未切换其他空间",
            "device_missing" => "设备不存在或是当前设备，请刷新列表",
            "totp_already_enabled" => "上游仍启用 2FA，请先核对当前状态",
            "totp_enroll_missing" => "没有待激活的 2FA，请先准备密钥",
            "totp_activation_unconfirmed" => "未收到新 2FA 激活确认，原资料未替换",
            "totp_disable_unconfirmed" => "复查未能确认 2FA 已停用",
            "totp_enroll_invalid" => "上游返回的新 2FA 资料不完整或格式异常",
            "operation_unconfirmed" => "上游未返回可确认的操作回执",
            "upstream_rejected" => "上游返回错误响应",
            "unexpected_redirect" => "上游返回非预期跳转，未继续操作",
            "transport_failed" => "维护请求或响应处理异常",
            "response_too_large" => "上游响应过大，无法核实结果",
            "timeout" => "维护请求超时",
            "runtime_missing" => "维护运行环境缺少依赖",
            "invalid_session" => "保存的维护会话格式异常",
            "invalid_material" => "本地登录资料格式异常",
            "account_banned" => "上游拒绝访问，账号已受限",
            "password_interaction_required" => {
                "密码维护需要上游再次验证，请在官方安全设置中完成后更新本地资料"
            }
            "mfa_factor_missing" => "上游未返回唯一的 TOTP 因子，未执行停用",
            "interaction_required" => "上游要求人工验证，请在官方页面完成",
            "email_verification_required" => "登录需要邮箱验证码，请在账号维护中重试并输入验证码",
            "email_verification_cancelled" => "邮箱验证已取消",
            "email_verification_timeout" => "等待登录验证码超时，请检查收件邮箱后重试",
            "email_send_unconfirmed" => "邮箱验证码发送结果未确认，请重新登录后重试",
            "email_session_expired" => "邮箱验证会话已失效，请重新登录",
            "mailbox_changed" | "mailbox_overflow" | "mailbox_unavailable" => {
                "登录收件邮箱不可用或配置已变化，请核对后重试"
            }
            "password_rejected" => "密码验证失败，请检查本地资料",
            "mfa_rejected" => "2FA 验证失败，请检查密钥与服务器时间",
            "rate_limited" => "上游限流，请稍后重试",
            _ => "维护未完成，未能确定原因，请在官方页面核对",
        }
        .to_owned();
        // Only fixed descriptions leave the worker boundary, never arbitrary response data.
        if let Some(stage) = match payload.get("stage").and_then(Value::as_str) {
            Some("totp_check") => Some("读取 2FA 状态"),
            Some("totp_recheck") => Some("停用后复查"),
            Some("password_eligibility") => Some("核对密码状态"),
            Some("totp_ack") => Some("核验停用回执"),
            _ => None,
        } {
            view.message = format!("{stage}：{}", view.message);
        }
        if code == "session_expired" {
            view.session_state = "expired".to_owned();
        }
    } else if view.message.is_empty() {
        view.message = format!("{}已完成", request.action.label());
    }
    if ambiguous && request.login.workspace_id.is_none() {
        let choices: Vec<ReloginWorkspaceChoice> =
            serde_json::from_value(payload.get("workspaces").cloned().unwrap_or(Value::Null))
                .map_err(|_| error("工作区候选格式不合法"))?;
        validate_workspace_choices(&choices).map_err(|_| error("工作区候选格式不合法"))?;
        view.workspaces = choices
            .into_iter()
            .map(|choice| MaintenanceWorkspace {
                id: choice.id,
                name: choice.name,
                plan_type: Some(choice.plan_type),
                available: true,
            })
            .collect();
    }
    let session = worker_session(&payload, &request.login)?;
    if let Some(session) = &session {
        view.session_state = "valid".to_owned();
        view.session_checked_at = Some(session.verified_at);
    }
    let pending_totp = payload
        .get("pending_totp")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| error("2FA 候选格式不合法"))?;
    let new_secret = payload
        .get("new_secret")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let credential = if succeeded && payload.get("document").is_some() {
        Some(prepare_credential(provider, request.login, payload).await?)
    } else {
        None
    };
    Ok(MaintenanceOutcome {
        view,
        session,
        credential,
        pending_totp,
        new_secret,
    })
}

pub(crate) async fn maintain_team(
    request: gateway_admin::model::team_maintenance::TeamRequest,
) -> Result<gateway_admin::model::team_maintenance::TeamOutcome, ProviderAdminError> {
    use gateway_admin::model::team_maintenance::TeamOutcome;
    let input = serde_json::to_vec(&serde_json::json!({
        "interactive_email": request.login.email_input.is_some(),
        "email": request.login.email, "password": request.login.password,
        "mailbox": request.login.mailbox,
        "mailbox_managed": request.login.mailbox_managed,
        "mailbox_unavailable": request.login.mailbox_unavailable,
        "mfa_secret": request.login.mfa_secret, "workspace_id": request.login.workspace_id,
        "source_ip": request.login.source_ip,
        "proxy": request.login.outbound_proxy.as_ref().map(|p| p.expose_url()),
        "web_session": request.login.web_session, "action": "team",
        "team": {"operation": request.operation, "workspaceId": request.workspace_id,
            "email": request.email, "memberId": request.member_id, "seatType": request.seat_type,
            "sourceWorkspaceId": request.source_workspace_id,
            "mutation": request.mutation},
    }))
    .map_err(|_| error("团队维护请求编码失败"))?;
    let payload = run_worker(input, request.login.email_input.as_ref()).await?;
    if payload.get("ok").and_then(Value::as_bool) != Some(true) {
        let code = payload.get("code").and_then(Value::as_str);
        let submitted = payload.get("uncertain").and_then(Value::as_bool) == Some(true);
        if code == Some("team_request_missing")
            || (submitted
                && matches!(
                    code,
                    Some("team_transfer_unconfirmed" | "operation_unconfirmed")
                ))
        {
            return Err(ProviderAdminError::new(ProviderAdminErrorKind::Ambiguous)
                .with_public_message("上游结果不明确，请核实当前状态"));
        }
        // A credential challenge is never a retryable team request. Once a
        // write may have reached the server, only allow a read to verify it.
        if matches!(
            code,
            Some("transport_failed" | "timeout" | "team_transport")
        ) && (submitted
            || payload
                .get("stage")
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with("team_") || s == "workspace_directory"))
        {
            let kind = if submitted {
                ProviderAdminErrorKind::Ambiguous
            } else {
                ProviderAdminErrorKind::BadGateway
            };
            return Err(
                ProviderAdminError::new(kind).with_public_message("团队请求连接中断，请核实结果")
            );
        }
        return Err(error(match payload.get("code").and_then(Value::as_str) {
            Some("team_protected_member") => "目标成员身份不符或受到保护，请刷新成员后核对",
            Some("team_identity_mismatch") => "团队成员身份无法确认，未继续操作",
            Some("team_workspace_unavailable") => "当前账号无法访问指定团队工作区",
            Some("team_source_mismatch") => "个人空间来源已变化或不唯一，未执行合并",
            Some("team_transfer_unconfirmed") => "尚未确认个人空间已合入目标团队，请核实后继续",
            Some("team_pagination_limit") => "成员数量超过查询范围，未将部分结果作为完整列表",
            Some("team_response_invalid") => "上游团队响应格式变化，请稍后核对",
            Some("team_capacity_unknown") => "实时席位容量不完整，请重新扫描后核对",
            Some("email_verification_cancelled") => "邮箱验证已取消",
            Some("email_verification_timeout") => "等待登录验证码超时，请检查收件邮箱后重试",
            Some("email_send_unconfirmed") => "邮箱验证码发送结果未确认，请重新登录后重试",
            Some("email_session_expired") => "邮箱验证会话已失效，请重新登录",
            Some("mailbox_changed" | "mailbox_overflow" | "mailbox_unavailable") => {
                "登录收件邮箱不可用或配置已变化，请核对后重试"
            }
            Some("rate_limited") => "上游限流，请稍后核对执行结果",
            Some("email_verification_required" | "interaction_required") => {
                "登录需要本人验证，请完成验证后在账号维护中重试"
            }
            _ => "团队维护未完成，请检查登录状态并核对上游结果",
        }));
    }
    let snapshot = payload
        .get("snapshot")
        .filter(|v| !v.is_null())
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| error("团队快照格式不合法"))?;
    let member = payload
        .get("member")
        .filter(|v| !v.is_null())
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| error("团队成员格式不合法"))?;
    Ok(TeamOutcome {
        requested: payload
            .get("requested")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        snapshot,
        member,
        invited: payload
            .get("invited")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        session: worker_session(&payload, &request.login)?,
    })
}
