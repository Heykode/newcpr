//! 迁移执行、在线预检及启动校验，单机蓝绿交接必须严格匹配已应用历史。

use sha2::{Digest, Sha256};
use sqlx::{
    Connection, PgConnection, PgPool,
    migrate::{Migrate, MigrateError, Migration, Migrator},
    postgres::PgExecutor,
};

use crate::{
    MigrationCheck, MigrationMode, POSTGRES_LOCK_TIMEOUT, POSTGRES_STATEMENT_TIMEOUT, StoreError,
    StoreResult, postgres_unavailable,
};

use super::MIGRATOR;

mod catalog;
mod preflight;
mod repair;
pub use preflight::PgMigrationStore;

/// Run frozen migrations without resetting saved settings on existing databases.
pub async fn migrate_schema(
    connection: &mut PgConnection,
    migrator: &Migrator,
) -> Result<(), MigrateError> {
    connection.lock().await?;
    let result = async {
        sqlx::query(
            "select set_config('cpr.fresh_install',
             case when to_regclass('runtime_settings') is null then 'true' else 'false' end, false)",
        )
        .execute(&mut *connection)
        .await?;
        apply_pending(connection, migrator).await
    }
    .await;
    let cleared = sqlx::query("select set_config('cpr.fresh_install', 'false', false)")
        .execute(&mut *connection)
        .await
        .map(|_| ())
        .map_err(MigrateError::from);
    let unlocked = connection.unlock().await;
    result.and(cleared).and(unlocked)
}

// 即使没有修复脚本也先验证完整前缀，不能把历史中间丢失的记录当成待执行的旧迁移。
async fn apply_pending(
    connection: &mut PgConnection,
    migrator: &Migrator,
) -> Result<(), MigrateError> {
    connection
        .ensure_migrations_table("_sqlx_migrations")
        .await?;
    let expected: Vec<_> = migrator
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .collect();
    let applied = checked_history(&mut *connection, &expected)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let pending = expected
        .get(applied.len()..)
        .ok_or_else(|| sqlx::Error::Protocol("database is newer than this migrator".into()))?;
    for migration in pending {
        if let Some(script) = repair::registered(migration.version) {
            repair::apply(connection, migration, script)
                .await
                .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        } else {
            connection.apply("_sqlx_migrations", migration).await?;
        }
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Applied {
    version: i64,
    description: String,
    success: bool,
    checksum: Vec<u8>,
}

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidData {
        entity: "PostgreSQL migrations",
        message: message.into(),
    }
}

fn forward_migrations() -> Vec<&'static Migration> {
    MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .collect()
}

async fn history(executor: impl PgExecutor<'_>) -> StoreResult<Vec<Applied>> {
    sqlx::query_as(
        "SELECT version, description, success, checksum FROM _sqlx_migrations ORDER BY version",
    )
    .fetch_all(executor)
    .await
    .map_err(|source| {
        postgres_unavailable("verify PostgreSQL migrations; run migrate first").with_source(source)
    })
}

/// 对比已写入的历史前缀。集群启动可能接受额外的滚动批次，完整迁移与在线更新不接受
fn history_conflict<'a>(
    applied: &[Applied],
    mut expected: impl Iterator<Item = (i64, &'a [u8])>,
) -> Option<i64> {
    for row in applied {
        if let Some((version, checksum)) = expected.next()
            && (row.version != version || row.checksum != checksum)
        {
            return Some(version.min(row.version));
        }
        if !row.success {
            return Some(row.version);
        }
    }
    None
}

async fn checked_history(
    executor: impl PgExecutor<'_>,
    expected: &[&Migration],
) -> StoreResult<Vec<Applied>> {
    let applied = history(executor).await?;
    let checksums = expected.iter().map(|m| (m.version, m.checksum.as_ref()));
    if let Some(version) = history_conflict(&applied, checksums) {
        return Err(invalid(format!(
            "migration {version} is incomplete or incompatible with this build"
        )));
    }
    Ok(applied)
}

// SQLx 的描述随新记录一起提交，旧程序可据此核对整批编号和校验和，不修改历史记录
fn batch_marker<'a>(base: i64, entries: impl Iterator<Item = (i64, &'a [u8])>) -> String {
    let mut hash = Sha256::new();
    hash.update(base.to_be_bytes());
    for (version, checksum) in entries {
        hash.update(version.to_be_bytes());
        hash.update(checksum);
    }
    format!(
        " [cpr:rolling-from={base} batch={}]",
        hex::encode(hash.finalize())
    )
}

pub(super) async fn exact_history(conn: &mut PgConnection) -> StoreResult<()> {
    let expected = forward_migrations();
    if checked_history(conn, &expected).await?.len() != expected.len() {
        return Err(invalid("single-host handoff requires identical migrations"));
    }
    Ok(())
}

pub async fn verify_migrations(pool: &PgPool) -> StoreResult<()> {
    let expected = forward_migrations();
    let applied = checked_history(pool, &expected).await?;
    verify_startup(&expected, &applied)
}

fn verify_startup(expected: &[&Migration], applied: &[Applied]) -> StoreResult<()> {
    if let Some(missing) = expected.get(applied.len()) {
        return Err(invalid(format!(
            "migration {} is missing, run migrate first",
            missing.version
        )));
    }
    let extra = &applied[expected.len()..];
    if extra.is_empty() {
        return Ok(());
    }
    let base = expected
        .last()
        .ok_or_else(|| invalid("missing migration baseline"))?
        .version;
    let marker = batch_marker(
        base,
        extra.iter().map(|m| (m.version, m.checksum.as_slice())),
    );
    if extra.iter().any(|m| !m.description.ends_with(&marker)) {
        return Err(invalid(format!(
            "database is outside the rolling upgrade window for migration {base}"
        )));
    }
    Ok(())
}

