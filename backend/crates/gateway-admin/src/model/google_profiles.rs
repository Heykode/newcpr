//! Google login notes are separate from provider credentials and OpenAI relogin.

use super::AdminError;
use chrono::{DateTime, Utc};
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use std::collections::BTreeSet;

pub const MAX_GOOGLE_PROFILES: i64 = 5000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleProfileSummary {
    pub id: String,
    pub email: String,
    pub revision: i64,
    pub notes: String,
    pub in_pool: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// Do not derive Debug: the following types contain plaintext login material.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleProfileMaterial {
    pub id: String,
    pub email: String,
    pub revision: i64,
    pub password: String,
    pub mfa_secret: String,
    pub notes: String,
}

pub struct GoogleProfileInput {
    pub email: String,
    pub password: String,
    pub mfa_secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoogleProfileUpdate {
    pub id: String,
    pub revision: i64,
    pub password: String,
    pub mfa_secret: String,
    pub notes: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleProfileImportResult {
    pub imported: usize,
    pub replaced: usize,
    pub skipped: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleProfileTotp {
    pub code: String,
    pub server_time: i64,
    pub expires_at: i64,
}

pub fn parse_google_profiles(text: &str) -> Result<Vec<GoogleProfileInput>, AdminError> {
    if text.len() > 512 * 1024 {
        return Err(AdminError::invalid("导入内容超过 512 KiB"));
    }
    let text = text.replace("\r\n", "\n");
    let mut seen = BTreeSet::new();
    let mut inputs = Vec::new();
    for (index, line) in text
        .split(['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}'])
        .enumerate()
    {
        if line
            .chars()
            .all(|ch| ch.is_whitespace() || ch == '\u{feff}')
        {
            continue;
        }
        let invalid = || {
            AdminError::invalid(format!(
                "第 {} 行须为邮箱----密码----有效的 2FA 密钥",
                index + 1
            ))
        };
        let (email, tail) = line.split_once("----").ok_or_else(invalid)?;
        let (password, secret) = tail.rsplit_once("----").ok_or_else(invalid)?;
        let email = email
            .trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
            .to_ascii_lowercase();
        if email.len() > 254
            || email.matches('@').count() != 1
            || email.starts_with('@')
            || email.ends_with('@')
            || email
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
            || password.is_empty()
            || password.len() > 1024
            || password.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let mfa_secret = normalize_secret(secret).map_err(|_| invalid())?;
        if !seen.insert(email.clone()) {
            return Err(AdminError::invalid(format!(
                "第 {} 行邮箱重复，请先合并资料",
                index + 1
            )));
        }
        inputs.push(GoogleProfileInput {
            email,
            password: password.to_owned(),
            mfa_secret,
        });
        if inputs.len() > 500 {
            return Err(AdminError::invalid("每次最多导入 500 条资料"));
        }
    }
    if inputs.is_empty() {
        return Err(AdminError::invalid("请至少填写一条账号资料"));
    }
    Ok(inputs)
}

pub fn validate_profile_id(id: &str) -> Result<(), AdminError> {
    uuid::Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| AdminError::invalid("账号资料标识不合法"))
}

pub fn validate_profile_revision(id: &str, revision: i64) -> Result<(), AdminError> {
    validate_profile_id(id)?;
    if revision <= 0 {
        return Err(AdminError::invalid("账号资料版本不合法"));
    }
    Ok(())
}

impl GoogleProfileUpdate {
    pub fn validate(&mut self) -> Result<(), AdminError> {
        validate_profile_revision(&self.id, self.revision)?;
        if self.password.is_empty()
            || self.password.len() > 1024
            || self.password.chars().any(char::is_control)
            || self.notes.len() > 4000
        {
            return Err(AdminError::invalid("密码为空、包含控制字符或资料过长"));
        }
        self.mfa_secret = normalize_secret(&self.mfa_secret)?;
        Ok(())
    }
}

fn normalize_secret(raw: &str) -> Result<String, AdminError> {
    let normalized = super::relogin::totp_secret(raw)
        .ok_or_else(|| AdminError::invalid("2FA 密钥须为有效的 Base32 TOTP 密钥"))?;
    BASE32_NOPAD
        .decode(normalized.as_bytes())
        .map_err(|_| AdminError::invalid("2FA 密钥须为有效的 Base32 TOTP 密钥"))?;
    Ok(normalized)
}

/// RFC 6238, SHA-1, six digits and 30 seconds. Time comes from the server.
pub fn google_profile_totp(secret: &str, now: i64) -> Result<GoogleProfileTotp, AdminError> {
    if !(0..=i64::MAX - 30).contains(&now) {
        return Err(AdminError::internal("服务器时间不可用"));
    }
    let normalized = normalize_secret(secret)?;
    let key = BASE32_NOPAD
        .decode(normalized.as_bytes())
        .map_err(|_| AdminError::invalid("2FA 密钥不合法"))?;
    let mut mac =
        Hmac::<Sha1>::new_from_slice(&key).map_err(|_| AdminError::internal("验证码生成失败"))?;
    mac.update(&(now as u64 / 30).to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[19] & 0x0f);
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    Ok(GoogleProfileTotp {
        code: format!("{:06}", binary % 1_000_000),
        server_time: now,
        expires_at: (now / 30 + 1) * 30,
    })
}
