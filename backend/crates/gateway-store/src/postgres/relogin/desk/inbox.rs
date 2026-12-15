//! 授权邮箱只读收件。网络访问期间不占用数据库连接。
use super::{
    AdminStoreResult, DeskRequest, Json, MutationContext, PgPool, Value, audit, conflict, json,
    unavailable,
};
use gateway_admin::model::team_mail::Mailbox;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, sync::Semaphore, time::timeout};

static READERS: Semaphore = Semaphore::const_new(2);

fn scope(settings: &Mailbox, alias: &str) -> String {
    // Changing the IMAP principal creates a separate local namespace, while
    // rotating the password does not invalidate cursors or deleted-message IDs.
    let identity = match settings {
        Mailbox::Imap(v) => format!("{alias}\n{}\n{}", v.host.to_ascii_lowercase(), v.user),
        Mailbox::Pickup(v) => format!("{alias}\npickup\n{}", v.pickup_url),
    };
    hex::encode(Sha256::digest(identity.as_bytes()))
}

async fn file_settings() -> AdminStoreResult<BTreeMap<String, Mailbox>> {
    let Some(path) = std::env::var_os("CPR_TEAM_MAILBOX_FILE") else {
        return Ok(BTreeMap::new());
    };
    let mut file = tokio::fs::File::open(path).await.map_err(unavailable)?;
    let meta = file.metadata().await.map_err(unavailable)?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return Err(unavailable("mailbox file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(unavailable("private mailbox file required"));
        }
    }
    let mut raw = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut file, &mut raw)
        .await
        .map_err(unavailable)?;
    let settings: BTreeMap<String, Mailbox> = serde_json::from_slice(&raw).map_err(unavailable)?;
    if settings.len() > 500
        || settings.iter().any(|(k, v)| {
            k.len() > 254
                || !k.contains('@')
                || k.chars().any(char::is_control)
                || v.validate().is_err()
        })
    {
        return Err(unavailable("invalid mailbox settings"));
    }
    let mut normalized = BTreeMap::new();
    for (alias, value) in settings {
        if normalized
            .insert(alias.trim().to_ascii_lowercase(), value)
            .is_some()
        {
            return Err(conflict());
        }
    }
    Ok(normalized)
}

pub(super) async fn configured(pool: &PgPool) -> AdminStoreResult<BTreeMap<String, Mailbox>> {
    let mut settings = file_settings().await?;
    let overrides: Vec<(String, Option<Json<Mailbox>>)> =
        sqlx::query_as("SELECT mailbox,settings FROM team_mailboxes")
            .fetch_all(pool)
            .await
            .map_err(unavailable)?;
    for (alias, value) in overrides {
        if let Some(Json(value)) = value {
            settings.insert(alias, value);
        } else {
            settings.remove(&alias);
        }
    }
    Ok(settings)
}

