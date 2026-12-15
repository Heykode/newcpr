//! 邮件同步使用独立管理 worker，不占重登或推理请求执行槽。
use super::*;
use futures::future::BoxFuture;
use gateway_core::task::*;
use std::time::Duration;

pub(crate) fn contribution(
    service: Arc<DefaultReloginService>,
) -> Result<WorkerContribution, AdminError> {
    let id = WorkerId::try_new(WorkerKind::OAuthRefresh, "admin_team_mail")
        .map_err(|_| AdminError::internal("邮件 worker ID 不合法"))?;
    let schedule = WorkerSchedule::try_new(
        Duration::from_secs(2),
        Duration::from_secs(2),
        Duration::from_secs(30),
        Duration::from_secs(60),
        Duration::from_secs(30),
    )
    .map_err(|_| AdminError::internal("邮件 worker 时序不合法"))?;
    Ok(WorkerContribution::Registration(
        WorkerRegistration::try_new(
            id,
            WorkerRunnable::Scheduled {
                schedule,
                lease: None,
                task: Box::new(MailWorker(service)),
            },
        )
        .map_err(|_| AdminError::internal("邮件 worker 注册失败"))?,
    ))
}
struct MailWorker(Arc<DefaultReloginService>);
impl ScheduledTask for MailWorker {
    fn run_cycle(&self, context: WorkerCycleContext) -> BoxFuture<'_, Result<(), WorkerTaskError>> {
        Box::pin(async move {
            if context.cancellation().is_cancelled() {
                return Ok(());
            }
            if let Some(store) = &self.0.store {
                store
                    .sync_mail_cycle()
                    .await
                    .map_err(|_| WorkerTaskError::safe("mail sync failed"))?;
            }
            Ok(())
        })
    }
}
