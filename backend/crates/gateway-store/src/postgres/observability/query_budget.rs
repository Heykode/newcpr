//! 观测读写、历史维护与备份共享的 PostgreSQL 连接预算。

use std::{
    future::Future,
    ops::{Deref, DerefMut},
    sync::Arc,
    time::{Duration, Instant},
};

use futures::{Stream, TryStreamExt, stream::BoxStream};
use sqlx::{Connection as _, PgConnection, PgPool, Postgres, pool::PoolConnection};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::{StoreBackend, StoreError, StoreResult, postgres_unavailable};

const DEFAULT_EXECUTION_TIMEOUT: Duration = Duration::from_secs(120);

/// 在获取业务池连接前先申请名额，保留业务请求的连接容量。
#[derive(Clone)]
pub struct ObservabilityQueryBudget {
    slots: Arc<Semaphore>,
    request_slots: Option<Arc<Semaphore>>,
    wait_timeout: Duration,
    query_timeout: Duration,
}

/// 查询取消后的协议收尾和事务回滚仍占用同一个观测名额。
pub struct ObservabilityConnection {
    connection: Option<PoolConnection<Postgres>>,
    permit: Option<OwnedSemaphorePermit>,
    original_statement_timeout: Option<String>,
    query_timeout: Duration,
}

impl ObservabilityConnection {
    pub(crate) fn query_timeout(&self) -> Duration {
        self.query_timeout
    }
}

impl Deref for ObservabilityConnection {
    type Target = PgConnection;

    fn deref(&self) -> &Self::Target {
        self.connection
            .as_ref()
            .expect("owned observation connection")
    }
}

impl DerefMut for ObservabilityConnection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.connection
            .as_mut()
            .expect("owned observation connection")
    }
}

impl Drop for ObservabilityConnection {
    fn drop(&mut self) {
        let Some(mut connection) = self.connection.take() else {
            return;
        };
        let permit = self.permit.take();
        let original_timeout = self.original_statement_timeout.take();
        tokio::spawn(async move {
            if original_timeout.is_none() {
                connection.return_to_pool().await;
                drop(permit);
                return;
            }
            // Drain cancelled SQL and queued rollback before restoring session settings.
            let restored = tokio::time::timeout(DEFAULT_EXECUTION_TIMEOUT, async {
                connection.ping().await?;
                if let Some(timeout) = original_timeout {
                    sqlx::query("select set_config('statement_timeout', $1, false)")
                        .bind(timeout)
                        .execute(&mut *connection)
                        .await?;
                }
                Ok::<_, sqlx::Error>(())
            })
            .await;
            if matches!(restored, Ok(Ok(()))) {
                connection.return_to_pool().await;
            } else {
                connection.close_on_drop();
                drop(connection);
            }
            drop(permit);
        });
    }
}

impl ObservabilityQueryBudget {
    /// 生产环境的单消费者写入队列在观测总额内保留一个名额，不挤占准入和结算。
    pub fn for_store(config: crate::StorePoolConfig) -> StoreResult<Self> {
        config.validate()?;
        let total = config.observability_max_connections();
        let mut budget = Self::try_new_with_timeout(
            total.saturating_sub(1).max(1),
            config.acquire_timeout(),
            Duration::from_secs(config.observability_query_timeout_seconds),
        )?;
        if total > 1 {
            budget.request_slots = Some(Arc::new(Semaphore::new(1)));
        }
        Ok(budget)
    }

    pub(crate) fn for_pool(pool: &PgPool) -> Self {
        let max = pool.options().get_max_connections();
        Self::try_new(
            max.saturating_sub(max.div_ceil(5)).max(1),
            pool.options()
                .get_acquire_timeout()
                .max(Duration::from_millis(1)),
        )
        .expect("positive pool budget")
    }

    pub(crate) fn query_timeout(&self) -> Duration {
        self.query_timeout
    }

    /// 预算表示观测类 SQL 最多可同时占用的连接数。
    pub fn try_new(max_connections: u32, wait_timeout: Duration) -> StoreResult<Self> {
        Self::try_new_with_timeout(max_connections, wait_timeout, DEFAULT_EXECUTION_TIMEOUT)
    }

    pub fn try_new_with_timeout(
        max_connections: u32,
        wait_timeout: Duration,
        query_timeout: Duration,
    ) -> StoreResult<Self> {
        if max_connections == 0
            || wait_timeout.is_zero()
            || query_timeout.as_millis() == 0
            || query_timeout.as_millis() > i32::MAX as u128
        {
            return Err(StoreError::InvalidData {
                entity: "observability query budget",
                message:
                    "requires positive connection and timeout budgets within PostgreSQL limits"
                        .to_owned(),
            });
        }
        let permits = usize::try_from(max_connections).map_err(|_| StoreError::InvalidData {
            entity: "observability query budget",
            message: "connection budget does not fit this platform".to_owned(),
        })?;
        Ok(Self {
            slots: Arc::new(Semaphore::new(permits)),
            request_slots: None,
            wait_timeout,
            query_timeout,
        })
    }

    /// 在共享管理观测预算内执行一条 PostgreSQL 查询。
    ///
    /// # Errors
    ///
    /// 预算在等待期限内没有空闲槽位、预算已关闭，或查询本身失败时返回错误。
    pub async fn run<T, F, Q>(
        &self,
        pool: &PgPool,
        operation: &'static str,
        query: F,
    ) -> StoreResult<T>
    where
        F: FnOnce(ObservabilityConnection) -> Q,
        Q: Future<Output = StoreResult<T>>,
    {
        tokio::time::timeout(self.query_timeout, async {
            let connection = self.connection(pool, operation).await?;
            query(connection).await
        })
        .await
        .map_err(execution_timeout)?
    }

