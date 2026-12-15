//! 团队快照、历史与管理台查询，仅供管理员调用。
use super::{AdminStoreResult, PgConnection, PgPool, ReloginEntry, Row, conflict, unavailable};
use gateway_admin::model::{
    MutationContext,
    team_desk::{DeskRequest, NumberOperation, ReviewOperation},
    team_maintenance::TeamSnapshot,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction, types::Json};
pub(super) mod inbox;
pub(super) mod mail_jobs;

pub(super) async fn observe_team(
    db: &mut PgConnection,
    entry: &ReloginEntry,
) -> AdminStoreResult<()> {
    let team = &entry.maintenance.team;
    if !team.mother {
        // save_team already locked the profile. Creation takes FOR SHARE on that
        // same row, so it cannot race this check and leave an orphaned review.
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM team_seat_reviews
            WHERE entry_id=$1 AND state NOT IN ('confirmed','cancelled'))",
        )
        .bind(&entry.id)
        .fetch_one(db)
        .await
        .map_err(unavailable)?;
        if active {
            return Err(super::AdminStoreError::new(
                super::AdminStoreErrorKind::Conflict,
                "team seat review",
                "active review",
            ));
        }
        return Ok(());
    }
    if team
        .batch
        .as_ref()
        .is_some_and(|b| b.status == gateway_admin::model::team_maintenance::TeamTaskStatus::Queued)
    {
        if !team.history.is_empty() {
            sqlx::query(
                "INSERT INTO team_task_archive(entry_id,id,detail)
                 SELECT $1,item->>'id',item FROM jsonb_array_elements($2) item
                 ON CONFLICT DO NOTHING",
            )
            .bind(&entry.id)
            .bind(Json(&team.history))
            .execute(&mut *db)
            .await
            .map_err(unavailable)?;
        }
        return Ok(());
    }
    let Some(report) = team
        .snapshot
        .as_ref()
        .filter(|_| team.mother && team.snapshot_error.is_none())
    else {
        return Ok(());
    };
    let changed = sqlx::query(
        "INSERT INTO team_workspace_reports(entry_id,workspace_id,checked_at,snapshot)
        VALUES ($1,$2,$3,$4) ON CONFLICT(entry_id,workspace_id) DO UPDATE SET
        checked_at=excluded.checked_at,snapshot=excluded.snapshot
        WHERE team_workspace_reports.checked_at < excluded.checked_at",
    )
    .bind(&entry.id)
    .bind(&report.workspace_id)
    .bind(report.checked_at)
    .bind(Json(report))
    .execute(&mut *db)
    .await
    .map_err(unavailable)?
    .rows_affected();
    if changed == 0 || report.members_unavailable {
        return Ok(());
    }
    let mut ids = std::collections::BTreeSet::new();
    if report
        .members
        .iter()
        .any(|m| m.id.is_empty() || m.email.is_empty() || m.role.is_empty() || !ids.insert(&m.id))
    {
        return Ok(());
    }
    // A disabled member is still present. Only a complete, later directory proves absence.
    let ids: Vec<_> = ids.into_iter().cloned().collect();
    sqlx::query(
        "UPDATE team_member_visits SET left_at=$3 WHERE entry_id=$1 AND workspace_id=$2
        AND left_at IS NULL AND NOT(member_id=ANY($4))",
    )
    .bind(&entry.id)
    .bind(&report.workspace_id)
    .bind(report.checked_at)
    .bind(ids)
    .execute(&mut *db)
    .await
    .map_err(unavailable)?;
    sqlx::query("INSERT INTO team_member_visits(entry_id,workspace_id,member_id,email,joined_at,observed_at)
        SELECT $1,$2,m->>'id',lower(m->>'email'),(m->>'joinedAt')::timestamptz,$3
        FROM jsonb_array_elements($4) m WHERE m->>'role' IN ('standard-user','member','user')
        AND lower(m->>'email') <> lower($5)
        ON CONFLICT (entry_id,workspace_id,member_id) WHERE left_at IS NULL
        DO UPDATE SET email=excluded.email, joined_at=coalesce(excluded.joined_at,team_member_visits.joined_at)")
        .bind(&entry.id).bind(&report.workspace_id).bind(report.checked_at).bind(Json(&report.members)).bind(&entry.email)
        .execute(db).await.map_err(unavailable)?;
    Ok(())
}

async fn audit(
    db: &mut Transaction<'_, Postgres>,
    context: &MutationContext,
    action: &'static str,
) -> AdminStoreResult<()> {
    super::super::admin_security_audit::insert_admin_audit_event(
        db,
        crate::mutation_audit(context, action, "team_desk", "admin", vec![]),
    )
    .await
    .map_err(unavailable)?;
    Ok(())
}

