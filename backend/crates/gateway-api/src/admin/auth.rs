//! 管理员登录、会话与管理请求鉴权接线。

use std::fmt;

use axum::{
    Router,
    extract::{FromRequestParts, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{ORIGIN, SET_COOKIE},
        request::Parts,
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use gateway_admin::{
    AdminServices,
    model::auth::{AdminPrincipal, AdminRequestContext, ChangePassword, LoginCommand, LoginError},
};
use gateway_core::time::DeploymentTimeZone;
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use url::Url;

use super::{AdminEnvelope, AdminError, AdminJson, AdminResponse};

const REQUEST_ID_HEADER: &str = "x-request-id";
const ADMIN_SESSION_COOKIE: &str = "cpr_admin_session";
const ADMIN_REFRESH_COOKIE: &str = "cpr_admin_refresh";

/// 所有管理 HTTP 模块从 state 消费同一个认证用例端口。
pub trait AdminSessionState {
    fn platform_icon_names(
        &self,
    ) -> impl std::future::Future<Output = std::io::Result<std::collections::HashSet<String>>> + Send
    {
        async {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "platform icon catalog is unavailable",
            ))
        }
    }

    fn admin_services(&self) -> &AdminServices;

    fn deployment_timezone(&self) -> DeploymentTimeZone {
        DeploymentTimeZone::default()
    }
}

fn admin_session_cookie_attrs(headers: &HeaderMap) -> &'static str {
    // 同源管理端的 POST 由浏览器携带 Origin，HTTPS 反代回源 HTTP 不改变它。
    // 只对明确的 HTTP 来源放宽；缺失、opaque 或非法来源继续使用 Secure。
    let http_origin = headers.get_all(ORIGIN).iter().count() == 1
        && headers
            .get(ORIGIN)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|origin| {
                Url::parse(origin).is_ok_and(|url| {
                    url.scheme() == "http" && url.origin().ascii_serialization() == origin
                })
            });
    if http_origin {
        "Path=/; HttpOnly; SameSite=Lax"
    } else {
        "Path=/; Secure; HttpOnly; SameSite=Lax"
    }
}

/// 已通过管理员会话或部署级管理 API Key 鉴权的请求。
pub struct AdminAuth {
    context: AdminRequestContext,
}

impl AdminAuth {
    #[must_use]
    pub const fn context(&self) -> &AdminRequestContext {
        &self.context
    }
}

impl<S> FromRequestParts<S> for AdminAuth
where
    S: AdminSessionState + Send + Sync,
{
    type Rejection = AdminError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let principal = require_admin_auth(state, &parts.headers).await?;
        let request_id = admin_request_id(parts).ok_or_else(AdminError::internal)?;
        Ok(Self {
            context: AdminRequestContext {
                principal,
                request_id,
            },
        })
    }
}

/// request-id 层按配置的 header 名注入，同时写入与名字无关的扩展；
/// 优先读扩展，使自定义 header 名不会让管理请求失去请求上下文。
/// header 回退覆盖未装配该层的调用方。
fn admin_request_id(parts: &Parts) -> Option<String> {
    parts
        .extensions
        .get::<RequestId>()
        .map(RequestId::header_value)
        .or_else(|| parts.headers.get(REQUEST_ID_HEADER))
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

pub async fn require_admin_session<S>(state: &S, headers: &HeaderMap) -> Result<String, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    match state
        .admin_services()
        .auth()
        .resolve_admin_user_id(admin_session_cookie(headers).as_deref())
        .await
    {
        Ok(Some(admin_user_id)) => Ok(admin_user_id),
        Ok(None) => Err(AdminError::admin_session_required()),
        Err(_) => Err(AdminError::internal()),
    }
}

