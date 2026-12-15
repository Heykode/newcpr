//! 邮件同步由后台逐邮箱执行，任务与停止意图持久化。
use super::*;

type MailClaim = (String, Json<Vec<String>>, bool, Value, i64);

pub(super) async fn execute(
    pool: &PgPool,
    request: DeskRequest,
    context: &MutationContext,
) -> AdminStoreResult<Value> {
    match request {
        DeskRequest::MailSync => {
            Ok(sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',id,'state',state,'mailboxes',mailboxes,'results',results) FROM team_mail_jobs ORDER BY created_at DESC LIMIT 1")
                .fetch_optional(pool).await.map_err(unavailable)?.unwrap_or(Value::Null))
        }
        DeskRequest::StartMailSync { mailboxes, older } => {
            let configured = super::inbox::configured(pool).await?;
            let unique: std::collections::BTreeSet<_> = mailboxes.into_iter().collect();
            if unique.iter().any(|m| !configured.contains_key(m)) { return Err(conflict()); }
            let id = uuid::Uuid::now_v7().to_string();
            let mut tx = pool.begin().await.map_err(unavailable)?;
            let inserted = sqlx::query("INSERT INTO team_mail_jobs(id,state,mailboxes,older) VALUES($1,'queued',$2,$3) ON CONFLICT DO NOTHING")
                .bind(&id).bind(Json(&unique)).bind(older).execute(&mut *tx).await.map_err(unavailable)?;
            if inserted.rows_affected()!=1 { return Err(conflict()); }
            audit(&mut tx, context, "start_team_mail_sync").await?;
            tx.commit().await.map_err(unavailable)?;
            Ok(json!({"id":id}))
        }
        DeskRequest::StopMailSync { id } => {
            let mut tx = pool.begin().await.map_err(unavailable)?;
            let updated = sqlx::query("UPDATE team_mail_jobs SET state=CASE WHEN state='queued' THEN 'stopped' ELSE 'stopping' END,updated_at=now() WHERE id=$1 AND state IN ('queued','running','stopping')")
                .bind(id).execute(&mut *tx).await.map_err(unavailable)?;
            if updated.rows_affected()!=1 { return Err(conflict()); }
            audit(&mut tx, context, "stop_team_mail_sync").await?;
            tx.commit().await.map_err(unavailable)?;
            Ok(Value::Null)
        }
        _ => Err(conflict()),
    }
}

pub(in crate::postgres::relogin) async fn cycle(pool: &PgPool) -> AdminStoreResult<()> {
    // A short durable claim prevents a second worker from fetching the same page.
    // The 60-second lease exceeds the reader's 24-second hard timeout.
    let claimed: Option<MailClaim> = sqlx::query_as("UPDATE team_mail_jobs SET state='running',updated_at=now(),claim_generation=claim_generation+1
        WHERE id=(SELECT id FROM team_mail_jobs WHERE state='queued' OR (state='running' AND updated_at<now()-interval '60 seconds') ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED)
        RETURNING id,mailboxes,older,results,claim_generation")
        .fetch_optional(pool).await.map_err(unavailable)?;
    sqlx::query("UPDATE team_mail_jobs SET state='stopped',updated_at=now() WHERE state='stopping' AND updated_at<now()-interval '60 seconds'")
        .execute(pool).await.map_err(unavailable)?;
    let Some((id, Json(mailboxes), older, results, generation)) = claimed else {
        return Ok(());
    };
    let Some(mailbox) = mailboxes.iter().find(|m| results.get(*m).is_none()) else {
        sqlx::query("UPDATE team_mail_jobs SET state=CASE WHEN state='stopping' THEN 'stopped' ELSE 'succeeded' END,updated_at=now() WHERE id=$1 AND claim_generation=$2 AND state IN ('running','stopping')")
            .bind(&id).bind(generation).execute(pool).await.map_err(unavailable)?;
        return Ok(());
    };
    let context = MutationContext {
        actor: gateway_admin::model::MutationActor::System,
        request_id: uuid::Uuid::new_v4().to_string(),
    };
    let result = super::inbox::execute(
        pool,
        DeskRequest::FetchMail {
            mailbox: mailbox.clone(),
            older,
        },
        &context,
    )
    .await
    .unwrap_or_else(|_| json!({"state":"failed","added":0,"skipped":0,"pending":false}));
    sqlx::query("UPDATE team_mail_jobs SET results=results||jsonb_build_object($2::text,$3::jsonb),
        state=CASE WHEN state='stopping' THEN 'stopped' WHEN (SELECT count(*) FROM jsonb_object_keys(results))+1>=jsonb_array_length(mailboxes) THEN 'succeeded' ELSE 'queued' END,updated_at=now() WHERE id=$1 AND claim_generation=$4 AND state IN ('running','stopping')")
        .bind(id).bind(mailbox).bind(result).bind(generation).execute(pool).await.map_err(unavailable)?;
    Ok(())
}
