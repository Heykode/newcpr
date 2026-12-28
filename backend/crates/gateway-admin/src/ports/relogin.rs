//! Storage operations do not interpret the provider-owned credential document.

use super::store::AdminStoreResult;
use crate::model::relogin::{EnrollmentProbe, ReloginAttempt, ReloginEntry, ReloginSettings};
use crate::model::relogin_templates::{ReloginTemplate, ReloginTemplateConfig};
use async_trait::async_trait;
use std::collections::BTreeMap;

#[async_trait]
pub trait ReloginStore: Send + Sync {
    async fn enrollment_probes(
        &self,
        monitors: &std::collections::BTreeMap<String, String>,
    ) -> AdminStoreResult<std::collections::BTreeMap<String, EnrollmentProbe>>;

    async fn mailbox(
        &self,
        _email: &str,
    ) -> AdminStoreResult<Option<Option<crate::model::team_mail::Mailbox>>> {
        Ok(None)
    }
    async fn sync_mail_cycle(&self) -> AdminStoreResult<()> {
        Ok(())
    }
    async fn team_desk(
        &self,
        request: crate::model::team_desk::DeskRequest,
        context: &crate::model::MutationContext,
    ) -> AdminStoreResult<serde_json::Value>;
    /// Update the admin indexes only on batch replacement or a fresh snapshot.
    async fn save_team(&self, entry: &ReloginEntry, expected: u64) -> AdminStoreResult<()> {
        self.save(entry, Some(expected)).await
    }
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
        entry: &mut ReloginEntry,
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
    /// Return the immediate predecessor, without filtering out intervening failures.
    async fn previous_attempts(
        &self,
        cursors: &BTreeMap<String, String>,
    ) -> AdminStoreResult<BTreeMap<String, ReloginAttempt>>;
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
    async fn entry(&self, id: &str) -> AdminStoreResult<Option<ReloginEntry>> {
        Ok(self.entries().await?.into_iter().find(|e| e.id == id))
    }
    async fn entry_revision(&self, id: &str) -> AdminStoreResult<Option<u64>> {
        Ok(self.entry(id).await?.map(|entry| entry.revision))
    }
    async fn team_view(
        &self,
        id: &str,
    ) -> AdminStoreResult<Option<crate::model::team_maintenance::TeamView>> {
        Ok(self
            .entry(id)
            .await?
            .map(|entry| entry.maintenance.team.view(true)))
    }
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
