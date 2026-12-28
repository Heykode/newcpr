//! Core `ProviderAccountStore` 端口适配与 core 投影映射。

use std::{collections::BTreeMap, sync::Arc, time::SystemTime};

use gateway_core::account::{CredentialBatch, ProviderDeviceCodec};

use super::*;

fn loaded_credential_from_record(
    record: ProviderAccountRecord,
) -> Result<LoadedCredential, CoreStoreError> {
    Ok(LoadedCredential {
        account: core_account_from_summary(record.summary)?,
        credential: PlaintextCredential::new(record.provider_credentials_json.fields().clone()),
    })
}

impl PgProviderAccountRepository {
    async fn scheduling_accounts(
        &self,
        provider: &ProviderKind,
        accounts: &[CoreProviderAccountId],
        omissions: Option<&gateway_core::account::AccountCatalogOmissions>,
    ) -> Result<Vec<CoreProviderAccount>, CoreStoreError> {
        if accounts.is_empty() {
            return Ok(Vec::new());
        }
        let ids = accounts
            .iter()
            .map(CoreProviderAccountId::as_str)
            .collect::<Vec<_>>();
        self.scheduling_reads
            .run(
                self.pool.options().get_acquire_timeout(),
                crate::timing::observe(
                    "pg_scheduling",
                    self.list_provider_account_summaries(
                        Some(provider.as_str()),
                        false,
                        Some(&ids),
                        omissions,
                    ),
                ),
            )
            .await
            .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?
            .map_err(core_store_error)?
            .into_iter()
            .map(core_account_from_summary)
            .collect()
    }
}