    /// 将槽位持有到查询流消费结束、报错或被丢弃，而不是仅持有到流创建完成。
    pub fn run_stream<'a, T, F, S>(
        &'a self,
        pool: &'a PgPool,
        operation: &'static str,
        query: F,
    ) -> BoxStream<'a, StoreResult<T>>
    where
        T: Send + 'a,
        F: FnOnce(ObservabilityConnection) -> S + Send + 'a,
        S: Stream<Item = StoreResult<T>> + Send + 'a,
    {
        Box::pin(async_stream::stream! {
            let deadline = tokio::time::Instant::now() + self.query_timeout;
            let connection = match tokio::time::timeout_at(deadline, self.connection(pool, operation)).await {
                Ok(Ok(connection)) => connection,
                result => {
                    yield Err(match result {
                        Ok(Err(error)) => error,
                        Err(error) => execution_timeout(error),
                        Ok(Ok(_)) => unreachable!(),
                    });
                    return;
                }
            };
            let mut query = Box::pin(query(connection));
            loop {
                match tokio::time::timeout_at(deadline, query.try_next()).await {
                    Ok(Ok(Some(item))) => yield Ok(item),
                    Ok(Ok(None)) => break,
                    result => {
                        // 返回错误后调用方可能不再 poll，但仍保留流对象。
                        // 必须在交付错误之前释放数据库流和预算。
                        drop(query);
                        yield Err(match result {
                            Ok(Err(error)) => error,
                            Err(error) => execution_timeout(error),
                            Ok(Ok(_)) => unreachable!(),
                        });
                        return;
                    }
                }
            }
        })
    }

    pub(crate) async fn background_connection(
        &self,
        pool: &PgPool,
        operation: &'static str,
    ) -> StoreResult<ObservabilityConnection> {
        let started = Instant::now();
        let permit = self.acquire(operation).await?;
        self.checkout(
            pool,
            permit,
            self.wait_timeout.saturating_sub(started.elapsed()),
        )
        .await
    }

    pub(crate) async fn request_connection(
        &self,
        pool: &PgPool,
    ) -> StoreResult<ObservabilityConnection> {
        // 单名额时与报表、备份按 FIFO 排队。此时未持有连接、尚未执行 SQL；
        // 领取名额后才开始计算取连接时限，不重试提交结果不明的写入。
        let slots = self.request_slots.as_ref().unwrap_or(&self.slots);
        let permit = Arc::clone(slots).acquire_owned().await.map_err(|error| {
            postgres_unavailable("request observation budget is closed").with_source(error)
        })?;
        self.checkout(pool, permit, self.wait_timeout).await
    }

    async fn checkout(
        &self,
        pool: &PgPool,
        permit: OwnedSemaphorePermit,
        timeout: Duration,
    ) -> StoreResult<ObservabilityConnection> {
        let connection = tokio::time::timeout(timeout, pool.acquire())
            .await
            .map_err(|error| {
                postgres_unavailable("wait for observability connection").with_source(error)
            })?
            .map_err(|error| {
                postgres_unavailable("acquire observability connection").with_source(error)
            })?;
        Ok(ObservabilityConnection {
            connection: Some(connection),
            permit: Some(permit),
            original_statement_timeout: None,
            query_timeout: self.query_timeout,
        })
    }

    pub(crate) async fn connection(
        &self,
        pool: &PgPool,
        operation: &'static str,
    ) -> StoreResult<ObservabilityConnection> {
        let mut connection = self.background_connection(pool, operation).await?;
        let original: String = sqlx::query_scalar("show statement_timeout")
            .fetch_one(&mut *connection)
            .await
            .map_err(|error| {
                postgres_unavailable("read observation statement timeout").with_source(error)
            })?;
        connection.original_statement_timeout = Some(original);
        sqlx::query("select set_config('statement_timeout', $1, false)")
            .bind(format!("{}ms", self.query_timeout.as_millis()))
            .execute(&mut *connection)
            .await
            .map_err(|error| {
                postgres_unavailable("configure observation statement timeout").with_source(error)
            })?;
        Ok(connection)
    }

    async fn acquire(&self, operation: &'static str) -> StoreResult<OwnedSemaphorePermit> {
        let started_at = Instant::now();
        let acquisition = Arc::clone(&self.slots).acquire_owned();
        match tokio::time::timeout(self.wait_timeout, acquisition).await {
            Ok(Ok(permit)) => {
                tracing::debug!(
                    query_class = "observability",
                    operation,
                    wait_milliseconds = elapsed_milliseconds(started_at),
                    available_slots = self.slots.available_permits(),
                    "PostgreSQL query budget acquired"
                );
                Ok(permit)
            }
            Ok(Err(error)) => Err(StoreError::Unavailable {
                source: Some(error.into()),
                backend: StoreBackend::PostgreSql,
                message: "observability PostgreSQL connection budget is closed".to_owned(),
            }),
            Err(error) => {
                tracing::warn!(
                    query_class = "observability",
                    operation,
                    wait_milliseconds = elapsed_milliseconds(started_at),
                    available_slots = self.slots.available_permits(),
                    "PostgreSQL query budget exhausted"
                );
                Err(StoreError::Unavailable {
                    source: Some(error.into()),
                    backend: StoreBackend::PostgreSql,
                    message: "observability PostgreSQL connection budget is exhausted".to_owned(),
                })
            }
        }
    }
}

fn execution_timeout(error: tokio::time::error::Elapsed) -> StoreError {
    postgres_unavailable("observability PostgreSQL execution budget is exhausted")
        .with_source(error)
}

fn elapsed_milliseconds(started_at: Instant) -> u64 {
    u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
}
