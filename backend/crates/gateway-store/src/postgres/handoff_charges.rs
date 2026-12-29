//! Local, per-request receipts for the two slots. PostgreSQL remains authoritative.

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gateway_core::engine::{ModelRequestId, budget::ClientBudgetCharge};
use gateway_core::policy::ClientApiKeyId;
use sha2::{Digest, Sha256};

#[derive(serde::Serialize, serde::Deserialize)]
struct Receipt {
    key: String,
    request: String,
    amount: String,
    completed: SystemTime,
}

fn name(id: &str) -> String {
    hex::encode(Sha256::digest(id.as_bytes()))
}

pub(super) struct Journal(PathBuf);

impl Journal {
    pub fn open(root: &Path) -> Result<Self> {
        let path = root.join("charges");
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn path(&self, charge: &ClientBudgetCharge) -> PathBuf {
        self.0
            .join(name(charge.key_id.as_str()))
            .join(name(charge.request_id.as_str()))
    }

    pub fn ready(&self) -> Result<()> {
        std::fs::write(self.0.join(".ready"), b"1")
    }

    pub fn invalidate(&self) {
        // Removing a pre-existing marker also works when a full disk prevents new writes.
        let _ = std::fs::remove_file(self.0.join(".ready"));
        tracing::error!("pending charge could not be shared during handoff");
    }

    pub fn publish(&self, charge: &ClientBudgetCharge) -> Result<()> {
        let target = self.path(charge);
        let temp = self.0.join(format!(".{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(target.parent().expect("key directory"))?;
        let data = serde_json::to_vec(&Receipt {
            key: charge.key_id.as_str().to_owned(),
            request: charge.request_id.as_str().to_owned(),
            amount: charge.amount_usd.canonical(),
            completed: charge.completed_at,
        })?;
        std::fs::write(&temp, data)?;
        // No replacement: a duplicate delivery cannot change the original receipt.
        let result = std::fs::hard_link(&temp, &target);
        std::fs::remove_file(temp)?;
        match result {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            other => other,
        }
    }

    pub fn committed(&self, charge: &ClientBudgetCharge) -> Result<()> {
        match std::fs::remove_file(self.path(charge)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    pub fn pending(&self, key: Option<&str>) -> Result<Vec<ClientBudgetCharge>> {
        let directories = if let Some(key) = key {
            std::fs::metadata(self.0.join(".ready"))?;
            vec![self.0.join(name(key))]
        } else {
            let mut paths = Vec::new();
            for entry in std::fs::read_dir(&self.0)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    paths.push(entry.path());
                }
            }
            paths
        };
        let mut pending = Vec::new();
        for directory in directories {
            let entries = match std::fs::read_dir(&directory) {
                Err(error) if error.kind() == ErrorKind::NotFound && key.is_some() => continue,
                other => other?,
            };
            for item in entries {
                let path = item?.path();
                let data = match std::fs::read(&path) {
                    // Removed only after commit. The following SQL snapshot sees the event.
                    Err(error) if error.kind() == ErrorKind::NotFound => continue,
                    other => other?,
                };
                let receipt: Receipt = serde_json::from_slice(&data)?;
                let invalid = || Error::other("invalid handoff charge");
                let charge = ClientBudgetCharge {
                    key_id: ClientApiKeyId::new(receipt.key).map_err(|_| invalid())?,
                    request_id: ModelRequestId::new(receipt.request).map_err(|_| invalid())?,
                    amount_usd: receipt.amount.parse().map_err(|_| invalid())?,
                    completed_at: receipt.completed,
                };
                if self.path(&charge) != path {
                    return Err(invalid());
                }
                pending.push(charge);
            }
        }
        Ok(pending)
    }
}