async fn require_admin_auth<S>(state: &S, headers: &HeaderMap) -> Result<AdminPrincipal, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    if let Some(api_key) = admin_api_key_header(headers) {
        return match state
            .admin_services()
            .auth()
            .verify_admin_api_key(&api_key)
            .await
        {
            Ok(true) => Ok(AdminPrincipal::ApiKey),
            Ok(false) => Err(AdminError::invalid_admin_api_key()),
            Err(_) => Err(AdminError::internal()),
        };
    }

    require_admin_session(state, headers)
        .await
        .map(|admin_user_id| AdminPrincipal::Session { admin_user_id })
}

fn admin_api_key_header(headers: &HeaderMap) -> Option<String> {
    let value = headers.get("x-api-key")?.to_str().ok()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// 管理员登录请求；密码不得进入 Debug。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdminLoginRequest {
    username: Option<String>,
    password: String,
}

impl AdminLoginRequest {
    /// 取出认证用例所需字段。
    #[must_use]
    pub fn into_parts(self) -> (Option<String>, String) {
        (self.username, self.password)
    }
}

impl fmt::Debug for AdminLoginRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdminLoginRequest")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// 登录成功响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminLoginData {
    expires_at: String,
}

impl AdminLoginData {
    #[must_use]
    pub fn new(expires_at: String) -> Self {
        Self { expires_at }
    }
}

/// 管理员会话状态响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminSessionStatusData {
    authenticated: bool,
}

impl AdminSessionStatusData {
    #[must_use]
    pub const fn new(authenticated: bool) -> Self {
        Self { authenticated }
    }
}

/// 登出成功响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AdminLogoutData {
    message: &'static str,
}

impl AdminLogoutData {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            message: "Logged out successfully",
        }
    }
}

impl Default for AdminLogoutData {
    fn default() -> Self {
        Self::new()
    }
}

/// 构造固定 GET/POST 管理员认证路由。
pub fn router<S>() -> Router<S>
where
    S: AdminSessionState + Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/admin/auth/login", post(login::<S>))
        .route("/api/admin/auth/status", get(session_status::<S>))
        .route("/api/admin/auth/refresh", post(refresh_session::<S>))
        .route("/api/admin/auth/logout", post(logout::<S>))
        .route("/api/admin/auth/password", post(change_password::<S>))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChangePasswordRequest {
    current_password: String,
    new_password: String,
}

async fn change_password<S>(
    State(state): State<S>,
    headers: HeaderMap,
    AdminJson(payload): AdminJson<ChangePasswordRequest>,
) -> Result<Response, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .auth()
        .change_password(
            admin_session_cookie(&headers).as_deref(),
            ChangePassword {
                current_password: payload.current_password,
                new_password: payload.new_password,
            },
        )
        .await
        .map_err(super::wire::map_admin_service_error)?;
    let mut response = AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(serde_json::json!({ "message": "Password changed" })),
    )
    .into_response();
    clear_session_cookies(&mut response, &headers)?;
    Ok(response)
}

async fn login<S>(
    State(state): State<S>,
    headers: HeaderMap,
    AdminJson(payload): AdminJson<AdminLoginRequest>,
) -> Result<Response, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let (username, password) = payload.into_parts();
    let session = state
        .admin_services()
        .auth()
        .login(LoginCommand { username, password })
        .await
        .map_err(map_login_error)?;
    let mut response = AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(AdminLoginData::new(session.expires_at.to_rfc3339())),
    )
    .into_response();
    set_session_cookie(
        &mut response,
        &headers,
        &session.session_id,
        session.expires_at,
    )?;
    set_refresh_cookie(&mut response, &headers, &session)?;
    Ok(response)
}

fn set_session_cookie(
    response: &mut Response,
    headers: &HeaderMap,
    session_id: &str,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<(), AdminError> {
    let max_age = (expires_at - chrono::Utc::now()).num_seconds().max(0);
    let cookie = format!(
        "{ADMIN_SESSION_COOKIE}={}; {}; Max-Age={max_age}; Expires={}",
        session_id,
        admin_session_cookie_attrs(headers),
        expires_at.format("%a, %d %b %Y %H:%M:%S GMT")
    );
    response.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| AdminError::internal())?,
    );
    Ok(())
}

