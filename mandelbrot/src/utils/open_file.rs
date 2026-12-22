//! Open a received file in another application.
//!
//! The other application gets a read-only copy with the name of the file, in a
//! directory that only the user can read and that is cleared when the
//! application starts and quits. The name and the content come from whoever
//! sent the file, so neither is trusted.

use std::{
    fs, io,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use tracing::{debug, error, warn};

use crate::PROFILE;
#[cfg(target_os = "linux")]
use crate::spawn_tokio;

/// How long a copy is kept while the application runs.
const MAX_COPY_AGE: Duration = Duration::from_hours(24);

/// The maximum length of the name of a copy, in bytes.
///
/// File systems usually allow 255.
const MAX_NAME_LEN: usize = 200;

/// The extensions of files that can run code when they are opened with the
/// default application of the desktop: programs, scripts, packages, and office
/// documents with macros.
///
/// It includes the ones for Windows, as they can be opened with Wine.
const RISKY_EXTENSIONS: &[&str] = &[
    // Linux programs and packages.
    "appimage",
    "bin",
    "deb",
    "desktop",
    "elf",
    "flatpak",
    "flatpakref",
    "flatpakrepo",
    "out",
    "rpm",
    "run",
    "snap",
    "so",
    // Scripts.
    "bash",
    "command",
    "csh",
    "fish",
    "js",
    "ksh",
    "lua",
    "mjs",
    "php",
    "pl",
    "py",
    "pyc",
    "pyw",
    "pyz",
    "rb",
    "sh",
    "tcl",
    "zsh",
    // Java and Android.
    "apk",
    "jar",
    "jnlp",
    // Windows.
    "bat",
    "cmd",
    "com",
    "cpl",
    "dll",
    "exe",
    "hta",
    "jse",
    "lnk",
    "msc",
    "msi",
    "msix",
    "pif",
    "ps1",
    "psm1",
    "reg",
    "scr",
    "vbe",
    "vbs",
    "wsf",
    "wsh",
    // Office documents with macros.
    "docm",
    "dotm",
    "potm",
    "ppam",
    "ppsm",
    "pptm",
    "sldm",
    "xlam",
    "xlsb",
    "xlsm",
    "xltm",
];

/// The start of files that are programs or scripts, whatever their name is.
const RISKY_SIGNATURES: &[&[u8]] = &[
    // Linux program.
    b"\x7fELF",
    // Windows program.
    b"MZ",
    // Script.
    b"#!",
    // Application launcher.
    b"[Desktop Entry]",
];

/// Whether opening the file with the given name and content might run code.
fn is_risky(name: &str, data: &[u8]) -> bool {
    let has_risky_name = name
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .rsplit_once('.')
        .is_some_and(|(_, extension)| {
            RISKY_EXTENSIONS
                .iter()
                .any(|risky| risky.eq_ignore_ascii_case(extension.trim()))
        });

    has_risky_name
        || RISKY_SIGNATURES
            .iter()
            .any(|signature| data.starts_with(signature))
}

/// The name of the copy of a file with the given name.
///
/// The name can not contain a path, or be hidden, and it keeps its extension
/// because that is what usually selects the application.
fn copy_name(name: &str) -> String {
    let name = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let name = name.trim().trim_start_matches('.');

    if name.is_empty() {
        return "file".to_owned();
    }
    if name.len() <= MAX_NAME_LEN {
        return name.to_owned();
    }

    let (stem, extension) = name
        .rsplit_once('.')
        .filter(|(_, extension)| extension.len() <= 16)
        .map_or((name, String::new()), |(stem, extension)| {
            (stem, format!(".{extension}"))
        });
    let mut end = MAX_NAME_LEN - extension.len();
    while !stem.is_char_boundary(end.min(stem.len())) {
        end -= 1;
    }

    format!("{}{extension}", &stem[..end.min(stem.len())])
}

/// The directory of the copies.
///
/// In a Flatpak, this is the directory that has the same path inside and
/// outside of the sandbox. The document portal needs that to find the file.
fn copies_dir() -> PathBuf {
    copies_dir_in(
        &glib::user_runtime_dir(),
        std::env::var("FLATPAK_ID").ok().as_deref(),
        PROFILE.dir_name().as_ref(),
    )
}

fn copies_dir_in(runtime_dir: &Path, flatpak_id: Option<&str>, app_dir: &str) -> PathBuf {
    flatpak_id
        .map_or_else(
            || runtime_dir.join(app_dir),
            |id| runtime_dir.join("app").join(id),
        )
        .join("opened-files")
}

/// Write a read-only copy of a file into its own directory in `dir`.
fn write_copy(dir: &Path, name: &str, data: &[u8]) -> io::Result<PathBuf> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;

    // `tempfile` creates a directory that did not exist, so nobody else could have
    // prepared what is in it.
    let copy_dir = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(dir)?;
    let path = copy_dir.path().join(copy_name(name));

    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&path)?
        .write_all(data)?;

    // Do not remove the directory, the other application needs it.
    let _ = copy_dir.keep();

    Ok(path)
}