async fn require_cluster(conn: &mut sqlx::PgConnection) -> StoreResult<()> {
    let bound: bool =
        sqlx::query_scalar("SELECT coordination_initialized FROM runtime_settings WHERE id = 1")
            .fetch_one(conn)
            .await
            .map_err(|e| {
                postgres_unavailable("check rolling migration deployment").with_source(e)
            })?;
    if !bound {
        return Err(invalid("rolling migration requires an initialized cluster"));
    }
    Ok(())
}

pub(super) async fn require_standalone(conn: &mut PgConnection) -> StoreResult<()> {
    let has_binding: bool = sqlx::query_scalar(
        "select exists(select 1 from pg_attribute where attrelid = to_regclass('runtime_settings')
         and attname = 'cluster_id' and not attisdropped)",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| postgres_unavailable("check deployment schema").with_source(e))?;
    if has_binding
        && sqlx::query_scalar::<_, bool>(
            "select cluster_id is not null from runtime_settings where id = 1",
        )
        .fetch_one(conn)
        .await
        .map_err(|e| postgres_unavailable("check deployment identity").with_source(e))?
    {
        return Err(invalid(
            "database is bound to a cluster; standalone startup refused",
        ));
    }
    Ok(())
}

/// 预检与执行共用校验规则，只读快照不持有迁移锁，执行时仍须重新核验
pub async fn check_migrations(pool: &PgPool) -> StoreResult<MigrationCheck> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| postgres_unavailable("begin migration check").with_source(e))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|e| postgres_unavailable("isolate migration check").with_source(e))?;
    let expected = forward_migrations();
    let applied = checked_history(&mut *tx, &expected).await?;
    let database = applied
        .last()
        .ok_or_else(|| invalid("rolling migration requires an existing cluster"))?
        .version;
    let target = expected
        .last()
        .ok_or_else(|| invalid("missing migration baseline"))?
        .version;
    let status = if database < target {
        rolling_batch(&expected, &applied)?;
        MigrationCheck::Rolling { database, target }
    } else {
        verify_startup(&expected, &applied)?;
        if database == target {
            MigrationCheck::Current { version: target }
        } else {
            MigrationCheck::Rollback { database, target }
        }
    };
    require_cluster(&mut tx).await?;
    tx.commit()
        .await
        .map_err(|e| postgres_unavailable("finish migration check").with_source(e))?;
    Ok(status)
}

pub(crate) async fn apply(pool: &PgPool, mode: MigrationMode) -> StoreResult<()> {
    if mode == MigrationMode::Full {
        let mut conn = pool
            .acquire()
            .await
            .map_err(|e| postgres_unavailable("connect for migration").with_source(e))?;
        conn.close_on_drop();
        return migrate_schema(&mut conn, &MIGRATOR)
            .await
            .map_err(|e| postgres_unavailable("apply PostgreSQL migrations").with_source(e));
    }

    // 与全量迁移共用 SQLx 会话锁，校验、DDL 和整批记录在同一事务完成
    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| postgres_unavailable("connect for rolling migration").with_source(e))?;
    conn.close_on_drop();
    let mut tx = conn
        .begin()
        .await
        .map_err(|e| postgres_unavailable("begin rolling migration").with_source(e))?;
    sqlx::query(
        "select set_config('lock_timeout', $1, true), set_config('statement_timeout', $2, true)",
    )
    .bind(format!("{}ms", POSTGRES_LOCK_TIMEOUT.as_millis()))
    .bind(format!("{}ms", POSTGRES_STATEMENT_TIMEOUT.as_millis()))
    .execute(&mut *tx)
    .await
    .map_err(|e| postgres_unavailable("configure rolling migration timeouts").with_source(e))?;
    tx.lock().await.map_err(|e| {
        postgres_unavailable("lock PostgreSQL for rolling migration").with_source(e)
    })?;
    let expected = forward_migrations();
    let applied = checked_history(&mut *tx, &expected).await?;
    let batch = rolling_batch(&expected, &applied)?;
    require_cluster(&mut tx).await?;
    for entry in batch {
        tx.apply("_sqlx_migrations", &entry).await.map_err(|e| {
            postgres_unavailable("apply rolling PostgreSQL migration").with_source(e)
        })?;
    }
    tx.commit()
        .await
        .map_err(|e| postgres_unavailable("commit rolling PostgreSQL migrations").with_source(e))
}

/// 兼容声明随 SQL 一起冻结，同一批次的所有变更必须允许同一个旧版本继续读写
fn rolling_batch(expected: &[&Migration], applied: &[Applied]) -> StoreResult<Vec<Migration>> {
    let pending = expected
        .get(applied.len()..)
        .ok_or_else(|| invalid("database is newer than this migrator"))?;
    let base = applied
        .last()
        .ok_or_else(|| invalid("rolling migration requires an existing cluster"))?
        .version;
    let declaration = format!("-- cpr:rolling-from={base}");
    for m in pending {
        if m.no_tx || m.sql.as_str().lines().next() != Some(declaration.as_str()) {
            return Err(invalid(format!(
                "migration {} does not support a rolling upgrade from {base}",
                m.version
            )));
        }
    }
    let marker = batch_marker(
        base,
        pending.iter().map(|m| (m.version, m.checksum.as_ref())),
    );
    let mut batch = Vec::with_capacity(pending.len());
    for &migration in pending {
        let mut entry = migration.clone();
        entry.description.to_mut().push_str(&marker);
        batch.push(entry);
    }
    Ok(batch)
}