#[async_trait]
impl ProviderAccountStore for PgProviderAccountRepository {
    async fn credential_refresh_proxy(
        &self,
        account: &CoreProviderAccount,
    ) -> Result<Option<gateway_core::account::OutboundProxy>, CoreStoreError> {
        // Changing either binding does not advance the credential revision. Resolve both
        // from one snapshot after the refresh lease, never from the queued candidate.
        let (explicit, url) = sqlx::query_as::<_, (bool, Option<String>)>(
            "select a.credential_proxy_id is not null or guard.blocked,
                    case when guard.blocked then null
                         when a.credential_proxy_id is not null then m.proxy_url
                         when coalesce(b.enabled, true) then a.outbound_proxy_url end
             from provider_accounts a
             left join outbound_proxies m on m.id=a.credential_proxy_id and m.enabled
             left join outbound_proxies b on b.id=a.outbound_proxy_id
             cross join lateral (
                 select exists(select 1 from account_relogin_entries r
                     where lower(r.email)=lower(a.email)
                       and r.material#>>'{maintenance,team,mother}'='true'
                       and r.material#>>'{maintenance,team,proxy_id}' is not null
                       and r.material#>>'{maintenance,team,proxy_id}' is distinct from a.credential_proxy_id
                       and (r.material#>>'{target,user_id}' is null
                            or r.material#>>'{target,user_id}'=a.upstream_user_id))
                    or exists(select 1 from provider_accounts other
                         where other.provider_kind=a.provider_kind
                           and other.authentication_kind = 'oauth'
                           and other.upstream_user_id=a.upstream_user_id
                           and nullif(trim(a.upstream_user_id),'') is not null
                           and (other.credential_proxy_id is distinct from a.credential_proxy_id
                             or (a.credential_proxy_id is null and
                                (other.outbound_proxy_id,other.outbound_proxy_url)
                                is distinct from (a.outbound_proxy_id,a.outbound_proxy_url)))) as blocked
             ) guard
             where a.id=$1 and a.credential_revision=$2 and a.provider_kind=$3",
        )
        .bind(account.id().as_str())
        .bind(i64::try_from(account.revision().get())
            .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?)
        .bind(account.provider().as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?
        .ok_or_else(|| CoreStoreError::new(CoreStoreErrorKind::Conflict))?;
        if explicit && url.is_none() {
            return Err(CoreStoreError::new(CoreStoreErrorKind::Unavailable));
        }
        url.as_deref()
            .map(gateway_core::account::OutboundProxy::parse)
            .transpose()
            .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))
    }

    async fn load_quota_warmup_state(
        &self,
        account: &CoreProviderAccount,
    ) -> Result<Option<gateway_core::account::QuotaWarmupState>, CoreStoreError> {
        self.load_warmup_state(account)
            .await
            .map_err(core_store_error)
    }

    async fn compare_and_swap_quota_warmup_state(
        &self,
        update: gateway_core::account::QuotaWarmupStateUpdate<'_>,
    ) -> Result<bool, CoreStoreError> {
        self.write_warmup_state(update)
            .await
            .map_err(core_store_error)
    }

    async fn list_catalog_candidates(
        &self,
        provider: &ProviderKind,
        accounts: &[CoreProviderAccountId],
        omissions: &gateway_core::account::AccountCatalogOmissions,
    ) -> Result<Vec<CoreProviderAccount>, CoreStoreError> {
        self.scheduling_accounts(provider, accounts, Some(omissions))
            .await
    }

    async fn save_account_catalog(
        &self,
        observation: &gateway_core::account::AccountCatalogObservation,
        document: &[u8],
    ) -> Result<bool, CoreStoreError> {
        self.save_model_catalog(observation, document).await
    }

    async fn load_account_catalogs(
        &self,
        provider: &ProviderKind,
    ) -> Result<Vec<gateway_core::account::StoredAccountCatalog>, CoreStoreError> {
        self.load_model_catalogs(provider).await
    }

    async fn quality_pause_is_owned(
        &self,
        account: &CoreProviderAccountId,
    ) -> Result<bool, CoreStoreError> {
        sqlx::query_scalar(
            "select exists(select 1 from provider_accounts a join quality_rules q
            on q.id=a.quality_pause_owner and q.account_id=a.id
            where a.id=$1 and not a.enabled and q.enabled and q.lease_until>now())",
        )
        .bind(account.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))
    }

    async fn initialize_device_registry(
        &self,
        codec: Arc<dyn ProviderDeviceCodec>,
    ) -> Result<(), CoreStoreError> {
        self.initialize_devices(codec)
            .await
            .map_err(core_store_error)
    }

    async fn create_account(&self, account: CoreNewProviderAccount) -> Result<(), CoreStoreError> {
        if account.account.revision().get() != 1 {
            return Err(CoreStoreError::new(CoreStoreErrorKind::InvalidData));
        }
        let credential = JsonObject::try_from_value(
            "provider_credentials_json",
            serde_json::Value::Object(account.credential.into_inner()),
            CREDENTIALS_MAX_BYTES,
        )
        .map_err(core_store_error)?;
        self.insert_provider_account(NewProviderAccount {
            preserve_catalog_etag: None,
            outbound_proxy: account.account.outbound_proxy().cloned(),
            id: account.account.id().as_str().to_owned(),
            provider_kind: account.account.provider().as_str().to_owned(),
            name: account.account.name().to_owned(),
            email: account.account.email().map(str::to_owned),
            upstream_user_id: account.account.upstream_user_id().map(str::to_owned),
            upstream_account_id: account.account.upstream_account_id().map(str::to_owned),
            plan_type: account.account.plan_type().map(str::to_owned),
            authentication_kind: account.account.authentication_kind().to_owned(),
            provider_credentials_json: credential,
            has_refresh_token: account.account.has_refresh_token(),
            access_token_expires_at: account
                .account
                .access_token_expires_at()
                .map(DateTime::<Utc>::from),
            next_refresh_at: account.account.next_refresh_at().map(DateTime::<Utc>::from),
            enabled: account.account.enabled(),
            concurrency_limit: account.account.concurrency_limit(),
            rpm_limit: account.account.rpm_limit(),
            weight: account.account.weight(),
            model_access: Some(
                account
                    .model_access
                    .unwrap_or_else(|| account.account.model_access().clone()),
            ),
            credential_state: account.account.credential_state(),
            credential_observed_at: Utc::now(),
        })
        .await
        .map_err(core_store_error)
    }

    async fn get_account(
        &self,
        account: &CoreProviderAccountId,
    ) -> Result<Option<CoreProviderAccount>, CoreStoreError> {
        self.list_provider_account_summaries(None, true, Some(&[account.as_str()]), None)
            .await
            .map_err(core_store_error)?
            .pop()
            .map(core_account_from_summary)
            .transpose()
    }

    async fn list_accounts(&self) -> Result<Vec<CoreProviderAccount>, CoreStoreError> {
        self.list_provider_accounts(None, true)
            .await
            .map_err(core_store_error)?
            .into_iter()
            .map(core_account_from_summary)
            .collect()
    }

    async fn list_for_provider(
        &self,
        provider: &ProviderKind,
        include_disabled: bool,
    ) -> Result<Vec<CoreProviderAccount>, CoreStoreError> {
        self.list_provider_accounts(Some(provider.as_str()), include_disabled)
            .await
            .map_err(core_store_error)?
            .into_iter()
            .map(core_account_from_summary)
            .collect()
    }

    async fn list_for_provider_accounts(
        &self,
        provider: &ProviderKind,
        account_ids: &[CoreProviderAccountId],
    ) -> Result<Vec<CoreProviderAccount>, CoreStoreError> {
        self.scheduling_accounts(provider, account_ids, None).await
    }

    async fn list_refresh_candidates(
        &self,
        query: CoreProviderRefreshQuery,
    ) -> Result<Vec<LoadedCredential>, CoreStoreError> {
        let excluded_account_ids = query
            .excluded_account_ids()
            .iter()
            .map(|account_id| account_id.as_str())
            .collect::<Vec<_>>();
        let rows = sqlx::query(REFRESH_CANDIDATES_SELECT)
            .bind(query.provider().as_str())
            .bind(DateTime::<Utc>::from(query.refresh_due_before()))
            .bind(DateTime::<Utc>::from(query.force_due_before()))
            .bind(DateTime::<Utc>::from(query.observed_at()))
            .bind(excluded_account_ids)
            .bind(i64::from(query.limit().get()))
            .fetch_all(&self.pool)
            .await
            .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?;
        rows.into_iter()
            .map(account_record_from_row)
            .map(|record| {
                record
                    .map_err(core_store_error)
                    .and_then(loaded_credential_from_record)
            })
            .collect()
    }

    async fn load_credential(
        &self,
        account: &CoreProviderAccountId,
        expected_revision: CoreCredentialRevision,
    ) -> Result<LoadedCredential, CoreStoreError> {
        let loaded = self.load_current_credential(account).await?;
        if loaded.account.revision().get() != expected_revision.get() {
            return Err(CoreStoreError::new(CoreStoreErrorKind::Conflict));
        }
        Ok(loaded)
    }

    async fn load_credentials(
        &self,
        provider: &ProviderKind,
        accounts: &[(&CoreProviderAccountId, CoreCredentialRevision)],
    ) -> Result<CredentialBatch, CoreStoreError> {
        let mut result = CredentialBatch {
            loaded: Vec::with_capacity(accounts.len()),
            first_error: None,
        };
        for batch in accounts.chunks(128) {
            let ids = batch.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>();
            let rows = sqlx::query(ACCOUNT_SELECT_BY_IDS)
                .bind(ids)
                .bind(provider.as_str())
                .bind(None::<Vec<String>>)
                .fetch_all(&self.pool)
                .await
                .map_err(|source| {
                    CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, source)
                })?;
            let mut rows = rows.into_iter();
            let read = batch.iter().try_for_each(|&(id, revision)| {
                let row = rows
                    .next()
                    .ok_or_else(|| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?;
                let record = account_record_from_row(row).map_err(core_store_error)?;
                let item = loaded_credential_from_record(record)?;
                if item.account.id() != id || item.account.provider() != provider {
                    return Err(CoreStoreError::new(CoreStoreErrorKind::InvalidData));
                }
                if item.account.revision() != revision {
                    return Err(CoreStoreError::new(CoreStoreErrorKind::Conflict));
                }
                result.loaded.push(item);
                Ok(())
            });
            if let Err(error) = read {
                result.first_error = Some(error);
                break;
            }
        }
        Ok(result)
    }

    async fn load_current_credential(
        &self,
        account: &CoreProviderAccountId,
    ) -> Result<LoadedCredential, CoreStoreError> {
        let record = self
            .load_provider_account(account.as_str())
            .await
            .map_err(core_store_error)?
            .ok_or_else(|| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?;
        loaded_credential_from_record(record)
    }

    async fn compare_and_swap_credential(
        &self,
        update: CredentialCasUpdate,
    ) -> Result<CredentialCasOutcome, CoreStoreError> {
        let CredentialCasUpdateParts {
            account_id,
            expected_revision,
            profile,
            preserve_profile,
            preserve_turn_state_binding,
            preserve_catalog_etag,
            preserve_access_token_expiry,
            credential,
            has_refresh_token,
            access_token_expires_at,
            next_refresh_at,
            account_state,
        } = update.into_parts();
        if profile.account_id != account_id {
            return Err(CoreStoreError::new(CoreStoreErrorKind::InvalidData));
        }
        let account_id = account_id.as_str().to_owned();
        let credentials = JsonObject::try_from_value(
            "provider_credentials_json",
            serde_json::Value::Object(credential.into_inner()),
            CREDENTIALS_MAX_BYTES,
        )
        .map_err(core_store_error)?;
        let mut transaction =
            self.pool.begin().await.map_err(|error| {
                CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error)
            })?;
        let credentials = match self
            .prepare_credential_device(
                &mut transaction,
                &account_id,
                expected_revision.get(),
                &credentials,
            )
            .await
        {
            Ok(credentials) => credentials,
            Err(StoreError::Conflict {
                kind: ConflictKind::StaleRevision,
                ..
            }) => return Ok(CredentialCasOutcome::Conflict),
            Err(error) => return Err(core_store_error(error)),
        };
        let credential_state = account_state
            .as_ref()
            .map(|state| state.credential_state.as_str());
        let credential_observed_at = account_state
            .as_ref()
            .map(|state| DateTime::<Utc>::from(state.observed_at));
        let error_reason = account_state
            .as_ref()
            .and_then(|state| state.error_reason.map(AccountErrorReason::as_str));
        let message = account_state
            .as_ref()
            .and_then(|state| state.message.as_deref());
        let state_owner = if preserve_profile && preserve_turn_state_binding {
            None
        } else {
            state_retention::StateOwnerSnapshot::capture(&mut transaction, &account_id)
                .await
                .map_err(core_store_error)?
        };
        let previous = to_i64(expected_revision.get()).map_err(core_store_error)?;
        let next = sqlx::query_scalar::<_, i64>(
            "update provider_accounts
             set name = case when $14 then name else $3 end,
                 email = case when $14 then email else $4 end,
                 plan_type = case when $14 then plan_type else $5 end,
                 quota_warmup_state = case when $14 then quota_warmup_state else '{}'::jsonb end, quota_warmup_revision = quota_warmup_revision + 1, provider_quota_json = case when $14 then provider_quota_json else null end,
                 quota_observed_at = case when $14 then quota_observed_at else null end,
                 quota_paused = case when $14 then quota_paused else false end,
                 quota_group_limited_until = case when $14 then quota_group_limited_until else null end,
                 provider_credentials_json = $6,
                 credential_revision = credential_revision + 1,
                 turn_state_binding_revision = case when $15 and $14
                   then turn_state_binding_revision else credential_revision + 1 end,
                 has_refresh_token = $7, access_token_expires_at = case when $16 then access_token_expires_at else $8 end,
                 next_refresh_at = $9,
                 credential_state = case
                   when $10::text is not null and upstream_user_id is not null
                   then $10 else credential_state end,
                 credential_observed_at = case
                   when $10::text is not null and upstream_user_id is not null
                   then $11 else credential_observed_at end,
                 last_error_reason = case
                   when $10::text is not null and upstream_user_id is not null
                   then $12 else last_error_reason end,
                 last_error_message = case
                   when $10::text is not null and upstream_user_id is not null
                   then $13 else last_error_message end,
                 updated_at = greatest(now(), updated_at, $11)
             where id = $1 and credential_revision = $2
             returning credential_revision",
        )
        .bind(&account_id)
        .bind(previous)
        .bind(profile.name)
        .bind(profile.email)
        .bind(profile.plan_type)
        .bind(credentials.as_value())
        .bind(has_refresh_token)
        .bind(access_token_expires_at.map(DateTime::<Utc>::from))
        .bind(next_refresh_at.map(DateTime::<Utc>::from))
        .bind(credential_state)
        .bind(credential_observed_at)
        .bind(error_reason)
        .bind(message)
        .bind(preserve_profile)
        .bind(preserve_turn_state_binding)
        .bind(preserve_access_token_expiry)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?;
        if let (Some(next), Some(etag)) = (next, preserve_catalog_etag.as_deref()) {
            Self::carry_model_catalog(&mut transaction, &account_id, previous, next, etag)
                .await
                .map_err(|error| {
                    CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error)
                })?;
        }
        self.retain_turn_state(&mut transaction, state_owner)
            .await
            .map_err(core_store_error)?;
        transaction
            .commit()
            .await
            .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?;
        if let Some(next) = next {
            self.advance_protection(&account_id, to_u64(next).map_err(core_store_error)?)
                .await;
        }
        match next {
            Some(next) => Ok(CredentialCasOutcome::Updated(
                CoreCredentialRevision::new(to_u64(next).map_err(core_store_error)?)
                    .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?,
            )),
            None => Ok(CredentialCasOutcome::Conflict),
        }
    }

    async fn compare_and_swap_session_data(
        &self,
        account: &CoreProviderAccount,
        credential: PlaintextCredential,
    ) -> Result<Option<gateway_core::account::SessionDataRevision>, CoreStoreError> {
        let credential = JsonObject::try_from_value(
            "provider_credentials_json",
            serde_json::Value::Object(credential.into_inner()),
            CREDENTIALS_MAX_BYTES,
        )
        .map_err(core_store_error)?;
        let unavailable = |error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error);
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        // Reuse the durable-device contract while holding the same account lock as credential CAS.
        let credential = match self
            .prepare_credential_device(
                &mut tx,
                account.id().as_str(),
                account.revision().get(),
                &credential,
            )
            .await
        {
            Ok(value) => value,
            Err(StoreError::Conflict {
                kind: ConflictKind::StaleRevision,
                ..
            }) => return Ok(None),
            Err(error) => return Err(core_store_error(error)),
        };
        let previous = to_i64(account.revision().get()).map_err(core_store_error)?;
        let changed: Option<(i64, bool)> = sqlx::query_as(
            "update provider_accounts set provider_credentials_json=$3,
                 credential_revision=credential_revision+1, quota_warmup_revision=quota_warmup_revision+1,
                 updated_at=greatest(now(),updated_at)
             where id=$1 and credential_revision=$2
             returning credential_revision, plan_type is not distinct from $4",
        ).bind(account.id().as_str()).bind(previous).bind(credential.as_value()).bind(account.plan_type())
            .fetch_optional(&mut *tx).await.map_err(unavailable)?;
        let Some((next, same_plan)) = changed else {
            tx.rollback().await.map_err(unavailable)?;
            return Ok(None);
        };
        if same_plan {
            sqlx::query("update provider_account_model_catalogs set credential_revision=$3
                where account_id=$1 and credential_revision=$2 and plan_type is not distinct from $4")
                .bind(account.id().as_str()).bind(previous).bind(next).bind(account.plan_type())
                .execute(&mut *tx).await.map_err(unavailable)?;
        }
        tx.commit().await.map_err(unavailable)?;
        let next = to_u64(next).map_err(core_store_error)?;
        self.advance_protection(account.id().as_str(), next).await;
        Ok(Some(gateway_core::account::SessionDataRevision {
            revision: CoreCredentialRevision::new(next)
                .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?,
            same_plan,
        }))
    }

    async fn planned_weekly_resets(
        &self,
        accounts: &[CoreProviderAccountId],
    ) -> Result<BTreeMap<CoreProviderAccountId, SystemTime>, CoreStoreError> {
        use crate::postgres::PgResetCreditsStore;
        if accounts.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ids = accounts
            .iter()
            .map(CoreProviderAccountId::as_str)
            .collect::<Vec<_>>();
        PgResetCreditsStore::planned_expiries(&self.pool, &ids, true)
            .await
            .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?
            .into_iter()
            .map(|(id, at)| {
                CoreProviderAccountId::new(id)
                    .map(|id| (id, SystemTime::from(at)))
                    .map_err(|error| {
                        CoreStoreError::caused_by(CoreStoreErrorKind::InvalidData, error)
                    })
            })
            .collect()
    }

    async fn get_quotas(
        &self,
        accounts: &[CoreProviderAccountId],
    ) -> Result<Vec<QuotaObservation>, CoreStoreError> {
        if accounts.is_empty() {
            return Ok(Vec::new());
        }
        let account_ids = accounts
            .iter()
            .map(CoreProviderAccountId::as_str)
            .collect::<Vec<_>>();
        let rows = sqlx::query(
            "select id, credential_revision, plan_type, provider_quota_json, quota_observed_at, \
                    quota_access_state, quota_evidence, quota_access_observed_at, quota_reset_at, quota_exhaustion_deadline, quota_group_limited_until, quota_limit_window_minutes \
             from provider_accounts \
             where id = any($1) and quota_observed_at is not null",
        )
        .bind(account_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?;
        rows.into_iter()
            .map(|row| {
                let account_id = row
                    .try_get::<String, _>("id")
                    .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?;
                let revision = row
                    .try_get::<i64, _>("credential_revision")
                    .ok()
                    .and_then(|value| u64::try_from(value).ok())
                    .and_then(|value| CoreCredentialRevision::new(value).ok())
                    .ok_or_else(|| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?;
                let quota = match row
                    .try_get::<Option<serde_json::Value>, _>("provider_quota_json")
                    .map_err(|source| {
                        CoreStoreError::caused_by(CoreStoreErrorKind::InvalidData, source)
                    })? {
                    Some(serde_json::Value::Object(fields)) => fields,
                    _ => serde_json::Map::new(),
                };
                let observed_at = row
                    .try_get::<DateTime<Utc>, _>("quota_observed_at")
                    .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?;
                let state = rows::quota_state_from_row(&row).map_err(core_store_error)?;
                Ok(QuotaObservation {
                    merge_base: None,
                    quota_pause: None,
                    plan_type: row
                        .try_get("plan_type")
                        .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?,
                    account_id: CoreProviderAccountId::new(account_id)
                        .map_err(|_| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?,
                    expected_revision: revision,
                    quota: OpaqueProviderData::new(quota),
                    observed_at: observed_at.into(),
                    state,
                })
            })
            .collect()
    }

    async fn compare_and_swap_quota(
        &self,
        observation: QuotaObservation,
    ) -> Result<QuotaWriteOutcome, CoreStoreError> {
        let updated = self
            .compare_and_swap_provider_quota(observation)
            .await
            .map_err(core_store_error)?;
        Ok(if updated {
            QuotaWriteOutcome::Updated
        } else {
            QuotaWriteOutcome::Conflict
        })
    }

    async fn compare_and_swap_connected_quota(
        &self,
        account: &CoreProviderAccount,
        observation: QuotaObservation,
    ) -> Result<QuotaWriteOutcome, CoreStoreError> {
        Ok(
            if self
                .write_observed_quota(observation, Some(account))
                .await
                .map_err(core_store_error)?
            {
                QuotaWriteOutcome::Updated
            } else {
                QuotaWriteOutcome::Conflict
            },
        )
    }

    async fn get_quota_versions(
        &self,
        accounts: &[CoreProviderAccountId],
    ) -> Result<Vec<gateway_core::account::QuotaObservationVersion>, CoreStoreError> {
        let ids = accounts
            .iter()
            .map(CoreProviderAccountId::as_str)
            .collect::<Vec<_>>();
        let rows = sqlx::query("select id, credential_revision, quota_observed_at from provider_accounts where id = any($1) and quota_observed_at is not null")
            .bind(ids).fetch_all(&self.pool).await
            .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?;
        rows.into_iter()
            .map(|row| {
                let id = row.try_get::<String, _>("id").map_err(|error| {
                    CoreStoreError::caused_by(CoreStoreErrorKind::InvalidData, error)
                })?;
                let revision = row
                    .try_get::<i64, _>("credential_revision")
                    .ok()
                    .and_then(|value| u64::try_from(value).ok())
                    .and_then(|value| CoreCredentialRevision::new(value).ok())
                    .ok_or_else(|| CoreStoreError::new(CoreStoreErrorKind::InvalidData))?;
                let observed_at = row
                    .try_get::<DateTime<Utc>, _>("quota_observed_at")
                    .map_err(|error| {
                        CoreStoreError::caused_by(CoreStoreErrorKind::InvalidData, error)
                    })?;
                Ok(gateway_core::account::QuotaObservationVersion {
                    account_id: CoreProviderAccountId::new(id).map_err(|error| {
                        CoreStoreError::caused_by(CoreStoreErrorKind::InvalidData, error)
                    })?,
                    credential_revision: revision,
                    observed_at: observed_at.into(),
                })
            })
            .collect()
    }

    async fn accounts_used_since_quota(
        &self,
        snapshots: &[gateway_core::account::QuotaObservationVersion],
    ) -> Result<Vec<CoreProviderAccountId>, CoreStoreError> {
        let (ids, times): (Vec<_>, Vec<_>) = snapshots
            .iter()
            .map(|s| (s.account_id.as_str(), DateTime::<Utc>::from(s.observed_at)))
            .unzip();
        // 按账号与完成时间探测共享索引，跨实例及重启复用已记录的请求事实
        let active: Vec<String> = sqlx::query_scalar(
            "select s.id from unnest($1::text[], $2::timestamptz[]) as s(id, observed_at)
             where exists (select 1 from request_analytics_facts r
                 where r.provider_account_ref = s.id and r.completed_at > s.observed_at
                 and r.outcome = 'succeeded' and r.operation = 'generate')",
        )
        .bind(ids)
        .bind(times)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, error))?;
        active
            .into_iter()
            .map(|id| {
                CoreProviderAccountId::new(id)
                    .map_err(|e| CoreStoreError::caused_by(CoreStoreErrorKind::InvalidData, e))
            })
            .collect()
    }

    async fn apply_quota_access(
        &self,
        change: QuotaAccessChange,
    ) -> Result<QuotaWriteOutcome, CoreStoreError> {
        let updated = self
            .apply_provider_quota_access(
                change.account_id.as_str(),
                Revision::new(change.expected_revision.get()).map_err(core_store_error)?,
                change.state,
            )
            .await
            .map_err(core_store_error)?;
        Ok(if updated {
            QuotaWriteOutcome::Updated
        } else {
            QuotaWriteOutcome::Conflict
        })
    }

    async fn touch_quota_observation(
        &self,
        touch: QuotaObservationTouch,
    ) -> Result<QuotaWriteOutcome, CoreStoreError> {
        let updated = self
            .touch_provider_quota_observation(
                touch.account_id.as_str(),
                Revision::new(touch.expected_revision.get()).map_err(core_store_error)?,
                DateTime::<Utc>::from(touch.observed_at),
            )
            .await
            .map_err(core_store_error)?;
        Ok(if updated {
            QuotaWriteOutcome::Updated
        } else {
            QuotaWriteOutcome::Conflict
        })
    }

    async fn expire_access_token(
        &self,
        account: &CoreProviderAccount,
        observed_at: std::time::SystemTime,
    ) -> Result<bool, CoreStoreError> {
        let result = sqlx::query(
            "update provider_accounts
             set access_token_expires_at = least(access_token_expires_at, $3),
                 updated_at = greatest(now(), updated_at, $3)
             where id = $1 and credential_revision = $2
               and (credential_observed_at is null or credential_observed_at <= $3)",
        )
        .bind(account.id().as_str())
        .bind(to_i64(account.revision().get()).map_err(core_store_error)?)
        .bind(DateTime::<Utc>::from(observed_at))
        .execute(&self.pool)
        .await
        .map_err(|source| CoreStoreError::caused_by(CoreStoreErrorKind::Unavailable, source))?;
        Ok(result.rows_affected() == 1)
    }

    async fn apply_state_change(&self, change: AccountStateChange) -> Result<(), CoreStoreError> {
        let updated = self
            .apply_provider_account_state(ProviderAccountStateUpdate {
                account_id: change.account_id.as_str().to_owned(),
                expected_revision: Revision::new(change.expected_revision.get())
                    .map_err(core_store_error)?,
                credential_state: change.credential_state,
                credential_observed_at: DateTime::<Utc>::from(change.observed_at),
                error_reason: change.error_reason,
                message: change.message,
            })
            .await
            .map_err(core_store_error)?;
        if updated {
            Ok(())
        } else {
            Err(CoreStoreError::new(CoreStoreErrorKind::Conflict))
        }
    }

    async fn apply_diagnostic_state_change(
        &self,
        change: AccountStateChange,
    ) -> Result<(), CoreStoreError> {
        let updated = self
            .apply_provider_account_diagnostic_state(ProviderAccountStateUpdate {
                account_id: change.account_id.as_str().to_owned(),
                expected_revision: Revision::new(change.expected_revision.get())
                    .map_err(core_store_error)?,
                credential_state: change.credential_state,
                credential_observed_at: DateTime::<Utc>::from(change.observed_at),
                error_reason: change.error_reason,
                message: change.message,
            })
            .await
            .map_err(core_store_error)?;
        if updated {
            Ok(())
        } else {
            Err(CoreStoreError::new(CoreStoreErrorKind::Conflict))
        }
    }

    async fn update_account(
        &self,
        update: CoreProviderAccountUpdate,
    ) -> Result<(), CoreStoreError> {
        let updated = self
            .update_provider_account(UpdateProviderAccount {
                id: update.account_id.as_str().to_owned(),
                name: update.name,
                email: update.email,
                plan_type: update.plan_type,
            })
            .await
            .map_err(core_store_error)?;
        require_core_update(updated)
    }

    async fn set_enabled(
        &self,
        account: &CoreProviderAccountId,
        enabled: bool,
    ) -> Result<(), CoreStoreError> {
        let updated = self
            .set_provider_account_enabled(account.as_str(), enabled)
            .await
            .map_err(core_store_error)?;
        require_core_update(updated)
    }
    async fn delete_account(&self, account: &CoreProviderAccountId) -> Result<(), CoreStoreError> {
        let deleted = self
            .delete_provider_account(account.as_str())
            .await
            .map_err(core_store_error)?;
        require_core_update(deleted)
    }
}