/// Remove the copies in `dir` that are older than the given age.
fn remove_copies_in(dir: &Path, min_age: Duration) {
    let Ok(entries) = fs::read_dir(dir) else {
        // There are no copies.
        return;
    };
    let now = SystemTime::now();

    for entry in entries.flatten() {
        let is_old = min_age.is_zero()
            || entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| now.duration_since(modified).is_ok_and(|age| age >= min_age));

        if is_old && let Err(error) = fs::remove_dir_all(entry.path()) {
            warn!("Could not remove the copy of an opened file: {error}");
        }
    }
}

/// Remove all the copies of opened files.
///
/// Must only be called when the application starts or quits.
pub(crate) fn remove_opened_files() {
    remove_copies_in(&copies_dir(), Duration::ZERO);
}

/// The outcome of opening a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenFileOutcome {
    /// The file was given to another application.
    Opened,
    /// The user cancelled it.
    Cancelled,
    /// It failed.
    Failed,
}

/// Open the file with the given name and content in the default application.
///
/// Asks for a confirmation first if this might run code.
pub(crate) async fn open_received_file(
    name: &str,
    data: Vec<u8>,
    parent: &impl IsA<gtk::Widget>,
) -> OpenFileOutcome {
    if is_risky(name, &data) && !confirm_risky_file(name, parent).await {
        return OpenFileOutcome::Cancelled;
    }

    let name = name.to_owned();
    let result = gio::spawn_blocking(move || {
        let dir = copies_dir();
        remove_copies_in(&dir, MAX_COPY_AGE);
        write_copy(&dir, &name, &data)
    })
    .await
    .expect("task was not aborted");

    match result {
        Ok(path) => launch(path).await,
        Err(error) => {
            error!("Could not write a copy of the file to open: {error}");
            OpenFileOutcome::Failed
        }
    }
}

/// Ask whether to open a file that might run code.
async fn confirm_risky_file(name: &str, parent: &impl IsA<gtk::Widget>) -> bool {
    let dialog = adw::AlertDialog::builder()
        .default_response("cancel")
        .close_response("cancel")
        .heading(gettext("Open Unsafe File?"))
        .body(crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "“{filename}” is a program or can contain one. It might harm your computer or access your files. Only open it if you expected it and trust the sender.",
            &[("filename", name)],
        ))
        .build();
    dialog.add_responses(&[
        ("cancel", &gettext("_Cancel")),
        ("open", &gettext("_Open Anyway")),
    ]);
    dialog.set_response_appearance("open", adw::ResponseAppearance::Destructive);

    dialog.choose_future(Some(parent)).await == "open"
}

/// Give the file at the given path to another application.
async fn launch(path: PathBuf) -> OpenFileOutcome {
    #[cfg(target_os = "linux")]
    let is_sandboxed = ashpd::is_sandboxed();
    #[cfg(not(target_os = "linux"))]
    let is_sandboxed = false;

    // Outside of the sandbox, this is what the file manager does. It fails if there
    // is no default application, and then the portal asks for one.
    if !is_sandboxed {
        let uri = gio::File::for_path(&path).uri();
        match gio::AppInfo::launch_default_for_uri_future(&uri, gio::AppLaunchContext::NONE).await {
            Ok(()) => return OpenFileOutcome::Opened,
            Err(error) => debug!("Could not open file directly: {error}"),
        }
    }

    #[cfg(target_os = "linux")]
    match launch_with_portal(path.clone(), false).await {
        // The default application might not have worked, let the user choose another.
        OpenFileOutcome::Failed => launch_with_portal(path, true).await,
        outcome => outcome,
    }
    #[cfg(not(target_os = "linux"))]
    OpenFileOutcome::Failed
}