async fn read_page(input: Vec<u8>) -> Option<Value> {
    let mut child = Command::new("python3")
        .args([
            "-I",
            "-c",
            concat!(
                include_str!("../../../../../../runtime/mail_pickup.py"),
                "\n",
                include_str!("mail_reader.py")
            ),
        ])
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(&input).await.ok()?;
    let out = child.wait_with_output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

async fn fetch(
    pool: &PgPool,
    context: &MutationContext,
    mailbox: String,
    settings: &Mailbox,
    older: bool,
) -> AdminStoreResult<Value> {
    let _permit = READERS.try_acquire().map_err(|_| conflict())?;
    let scope = scope(settings, &mailbox);
    let cursor: Value = sqlx::query_scalar("SELECT jsonb_build_object('oldest',oldest_uid,'newest',newest_uid,
        'validity',uid_validity,'more',more,'checked',checked_at) FROM team_mail_sync WHERE mailbox=$1")
        .bind(&scope).fetch_optional(pool).await.map_err(unavailable)?.unwrap_or(Value::Null);
    if older && cursor["more"] != true {
        return Err(conflict());
    }
    let input = serde_json::to_vec(&json!({"settings":settings,"mailbox":scope,"alias":mailbox,"older":older,
        "oldest":cursor["oldest"],"newest":cursor["newest"],"more":cursor["more"],"validity":cursor["validity"]})).map_err(unavailable)?;
    let page = timeout(Duration::from_secs(24), read_page(input))
        .await
        .ok()
        .flatten()
        .unwrap_or(json!({"state":"failed"}));
    let state = page["state"]
        .as_str()
        .filter(|state| matches!(*state, "ok" | "denied" | "changed"))
        .unwrap_or("failed");
    if configured(pool).await?.get(&mailbox) != Some(settings) {
        return Err(conflict());
    }
    let mut tx = pool.begin().await.map_err(unavailable)?;
    // A late fetch must not roll back another tab's cursor.
    let updated=sqlx::query("INSERT INTO team_mail_sync(mailbox,checked_at,state,uid_validity,newest_uid,oldest_uid,more)
        VALUES($1,clock_timestamp(),$2,$3,$4,$5,$6)
        ON CONFLICT(mailbox) DO UPDATE SET state=excluded.state,checked_at=excluded.checked_at,
        uid_validity=excluded.uid_validity,newest_uid=excluded.newest_uid,oldest_uid=excluded.oldest_uid,more=excluded.more
        WHERE team_mail_sync.checked_at=$7::text::timestamptz")
        .bind(&scope).bind(state)
        .bind(if state=="ok" {page["validity"].as_i64()} else {cursor["validity"].as_i64()})
        .bind(if state=="ok" {page["newest"].as_i64()} else {cursor["newest"].as_i64()})
        .bind(if state=="ok" {page["oldest"].as_i64()} else {cursor["oldest"].as_i64()})
        .bind(page["more"].as_bool().or(cursor["more"].as_bool()).unwrap_or(false))
        .bind(cursor["checked"].as_str()).execute(&mut *tx).await.map_err(unavailable)?;
    if updated.rows_affected() != 1 {
        return Err(conflict());
    }
    let mut added = 0;
    if state == "ok" {
        added=sqlx::query("INSERT INTO team_mail_messages(id,mailbox,category,sender,subject,body,received_at)
            SELECT id,$1,category,sender,subject,body,received_at FROM jsonb_to_recordset($2)
            AS m(id text,category text,sender text,subject text,body text,received_at timestamptz) ON CONFLICT DO NOTHING")
            .bind(&scope).bind(Json(&page["messages"])).execute(&mut *tx).await.map_err(unavailable)?.rows_affected();
    }
    audit(&mut tx, context, "sync_team_mail").await?;
    tx.commit().await.map_err(unavailable)?;
    Ok(
        json!({"state":state,"added":added,"skipped":page["skipped"].as_u64().unwrap_or(0),"pending":page["pending"]==true}),
    )
}

pub(super) async fn execute(
    pool: &PgPool,
    request: DeskRequest,
    context: &MutationContext,
) -> AdminStoreResult<Value> {
    if let DeskRequest::SaveMailbox {
        mailbox,
        revision,
        settings,
    } = request
    {
        let mailbox = mailbox.trim().to_ascii_lowercase();
        let mut tx = pool.begin().await.map_err(unavailable)?;
        let saved: Option<i64> = sqlx::query_scalar(
            "INSERT INTO team_mailboxes(mailbox,settings) SELECT $1,$2 WHERE $3=0
            ON CONFLICT DO NOTHING RETURNING revision",
        )
        .bind(&mailbox)
        .bind(settings.as_ref().map(Json))
        .bind(i64::try_from(revision).map_err(unavailable)?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if saved.is_none() {
            let updated = sqlx::query("UPDATE team_mailboxes SET settings=$2,revision=revision+1,updated_at=now() WHERE mailbox=$1 AND (revision=$3 OR ($3=0 AND settings IS NULL))")
                .bind(&mailbox).bind(settings.as_ref().map(Json)).bind(i64::try_from(revision).map_err(unavailable)?)
                .execute(&mut *tx).await.map_err(unavailable)?;
            if updated.rows_affected() != 1 {
                return Err(conflict());
            }
        }
        audit(&mut tx, context, "save_team_mailbox").await?;
        tx.commit().await.map_err(unavailable)?;
        return Ok(Value::Null);
    }
    if matches!(
        request,
        DeskRequest::StartMailSync { .. }
            | DeskRequest::MailSync
            | DeskRequest::StopMailSync { .. }
    ) {
        return super::mail_jobs::execute(pool, request, context).await;
    }
    let settings = configured(pool).await?;
    let aliases: Vec<_> = settings.keys().cloned().collect();
    let allowed: Vec<_> = settings
        .iter()
        .map(|(alias, value)| scope(value, alias))
        .collect();
    match request {
        DeskRequest::Mailboxes => {
            let mut rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('mailbox',m.alias,'checkedAt',s.checked_at,
                'state',coalesce(s.state,'unchecked'),'more',coalesce(s.more,false),'count',count(t.id),
                'unread',count(t.id) FILTER (WHERE t.read_at IS NULL)) FROM unnest($1::text[], $2::text[]) m(mailbox,alias)
                LEFT JOIN team_mail_sync s USING(mailbox) LEFT JOIN team_mail_messages t ON m.mailbox=t.mailbox AND NOT t.deleted
                GROUP BY m.alias,s.checked_at,s.state,s.more ORDER BY m.alias")
                .bind(allowed).bind(aliases).fetch_all(pool).await.map_err(unavailable)?;
            let versions: BTreeMap<String, i64> =
                sqlx::query_as("SELECT mailbox,revision FROM team_mailboxes")
                    .fetch_all(pool)
                    .await
                    .map_err(unavailable)?
                    .into_iter()
                    .collect();
            for row in &mut rows {
                let alias = row["mailbox"].as_str().ok_or_else(conflict)?.to_owned();
                row["revision"] = json!(versions.get(&alias).copied().unwrap_or(0));
                match settings.get(&alias).ok_or_else(conflict)? {
                    Mailbox::Imap(v) => {
                        row["kind"] = json!("imap");
                        row["host"] = json!(v.host);
                        row["user"] = json!(v.user);
                    }
                    Mailbox::Pickup(_) => row["kind"] = json!("pickup"),
                }
            }
            Ok(json!(rows))
        }
        DeskRequest::FetchMail { mailbox, older } => {
            let account = settings.get(&mailbox).ok_or_else(conflict)?;
            fetch(pool, context, mailbox, account, older).await
        }
        DeskRequest::Inbox {
            mailbox,
            category,
            search,
            offset,
            unread,
        } => {
            let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'mailbox',m.alias,'category',category,
                'subject',subject,'sender',sender,'receivedAt',received_at,'read',read_at IS NOT NULL)
                FROM team_mail_messages JOIN unnest($1::text[], $7::text[]) m(mailbox,alias) USING(mailbox)
                WHERE NOT deleted AND ($2::text IS NULL OR m.alias=$2)
                AND ($3::text IS NULL OR category=$3) AND (NOT $4 OR read_at IS NULL)
                AND ($5='' OR strpos(lower(sender||' '||subject||' '||m.alias),lower($5))>0 OR strpos(lower(body),lower($5))>0)
                ORDER BY received_at DESC,id LIMIT 51 OFFSET $6")
                .bind(allowed).bind(mailbox).bind(category).bind(unread).bind(search).bind(i64::from(offset)).bind(aliases)
                .fetch_all(pool).await.map_err(unavailable)?;
            Ok(json!(rows))
        }
        DeskRequest::ReadMail { id } => {
            let mut tx = pool.begin().await.map_err(unavailable)?;
            let body: String = sqlx::query_scalar(
                "UPDATE team_mail_messages SET read_at=coalesce(read_at,now())
                WHERE id=$1 AND mailbox=ANY($2) AND NOT deleted RETURNING body",
            )
            .bind(id)
            .bind(allowed)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unavailable)?
            .ok_or_else(conflict)?;
            audit(&mut tx, context, "read_team_mail").await?;
            tx.commit().await.map_err(unavailable)?;
            Ok(json!({"body":body}))
        }
        DeskRequest::DeleteMail { ids } => {
            let mut tx = pool.begin().await.map_err(unavailable)?;
            let result=sqlx::query("UPDATE team_mail_messages SET deleted=true,body='',sender='',subject='',category='deleted'
                WHERE id=ANY($1) AND mailbox=ANY($2) AND NOT deleted")
                .bind(&ids).bind(allowed).execute(&mut *tx).await.map_err(unavailable)?;
            if result.rows_affected() != ids.len() as u64 {
                return Err(conflict());
            }
            audit(&mut tx, context, "delete_team_mail").await?;
            tx.commit().await.map_err(unavailable)?;
            Ok(Value::Null)
        }
        _ => Err(conflict()),
    }
}
