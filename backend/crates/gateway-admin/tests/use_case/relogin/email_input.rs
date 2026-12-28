//! 验证邮箱输入通过服务列表和任务取消边界，不改变持久登录状态。
use super::*;
use gateway_admin::model::relogin_input::{EmailInput, EmailInputAction};

#[tokio::test]
async fn relogin_email_input_continues_or_cancels_the_owning_job() {
    for cancel in [false, true] {
        let h = Harness::new(Vec::new()).await;
        let id = h.import("mail-fixture@example.invalid").await;
        h.provider
            .relogin_email_challenge
            .store(true, Ordering::SeqCst);
        h.services
            .relogin()
            .queue(std::slice::from_ref(&id))
            .await
            .unwrap();
        let task = h.task.clone();
        let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await });
        let challenge = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let list = h.services.relogin().list().await.unwrap();
                let row = list.items.into_iter().find(|row| row.id == id).unwrap();
                if let Some(challenge) = row.email_verification {
                    assert_eq!(row.status, ReloginStatus::Running);
                    break challenge;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let command = EmailInput {
            challenge_id: challenge.challenge_id.clone(),
            action: if cancel {
                EmailInputAction::Cancel
            } else {
                EmailInputAction::EmailOtp
            },
            code: (!cancel).then(|| "123456".to_owned()),
        };
        h.services
            .relogin()
            .submit_email_input(&id, command)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let row = h.row(&id).await;
        assert_eq!(
            row.status,
            if cancel {
                ReloginStatus::Failed
            } else {
                ReloginStatus::Ready
            }
        );
        if cancel {
            assert_eq!(
                row.last_attempt.unwrap().result,
                ReloginAttemptResult::Cancelled
            );
        }
        assert!(
            h.services.relogin().list().await.unwrap().items[0]
                .email_verification
                .is_none()
        );
        assert!(
            h.services
                .relogin()
                .submit_email_input(
                    &id,
                    EmailInput {
                        challenge_id: challenge.challenge_id,
                        action: EmailInputAction::EmailOtp,
                        code: Some("123456".into()),
                    }
                )
                .await
                .is_err()
        );
    }
}
