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

/// Whether `install` can be asked for a newer build on demand. A Flatpak
/// cannot: upstream asks its own repository (`flatpak::remote_differs`),
/// which has no Lifafa in it, and Lifafa publishes none to ask instead. The
/// portal's monitor still watches the remote this copy was installed from.
pub(crate) fn can_check_now(install: &Install) -> bool {
    *install != Install::Flatpak
}

/// Whether the apt suites `channel_version` reads tell this app's versions.
/// They are Hylki's, so what the portal found keeps no version number, and
/// nothing asks Hylki's server for one.
pub(super) fn channel_is_ours() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lifafa has no repository of its own to ask, and the one in
    /// `flatpak.rs` is Hylki's: a check answers without going to it. A sync
    /// that drops the gate makes this reach for `/.flatpak-info` or the
    /// network, and fail.
    #[test]
    fn a_flatpak_check_never_asks_hylkis_repository() {
        assert_eq!(super::super::check(&Install::Flatpak), Ok(None));
    }

    const CHANNEL_CHILD: &str = "LIFAFA_TEST_CHANNEL";

    /// The portal's events look the version up in the apt suites, which are
    /// Hylki's. The look-up runs in a process of its own with a proxy of
    /// ours, which hears of any request whether or not there is a network.
    #[test]
    fn the_portals_update_never_asks_hylkis_server_for_a_version() {
        if std::env::var_os(CHANNEL_CHILD).is_some() {
            println!("version={:?};", super::super::newer_on_channel());
            return;
        }
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", proxy.local_addr().unwrap());
        proxy.set_nonblocking(true).unwrap();
        let name = std::thread::current().name().unwrap().to_string();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(CHANNEL_CHILD, "1")
            .env("ALL_PROXY", &address)
            .env("HTTPS_PROXY", &address)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.contains("version=None;"), "{out}");
        assert!(proxy.accept().is_err(), "the look-up made a request");
    }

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
