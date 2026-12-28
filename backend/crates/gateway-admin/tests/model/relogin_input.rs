//! 邮箱输入的账号、挑战、一次提交和任务释放边界。
use chrono::{Duration, Utc};
use gateway_admin::model::relogin_input::*;
use std::sync::Arc;

fn view(id: &str) -> EmailInputView {
    EmailInputView {
        challenge_id: id.into(),
        expires_at: Utc::now() + Duration::seconds(60),
        state: EmailInputState::Waiting,
        notice: EmailInputNotice::Required,
        automatic: true,
    }
}
fn input(id: &str) -> EmailInput {
    EmailInput {
        challenge_id: id.into(),
        action: EmailInputAction::EmailOtp,
        code: Some("123456".into()),
    }
}

#[tokio::test]
async fn email_input_is_fenced_by_account_challenge_and_owner() {
    let registry = Arc::new(EmailInputRegistry::default());
    let context = EmailInputContext {
        registry: registry.clone(),
        entry_id: "entry-a".into(),
    };
    let mut session = context.start().unwrap();
    assert!(context.start().is_err());
    session.update(Some(view("first")));
    assert!(registry.submit("entry-b", input("first")).is_err());
    assert!(registry.submit("entry-a", input("old")).is_err());
    registry.submit("entry-a", input("first")).unwrap();
    assert!(registry.submit("entry-a", input("first")).is_err());
    assert_eq!(
        session.receive().await.unwrap().code.as_deref(),
        Some("123456")
    );
    assert_eq!(
        registry.views()["entry-a"].state,
        EmailInputState::Verifying
    );
    session.update(Some(view("second")));
    assert!(registry.submit("entry-a", input("first")).is_err());
    registry.submit("entry-a", input("second")).unwrap();
    drop(session);
    assert!(registry.views().is_empty());
    assert!(registry.submit("entry-a", input("second")).is_err());
    let replacement = context.start().unwrap();
    replacement.update(Some(view("third")));
    assert!(registry.submit("entry-a", input("second")).is_err());
}

#[tokio::test]
async fn email_input_validates_without_consuming_waiting_slot() {
    let registry = Arc::new(EmailInputRegistry::default());
    let context = EmailInputContext {
        registry: registry.clone(),
        entry_id: "entry".into(),
    };
    let mut session = context.start().unwrap();
    session.update(Some(view("challenge")));
    for code in ["", "12345", "1234567", "abcdef", "１２３４５６"] {
        let mut command = input("challenge");
        command.code = Some(code.into());
        assert!(registry.submit("entry", command).is_err());
    }
    let mut resend = input("challenge");
    resend.action = EmailInputAction::ResendEmail;
    assert!(registry.submit("entry", resend).is_err());
    registry
        .submit(
            "entry",
            EmailInput {
                challenge_id: "challenge".into(),
                action: EmailInputAction::ResendEmail,
                code: None,
            },
        )
        .unwrap();
    assert!(matches!(
        session.receive().await.unwrap().action,
        EmailInputAction::ResendEmail
    ));
    let mut expired = view("expired");
    expired.expires_at = Utc::now() - Duration::seconds(1);
    session.update(Some(expired));
    assert!(registry.views().is_empty());
    assert!(registry.submit("entry", input("expired")).is_err());
}
