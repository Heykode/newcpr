//! Single-host ownership. The deployment controller alone writes the control mount.

use std::fs::File;
use std::io::{Error, Result, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gateway_core::lifecycle::CancellationToken;

use crate::serve::ConnectionTracker;

pub(crate) struct Handoff {
    pub slot: String,
    pub state: PathBuf,
    mode: PathBuf,
    _slot_lock: File,
    workers: File,
    pub owner: CancellationToken,
    pub check: Option<Box<dyn Fn(bool) -> bool + Send + Sync>>,
}

fn open_lock(path: &Path) -> Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl Handoff {
    pub fn from_environment() -> Result<Option<Self>> {
        let Some(slot) = std::env::var_os("CPR_HANDOFF_SLOT") else {
            return Ok(None);
        };
        let slot = slot
            .to_str()
            .ok_or_else(|| Error::other("invalid handoff slot"))?;
        Self::open(
            slot,
            Path::new("/run/cpr-control"),
            Path::new("/run/cpr-state"),
        )
        .map(Some)
    }

    fn open(slot: &str, control: &Path, state: &Path) -> Result<Self> {
        if !matches!(slot, "a" | "b") {
            return Err(Error::other("invalid handoff slot"));
        }
        let slot_lock = open_lock(&state.join(format!("{slot}.lock")))?;
        slot_lock.try_lock().map_err(Error::other)?;
        let handoff = Self {
            slot: slot.to_owned(),
            state: state.to_owned(),
            mode: control.join(slot),
            _slot_lock: slot_lock,
            workers: open_lock(&state.join("workers.lock"))?,
            owner: CancellationToken::new(),
            check: None,
        };
        match std::fs::read_to_string(&handoff.mode)?.as_str() {
            "live" | "mirror" => {
                // Cold start: the store replays receipts before workers are constructed.
                if handoff.try_claim()? {
                    handoff.owner.cancel();
                }
            }
            "standby" | "accept" => (),
            _ => return Err(Error::other("slot is not eligible to start")),
        }
        Ok(handoff)
    }

    fn try_claim(&self) -> Result<bool> {
        match self.workers.try_lock() {
            Ok(()) => Ok(true),
            Err(std::fs::TryLockError::WouldBlock) => Ok(false),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    pub async fn supervise(
        &self,
        tracker: &ConnectionTracker,
        proxy: &crate::mihomo::ManagedMihomo,
    ) -> Result<()> {
        let status = self.state.join(format!("{}.status", self.slot));
        let pending = status.with_extension("pending");
        let mut previous = String::new();
        let mut frozen = None;
        let mut current = None;
        let mut claimed = self.owner.is_cancelled();
        let mut last_mode = String::new();
        loop {
            let mode = tokio::fs::read_to_string(&self.mode).await?;
            if mode == "live" && !claimed {
                claimed = self.try_claim()?;
            }
            let sharing = mode != "live" || !claimed;
            if current != Some(sharing) && mode != "finish" {
                if sharing && frozen.is_none() {
                    frozen = proxy.freeze_changes();
                }
                if (sharing && frozen.is_none())
                    || !self.check.as_ref().is_some_and(|check| check(sharing))
                {
                    // The old instance must stay online if a change is already in flight.
                    current = None;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                if !sharing {
                    frozen = None;
                    // Publish ownership only after pending charges have been imported.
                    self.owner.cancel();
                }
                current = Some(sharing);
            }
            if mode != last_mode {
                match mode.as_str() {
                    "live" | "accept" | "mirror" => tracker.resume(),
                    "retire" => tracker.retire_websockets(),
                    "standby" | "pause" => tracker.pause(),
                    "finish" => tracker.finish_handoff(),
                    _ => return Err(Error::other("unknown handoff mode")),
                }
                last_mode.clone_from(&mode);
            }
            let active = if mode == "pause" { tracker.active() } else { 0 };
            let next = format!("{mode}:{}:{active}", u8::from(self.owner.is_cancelled()));
            if next != previous {
                let mut file = File::create(&pending)?;
                file.write_all(next.as_bytes())?;
                std::fs::rename(&pending, &status)?;
                previous = next;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_cannot_steal_ownership_or_start_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(path.join("a"), "live").unwrap();
        std::fs::write(path.join("b"), "standby").unwrap();
        let a = Handoff::open("a", path, path).unwrap();
        assert!(a.owner.is_cancelled());
        let b = Handoff::open("b", path, path).unwrap();
        assert!(Handoff::open("b", path, path).is_err());
        assert!(!b.try_claim().unwrap());
        assert!(!b.owner.is_cancelled());
        drop(a);
        assert!(b.try_claim().unwrap());
        assert!(!b.owner.is_cancelled());
        std::fs::write(path.join("a"), "finish").unwrap();
        assert!(Handoff::open("a", path, path).is_err());
    }
}
