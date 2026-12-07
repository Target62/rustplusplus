//! Where the rotating refresh token is kept between runs.
//!
//! * Windows (the product): Windows Credential Manager via the `keyring` crate (generic
//!   credential, target `CSL Capture/<api origin>`), encrypted with the user's DPAPI key.
//! * Other platforms are dev/CI only: a `0600` file in the app config dir. This is **not**
//!   a secure store and is never used on Windows.
//!
//! Access tokens are short-lived (15 min) and stay in memory only.

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
#[error("credential store: {0}")]
pub struct StoreError(pub String);

pub trait TokenStore: Send + Sync + 'static {
    fn load(&self) -> Result<Option<String>, StoreError>;
    fn save(&self, refresh_token: &str) -> Result<(), StoreError>;
    fn clear(&self) -> Result<(), StoreError>;
}

/// Platform store for this build.
pub fn platform_store(api_origin: &str, config_dir: PathBuf) -> Box<dyn TokenStore> {
    #[cfg(windows)]
    {
        let _ = config_dir;
        Box::new(CredentialManagerStore {
            service: format!("CSL Capture/{api_origin}"),
        })
    }
    #[cfg(not(windows))]
    {
        let safe: String = api_origin
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        Box::new(DevFileStore {
            path: config_dir.join(format!("dev-refresh-token-{safe}.txt")),
        })
    }
}

#[cfg(windows)]
pub struct CredentialManagerStore {
    service: String,
}

#[cfg(windows)]
impl CredentialManagerStore {
    fn entry(&self) -> Result<keyring::Entry, StoreError> {
        keyring::Entry::new(&self.service, "refresh_token").map_err(|e| StoreError(e.to_string()))
    }
}

#[cfg(windows)]
impl TokenStore for CredentialManagerStore {
    fn load(&self) -> Result<Option<String>, StoreError> {
        match self.entry()?.get_password() {
            Ok(t) => Ok(Some(t)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(StoreError(e.to_string())),
        }
    }
    fn save(&self, refresh_token: &str) -> Result<(), StoreError> {
        self.entry()?
            .set_password(refresh_token)
            .map_err(|e| StoreError(e.to_string()))
    }
    fn clear(&self) -> Result<(), StoreError> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(StoreError(e.to_string())),
        }
    }
}

/// DEV ONLY (non-Windows): plain file with owner-only permissions.
#[cfg(not(windows))]
pub struct DevFileStore {
    pub path: PathBuf,
}

#[cfg(not(windows))]
impl TokenStore for DevFileStore {
    fn load(&self) -> Result<Option<String>, StoreError> {
        match std::fs::read_to_string(&self.path) {
            Ok(t) if !t.trim().is_empty() => Ok(Some(t.trim().to_owned())),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StoreError(e.to_string())),
        }
    }
    fn save(&self, refresh_token: &str) -> Result<(), StoreError> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| StoreError(e.to_string()))?;
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&self.path)
            .map_err(|e| StoreError(e.to_string()))?;
        f.write_all(refresh_token.as_bytes())
            .map_err(|e| StoreError(e.to_string()))
    }
    fn clear(&self) -> Result<(), StoreError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(StoreError(e.to_string())),
        }
    }
}

/// In-memory store (tests).
#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore(pub std::sync::Mutex<Option<String>>);

#[cfg(test)]
impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<String>, StoreError> {
        Ok(self.0.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }
    fn save(&self, t: &str) -> Result<(), StoreError> {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(t.to_owned());
        Ok(())
    }
    fn clear(&self) -> Result<(), StoreError> {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
        Ok(())
    }
}

/// Shared in-memory store whose writes can be made to fail (tests: a broken OS credential
/// store). Clones share the state, so a test keeps a handle while `Auth` owns another.
#[cfg(test)]
#[derive(Default, Clone)]
pub struct FlakyStore {
    pub value: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    pub fail_saves: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub save_attempts: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

#[cfg(test)]
impl FlakyStore {
    pub fn stored(&self) -> Option<String> {
        self.value.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    pub fn set_failing(&self, failing: bool) {
        self.fail_saves
            .store(failing, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn attempts(&self) -> u32 {
        self.save_attempts.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
impl TokenStore for FlakyStore {
    fn load(&self) -> Result<Option<String>, StoreError> {
        Ok(self.stored())
    }
    fn save(&self, t: &str) -> Result<(), StoreError> {
        use std::sync::atomic::Ordering;
        self.save_attempts.fetch_add(1, Ordering::SeqCst);
        if self.fail_saves.load(Ordering::SeqCst) {
            return Err(StoreError(
                "Windows Credential Manager: access denied".into(),
            ));
        }
        *self.value.lock().unwrap_or_else(|p| p.into_inner()) = Some(t.to_owned());
        Ok(())
    }
    fn clear(&self) -> Result<(), StoreError> {
        *self.value.lock().unwrap_or_else(|p| p.into_inner()) = None;
        Ok(())
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn dev_file_store_round_trip_with_private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let s = platform_store("https://api.example.test", dir.path().to_path_buf());
        assert_eq!(s.load().unwrap(), None);
        s.save("r1").unwrap();
        assert_eq!(s.load().unwrap().as_deref(), Some("r1"));
        let file = std::fs::read_dir(dir.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        s.clear().unwrap();
        s.clear().unwrap();
        assert_eq!(s.load().unwrap(), None);
    }
}
