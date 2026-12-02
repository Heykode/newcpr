//! Isolated administrative Google login profiles, never used for inference.
use async_trait::async_trait;
use gateway_admin::{
    model::{MutationContext, google_profiles::*},
    ports::{
        google_profiles::GoogleProfilesStore,
        store::{AdminStoreError, AdminStoreErrorKind, AdminStoreResult},
    },
};
use sqlx::{PgPool, Postgres, Row, Transaction};

pub struct PgGoogleProfilesStore {
    pool: PgPool,
}

impl PgGoogleProfilesStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

// Database errors can contain rejected secret values. Keep them out of diagnostics.
fn unavailable(_: impl std::fmt::Display) -> AdminStoreError {
    AdminStoreError::new(
        AdminStoreErrorKind::Unavailable,
        "google profiles",
        "storage unavailable",
    )
}
fn conflict() -> AdminStoreError {
    AdminStoreError::new(
        AdminStoreErrorKind::Conflict,
        "google profiles",
        "资料已修改或删除，请刷新后重试",
    )
}
async fn audit(
    connection: &mut Transaction<'_, Postgres>,
    context: &MutationContext,
    action: &str,
    id: &str,
) -> AdminStoreResult<()> {
    super::admin_security_audit::insert_admin_audit_event(
        connection,
        crate::mutation_audit(context, action, "google_profile", id, Vec::new()),
    )
    .await
    .map_err(unavailable)
}

#[async_trait]
impl GoogleProfilesStore for PgGoogleProfilesStore {
    async fn list(&self) -> AdminStoreResult<Vec<GoogleProfileSummary>> {
        let rows = sqlx::query(
            "select g.id, g.email, g.revision, g.notes, g.created_at, g.updated_at,
            exists(select 1 from provider_accounts a where a.provider_kind='antigravity'
              and a.authentication_kind='oauth' and lower(a.email)=g.email) as in_pool
            from google_account_profiles g order by g.created_at desc, g.id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        rows.into_iter()
            .map(|r| {
                Ok(GoogleProfileSummary {
                    id: r.try_get("id").map_err(unavailable)?,
                    email: r.try_get("email").map_err(unavailable)?,
                    revision: r.try_get("revision").map_err(unavailable)?,
                    notes: r.try_get("notes").map_err(unavailable)?,
                    in_pool: r.try_get("in_pool").map_err(unavailable)?,
                    created_at: r.try_get("created_at").map_err(unavailable)?,
                    updated_at: r.try_get("updated_at").map_err(unavailable)?,
                })
            })
            .collect()
    }
    async fn import(
        &self,
        inputs: Vec<GoogleProfileInput>,
        replace_existing: bool,
        context: &MutationContext,
    ) -> AdminStoreResult<GoogleProfileImportResult> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        // Serialize only profile writes to enforce the library bound and atomic imports.
        sqlx::query("lock table google_account_profiles in share row exclusive mode")
            .execute(&mut *transaction)
            .await
            .map_err(unavailable)?;
        let mut result = GoogleProfileImportResult {
            imported: 0,
            replaced: 0,
            skipped: 0,
        };
        for input in inputs {
            let existing: Option<String> =
                sqlx::query_scalar("select id from google_account_profiles where email=$1")
                    .bind(&input.email)
                    .fetch_optional(&mut *transaction)
                    .await
                    .map_err(unavailable)?;
            let id = if let Some(id) = existing {
                if !replace_existing {
                    result.skipped += 1;
                    continue;
                }
                sqlx::query(
                    "update google_account_profiles set password=$2, mfa_secret=$3,
                    revision=revision+1, updated_at=greatest(now(),updated_at) where id=$1",
                )
                .bind(&id)
                .bind(&input.password)
                .bind(&input.mfa_secret)
                .execute(&mut *transaction)
                .await
                .map_err(unavailable)?;
                result.replaced += 1;
                id
            } else {
                let id = uuid::Uuid::new_v4().to_string();
                sqlx::query("insert into google_account_profiles (id,email,password,mfa_secret) values ($1,$2,$3,$4)")
                    .bind(&id).bind(&input.email).bind(&input.password).bind(&input.mfa_secret)
                    .execute(&mut *transaction).await.map_err(unavailable)?;
                result.imported += 1;
                id
            };
            audit(&mut transaction, context, "import_google_profile", &id).await?;
        }
        let count: i64 = sqlx::query_scalar("select count(*) from google_account_profiles")
            .fetch_one(&mut *transaction)
            .await
            .map_err(unavailable)?;
        if count > MAX_GOOGLE_PROFILES {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Conflict,
                "google profiles",
                "账号资料最多保存 5000 条",
            ));
        }
        transaction.commit().await.map_err(unavailable)?;
        Ok(result)
    }
    async fn material(
        &self,
        id: &str,
        for_totp: bool,
        context: &MutationContext,
    ) -> AdminStoreResult<GoogleProfileMaterial> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        let row = sqlx::query(
            "select id,email,revision,mfa_secret,
            case when $2 then '' else password end as password,
            case when $2 then '' else notes end as notes from google_account_profiles where id=$1",
        )
        .bind(id)
        .bind(for_totp)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(unavailable)?
        .ok_or_else(|| {
            AdminStoreError::new(
                AdminStoreErrorKind::NotFound,
                "google profiles",
                "账号资料不存在",
            )
        })?;
        let material = GoogleProfileMaterial {
            id: row.try_get("id").map_err(unavailable)?,
            email: row.try_get("email").map_err(unavailable)?,
            revision: row.try_get("revision").map_err(unavailable)?,
            password: row.try_get("password").map_err(unavailable)?,
            mfa_secret: row.try_get("mfa_secret").map_err(unavailable)?,
            notes: row.try_get("notes").map_err(unavailable)?,
        };
        audit(
            &mut transaction,
            context,
            if for_totp {
                "view_google_profile_totp"
            } else {
                "view_google_profile_material"
            },
            id,
        )
        .await?;
        transaction.commit().await.map_err(unavailable)?;
        Ok(material)
    }
    async fn update(
        &self,
        input: GoogleProfileUpdate,
        context: &MutationContext,
    ) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        let result = sqlx::query(
            "update google_account_profiles set password=$3,mfa_secret=$4,notes=$5,
            revision=revision+1, updated_at=greatest(now(),updated_at) where id=$1 and revision=$2",
        )
        .bind(&input.id)
        .bind(input.revision)
        .bind(input.password)
        .bind(input.mfa_secret)
        .bind(input.notes)
        .execute(&mut *transaction)
        .await
        .map_err(unavailable)?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        audit(
            &mut transaction,
            context,
            "update_google_profile",
            &input.id,
        )
        .await?;
        transaction.commit().await.map_err(unavailable)
    }
    async fn delete(
        &self,
        id: &str,
        revision: i64,
        context: &MutationContext,
    ) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        let result = sqlx::query("delete from google_account_profiles where id=$1 and revision=$2")
            .bind(id)
            .bind(revision)
            .execute(&mut *transaction)
            .await
            .map_err(unavailable)?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        audit(&mut transaction, context, "delete_google_profile", id).await?;
        transaction.commit().await.map_err(unavailable)
    }
}
