use super::store::AdminStoreResult;
use crate::model::{MutationContext, google_profiles::*};
use async_trait::async_trait;

#[async_trait]
pub trait GoogleProfilesStore: Send + Sync {
    async fn list(&self) -> AdminStoreResult<Vec<GoogleProfileSummary>>;
    async fn import(
        &self,
        inputs: Vec<GoogleProfileInput>,
        replace_existing: bool,
        context: &MutationContext,
    ) -> AdminStoreResult<GoogleProfileImportResult>;
    async fn material(
        &self,
        id: &str,
        for_totp: bool,
        context: &MutationContext,
    ) -> AdminStoreResult<GoogleProfileMaterial>;
    async fn update(
        &self,
        input: GoogleProfileUpdate,
        context: &MutationContext,
    ) -> AdminStoreResult<()>;
    async fn delete(
        &self,
        id: &str,
        revision: i64,
        context: &MutationContext,
    ) -> AdminStoreResult<()>;
}
