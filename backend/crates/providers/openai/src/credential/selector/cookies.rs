//! 统一请求 Cookie 回放条件，按用途分发响应 Cookie 与凭据版本写回

use chrono::Utc;
use gateway_core::account::ProviderAccount;
use url::Url;

use super::cloudflare::{CloudflareCookieSnapshot, CookieUpdate};
use super::{CodexCredentialSelector, CredentialSelectionError, CredentialSelectionInput};
use crate::credential::{
    CODEX_AUTHENTICATION_KIND_OAUTH, CodexCookieCaptureOutcome, RuntimeCodexCookie,
};

impl CodexCredentialSelector {
    pub(super) async fn request_cookies(
        &self,
        account: &ProviderAccount,
        request: &CredentialSelectionInput<'_>,
        mut cookies: Vec<RuntimeCodexCookie>,
    ) -> (Vec<RuntimeCodexCookie>, Option<CloudflareCookieSnapshot>) {
        // 状态探测只使用本轮独立数据，失败时也不能清理普通请求的快照。
        if request.attempt.is_native_quality_probe() {
            return (Vec::new(), None);
        }
        let mut cloudflare = self.load_cloudflare_cookies(account).await;
        let now = Utc::now();
        let may_replay = |cookie: &RuntimeCodexCookie| {
            cookie.expires_at.is_none_or(|expires| expires > now)
                && self.cookie_policy.may_replay(
                    request.request_url,
                    &cookie.domain,
                    &cookie.path,
                    cookie.host_only,
                    cookie.secure,
                )
        };
        cookies.retain(may_replay);
        if let Some(snapshot) = &mut cloudflare {
            snapshot.append_replay(&mut cookies, may_replay);
        }
        (cookies, cloudflare)
    }

    pub async fn capture_response_cookies(
        &self,
        account: &ProviderAccount,
        sent: Option<&CloudflareCookieSnapshot>,
        response_origin: &Url,
        headers: &[String],
    ) -> Result<CodexCookieCaptureOutcome, CredentialSelectionError> {
        if account.authentication_kind() != CODEX_AUTHENTICATION_KIND_OAUTH {
            return Ok(CodexCookieCaptureOutcome {
                credential_revision: None,
                rejected: headers.len(),
            });
        }
        let now = Utc::now();
        let parsed = self
            .cookie_policy
            .parse_response_headers(response_origin, headers, now);
        if !parsed.cloudflare.is_empty() {
            self.update_cloudflare_cookies(sent, CookieUpdate::Response(&parsed.cloudflare))
                .await;
        }
        let mut outcome = CodexCookieCaptureOutcome {
            credential_revision: None,
            rejected: parsed.rejected,
        };
        if parsed.credentials.is_empty() {
            return Ok(outcome);
        }
        let Some(_guard) = self.credential_mutation_guard(account).await? else {
            return Ok(outcome);
        };
        let mut data = self.repository.cookie_data(account).await?;
        let cookies = data.cookies_mut();
        let mut changed = false;
        for cookie in parsed.credentials {
            changed |= cookie.apply_to(cookies, now);
        }
        if changed {
            outcome.credential_revision = Some(self.persist_cookie_data(data).await?.get());
        }
        Ok(outcome)
    }
}
