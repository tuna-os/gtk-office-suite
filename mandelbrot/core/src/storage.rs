//! Where a front end keeps its own session, apart from every other client.
//!
//! Nothing here reads or writes the GTK app's data: the caller names a
//! directory of its own, and only `session.json`, `secrets.json`, `lock` and
//! `matrix-store/` inside it (and `matrix-store/` in the cache directory) are
//! ever touched.
//!
//! The access token and the stores' passphrase go to the Secret Service (or,
//! in a sandbox, the keyring file the secret portal unlocks), never to
//! `session.json`. [`SecretStore::PlainFile`] is for tests.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::PathBuf,
};

use matrix_sdk::{SessionMeta, SessionTokens};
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
    /// The keyring couldn't be used.
    Keyring(oo7::Error),
    /// There is a session, but its secrets are gone from the keyring.
    SecretsMissing,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InUse => f.write_str("Another window is already using this account"),
            Self::Io(error) => write!(f, "Could not access the data directory: {error}"),
            Self::Corrupt(error) => write!(f, "The saved session is damaged: {error}"),
            Self::Keyring(error) => write!(f, "Could not use the system keyring: {error}"),
            Self::SecretsMissing => f.write_str("The keyring no longer has this account"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<oo7::Error> for StorageError {
    fn from(error: oo7::Error) -> Self {
        Self::Keyring(error)
    }
}

impl From<io::Error> for StorageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Where the access token and the stores' passphrase are kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecretStore {
    /// The system keyring. Nothing is stored if there is none.
    #[default]
    Keyring,
    /// A file only its owner can read. For tests and throwaway accounts.
    PlainFile,
}

/// The directories of one front end.
#[derive(Clone, Debug)]
pub struct Paths {
    /// Holds the session and the Matrix state and crypto stores.
    pub data: PathBuf,
    /// Holds what can be downloaded again.
    pub cache: PathBuf,
    /// Where secrets go.
    pub secrets: SecretStore,
}

/// What is needed to restore a session.
#[derive(Clone)]
pub(crate) struct StoredSession {
    pub(crate) public: PublicSession,
    pub(crate) secrets: Secrets,
}

/// The part of a session that is no secret, in `session.json`.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PublicSession {
    pub(crate) homeserver: String,
    #[serde(flatten)]
    pub(crate) meta: SessionMeta,
    /// Set for an OAuth session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) client_id: Option<String>,
}

/// The part that goes in the keyring.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Secrets {
    pub(crate) passphrase: String,
    #[serde(flatten)]
    pub(crate) tokens: SessionTokens,
}

