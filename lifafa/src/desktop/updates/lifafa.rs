//! Fork-only: which installs Lifafa offers updates for. It ships as a
//! Flatpak alone. The AppImage, RPM and DEB sources beside this file are
//! upstream's servers and repositories, so an update from them would
//! replace Lifafa with upstream's app.

use super::Install;

/// `install` when Lifafa has an update channel for it, which only the
/// Flatpak does.
pub(super) fn with_channel(install: Option<Install>) -> Option<Install> {
    install.filter(|i| *i == Install::Flatpak)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "LIFAFA_TEST_DETECT";

    /// What `Install::detect` answers in a process of its own, told by
    /// `HYLKI_UPDATES_AS` how it was installed: the answer is kept for the
    /// life of a process, and changing the environment of this one would
    /// race with the other tests.
    #[test]
    fn only_the_flatpak_is_offered_updates() {
        if std::env::var_os(CHILD).is_some() {
            println!("detected={:?};", Install::detect());
            return;
        }
        let name = std::thread::current().name().unwrap().to_string();
        for (kind, want) in [
            ("flatpak", "Some(Flatpak)"),
            ("appimage", "None"),
            ("rpm", "None"),
            ("deb", "None"),
        ] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("HYLKI_UPDATES_AS", kind)
                .env("HYLKI_UPDATES_BUNDLE", "/tmp/Hylki-x86_64.AppImage")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&out.stdout);
            assert!(out.contains(&format!("detected={want};")), "{kind}: {out}");
        }
    }
}
