//! Codex credential 领域导出。

mod account_request;
mod admin;
mod affinity;
mod catalog;
mod cookie;
mod devices;
pub(crate) use devices::CodexCredentialDevicesService;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaAccess {
    OAuth,
    PaidOAuth,
    Discovery,
}

impl MediaAccess {
    pub(crate) fn allows(self, account: &gateway_core::account::ProviderAccount) -> bool {
        account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH
            && (self != Self::PaidOAuth || account.plan_type().is_some_and(types::known_paid_plan))
    }
}
mod oauth;
mod profile_statistics;
mod quota;
mod recovery_feedback;
mod recovery_log;
mod refresh;
pub(crate) mod relogin;
mod repository;
mod scheduling_projection;
mod security;
mod selector;
pub mod token_client;
mod transport;
mod types;

pub(crate) use affinity::{
    CodexSessionAffinity, SESSION_AFFINITY_TIMEOUT, derive_cache_preference,
    derive_chat_session_affinity, derive_codex_compact_session_affinity,
    derive_codex_cyber_policy_session_key, derive_codex_endpoint_session_affinity,
    derive_codex_session_affinity, derive_codex_transport_key, derive_live_session_affinity,
    derive_messages_session_affinity, derive_turn_alias, derive_video_session_affinity,
    observed_codex_affinity, opaque_affinity_key, root_session_affinity,
};
pub(crate) use oauth::oauth_owner_ref;
pub(crate) use quota::{observed_quota_window, response_used_quota_credits};
pub(crate) use types::{candidate_oauth_metadata, parse_access_token_expiration};

pub use admin::{
    CodexCprExportDocument, CodexCredentialAdmin, CodexCredentialAdminError,
    CodexCredentialAdminService, ExportManagedCodexCredential, ImportCodexOAuthCredential,
    PreparedCodexAccountImport, PreparedCodexCredentialRotation,
    PreparedCodexCredentialRotationGuard,
};
pub use catalog::{
    CodexAccountCatalog, CodexCatalogScope, CodexCredentialCatalogError,
    CodexCredentialCatalogService, CodexCredentialCatalogSnapshot,
};
pub use cookie::{CodexCookiePolicy, CookiePolicyError};
pub use oauth::{
    CodexOAuthAdmin, CodexOAuthAdminError, CodexOAuthAdminService, CodexOAuthAuthorizationStarted,
    CodexOAuthPendingClaimOutcome, CodexOAuthPendingStore, CodexOAuthPendingStoreError,
    CodexPendingAuthorization, CompleteCodexOAuthAuthorization, CompletedCodexOAuthAuthorization,
    CompletedCodexOAuthCredential, StartCodexOAuthAuthorization, StoredCodexPendingAuthorization,
};
pub use profile_statistics::{
    CodexCredentialProfileService, CodexProfileAvatarError, CodexProfileStatisticsError,
};
pub use quota::{
    CodexAccountQuotaSnapshot, CodexCredentialQuotaError, CodexCredentialQuotaService,
    CodexQuotaFact, CodexQuotaRefreshPolicy, CodexQuotaSyncSummary, CodexQuotaWindow,
    CodexQuotaWindowKind, CodexQuotaWindowRole, CodexResetCreditsError, QuotaRefreshAuthority,
    parse_codex_quota_usage,
};
pub use refresh::{
    CodexCredentialRefreshError, CodexCredentialRefreshOutcome, CodexCredentialRefreshService,
    DueCodexCredential,
};
pub use repository::{CodexCredentialRepository, CredentialRepositoryError};
pub use security::{
    CodexCredentialCodec, CodexCredentialDataError, CodexDeviceCodec, CodexRuntimeAuthentication,
    CodexRuntimeCredential,
};
pub use selector::{
    AccountWaitFailure, CloudflareCookieSnapshot, CodexAccountFailure, CodexCredentialLease,
    CodexCredentialSelector, CredentialSelectionError, SelectCodexCredential,
};
pub(crate) use selector::{
    CodexCyberPolicyScope, ResponsesEligibility, SelectCodexProviderEndpointCredential,
};
pub use transport::ResponsesTransport;
pub(crate) use types::oauth_identity_key;
pub use types::{
    CODEX_AUTHENTICATION_KIND_OAUTH, CodexAccountProfile, CodexCookie, CodexCookieCaptureOutcome,
    CodexCredentialData, CodexCredentialPrincipal, CodexOAuthCredentialData, CodexOAuthSecret,
    RuntimeCodexCookie,
};

fn requires_api_key(model: &str) -> bool {
    let model = model.rsplit('/').next().unwrap_or(model);
    model.eq_ignore_ascii_case("grok")
        || model
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("grok-"))
}

pub(crate) fn native_daybreak_model(
    account: &gateway_core::account::ProviderAccount,
    model: &str,
) -> bool {
    account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH
        && !requires_api_key(model)
        && account.responses_upstream_for_model(model)
            == gateway_core::account::ResponsesUpstream::Codex
}
