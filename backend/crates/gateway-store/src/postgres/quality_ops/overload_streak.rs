//! Persist one explicit overload sample for immediate, bounded confirmation.

use super::*;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Confirmation {
    scope: serde_json::Value,
    identity: (Option<String>, Option<String>),
    model: String,
    mode: QualityDetectionMode,
}

/// Two consecutive tests count as one failed round. Unknown/error/correct/incorrect
/// results break the pair; a regular incorrect result already counts on its own.
pub(super) async fn advance(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    claim: &QualityClaim,
    status: &str,
) -> AdminStoreResult<bool> {
    let value: Option<serde_json::Value> = sqlx::query_scalar(
        "select recovery->'overload_confirmation' from quality_rules where id=$1",
    )
    .bind(&claim.rule.id)
    .fetch_one(&mut **tx)
    .await
    .map_err(unavailable)?;
    let confirmed = status == "overloaded"
        && value
            .map(serde_json::from_value::<Confirmation>)
            .transpose()
            .map_err(unavailable)?
            .is_some_and(|previous| {
                previous.scope == claim.action_scope
                    && previous.identity == claim.account_identity
                    && previous.model == claim.rule.config.model
                    && previous.mode == claim.rule.config.detection_mode
            });
    // Never consume historical mixed incorrect/overload sequences as new evidence.
    sqlx::query("update quality_rules set recovery=recovery-'overload_streak'-'overload_confirmation' where id=$1")
        .bind(&claim.rule.id).execute(&mut **tx).await.map_err(unavailable)?;
    if status == "overloaded" && !confirmed {
        let sample = Confirmation {
            scope: claim.action_scope.clone(),
            identity: claim.account_identity.clone(),
            model: claim.rule.config.model.clone(),
            mode: claim.rule.config.detection_mode,
        };
        // Reuse the shared queue and admission limit, including explicit one-shot tests.
        // A rule edit or monitoring pause cancels this pending confirmation atomically.
        sqlx::query(
            "update quality_rules set pending=true,
            recovery=jsonb_set(recovery,'{overload_confirmation}',$2) where id=$1",
        )
        .bind(&claim.rule.id)
        .bind(serde_json::to_value(sample).map_err(unavailable)?)
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    }
    Ok(confirmed)
}