/// Give the file at the given path to another application with the portal.
///
/// If `ask` is `true`, the user can choose the application.
#[cfg(target_os = "linux")]
async fn launch_with_portal(path: PathBuf, ask: bool) -> OpenFileOutcome {
    use ashpd::{
        Error,
        desktop::{ResponseError, open_uri::OpenFileRequest},
    };

    let handle = spawn_tokio!(async move {
        // The other application gets the same access as this descriptor.
        let file = fs::File::open(path)?;
        OpenFileRequest::default()
            .ask(ask)
            .writable(false)
            .send_file(&file)
            .await?
            .response()
    });

    match handle.await.expect("task was not aborted") {
        Ok(()) => OpenFileOutcome::Opened,
        Err(Error::Response(ResponseError::Cancelled)) => OpenFileOutcome::Cancelled,
        Err(error) => {
            warn!("Could not open file with the portal: {error}");
            OpenFileOutcome::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn programs_are_risky_by_name_or_content() {
        for (name, data) in [
            ("setup.exe", &b""[..]),
            ("Setup.EXE", b""),
            ("app.desktop", b""),
            ("install.sh ", b""),
            ("install.sh.", b""),
            ("report.pdf.js", b""),
            ("budget.xlsm", b""),
            ("letter.docm", b""),
            ("photo.jpg", b"\x7fELF\x02"),
            ("photo.jpg", b"MZ\x90"),
            ("notes", b"#!/bin/sh\n"),
            ("notes", b"[Desktop Entry]\nExec=true"),
        ] {
            assert!(is_risky(name, data), "{name}");
        }

        for (name, data) in [
            ("report.docx", &b"PK\x03\x04"[..]),
            ("budget.xlsx", b"PK\x03\x04"),
            ("slides.pptx", b"PK\x03\x04"),
            ("report.pdf", b"%PDF-1.7"),
            ("notes.txt", b"plain text"),
            ("sh", b"plain text"),
            ("", b""),
        ] {
            assert!(!is_risky(name, data), "{name}");
        }
    }

    #[test]
    fn a_copy_name_is_only_a_name() {
        assert_eq!(copy_name("Report 2026.docx"), "Report 2026.docx");
        assert_eq!(copy_name("Übersicht.xlsx"), "Übersicht.xlsx");
        assert_eq!(copy_name("../../.bashrc"), "_.._.bashrc");
        assert_eq!(copy_name("/etc/passwd"), "_etc_passwd");
        assert_eq!(copy_name(".hidden"), "hidden");
        assert_eq!(copy_name("a\nb.txt"), "a_b.txt");
        for name in ["", ".", "..", "  "] {
            assert_eq!(copy_name(name), "file");
        }
    }

    #[test]
    fn a_long_copy_name_keeps_its_extension() {
        let name = copy_name(&format!("{}.docx", "é".repeat(300)));
        assert!(name.len() <= MAX_NAME_LEN);
        assert!(name.ends_with("é.docx"));

        let name = copy_name(&"é".repeat(300));
        assert!(name.len() <= MAX_NAME_LEN);
    }

    #[test]
    fn copies_are_where_the_portal_finds_them() {
        assert_eq!(
            copies_dir_in(Path::new("/run/user/1000"), None, "mandelbrot"),
            Path::new("/run/user/1000/mandelbrot/opened-files")
        );
        assert_eq!(
            copies_dir_in(
                Path::new("/run/user/1000"),
                Some("org.tunaos.mandelbrot"),
                "mandelbrot"
            ),
            Path::new("/run/user/1000/app/org.tunaos.mandelbrot/opened-files")
        );
    }

    #[test]
    fn copies_are_private_and_removed() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("app").join("opened-files");

        let first = write_copy(&dir, "a.docx", b"one").unwrap();
        let second = write_copy(&dir, "a.docx", b"two").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.file_name().unwrap(), "a.docx");
        assert_eq!(fs::read(&first).unwrap(), b"one");
        assert_eq!(fs::read(&second).unwrap(), b"two");

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&first), 0o400);
        assert_eq!(mode(first.parent().unwrap()), 0o700);
        assert_eq!(mode(&dir), 0o700);

        // Recent copies are still used.
        remove_copies_in(&dir, MAX_COPY_AGE);
        assert!(first.exists());

        remove_copies_in(&dir, Duration::ZERO);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // Nothing to remove.
        remove_copies_in(&base.path().join("missing"), Duration::ZERO);
    }
}