async fn refresh_session<S>(
    State(state): State<S>,
    headers: HeaderMap,
) -> Result<Response, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let id =
        named_cookie(&headers, ADMIN_REFRESH_COOKIE).or_else(|| admin_session_cookie(&headers));
    let session = state
        .admin_services()
        .auth()
        .renew_session(id.as_deref())
        .await
        .map_err(super::wire::map_admin_service_error)?;
    let mut response = AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(AdminSessionStatusData::new(session.is_some())),
    )
    .into_response();
    if let Some(session) = session {
        set_session_cookie(
            &mut response,
            &headers,
            &session.session_id,
            session.expires_at,
        )?;
        set_refresh_cookie(&mut response, &headers, &session)?;
    }
    Ok(response)
}

async fn session_status<S>(
    State(state): State<S>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let authenticated = state
        .admin_services()
        .auth()
        .validate_session(admin_session_cookie(&headers).as_deref())
        .await
        .map_err(|error| AdminError::internal().with_source(error))?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(AdminSessionStatusData::new(authenticated)),
    ))
}

async fn logout<S>(State(state): State<S>, headers: HeaderMap) -> Result<Response, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = if let Some(session_id) =
        named_cookie(&headers, ADMIN_REFRESH_COOKIE).or_else(|| admin_session_cookie(&headers))
    {
        state
            .admin_services()
            .auth()
            .logout(&session_id)
            .await
            .map_err(super::wire::map_admin_service_error)
    } else {
        Ok(())
    };
    let mut response = match result {
        Ok(()) => AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(AdminLogoutData::new()))
            .into_response(),
        Err(error) => error.into_response(),
    };
    clear_session_cookies(&mut response, &headers)?;
    Ok(response)
}

fn admin_session_cookie(headers: &HeaderMap) -> Option<String> {
    named_cookie(headers, ADMIN_SESSION_COOKIE)
}

fn named_cookie(headers: &HeaderMap, expected: &str) -> Option<String> {
    let cookie = headers.get("cookie")?.to_str().ok()?;
    cookie.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        (name == expected && !value.is_empty()).then(|| value.to_owned())
    })
}

fn set_refresh_cookie(
    response: &mut Response,
    headers: &HeaderMap,
    session: &gateway_admin::model::auth::LoginResult,
) -> Result<(), AdminError> {
    let (Some(token), Some(expiry)) = (&session.refresh_token, session.refresh_expires_at) else {
        return Ok(());
    };
    let attrs = admin_session_cookie_attrs(headers).replacen("Path=/;", "Path=/api/admin/auth;", 1);
    let max_age = (expiry - chrono::Utc::now()).num_seconds().max(0);
    response.headers_mut().append(
        SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{ADMIN_REFRESH_COOKIE}={token}; {attrs}; Max-Age={max_age}; Expires={}",
            expiry.format("%a, %d %b %Y %H:%M:%S GMT")
        ))
        .map_err(|_| AdminError::internal())?,
    );
    Ok(())
}

fn clear_session_cookies(response: &mut Response, headers: &HeaderMap) -> Result<(), AdminError> {
    for (name, attrs) in [
        (
            ADMIN_SESSION_COOKIE,
            admin_session_cookie_attrs(headers).to_owned(),
        ),
        (
            ADMIN_REFRESH_COOKIE,
            admin_session_cookie_attrs(headers).replacen("Path=/;", "Path=/api/admin/auth;", 1),
        ),
    ] {
        response.headers_mut().append(
            SET_COOKIE,
            HeaderValue::from_str(&format!("{name}=; {attrs}; Max-Age=0"))
                .map_err(|_| AdminError::internal())?,
        );
    }
    Ok(())
}

fn map_login_error(error: LoginError) -> AdminError {
    match error {
        LoginError::InvalidCredentials => AdminError::invalid_admin_credentials(),
        LoginError::Unavailable(source) => match source {
            Some(source) => AdminError::internal().with_source(source),
            None => AdminError::internal(),
        },
    }
}
