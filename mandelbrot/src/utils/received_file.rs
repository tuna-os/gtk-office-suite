//! Handing a received file to another app, without the GUI: which files need
//! a warning first, and the decrypted copy the other app is given.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Documents and media that open without a warning. Anything else gets one,
/// including the legacy and macro-enabled office formats, which can carry code.
const SAFE_EXTENSIONS: &[&str] = &[
    "docx", "xlsx", "pptx", "odt", "ods", "odp", "rtf", "pdf", "epub", "txt", "md", "csv", "png",
    "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "avif", "heic", "mp3", "ogg", "oga",
    "opus", "flac", "wav", "m4a", "mp4", "m4v", "webm", "mkv", "mov", "zip",
];

/// Office formats that are ZIP archives. Other content under these names could
/// be a flat XML document, whose macros are not looked for.
const ARCHIVE_EXTENSIONS: &[&str] = &["docx", "xlsx", "pptx", "odt", "ods", "odp"];

/// How a file that can run code starts: a script, an ELF binary, a Windows
/// executable, a legacy office document.
const CODE_MAGIC: &[&[u8]] = &[
    b"#!",
    b"\x7fELF",
    b"MZ",
    b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
];

/// Names of the archive members that hold macros or scripts: OOXML macros,
/// `OpenDocument` Basic macros, and `OpenDocument` scripts in other languages.
const MACRO_MEMBERS: &[&[u8]] = &[b"vbaProject.bin", b"Basic/script-lc.xml", b"Scripts/"];

/// Whether to warn before opening the file called `name` with content `data`.
pub(crate) fn needs_warning(name: &str, data: &[u8]) -> bool {
    let extension = Path::new(&file_name(name))
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_lowercase();
    let is_archive = data.starts_with(b"PK");

    !SAFE_EXTENSIONS.contains(&extension.as_str())
        || (!is_archive && ARCHIVE_EXTENSIONS.contains(&extension.as_str()))
        || CODE_MAGIC.iter().any(|magic| data.starts_with(magic))
        // Member names are stored as they are in a ZIP archive.
        || (is_archive
            && MACRO_MEMBERS
                .iter()
                .any(|member| data.windows(member.len()).any(|window| window == *member)))
}

/// `name` as a plain file name: no directories, hidden files, control, line
/// break or text direction characters, and short enough for the filesystem.
///
/// The sender chooses the name, so show it to the user only in this form.
pub(crate) fn file_name(name: &str) -> String {
    /// The longest name in bytes that common filesystems take.
    const MAX_LEN: usize = 255;

    let name: String = name
        .chars()
        .map(|c| match c {
            '/'
            | '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let name = name.trim_start_matches('.');

    if name.is_empty() {
        return "file".to_owned();
    }
    if name.len() <= MAX_LEN {
        return name.to_owned();
    }

    // Cut the stem, the extension decides which app opens the file.
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if name.len() - dot < 32 => name.split_at(dot),
        _ => (name, ""),
    };
    let mut end = MAX_LEN - extension.len();
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &stem[..end])
}

/// The directory that holds the decrypted copies.
///
/// In Flatpak, the portal can only hand out files at paths that the host
/// shares with the sandbox, and `$XDG_RUNTIME_DIR/app/$FLATPAK_ID` is one.
pub(crate) fn staging_root(flatpak_id: Option<&str>, runtime_dir: &Path, profile: &str) -> PathBuf {
    let mut root = runtime_dir.to_owned();
    match flatpak_id {
        Some(app_id) => root.extend(["app", app_id]),
        None => root.push(profile),
    }
    root.push("opened");
    root
}

/// Write a read-only copy of `data`, called `name`, in its own directory
/// under `root`.
pub(crate) fn stage(root: &Path, name: &str, data: &[u8]) -> io::Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(root)?;

    let dir = tempfile::Builder::new().tempdir_in(root)?;
    let path = dir.path().join(file_name(name));

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o400);
    options.open(&path)?.write_all(data)?;

    // Keep the directory, only now that the copy is complete.
    let _ = dir.keep();
    Ok(path)
}

/// Remove a copy made by [`stage`].
pub(crate) fn unstage(path: &Path) {
    if let Some(dir) = path.parent() {
        purge(dir);
    }
}

