//! Small independent intent file for the gap between a game-side build and its
//! ledger commit. The caller serializes execution with the game-mutation lock.
use crate::core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// This record survives process exit. A pending record is not proof that the
/// operation was accepted, and a missing job id is not proof it was rejected.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    pub plan: String,
    pub step: String,
    pub surface: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<crate::core::Json>,
}

pub struct StepJournal {
    path: PathBuf,
}

impl StepJournal {
    pub fn new(ledger: &Path, plan: &str, step: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update((plan.len() as u64).to_le_bytes());
        hash.update(plan.as_bytes());
        hash.update(step.as_bytes());
        Self {
            path: ledger
                .with_extension("intents")
                .join(format!("{:x}.json", hash.finalize())),
        }
    }

    /// Persist the intent before the first mutating game request. An existing
    /// intent, including an unreadable or interrupted write, blocks re-entry.
    pub fn begin(&self, intent: &Intent) -> Result<()> {
        let encoded = serde_json::to_vec(intent)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&self.path)
        {
            Ok(mut f) => {
                f.write_all(&encoded)?;
                f.sync_all()?;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(Error::Command(format!(
                    "计划 {} 的 {} 有未核对的施工意图；不要重复下发，请先核实游戏任务和账本",
                    intent.plan, intent.step
                )))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn pending(&self) -> Result<Option<Intent>> {
        match File::open(&self.path) {
            Ok(f) => Ok(Some(serde_json::from_reader(f)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Call only after the submitted game jobs and the plan step have been
    /// reconciled and committed, or cancellation is known to have been clean.
    /// Never clear just because a request timed out or returned a transport error.
    pub fn clear_after_reconciliation(&self) -> Result<()> {
        std::fs::remove_file(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopened_attempt_blocks_a_duplicate_until_reconciled() {
        let dir = std::env::temp_dir().join(format!("fai-intent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("nauvis.world.json");
        let intent = Intent {
            plan: "p9".into(),
            step: "s2".into(),
            surface: "nauvis".into(),
            mode: "character".into(),
            payload: None,
        };
        let j = StepJournal::new(&file, &intent.plan, &intent.step);
        assert!(j.pending().unwrap().is_none());
        j.begin(&intent).unwrap();
        let reopened = StepJournal::new(&file, &intent.plan, &intent.step);
        assert_eq!(reopened.pending().unwrap().unwrap(), intent);
        assert!(reopened.begin(&intent).is_err());
        assert!(StepJournal::new(&file, "p", "9s2")
            .pending()
            .unwrap()
            .is_none());
        reopened.clear_after_reconciliation().unwrap();
        j.begin(&intent).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_intent_does_not_authorize_a_resubmit() {
        let dir = std::env::temp_dir().join(format!("fai-intent-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("nauvis.world.json");
        let j = StepJournal::new(&file, "p9", "s2");
        std::fs::create_dir_all(j.path.parent().unwrap()).unwrap();
        std::fs::write(&j.path, b"{").unwrap();
        assert!(j.pending().is_err());
        assert!(j
            .begin(&Intent {
                plan: "p9".into(),
                step: "s2".into(),
                surface: "nauvis".into(),
                mode: "character".into(),
                payload: None,
            })
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