/// The attribute that names our items in the keyring.
const SCHEMA: &str = "org.tunaos.mandelbrot.Rune";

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

    pub(crate) fn avatar_cache(&self) -> PathBuf {
        self.cache.join("avatars")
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

    fn secrets_file(&self) -> PathBuf {
        self.data.join("secrets.json")
    }

    /// Items are per data directory, so that accounts don't find each other's.
    fn attributes(&self) -> Vec<(&'static str, String)> {
        vec![
            ("xdg:schema", SCHEMA.to_owned()),
            ("data-dir", self.data.to_string_lossy().into_owned()),
        ]
    }

    async fn keyring(&self) -> Result<oo7::Keyring, StorageError> {
        let keyring = oo7::Keyring::new().await?;
        keyring.unlock().await?;
        Ok(keyring)
    }

    /// Fails if secrets can't be stored: asked before signing in, so that no
    /// device is made whose token would be lost.
    pub(crate) async fn check_secret_store(&self) -> Result<(), StorageError> {
        if self.secrets == SecretStore::Keyring {
            self.keyring().await?;
        }
        Ok(())
    }

    pub(crate) async fn load(&self) -> Result<Option<StoredSession>, StorageError> {
        let public = match fs::read(self.session_file()) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(StorageError::Corrupt)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let bytes = match self.secrets {
            SecretStore::PlainFile => fs::read(self.secrets_file())?,
            SecretStore::Keyring => {
                let keyring = self.keyring().await?;
                let items = keyring.search_items(&self.attributes()).await?;
                let item = items.first().ok_or(StorageError::SecretsMissing)?;
                item.unlock().await?;
                item.secret().await?.as_bytes().to_vec()
            }
        };
        let secrets = serde_json::from_slice(&bytes).map_err(StorageError::Corrupt)?;
        Ok(Some(StoredSession { public, secrets }))
    }

    pub(crate) async fn save(&self, session: &StoredSession) -> Result<(), StorageError> {
        let secrets = serde_json::to_vec(&session.secrets).map_err(StorageError::Corrupt)?;
        match self.secrets {
            SecretStore::PlainFile => write_private(&self.secrets_file(), &secrets)?,
            SecretStore::Keyring => {
                let keyring = self.keyring().await?;
                keyring
                    .create_item(
                        "Mandelbrot (Rune preview) session",
                        &self.attributes(),
                        oo7::Secret::text(String::from_utf8_lossy(&secrets)),
                        true,
                    )
                    .await?;
            }
        }
        let public = serde_json::to_vec(&session.public).map_err(StorageError::Corrupt)?;
        write_private(&self.session_file(), &public)?;
        Ok(())
    }

    /// Forgets the session and everything stored for it.
    pub(crate) async fn clear(&self) -> Result<(), StorageError> {
        // The session first: without it the stores are never opened again.
        let had_session = self.session_file().exists();
        remove(fs::remove_file(self.session_file()))?;
        remove(fs::remove_file(self.secrets_file()))?;
        remove(fs::remove_dir_all(self.store()))?;
        remove(fs::remove_dir_all(self.cache_store()))?;
        remove(fs::remove_dir_all(self.avatar_cache()))?;
        // A keyring that can't be reached only matters if something is in it.
        if self.secrets == SecretStore::Keyring {
            let deleted = async {
                let keyring = self.keyring().await?;
                keyring.delete(&self.attributes()).await?;
                Ok::<_, StorageError>(())
            };
            if let Err(error) = deleted.await
                && had_session
            {
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Replaces a file with one only its owner can read.
fn write_private(path: &std::path::Path, contents: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&new)?;
    file.write_all(contents)?;
    file.sync_all()?;
    fs::rename(new, path)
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
            secrets: SecretStore::PlainFile,
        }
    }

    fn session() -> StoredSession {
        StoredSession {
            public: serde_json::from_value(serde_json::json!({
                "homeserver": "https://matrix.example.org/",
                "user_id": "@wren:example.org",
                "device_id": "DEVICE",
            }))
            .unwrap(),
            secrets: serde_json::from_value(serde_json::json!({
                "passphrase": "not-a-real-passphrase",
                "access_token": "not-a-real-token",
            }))
            .unwrap(),
        }
    }

    /// Runs a future that only touches files.
    fn now<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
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
        assert!(now(paths.load()).unwrap().is_none());
        now(paths.save(&session())).unwrap();
        let loaded = now(paths.load()).unwrap().unwrap();
        assert_eq!(loaded.public.meta.user_id.as_str(), "@wren:example.org");
        assert_eq!(loaded.secrets.tokens.access_token, "not-a-real-token");
        let public = fs::read_to_string(paths.session_file()).unwrap();
        assert!(!public.contains("not-a-real"), "a secret in session.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(paths.session_file()), 0o600);
            assert_eq!(mode(paths.secrets_file()), 0o600);
            assert_eq!(mode(paths.data.clone()), 0o700);
        }
        fs::create_dir_all(paths.store()).unwrap();
        fs::write(paths.data.join("unrelated"), "kept").unwrap();
        now(paths.clear()).unwrap();
        assert!(now(paths.load()).unwrap().is_none());
        assert!(!paths.secrets_file().exists());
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