/// Remove all the copies under `root`.
pub(crate) fn purge(root: &Path) {
    if let Err(error) = fs::remove_dir_all(root)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!("Could not remove decrypted copies: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn documents_and_media_open_without_a_warning() {
        for name in [
            "a.docx", "B.XLSX", "c.pptx", "d.odt", "e.pdf", "f.txt", "g.png",
        ] {
            assert!(!needs_warning(name, b"PK\x03\x04 content"), "{name}");
        }
    }

    #[test]
    fn programs_scripts_and_unknown_files_need_a_warning() {
        for name in [
            "a.exe",
            "b.sh",
            "c.py",
            "d.desktop",
            "e.flatpakref",
            "f.jar",
            "g.docm",
            "h.xlsm",
            "i.pptm",
            "j.doc",
            "noextension",
            "k.pdf.exe",
            "l.exe.",
        ] {
            assert!(needs_warning(name, b"content"), "{name}");
        }
    }

    #[test]
    fn content_that_runs_needs_a_warning_whatever_the_name() {
        for data in [
            &b"#!/bin/sh\nrm -rf ~"[..],
            b"\x7fELF\x02\x01",
            b"MZ\x90\x00",
            b"PK\x03\x04..word/vbaProject.bin..",
            b"PK\x03\x04..Basic/script-lc.xml..",
            b"PK\x03\x04..Scripts/python/x.py..",
            b"PK\x03\x04..Scripts/beanshell/x.bsh..",
            b"PK\x03\x04..Scripts/javascript/x.js..",
            // A legacy office file, which can carry macros.
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        ] {
            for name in ["a.docx", "a.odt", "a.rtf"] {
                assert!(needs_warning(name, data), "{name} {data:?}");
            }
        }
    }

    #[test]
    fn an_office_file_that_is_not_an_archive_needs_a_warning() {
        // A flat XML document can hold macros under an office file name.
        for name in ["a.docx", "a.xlsx", "a.pptx", "a.odt", "a.ods", "a.odp"] {
            assert!(needs_warning(name, b"<?xml version=\"1.0\"?>"), "{name}");
        }
    }

    #[test]
    fn a_name_shown_to_the_user_cannot_disguise_itself() {
        assert_eq!(file_name("invoice\u{202e}xcod.exe"), "invoice_xcod.exe");
        for c in [
            '\n', '\r', '\u{85}', '\u{61c}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}',
            '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}',
        ] {
            assert_eq!(file_name(&format!("a{c}b.exe")), "a_b.exe", "{c:?}");
        }
    }

    #[test]
    fn the_copy_is_read_only_and_keeps_its_name() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().join("opened");

        let first = stage(&root, "Report.docx", b"one").unwrap();
        let second = stage(&root, "Report.docx", b"two").unwrap();

        assert_eq!(first.file_name().unwrap(), "Report.docx");
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), b"one");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&first), 0o400);
        assert_eq!(mode(&root), 0o700);
    }

    #[test]
    fn a_name_cannot_leave_its_directory() {
        let root = tempfile::tempdir().unwrap();
        let long = format!("{}.docx", "é".repeat(300));

        for name in [
            "../../evil.docx",
            "/etc/passwd",
            "..",
            "",
            "a\nb\u{202e}.docx",
            &long,
        ] {
            let path = stage(root.path(), name, b"x").unwrap();
            assert_eq!(
                path.parent().unwrap().parent().unwrap(),
                root.path(),
                "{name:?}"
            );
            let staged = path.file_name().unwrap().to_str().unwrap();
            assert!(!staged.chars().any(|c| c.is_control() || c == '\u{202e}'));
        }

        let path = stage(root.path(), &long, b"x").unwrap();
        assert_eq!(path.extension().unwrap(), "docx");
    }

    #[test]
    fn copies_are_removed() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().join("opened");
        let first = stage(&root, "a.docx", b"x").unwrap();
        let second = stage(&root, "b.docx", b"x").unwrap();

        unstage(&first);
        assert!(!first.parent().unwrap().exists());
        assert!(second.exists());

        purge(&root);
        assert!(!root.exists());
    }

    #[test]
    fn the_flatpak_copy_is_where_the_host_can_read_it() {
        let runtime = Path::new("/run/user/1000");
        assert_eq!(
            staging_root(Some("org.example.App"), runtime, "fractal"),
            Path::new("/run/user/1000/app/org.example.App/opened")
        );
        assert_eq!(
            staging_root(None, runtime, "fractal"),
            Path::new("/run/user/1000/fractal/opened")
        );
    }
}
