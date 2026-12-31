//! Where a front end keeps its own session, apart from every other client.
//!
//! Nothing here reads or writes the GTK app's data: the caller names a
//! directory of its own, and only `session.json`, `lock` and `matrix-store/`
//! inside it (and `matrix-store/` in the cache directory) are ever touched.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

/// Why stored data can't be used.
#[derive(Debug)]
pub enum StorageError {
    /// Another process has this data directory open.
    InUse,
    /// The file system said no.
    Io(io::Error),
    /// The session file is not one we wrote.
    Corrupt(serde_json::Error),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InUse => f.write_str("Another window is already using this account"),
            Self::Io(error) => write!(f, "Could not access the data directory: {error}"),
            Self::Corrupt(error) => write!(f, "The saved session is damaged: {error}"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<io::Error> for StorageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// The directories of one front end.
#[derive(Clone, Debug)]
pub struct Paths {
    /// Holds the session and the Matrix state and crypto stores.
    pub data: PathBuf,
    /// Holds what can be downloaded again.
    pub cache: PathBuf,
}

/// What is needed to restore a session.
///
/// It holds an access token and the store's passphrase, so it is only readable
/// by its owner. Moving these to the Secret Service, as the GTK app does, is a
/// condition for replacing that app (`docs/RUNE_PORT.md`).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct StoredSession {
    pub(crate) homeserver: String,
    pub(crate) passphrase: String,
    pub(crate) session: matrix_sdk::authentication::matrix::MatrixSession,
}

/// Holds the data directory for one process until dropped.
pub(crate) struct DataLock {
    _file: File,
}

impl Paths {
    fn session_file(&self) -> PathBuf {
        self.data.join("session.json")
    }

    pub(crate) fn store(&self) -> PathBuf {
        self.data.join("matrix-store")
    }

    pub(crate) fn cache_store(&self) -> PathBuf {
        self.cache.join("matrix-store")
    }

    /// Creates the data directory, private to its owner, and takes it.
    pub(crate) fn lock(&self) -> Result<DataLock, StorageError> {
        create_private_dir(&self.data)?;
        create_private_dir(&self.cache)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.data.join("lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(DataLock { _file: file }),
            Err(fs::TryLockError::WouldBlock) => Err(StorageError::InUse),
            Err(fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub(crate) fn load(&self) -> Result<Option<StoredSession>, StorageError> {
        match fs::read(self.session_file()) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(StorageError::Corrupt),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn save(&self, session: &StoredSession) -> Result<(), StorageError> {
        let new = self.data.join("session.json.new");
        let mut options = OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&new)?;
        file.write_all(&serde_json::to_vec(session).map_err(StorageError::Corrupt)?)?;
        file.sync_all()?;
        fs::rename(new, self.session_file())?;
        Ok(())
    }

    /// Forgets the session and everything stored for it.
    pub(crate) fn clear(&self) -> Result<(), StorageError> {
        // The session first: without it the stores are never opened again.
        remove(fs::remove_file(self.session_file()))?;
        remove(fs::remove_dir_all(self.store()))?;
        remove(fs::remove_dir_all(self.cache_store()))?;
        Ok(())
    }
}

fn remove(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn create_private_dir(path: &std::path::Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Whether a password may be sent to `url`: over HTTPS, or to this computer.
pub fn check_homeserver_url(url: &url::Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => match url.host() {
            Some(url::Host::Domain(domain)) => domain == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(dir: &tempfile::TempDir) -> Paths {
        Paths {
            data: dir.path().join("data"),
            cache: dir.path().join("cache"),
        }
    }

    fn session() -> StoredSession {
        serde_json::from_value(serde_json::json!({
            "homeserver": "https://matrix.example.org/",
            "passphrase": "not-a-real-passphrase",
            "session": {
                "user_id": "@wren:example.org",
                "device_id": "DEVICE",
                "access_token": "not-a-real-token",
            },
        }))
        .unwrap()
    }

    #[test]
    fn only_one_process_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let held = paths.lock().unwrap();
        assert!(matches!(paths.lock(), Err(StorageError::InUse)));
        drop(held);
        paths.lock().unwrap();
    }

    #[test]
    fn a_saved_session_comes_back_private_and_can_be_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let _lock = paths.lock().unwrap();
        assert!(paths.load().unwrap().is_none());
        paths.save(&session()).unwrap();
        let loaded = paths.load().unwrap().unwrap();
        assert_eq!(loaded.session.meta.user_id.as_str(), "@wren:example.org");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(paths.session_file()), 0o600);
            assert_eq!(mode(paths.data.clone()), 0o700);
        }
        fs::create_dir_all(paths.store()).unwrap();
        fs::write(paths.data.join("unrelated"), "kept").unwrap();
        paths.clear().unwrap();
        assert!(paths.load().unwrap().is_none());
        assert!(!paths.store().exists());
        assert!(paths.data.join("unrelated").exists());
    }

    #[test]
    fn passwords_only_go_over_https_or_to_this_computer() {
        let ok = |u: &str| check_homeserver_url(&url::Url::parse(u).unwrap());
        assert!(ok("https://matrix.example.org"));
        assert!(ok("http://localhost:8008"));
        assert!(ok("http://127.0.0.1:8008"));
        assert!(ok("http://[::1]:8008"));
        assert!(!ok("http://matrix.example.org"));
        assert!(!ok("http://localhost.example.org"));
        assert!(!ok("ftp://matrix.example.org"));
    }
}
