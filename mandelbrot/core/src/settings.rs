//! What the user chose for this app. Kept when signing out.

use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::Paths;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether bridged chats carry their network's mark.
    pub network_badges: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            network_badges: true,
        }
    }
}

impl Paths {
    /// The saved settings, or the defaults.
    pub fn settings(&self) -> Settings {
        fs::read(self.data.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: Settings) -> io::Result<()> {
        fs::create_dir_all(&self.data)?;
        fs::write(
            self.data.join("settings.json"),
            serde_json::to_vec(&settings)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SecretStore;

    #[tokio::test]
    async fn settings_outlive_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            data: dir.path().join("data"),
            cache: dir.path().join("cache"),
            secrets: SecretStore::PlainFile,
        };
        assert!(paths.settings().network_badges);
        paths
            .save_settings(Settings {
                network_badges: false,
            })
            .unwrap();
        paths.clear().await.unwrap();
        assert!(!paths.settings().network_badges);
    }
}
