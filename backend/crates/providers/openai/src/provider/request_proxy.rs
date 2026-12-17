//! Native account exit selection; preserves scheduling identity.
use super::*;
use gateway_core::account::ResponsesUpstream;
use gateway_core::provider_ports::session_proxy::{
    RequestProxySource, SessionProxyError, SessionProxyPool,
};

impl CodexProvider {
    pub(super) fn account_exit_client(
        &self,
        context: &AttemptContext,
        account: &ProviderAccount,
        session: Option<&str>,
    ) -> Result<CodexBackendClient, ProviderError> {
        exit_client(
            self.client_for_request(context)?,
            self.session_proxy_pool.as_deref(),
            context.client_api_key_ref(),
            account,
            session,
        )
        .map_err(|error| match error {
            ExitError::Pool(reason) => {
                provider_error(ProviderErrorKind::Unavailable, UpstreamSendState::NotSent)
                    .with_status(503)
                    .with_upstream_code(OpaqueUpstreamValue::new(format!("account_proxy_{reason}")))
                    .with_source(reason)
            }
            ExitError::Client(error) => {
                map_client_error(*error, UpstreamSendState::NotSent, None).error
            }
        })
    }
}

pub(super) enum ExitError {
    Pool(SessionProxyError),
    Client(Box<CodexClientError>),
}

// Live 重连只持有通话画像和当前账号，不能依赖引导请求的 AttemptContext。
pub(super) fn exit_client(
    client: CodexBackendClient,
    pool: Option<&dyn SessionProxyPool>,
    key: &gateway_core::policy::ClientApiKeyId,
    account: &ProviderAccount,
    session: Option<&str>,
) -> Result<CodexBackendClient, ExitError> {
    let client_error = |error| ExitError::Client(Box::new(error));
    let source = account.request_proxy_source();
    if source == RequestProxySource::Account {
        return client.for_account(account).map_err(client_error);
    }
    let pool = pool.ok_or(ExitError::Pool(SessionProxyError::Unavailable))?;
    let transient = session.is_none();
    let identity = session
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let scope = json!([
        "account-proxy-v1",
        account.id().as_str(),
        key.as_str(),
        identity
    ])
    .to_string();
    let route = ResponsesUpstream::Codex;
    let exit = pool
        .acquire(source, route, &scope, transient)
        .map_err(ExitError::Pool)?;
    client
        .for_session_proxy(account, exit)
        .map_err(client_error)
}
