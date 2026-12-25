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

/// How a program starts: a script, an ELF binary, a Windows executable.
const PROGRAM_MAGIC: &[&[u8]] = &[b"#!", b"\x7fELF", b"MZ"];

/// Names of the archive members that hold macros, in OOXML and OpenDocument.
const MACRO_MEMBERS: &[&[u8]] = &[b"vbaProject.bin", b"Basic/script-lc.xml"];

/// Whether to warn before opening the file called `name` with content `data`.
pub(crate) fn needs_warning(name: &str, data: &[u8]) -> bool {
    let safe_name = Path::new(&file_name(name))
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| SAFE_EXTENSIONS.contains(&extension.to_lowercase().as_str()));

    !safe_name
        || PROGRAM_MAGIC.iter().any(|magic| data.starts_with(magic))
        // Member names are stored as they are in a ZIP archive.
        || (data.starts_with(b"PK")
            && MACRO_MEMBERS
                .iter()
                .any(|member| data.windows(member.len()).any(|window| window == *member)))
}

/// `name` as a plain file name: no directories, hidden files, control or
/// text direction characters, and short enough for the filesystem.
fn file_name(name: &str) -> String {
    /// The longest name in bytes that common filesystems take.
    const MAX_LEN: usize = 255;

    let name: String = name
        .chars()
        .map(|c| match c {
            '/' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                '_'
            }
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
        ] {
            assert!(needs_warning("a.docx", data), "{data:?}");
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
