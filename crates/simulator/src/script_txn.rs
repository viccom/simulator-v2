//! Transactional script writes for configuration changes.
//!
//! A plant write and the `copy_script` file it references must succeed or fail
//! together. This helper backs up every file it overwrites, remembers every
//! file it creates, and restores the directory if the caller drops it without
//! committing (D94/C6).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct ScriptTxn {
    root: PathBuf,
    backups: BTreeMap<PathBuf, Option<Vec<u8>>>,
    committed: bool,
}

impl ScriptTxn {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            backups: BTreeMap::new(),
            committed: false,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Write `scripts_root/<name>`, refusing an existing target unless
    /// `overwrite` is true. The name is validated by the same rule as a plant's
    /// `script` field, so it cannot contain separators or `..`.
    pub fn write(&mut self, name: &str, bytes: &[u8], overwrite: bool) -> anyhow::Result<PathBuf> {
        sim_core::validate::validate_script_name(name, "/script")?;
        std::fs::create_dir_all(&self.root)?;
        let root = self.root.canonicalize()?;
        let target = root.join(name);
        if target.exists() && !overwrite {
            return Err(anyhow::anyhow!(
                "{} already exists; refusing to overwrite",
                target.display()
            ));
        }
        if !self.backups.contains_key(&target) {
            let previous = if target.exists() {
                Some(std::fs::read(&target)?)
            } else {
                None
            };
            self.backups.insert(target.clone(), previous);
        }
        let temp = root.join(format!(".{name}.tmp-{}", std::process::id()));
        std::fs::write(&temp, bytes)?;
        if let Err(error) = std::fs::rename(&temp, &target) {
            let _ = std::fs::remove_file(&temp);
            return Err(error.into());
        }
        Ok(target)
    }

    /// Keep the new files and discard the backups.
    pub fn commit(mut self) {
        self.committed = true;
    }

    /// Restore every touched file now. `Drop` calls this when `commit` was not
    /// reached, so an early `?` cannot leave a half-applied script set.
    pub fn rollback(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        for (path, previous) in std::mem::take(&mut self.backups) {
            let result = match previous {
                Some(bytes) => std::fs::write(&path, bytes),
                None => match std::fs::remove_file(&path) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(error),
                },
            };
            if let Err(error) = result {
                errors.push(format!("{}: {error}", path.display()));
            }
        }
        errors
    }
}

impl Drop for ScriptTxn {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.rollback();
        }
    }
}

/// The files a `copy_script` operation will touch, used for `used_by_*`
/// warnings before the transaction starts.
pub fn script_usage(name: &str) -> Vec<String> {
    let mut uses = Vec::new();
    let pointer = "/script";
    if sim_core::validate::validate_script_name(name, pointer).is_err() {
        return uses;
    }
    uses.push(name.to_string());
    uses
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "simulator-v2-script-txn-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_new_file_is_removed_when_the_transaction_drops() {
        let dir = dir("new");
        {
            let mut txn = ScriptTxn::new(&dir);
            txn.write("meter.lua", b"return 1\n", false).unwrap();
            assert!(dir.join("meter.lua").exists());
        }
        assert!(!dir.join("meter.lua").exists());
    }

    #[test]
    fn an_overwritten_file_is_restored_when_the_transaction_drops() {
        let dir = dir("overwrite");
        std::fs::write(dir.join("meter.lua"), b"old\n").unwrap();
        {
            let mut txn = ScriptTxn::new(&dir);
            txn.write("meter.lua", b"new\n", true).unwrap();
            assert_eq!(std::fs::read(dir.join("meter.lua")).unwrap(), b"new\n");
        }
        assert_eq!(std::fs::read(dir.join("meter.lua")).unwrap(), b"old\n");
    }

    #[test]
    fn commit_keeps_the_new_file_and_content() {
        let dir = dir("commit");
        let mut txn = ScriptTxn::new(&dir);
        txn.write("meter.lua", b"kept\n", false).unwrap();
        txn.commit();
        assert_eq!(std::fs::read(dir.join("meter.lua")).unwrap(), b"kept\n");
    }

    #[test]
    fn no_overwrite_and_path_traversal_are_refused() {
        let dir = dir("refuse");
        std::fs::write(dir.join("meter.lua"), b"old\n").unwrap();
        let mut txn = ScriptTxn::new(&dir);
        let error = txn.write("meter.lua", b"new\n", false).expect_err("exists");
        assert!(error.to_string().contains("already exists"));
        assert_eq!(std::fs::read(dir.join("meter.lua")).unwrap(), b"old\n");
        assert!(txn.write("../escape.lua", b"x", true).is_err());
    }
}
