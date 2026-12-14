//! Storage operations do not interpret the provider-owned credential document.

use super::store::AdminStoreResult;
use crate::model::relogin::{ReloginEntry, ReloginSettings};
use crate::model::relogin_templates::{ReloginTemplate, ReloginTemplateConfig};
use async_trait::async_trait;

#[async_trait]
pub trait ReloginStore: Send + Sync {
    /// Commit an explicit maintenance selection with the profile revision, or neither.
    async fn save_profile_route(
        &self,
        entry: &ReloginEntry,
        expected: u64,
        account: Option<&crate::model::accounts::AccountRecord>,
        context: &crate::model::MutationContext,
    ) -> AdminStoreResult<Option<crate::model::Revision>>;

    async fn save_enrollment_plan(
        &self,
        entry: &ReloginEntry,
        expected: u64,
        context: &crate::model::MutationContext,
    ) -> AdminStoreResult<()>;

    async fn record_maintenance(
        &self,
        id: &str,
        action: Option<crate::model::relogin_maintenance::MaintenanceAction>,
        context: &crate::model::MutationContext,
    ) -> AdminStoreResult<()>;
    /// Record a failed push preflight without invalidating its existing confirmation revision.
    async fn save_attempt(
        &self,
        id: &str,
        revision: u64,
        attempt: &crate::model::relogin::ReloginAttempt,
    ) -> AdminStoreResult<()>;
    async fn history(
        &self,
        id: &str,
        before: Option<&str>,
        limit: usize,
    ) -> AdminStoreResult<Vec<crate::model::relogin::ReloginAttempt>>;
    async fn record_totp_access(
        &self,
        id: &str,
        context: &crate::model::MutationContext,
    ) -> AdminStoreResult<()>;
    async fn record_export(
        &self,
        ids: &[String],
        format: crate::model::relogin::ReloginExportFormat,
        context: &crate::model::MutationContext,
    ) -> AdminStoreResult<()>;
    async fn entries(&self) -> AdminStoreResult<Vec<ReloginEntry>>;
    /// None creates a row; Some requires exactly that revision.
    async fn save(&self, entry: &ReloginEntry, expected: Option<u64>) -> AdminStoreResult<()>;
    /// All rows must commit together or leave the library unchanged.
    async fn save_batch(&self, entries: &[(ReloginEntry, Option<u64>)]) -> AdminStoreResult<()>;
    async fn delete(&self, id: &str, expected: u64) -> AdminStoreResult<()>;
    async fn settings(&self) -> AdminStoreResult<ReloginSettings>;
    async fn save_settings(&self, settings: &ReloginSettings) -> AdminStoreResult<()>;
    async fn templates(&self) -> AdminStoreResult<Vec<ReloginTemplate>>;
    async fn save_template(
        &self,
        template: &ReloginTemplate,
        expected: Option<u64>,
    ) -> AdminStoreResult<()>;
    async fn delete_template(&self, id: &str, expected: u64) -> AdminStoreResult<()>;
    /// Read-only preflight; import transactions remain authoritative for references.
    async fn validate_template_references(
        &self,
        config: &ReloginTemplateConfig,
    ) -> AdminStoreResult<()>;
}