pub(super) async fn execute(
    pool: &PgPool,
    request: DeskRequest,
    context: &MutationContext,
) -> AdminStoreResult<Value> {
    use DeskRequest::*;
    match request {
        StartRecovery { .. }
        | ControlRecovery { .. }
        | ControlRecoveries { .. }
        | RecoveryTasks { .. }
        | RecoverySettings { .. }
        | SaveRecoverySettings { .. } => Err(conflict()),
        RecoveryEvents {
            id,
            task_id,
            offset,
        } => {
            let rows: Vec<Value> = sqlx::query_scalar("SELECT detail FROM team_recovery_events WHERE entry_id=$1 AND task_id=$2 ORDER BY at DESC,event_key DESC LIMIT 51 OFFSET $3")
                .bind(id).bind(task_id).bind(i64::from(offset)).fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!(rows))
        }
        Archive { id, before, search } => {
            let items: Vec<Json<gateway_admin::model::team_maintenance::TeamBatchView>> = sqlx::query_scalar("SELECT detail FROM team_task_archive
                WHERE entry_id=$1 AND ($2::text IS NULL OR id<$2)
                AND ($3='' OR strpos(lower(detail->>'workspaceId'),lower($3))>0 OR EXISTS
                   (SELECT 1 FROM jsonb_array_elements(detail->'items') i WHERE strpos(lower(i->>'email'),lower($3))>0))
                ORDER BY id DESC LIMIT 11")
                .bind(id).bind(before).bind(search.unwrap_or_default()).fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!({"more":items.len()>10,"items":&items[..items.len().min(10)]}))
        }
        ReportIndex => {
            let rows: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('entryId',entry_id,
                'workspaceId',workspace_id,'checkedAt',checked_at,'seats',snapshot->'seats',
                'seatsError',snapshot->'seatsError','expiresAt',snapshot->'expiresAt')
                FROM team_workspace_reports",
            )
            .fetch_all(pool)
            .await
            .map_err(unavailable)?;
            Ok(json!(rows))
        }
        Reports { id } => {
            let rows: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('workspaceId',r.workspace_id,
                'checkedAt',r.checked_at,'seats',r.snapshot->'seats','planType',r.snapshot->'planType',
                'expiresAt',r.snapshot->'expiresAt','visits',(SELECT count(*) FROM team_member_visits v
                WHERE v.entry_id=r.entry_id AND v.workspace_id=r.workspace_id),
                'costUsd',(SELECT sum(c.amount)::text FROM account_cumulative_costs c
                 JOIN provider_accounts a ON a.id=c.provider_account_ref AND a.provider_kind='openai'
                 AND a.authentication_kind='oauth' AND a.upstream_account_id=r.workspace_id
                 WHERE c.currency='USD' AND EXISTS(SELECT 1 FROM team_member_visits v WHERE
                 v.entry_id=r.entry_id AND v.workspace_id=r.workspace_id AND v.email=lower(a.email))))
                FROM team_workspace_reports r WHERE r.entry_id=$1 ORDER BY r.checked_at DESC")
                .bind(id).fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!(rows))
        }
        Visits {
            id,
            workspace_id,
            search,
            offset,
        } => {
            let rows: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('email',email,'joinedAt',joined_at,
                'observedAt',observed_at,'leftAt',left_at,'teams',(SELECT count(DISTINCT workspace_id) FROM
                team_member_visits v WHERE v.email=x.email)) FROM team_member_visits x
                WHERE entry_id=$1 AND workspace_id=$2 AND strpos(email,lower($3))>0
                ORDER BY observed_at DESC,member_id LIMIT 51 OFFSET $4")
                .bind(id).bind(workspace_id).bind(search).bind(i64::from(offset)).fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!(rows))
        }
        Groups => {
            let rows: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',entry_id,'name',group_name,'revision',revision) FROM team_contact_profiles")
                .fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!(rows))
        }
        SetGroup { revisions, name } => {
            let mut tx = pool.begin().await.map_err(unavailable)?;
            for (id, revision) in revisions {
                let updated = if revision == 0 {
                    sqlx::query("INSERT INTO team_contact_profiles(entry_id,group_name)
                        SELECT id,$2 FROM account_relogin_entries WHERE id=$1 ON CONFLICT DO NOTHING")
                        .bind(id).bind(name.trim()).execute(&mut *tx).await
                } else {
                    sqlx::query("UPDATE team_contact_profiles SET group_name=$2,revision=revision+1
                        WHERE entry_id=$1 AND revision=$3").bind(id).bind(name.trim())
                        .bind(i64::try_from(revision).map_err(unavailable)?).execute(&mut *tx).await
                }.map_err(unavailable)?;
                if updated.rows_affected() != 1 {
                    return Err(conflict());
                }
            }
            audit(&mut tx, context, "set_team_group").await?;
            tx.commit().await.map_err(unavailable)?;
            Ok(Value::Null)
        }
        Numbers => {
            let rows: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('id',id,'entryId',entry_id,
                'number',left(number,2)||'****'||right(number,4),'revision',revision,'state',state,
                'updatedAt',updated_at) FROM team_number_records ORDER BY updated_at DESC,id",
            )
            .fetch_all(pool)
            .await
            .map_err(unavailable)?;
            Ok(json!(rows))
        }
        RegisterNumber { number, entry_id } => {
            let mut tx = pool.begin().await.map_err(unavailable)?;
            let id = uuid::Uuid::now_v7().to_string();
            let inserted = sqlx::query(
                "INSERT INTO team_number_records(id,number,entry_id)
                VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
            )
            .bind(&id)
            .bind(number)
            .bind(entry_id)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
            if inserted.rows_affected() != 1 {
                return Err(conflict());
            }
            record_number(&mut tx, &id, context).await?;
            tx.commit().await.map_err(unavailable)?;
            Ok(Value::Null)
        }
        UpdateNumber {
            id,
            revision,
            operation,
        } => {
            let mut tx = pool.begin().await.map_err(unavailable)?;
            let revision = i64::try_from(revision).map_err(unavailable)?;
            let (state, entry, bind) = match operation {
                NumberOperation::Bind { entry } => ("pending", Some(entry), true),
                NumberOperation::Unbind => ("pending", None, true),
                NumberOperation::Disabled => ("disabled", None, false),
                NumberOperation::Pending => ("pending", None, false),
                NumberOperation::Verified => ("verified", None, false),
                NumberOperation::Failed => ("failed", None, false),
                NumberOperation::Delete => ("delete", None, false),
            };
            let updated = if state == "delete" {
                sqlx::query("DELETE FROM team_number_records WHERE id=$1 AND revision=$2")
                    .bind(&id)
                    .bind(revision)
                    .execute(&mut *tx)
                    .await
            } else {
                sqlx::query(
                    "UPDATE team_number_records SET updated_at=now(),revision=revision+1,state=$3,
                    entry_id=CASE WHEN $4 THEN $5 ELSE entry_id END WHERE id=$1 AND revision=$2
                    AND ($3<>'verified' OR entry_id IS NOT NULL)",
                )
                .bind(&id)
                .bind(revision)
                .bind(state)
                .bind(bind)
                .bind(entry)
                .execute(&mut *tx)
                .await
            }
            .map_err(unavailable)?;
            if updated.rows_affected() != 1 {
                return Err(conflict());
            }
            if state != "delete" {
                record_number(&mut tx, &id, context).await?;
            } else {
                audit(&mut tx, context, "delete_team_number").await?;
            }
            tx.commit().await.map_err(unavailable)?;
            Ok(Value::Null)
        }
        NumberHistory { id, offset } => {
            let rows: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('entryId',entry_id,
                'state',state,'at',changed_at) FROM team_number_history WHERE number_id=$1 ORDER BY id DESC LIMIT 51 OFFSET $2")
                .bind(id).bind(i64::from(offset)).fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!(rows))
        }
        ActiveReviews => {
            let rows: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('id',r.id,
                'entryId',r.entry_id,'motherEmail',e.email,'workspaceId',r.workspace_id,
                'memberId',r.member_id,'email',r.email,'state',r.state,'revision',r.revision)
                FROM team_seat_reviews r JOIN account_relogin_entries e ON e.id=r.entry_id
                WHERE r.state NOT IN ('confirmed','cancelled') ORDER BY r.id DESC",
            )
            .fetch_all(pool)
            .await
            .map_err(unavailable)?;
            Ok(json!(rows))
        }
        Recoveries {
            id,
            workspace_id,
            offset,
            active,
        } => {
            let rows: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',id,'email',email,'memberId',member_id,
                'seatType',seat_type,'state',state,'checkedAt',checked_at,'events',events,'revision',revision)
                FROM team_seat_reviews WHERE entry_id=$1 AND workspace_id=$2
                AND (NOT $3 OR state NOT IN ('confirmed','cancelled')) ORDER BY id DESC LIMIT 51 OFFSET $4")
                .bind(id).bind(workspace_id).bind(active).bind(i64::from(offset)).fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!(rows))
        }
        ReviewSeat {
            id,
            workspace_id,
            member_id,
            checked_at,
        } => {
            let mut tx = pool.begin().await.map_err(unavailable)?;
            let (report, owner) = current_report(&mut tx, &id, &workspace_id).await?;
            let holds = report.held_members.as_ref().ok_or_else(conflict)?;
            let member = holds
                .iter()
                .find(|m| {
                    m.id == member_id
                        && !m.email.is_empty()
                        && !m.email.eq_ignore_ascii_case(&owner)
                        && !m.active
                        && matches!(m.role.as_str(), "member" | "user" | "standard-user")
                })
                .ok_or_else(conflict)?;
            if report
                .invitations
                .iter()
                .any(|i| i.email.eq_ignore_ascii_case(&member.email))
                || report.members.iter().any(|m| {
                    let same_email = m.email.eq_ignore_ascii_case(&member.email);
                    (m.id == member.id || same_email)
                        && (m.active
                            || m.id != member.id
                            || !same_email
                            || !matches!(m.role.as_str(), "member" | "user" | "standard-user"))
                })
                || holds
                    .iter()
                    .filter(|m| m.email.eq_ignore_ascii_case(&member.email))
                    .count()
                    != 1
            {
                return Err(conflict());
            }
            let kind = member
                .reclaimable_seat_type
                .as_ref()
                .filter(|k| k.as_str() == "prolite")
                .ok_or_else(conflict)?;
            let held = report
                .seats
                .iter()
                .find(|s| &s.seat_type == kind)
                .and_then(|s| s.held)
                .filter(|&n| n > 0)
                .ok_or_else(conflict)?;
            if report.checked_at != checked_at {
                return Err(conflict());
            }
            let result = sqlx::query("INSERT INTO team_seat_reviews(id,entry_id,workspace_id,member_id,email,seat_type,
                initial_held,state,checked_at,events) VALUES($1,$2,$3,$4,$5,$6,$7,'waiting',$8,
                jsonb_build_array(jsonb_build_object('at',now(),'state','waiting'))) ON CONFLICT DO NOTHING")
                .bind(uuid::Uuid::now_v7().to_string()).bind(id).bind(workspace_id).bind(member_id).bind(&member.email)
                .bind(kind).bind(i32::try_from(held).map_err(unavailable)?).bind(checked_at)
                .execute(&mut *tx).await.map_err(unavailable)?;
            if result.rows_affected() != 1 {
                return Err(conflict());
            }
            audit(&mut tx, context, "start_team_seat_review").await?;
            tx.commit().await.map_err(unavailable)?;
            Ok(Value::Null)
        }
        ControlReview {
            id,
            revision,
            operation,
        } => control_review(pool, context, id, revision, operation).await,
        Mailboxes
        | FetchMail { .. }
        | Inbox { .. }
        | ReadMail { .. }
        | DeleteMail { .. }
        | SaveMailbox { .. }
        | StartMailSync { .. }
        | MailSync
        | StopMailSync { .. } => inbox::execute(pool, request, context).await,
    }
}

