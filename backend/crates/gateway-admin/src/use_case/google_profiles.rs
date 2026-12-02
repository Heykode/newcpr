use super::map_store_error;
use crate::{
    model::{AdminError, MutationContext, google_profiles::*},
    ports::google_profiles::GoogleProfilesStore,
};
use std::sync::Arc;

pub struct GoogleProfilesService(pub(crate) Option<Arc<dyn GoogleProfilesStore>>);

impl GoogleProfilesService {
    fn store(&self) -> Result<&dyn GoogleProfilesStore, AdminError> {
        self.0
            .as_deref()
            .ok_or_else(|| AdminError::unavailable("Google 账号资料未配置"))
    }
    pub async fn list(&self) -> Result<Vec<GoogleProfileSummary>, AdminError> {
        self.store()?.list().await.map_err(map_error)
    }
    pub async fn import(
        &self,
        text: &str,
        replace: bool,
        context: &MutationContext,
    ) -> Result<GoogleProfileImportResult, AdminError> {
        let inputs = parse_google_profiles(text)?;
        self.store()?
            .import(inputs, replace, context)
            .await
            .map_err(map_error)
    }
    pub async fn material(
        &self,
        id: &str,
        context: &MutationContext,
    ) -> Result<GoogleProfileMaterial, AdminError> {
        validate_profile_id(id)?;
        self.store()?
            .material(id, false, context)
            .await
            .map_err(map_error)
    }
    pub async fn totp(
        &self,
        id: &str,
        context: &MutationContext,
    ) -> Result<GoogleProfileTotp, AdminError> {
        validate_profile_id(id)?;
        let material = self
            .store()?
            .material(id, true, context)
            .await
            .map_err(map_error)?;
        google_profile_totp(&material.mfa_secret, chrono::Utc::now().timestamp())
    }
    pub async fn update(
        &self,
        mut input: GoogleProfileUpdate,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        input.validate()?;
        self.store()?
            .update(input, context)
            .await
            .map_err(map_error)
    }
    pub async fn delete(
        &self,
        id: &str,
        revision: i64,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        validate_profile_revision(id, revision)?;
        self.store()?
            .delete(id, revision, context)
            .await
            .map_err(map_error)
    }
}

fn map_error(error: crate::ports::store::AdminStoreError) -> AdminError {
    map_store_error(error, "Google 账号资料").redact_sensitive_context()
}
