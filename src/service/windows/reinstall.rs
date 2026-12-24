//! Stage SSH identity before stopping the service. Both sides of every rename
//! stay in the protected data directory, including the rollback copies.
use super::install_cleanup::direct_entry;
use crate::service::{
    migrate_data_files_strict, paths_equivalent, InstallOptions, ServiceInstallState,
    DEFAULT_SERVICE_NAME,
};
use crate::account::AccountStore;
use std::{fs, io, path::{Path, PathBuf}};

const IDENTITY: [&str; 3] = ["account.conf", "hostkey_ed25519_openssh", "authorized_keys"];

fn regular(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() && direct_entry(&m) => Ok(true),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidInput,
            format!("Expected a regular SSH data file: {}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) struct Replacement {
    target: PathBuf,
    stage: PathBuf,
    previous: Vec<&'static str>,
    installed: Vec<&'static str>,
}

impl Replacement {
    // A removed SCM registration can leave the entire SSH identity behind.
    // Replace the data transactionally, without trying to delete a missing service.
    pub(crate) fn for_install(
        state: ServiceInstallState,
        opts: &InstallOptions,
        source: &Path,
        target: &Path,
    ) -> Result<Option<Self>, String> {
        if paths_equivalent(source, target) {
            return Ok(None);
        }
        match state {
            ServiceInstallState::ReinstallingManaged => Self::prepare(source, target).map(Some),
            ServiceInstallState::NotInstalled
            | ServiceInstallState::ReplacingOther
            | ServiceInstallState::MigratingCurrent
                if opts.data_dir.is_none()
                    && opts.service_name.eq_ignore_ascii_case(DEFAULT_SERVICE_NAME) =>
            {
                for name in IDENTITY {
                    if regular(&target.join(name)).map_err(|e| e.to_string())? {
                        return Self::prepare(source, target).map(Some);
                    }
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn prepare(source: &Path, target: &Path) -> Result<Self, String> {
        if paths_equivalent(source, target) {
            return Err("Reinstall requires a separate portable account directory".into());
        }
        for dir in [source, target] {
            let m = dir.symlink_metadata().map_err(|e| e.to_string())?;
            if !m.is_dir() || !direct_entry(&m) {
                return Err(format!("Invalid SSH data directory: {}", dir.display()));
            }
            for name in IDENTITY {
                regular(&dir.join(name)).map_err(|e| e.to_string())?;
            }
        }
        let stage = target.join(".ssh-reinstall");
        fs::create_dir(&stage).map_err(|e| format!("Cannot stage reinstall in {}: {e}", stage.display()))?;
        let tx = Self { target: target.to_owned(), stage, previous: vec![], installed: vec![] };
        migrate_data_files_strict(source, &tx.stage)?;
        let staged = AccountStore::new(Some(tx.stage.clone()))?;
        staged.load_account()?;
        staged.load_or_create_hostkey()?;
        Ok(tx)
    }

    pub(crate) fn apply(&mut self) -> io::Result<()> {
        for name in IDENTITY {
            let dst = self.target.join(name);
            if regular(&dst)? {
                fs::rename(&dst, self.stage.join(format!("old-{name}")))?;
                self.previous.push(name);
            }
            let src = self.stage.join(name);
            if regular(&src)? {
                fs::rename(src, dst)?;
                self.installed.push(name);
            }
        }
        Ok(())
    }

    pub(crate) fn rollback(&mut self) -> io::Result<()> {
        while let Some(&name) = self.installed.last() {
            fs::rename(self.target.join(name), self.stage.join(name))?;
            self.installed.pop();
        }
        while let Some(&name) = self.previous.last() {
            fs::rename(self.stage.join(format!("old-{name}")), self.target.join(name))?;
            self.previous.pop();
        }
        Ok(())
    }

    pub(crate) fn commit(mut self) -> io::Result<()> {
        // Commit before retiring backups. A cleanup failure must never revert
        // part of the identity while the new server is running.
        self.installed.clear();
        let old = std::mem::take(&mut self.previous);
        for name in old {
            fs::remove_file(self.stage.join(format!("old-{name}")))?;
        }
        Ok(())
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if let Err(e) = self.rollback() {
            eprintln!("SSH rollback failed, retained {}: {e}", self.stage.display());
            return;
        }
        for name in IDENTITY {
            let _ = fs::remove_file(self.stage.join(name));
        }
        if let Err(e) = fs::remove_dir(&self.stage) {
            eprintln!("Check reinstall directory {}: {e}", self.stage.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_service_with_old_programdata_uses_new_portable_identity() {
        let base = std::env::temp_dir().join(format!("dbw-stale-{}", rand::random::<u64>()));
        let src = base.join("portable");
        let dst = base.join("programdata");
        let old = AccountStore::new(Some(dst.clone())).unwrap();
        let new = AccountStore::new(Some(src.clone())).unwrap();
        let opts = InstallOptions {
            service_name: DEFAULT_SERVICE_NAME.into(),
            port: 22,
            bind_addr: "0.0.0.0".into(),
            data_dir: None,
            elevated_relaunch: false,
        };
        let plan = || Replacement::for_install(ServiceInstallState::NotInstalled, &opts, &src, &dst);
        assert!(plan().unwrap().is_none());
        old.write_account("user", "old-fixture").unwrap();
        old.load_or_create_hostkey().unwrap();
        fs::write(old.authorized_keys_path(), b"old public key").unwrap();
        fs::write(dst.join("service.log"), b"keep").unwrap();
        let previous = IDENTITY.map(|name| fs::read(dst.join(name)).unwrap());
        fs::write(new.account_path(), b"invalid").unwrap();
        assert!(plan().is_err());
        assert!(!dst.join(".ssh-reinstall").exists());

        new.write_account("user", "new-fixture").unwrap();
        let mut tx = plan().unwrap().unwrap();
        tx.apply().unwrap();
        assert_eq!(fs::read(old.account_path()).unwrap(), fs::read(new.account_path()).unwrap());
        assert!(!old.authorized_keys_path().exists());
        drop(tx); // Registration or startup failed.
        assert_eq!(previous, IDENTITY.map(|name| fs::read(dst.join(name)).unwrap()));

        let mut tx = plan().unwrap().unwrap();
        tx.apply().unwrap();
        tx.commit().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(rt.block_on(old.verify_password("user", "new-fixture")));
        assert!(!rt.block_on(old.verify_password("user", "old-fixture")));
        assert_ne!(fs::read(old.hostkey_path()).unwrap(), previous[1]);
        assert!(!old.authorized_keys_path().exists());
        assert!(!dst.join(".ssh-reinstall").exists());
        assert_eq!(fs::read(dst.join("service.log")).unwrap(), b"keep");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn stale_keys_alone_are_not_inherited_or_removed_from_explicit_stores() {
        let base = std::env::temp_dir().join(format!("dbw-keys-{}", rand::random::<u64>()));
        let src = base.join("portable");
        let dst = base.join("target");
        let new = AccountStore::new(Some(src.clone())).unwrap();
        new.write_account("new", "fixture").unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("authorized_keys"), b"old key").unwrap();
        let mut opts = InstallOptions {
            service_name: DEFAULT_SERVICE_NAME.into(),
            port: 22,
            bind_addr: "0.0.0.0".into(),
            data_dir: Some(dst.clone()),
            elevated_relaunch: false,
        };
        let state = ServiceInstallState::NotInstalled;
        assert!(Replacement::for_install(state, &opts, &src, &dst).unwrap().is_none());
        opts.data_dir = None;
        assert!(Replacement::for_install(state, &opts, &dst, &dst).unwrap().is_none());
        let mut tx = Replacement::for_install(state, &opts, &src, &dst).unwrap().unwrap();
        tx.apply().unwrap();
        tx.commit().unwrap();
        assert!(!dst.join("authorized_keys").exists());
        assert!(dst.join("account.conf").exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn interrupted_swap_restores_the_previous_password() {
        let base = std::env::temp_dir().join(format!("dbw-interrupt-{}", rand::random::<u64>()));
        let src = base.join("portable");
        let dst = base.join("installed");
        let old = AccountStore::new(Some(dst.clone())).unwrap();
        let new = AccountStore::new(Some(src.clone())).unwrap();
        old.write_account("same-user", "old-fixture").unwrap();
        new.write_account("same-user", "new-fixture").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut tx = Replacement::prepare(&src, &dst).unwrap();
        fs::create_dir(old.hostkey_path()).unwrap();
        assert!(tx.apply().is_err());
        tx.rollback().unwrap();
        drop(tx);
        assert!(runtime.block_on(old.verify_password("same-user", "old-fixture")));
        fs::remove_dir(old.hostkey_path()).unwrap();
        let mut tx = Replacement::prepare(&src, &dst).unwrap();
        tx.apply().unwrap();
        tx.commit().unwrap();
        assert!(runtime.block_on(old.verify_password("same-user", "new-fixture")));
        assert!(!runtime.block_on(old.verify_password("same-user", "old-fixture")));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn reinstall_replaces_ssh_identity_only_after_validation() {
        let base = std::env::temp_dir().join(format!("dbw-reinstall-{}", rand::random::<u64>()));
        let src = base.join("portable");
        let dst = base.join("installed");
        let old = AccountStore::new(Some(dst.clone())).unwrap();
        let new = AccountStore::new(Some(src.clone())).unwrap();
        old.write_account("before", "old-fixture").unwrap();
        old.load_or_create_hostkey().unwrap();
        let original = fs::read(old.hostkey_path()).unwrap();
        fs::write(old.authorized_keys_path(), b"old key").unwrap();
        fs::write(dst.join("notes"), b"user").unwrap();
        assert!(Replacement::prepare(&dst, &dst).is_err());
        fs::write(new.account_path(), b"invalid").unwrap();
        assert!(Replacement::prepare(&src, &dst).is_err());
        new.write_account("after", "new-fixture").unwrap();
        let mut tx = Replacement::prepare(&src, &dst).unwrap();
        assert_eq!(old.load_account().unwrap().username, "before");
        assert!(Replacement::prepare(&src, &dst).is_err());
        tx.apply().unwrap();
        assert!(!old.authorized_keys_path().exists());
        assert_ne!(fs::read(old.hostkey_path()).unwrap(), original);
        drop(tx); // Simulate SCM registration or startup failure.
        assert_eq!(old.load_account().unwrap().username, "before");
        assert_eq!(fs::read(old.hostkey_path()).unwrap(), original);
        assert_eq!(fs::read(old.authorized_keys_path()).unwrap(), b"old key");

        new.load_or_create_hostkey().unwrap();
        fs::write(new.authorized_keys_path(), b"new key").unwrap();
        let mut tx = Replacement::prepare(&src, &dst).unwrap();
        tx.apply().unwrap();
        tx.commit().unwrap();
        for name in IDENTITY {
            assert_eq!(fs::read(src.join(name)).unwrap(), fs::read(dst.join(name)).unwrap());
        }
        assert_eq!(old.load_account().unwrap().username, "after");
        assert_eq!(fs::read(dst.join("notes")).unwrap(), b"user");
        assert!(!dst.join(".ssh-reinstall").exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn replacing_other_and_migrating_replace_existing_programdata_identity() {
        for state in [
            ServiceInstallState::ReplacingOther,
            ServiceInstallState::MigratingCurrent,
        ] {
            let base = std::env::temp_dir().join(format!("dbw-replace-{}", rand::random::<u64>()));
            let src = base.join("portable");
            let dst = base.join("programdata");
            let old = AccountStore::new(Some(dst.clone())).unwrap();
            let new = AccountStore::new(Some(src.clone())).unwrap();
            old.write_account("olduser", "oldpass").unwrap();
            new.write_account("newuser", "newpass").unwrap();
            let opts = InstallOptions {
                service_name: DEFAULT_SERVICE_NAME.into(),
                port: 22,
                bind_addr: "0.0.0.0".into(),
                data_dir: None,
                elevated_relaunch: false,
            };
            let mut tx = Replacement::for_install(state, &opts, &src, &dst)
                .unwrap()
                .expect("expected transactional replacement");
            tx.apply().unwrap();
            tx.commit().unwrap();
            assert_eq!(old.load_account().unwrap().username, "newuser");
            assert!(!dst.join(".ssh-reinstall").exists());
            fs::remove_dir_all(base).unwrap();
        }
    }
}