async fn record_number(
    db: &mut Transaction<'_, Postgres>,
    id: &str,
    context: &MutationContext,
) -> AdminStoreResult<()> {
    sqlx::query("INSERT INTO team_number_history(number_id,entry_id,state) SELECT id,entry_id,state FROM team_number_records WHERE id=$1")
        .bind(id).execute(&mut **db).await.map_err(unavailable)?;
    audit(db, context, "update_team_number").await
}

async fn current_report(
    db: &mut PgConnection,
    id: &str,
    workspace: &str,
) -> AdminStoreResult<(TeamSnapshot, String)> {
    let snapshot: Option<(Json<TeamSnapshot>, String)> = sqlx::query_as("SELECT material#>'{maintenance,team,snapshot}',email
        FROM account_relogin_entries WHERE id=$1 AND material#>>'{maintenance,team,mother}'='true'
        AND material#>>'{maintenance,team,snapshot_error}' IS NULL
        AND material#>>'{maintenance,team,snapshot,workspaceId}'=$2
        AND coalesce(material#>>'{maintenance,team,batch,status}','') NOT IN ('queued','running','uncertain','waiting')
        FOR SHARE")
        .bind(id).bind(workspace).fetch_optional(db).await.map_err(unavailable)?;
    let (Json(report), owner) = snapshot.ok_or_else(conflict)?;
    let complete = |members: &[gateway_admin::model::team_maintenance::TeamMember]| {
        let mut ids = std::collections::BTreeSet::new();
        let mut emails = std::collections::BTreeSet::new();
        members.iter().all(|m| {
            !m.id.is_empty()
                && !m.email.trim().is_empty()
                && !m.role.is_empty()
                && ids.insert(&m.id)
                && emails.insert(m.email.to_ascii_lowercase())
        })
    };
    if report.members_unavailable
        || report.invitations_unavailable
        || report.seats_error.is_some()
        || !complete(&report.members)
        || report
            .held_members
            .as_deref()
            .is_none_or(|holds| !complete(holds))
        || report
            .seats
            .iter()
            .filter(|s| s.seat_type == "prolite")
            .count()
            != 1
        || !report
            .seats
            .iter()
            .any(|s| s.seat_type == "prolite" && s.held.is_some())
        || report.invitations.iter().any(|i| i.email.is_empty())
    {
        return Err(conflict());
    }
    Ok((report, owner))
}

async fn control_review(
    pool: &PgPool,
    context: &MutationContext,
    id: String,
    revision: u64,
    operation: ReviewOperation,
) -> AdminStoreResult<Value> {
    let mut tx = pool.begin().await.map_err(unavailable)?;
    let row = sqlx::query(
        "SELECT entry_id,workspace_id,member_id,email,seat_type,state,initial_held,checked_at
        FROM team_seat_reviews WHERE id=$1 AND revision=$2 FOR UPDATE",
    )
    .bind(&id)
    .bind(i64::try_from(revision).map_err(unavailable)?)
    .fetch_optional(&mut *tx)
    .await
    .map_err(unavailable)?
    .ok_or_else(conflict)?;
    let previous: String = row.try_get("state").map_err(unavailable)?;
    let mut checked: chrono::DateTime<chrono::Utc> =
        row.try_get("checked_at").map_err(unavailable)?;
    let state = match (previous.as_str(), operation) {
        ("confirmed" | "cancelled", _) => return Err(conflict()),
        (_, ReviewOperation::Cancel) => "cancelled",
        ("paused", ReviewOperation::Resume) => "waiting",
        ("waiting" | "review", ReviewOperation::Pause) => "paused",
        ("waiting" | "review", ReviewOperation::Recheck) | ("review", ReviewOperation::Confirm) => {
            let (report, owner) = current_report(
                &mut tx,
                row.try_get("entry_id").map_err(unavailable)?,
                row.try_get("workspace_id").map_err(unavailable)?,
            )
            .await?;
            let confirm = matches!(operation, ReviewOperation::Confirm);
            if (confirm && report.checked_at != checked)
                || (!confirm && report.checked_at <= checked)
            {
                return Err(conflict());
            }
            checked = report.checked_at;
            let member: String = row.try_get("member_id").map_err(unavailable)?;
            let email: String = row.try_get("email").map_err(unavailable)?;
            if email.eq_ignore_ascii_case(&owner) {
                return Err(conflict());
            }
            let kind: String = row.try_get("seat_type").map_err(unavailable)?;
            let held: i32 = row.try_get("initial_held").map_err(unavailable)?;
            let released = report
                .seats
                .iter()
                .any(|s| s.seat_type == kind && s.held.is_some_and(|n| n < held as u64));
            let present = report
                .held_members
                .as_ref()
                .ok_or_else(conflict)?
                .iter()
                .any(|m| m.id == member || m.email.eq_ignore_ascii_case(&email))
                || report
                    .members
                    .iter()
                    .any(|m| m.id == member || m.email.eq_ignore_ascii_case(&email))
                || report
                    .invitations
                    .iter()
                    .any(|i| i.email.eq_ignore_ascii_case(&email));
            // Aggregate counters cannot attribute a change to an individual member.
            if released && !present {
                if confirm { "confirmed" } else { "review" }
            } else if confirm {
                return Err(conflict());
            } else {
                "waiting"
            }
        }
        _ => return Err(conflict()),
    };
    sqlx::query("UPDATE team_seat_reviews SET state=$2,checked_at=$3,revision=revision+1,
        events=events||jsonb_build_array(jsonb_build_object('at',now(),'state',$2::text)) WHERE id=$1")
        .bind(id).bind(state).bind(checked).execute(&mut *tx).await.map_err(unavailable)?;
    audit(&mut tx, context, "control_team_seat_review").await?;
    tx.commit().await.map_err(unavailable)?;
    Ok(json!(state))
}
