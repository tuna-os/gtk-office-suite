//! Collection of methods for documents.

use std::{
    fs::File,
    io::{BufReader, Read, Seek},
    path::{Path, PathBuf},
};

use mime::Mime;
use suite_common_core::zip_guard::{BoundedArchive, PartError, ZipBudget, ZipLimits};
use tracing::{debug, warn};
use zip::ZipArchive;

use crate::RUNTIME;

/// The limits for reading the thumbnail embedded in a document.
///
/// A thumbnail is a small image, so these are a lot smaller than what is needed
/// to open the document.
const THUMBNAIL_ZIP_LIMITS: ZipLimits = ZipLimits {
    max_entries: 16_384,
    // 4 MiB.
    max_entry_bytes: 4 * 1024 * 1024,
    // The manifest and the thumbnail.
    max_total_bytes: 8 * 1024 * 1024,
};
/// The path of the manifest in an `OpenDocument` package.
const OPEN_DOCUMENT_MANIFEST: &str = "META-INF/manifest.xml";
/// The element that the manifest of an `OpenDocument` package contains for each
/// encrypted member.
const OPEN_DOCUMENT_ENCRYPTION_ELEMENT: &[u8] = b"encryption-data";
/// The signature at the start of a PNG image.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The signature at the start of a JPEG image.
const JPEG_SIGNATURE: &[u8] = b"\xff\xd8\xff";
/// The signature at the start of an OLE compound file, the container of a
/// password-protected Office Open XML document.
const COMPOUND_FILE_SIGNATURE: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";

/// The kind of package of an office document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocumentPackage {
    /// `OpenDocument`.
    OpenDocument,
    /// Office Open XML.
    OfficeOpenXml,
}

impl DocumentPackage {
    /// The kind of package for the given MIME type.
    ///
    /// Returns `None` if this is not a supported document.
    fn from_mime(mime: &Mime) -> Option<Self> {
        match mime.essence_str() {
            "application/vnd.oasis.opendocument.text"
            | "application/vnd.oasis.opendocument.text-template"
            | "application/vnd.oasis.opendocument.spreadsheet"
            | "application/vnd.oasis.opendocument.spreadsheet-template"
            | "application/vnd.oasis.opendocument.presentation"
            | "application/vnd.oasis.opendocument.presentation-template" => {
                Some(Self::OpenDocument)
            }
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.template"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.template"
            | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            | "application/vnd.openxmlformats-officedocument.presentationml.template" => {
                Some(Self::OfficeOpenXml)
            }
            _ => None,
        }
    }

    /// The paths where the thumbnail can be in this package.
    fn thumbnail_members(self) -> &'static [&'static str] {
        match self {
            Self::OpenDocument => &["Thumbnails/thumbnail.png"],
            Self::OfficeOpenXml => &[
                "docProps/thumbnail.jpeg",
                "docProps/thumbnail.jpg",
                "docProps/thumbnail.png",
            ],
        }
    }

    /// Read the thumbnail in the given package.
    ///
    /// Returns an error if we could not tell whether the document is encrypted.
    fn read_thumbnail(self, mut reader: impl Read + Seek) -> Result<EmbeddedThumbnail, String> {
        let mut signature = Vec::new();
        (&mut reader)
            .take(COMPOUND_FILE_SIGNATURE.len() as u64)
            .read_to_end(&mut signature)
            .map_err(|error| error.to_string())?;
        if self == Self::OfficeOpenXml && signature == COMPOUND_FILE_SIGNATURE {
            return Ok(EmbeddedThumbnail::Encrypted);
        }
        reader.rewind().map_err(|error| error.to_string())?;

        let mut archive = ZipArchive::new(reader).map_err(|error| error.to_string())?;
        let mut budget = ZipBudget::new(THUMBNAIL_ZIP_LIMITS);
        budget.check_entry_count(archive.len())?;

        // A thumbnail that is not encrypted would reveal the content of an encrypted
        // document.
        if self == Self::OpenDocument {
            match archive.part_to_bytes(OPEN_DOCUMENT_MANIFEST, &mut budget) {
                Ok(manifest) => {
                    if manifest
                        .windows(OPEN_DOCUMENT_ENCRYPTION_ELEMENT.len())
                        .any(|window| window == OPEN_DOCUMENT_ENCRYPTION_ELEMENT)
                    {
                        return Ok(EmbeddedThumbnail::Encrypted);
                    }
                }
                Err(PartError::Missing) => {}
                Err(error) => return Err(error.into()),
            }
        }

        for name in self.thumbnail_members() {
            match archive.part_to_bytes(name, &mut budget) {
                Ok(bytes) => {
                    let is_supported =
                        bytes.starts_with(PNG_SIGNATURE) || bytes.starts_with(JPEG_SIGNATURE);
                    return Ok(if is_supported {
                        EmbeddedThumbnail::Image(bytes)
                    } else {
                        EmbeddedThumbnail::Missing
                    });
                }
                Err(PartError::Missing) => {}
                Err(error) => {
                    // The document is fine, only its thumbnail cannot be used.
                    debug!(
                        "Could not read thumbnail of document: {}",
                        String::from(error)
                    );
                    break;
                }
            }
        }

        Ok(EmbeddedThumbnail::Missing)
    }
}

/// The result of looking for the thumbnail embedded in a document.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EmbeddedThumbnail {
    /// The thumbnail. The bytes are not decoded, they only start like a PNG or
    /// JPEG image.
    Image(Vec<u8>),
    /// The document is not encrypted, and has no thumbnail that we can use.
    Missing,
    /// The document is encrypted.
    Encrypted,
    /// This is not a supported document, or it could not be read, so we do not
    /// know whether it is encrypted.
    Unavailable,
}

/// Where the preview of a document comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewSource {
    /// The thumbnail embedded in the document.
    Embedded,
    /// The first page, rendered by us.
    Rendered,
}

/// Get the preview of a document from the first source that has one.
///
/// The embedded thumbnail comes first. `render` is only polled if the document
/// is not encrypted and has no thumbnail that `decode` accepts.
pub(crate) async fn preview_from_sources<T, D: Future<Output = Option<T>>>(
    thumbnail: EmbeddedThumbnail,
    decode: impl Fn(Vec<u8>) -> D,
    render: impl Future<Output = Option<Vec<u8>>>,
) -> Option<(T, PreviewSource)> {
    match thumbnail {
        EmbeddedThumbnail::Image(bytes) => {
            if let Some(preview) = decode(bytes).await {
                return Some((preview, PreviewSource::Embedded));
            }
        }
        EmbeddedThumbnail::Missing => {}
        EmbeddedThumbnail::Encrypted | EmbeddedThumbnail::Unavailable => return None,
    }

    let preview = decode(render.await?).await?;
    Some((preview, PreviewSource::Rendered))
}

/// Load the thumbnail embedded in the document at the given path.
///
/// This must only be used for a file that the user is about to send, never for
/// a document that was received.
pub(crate) async fn load_embedded_thumbnail(path: PathBuf, mime: &Mime) -> EmbeddedThumbnail {
    let Some(package) = DocumentPackage::from_mime(mime) else {
        return EmbeddedThumbnail::Unavailable;
    };

    // Reading the file blocks, so use a separate thread.
    RUNTIME
        .spawn_blocking(move || read_embedded_thumbnail(package, &path))
        .await
        .inspect_err(|error| warn!("Could not read thumbnail of document: {error}"))
        .unwrap_or(EmbeddedThumbnail::Unavailable)
}

/// Read the thumbnail embedded in the document at the given path.
fn read_embedded_thumbnail(package: DocumentPackage, path: &Path) -> EmbeddedThumbnail {
    File::open(path)
        .map_err(|error| error.to_string())
        .and_then(|file| package.read_thumbnail(BufReader::new(file)))
        // The error is not logged as a warning because it is expected for some files, like
        // documents that are not valid ZIP archives.
        .inspect_err(|error| debug!("Could not read thumbnail of document: {error}"))
        .unwrap_or(EmbeddedThumbnail::Unavailable)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::*;

    const ODT: &str = "application/vnd.oasis.opendocument.text";
    const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0image";

    /// Construct a ZIP archive with the given members.
    fn package(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));

        for (name, data) in members {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }

        writer.finish().unwrap().into_inner()
    }

    /// Load the thumbnail of a file with the given content and MIME type.
    fn thumbnail(content: &[u8], mime: &str) -> Option<Vec<u8>> {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(content).unwrap();

        match lookup(file.path(), mime) {
            EmbeddedThumbnail::Image(bytes) => Some(bytes),
            _ => None,
        }
    }

    fn lookup(path: &Path, mime: &str) -> EmbeddedThumbnail {
        RUNTIME.block_on(load_embedded_thumbnail(
            path.to_owned(),
            &mime.parse().unwrap(),
        ))
    }

    /// The result of the lookup in a file with the given content and MIME type.
    fn lookup_content(content: &[u8], mime: &str) -> EmbeddedThumbnail {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(content).unwrap();
        lookup(file.path(), mime)
    }

    /// Choose a preview, and tell whether the renderer was called.
    fn choose(thumbnail: EmbeddedThumbnail) -> (Option<(Vec<u8>, PreviewSource)>, bool) {
        let mut rendered = false;
        let preview = RUNTIME.block_on(preview_from_sources(
            thumbnail,
            |bytes| async move { (bytes != b"broken").then_some(bytes) },
            async {
                rendered = true;
                Some(b"page".to_vec())
            },
        ));
        (preview, rendered)
    }

    #[test]
    fn encrypted_document_is_not_rendered() {
        let odt = package(&[(
            OPEN_DOCUMENT_MANIFEST,
            b"<manifest:file-entry><manifest:encryption-data/></manifest:file-entry>",
        )]);
        assert_eq!(lookup_content(&odt, ODT), EmbeddedThumbnail::Encrypted);

        // A password-protected Office Open XML document is an OLE compound file.
        let docx = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1encrypted";
        assert_eq!(lookup_content(docx, DOCX), EmbeddedThumbnail::Encrypted);

        for thumbnail in [EmbeddedThumbnail::Encrypted, EmbeddedThumbnail::Unavailable] {
            assert_eq!(choose(thumbnail), (None, false));
        }
    }

    #[test]
    fn renderer_is_the_fallback() {
        let content = package(&[("content.xml", b"<office:document-content/>")]);
        assert_eq!(lookup_content(&content, ODT), EmbeddedThumbnail::Missing);
        assert_eq!(
            lookup_content(b"not a ZIP", DOCX),
            EmbeddedThumbnail::Unavailable
        );

        let page = Some((b"page".to_vec(), PreviewSource::Rendered));
        assert_eq!(choose(EmbeddedThumbnail::Missing), (page.clone(), true));
        // A thumbnail that cannot be decoded.
        assert_eq!(
            choose(EmbeddedThumbnail::Image(b"broken".to_vec())),
            (page, true)
        );
        assert_eq!(
            choose(EmbeddedThumbnail::Image(b"image".to_vec())),
            (Some((b"image".to_vec(), PreviewSource::Embedded)), false)
        );
    }

    #[test]
    fn unusable_thumbnail_is_rendered_instead() {
        let mut image = PNG.to_vec();
        image.resize(
            usize::try_from(THUMBNAIL_ZIP_LIMITS.max_entry_bytes).unwrap() + 1,
            0,
        );
        let content = package(&[("Thumbnails/thumbnail.png", &image)]);

        assert_eq!(lookup_content(&content, ODT), EmbeddedThumbnail::Missing);
    }

    #[test]
    fn open_document_thumbnail() {
        let content = package(&[
            ("content.xml", b"<office:document-content/>"),
            (OPEN_DOCUMENT_MANIFEST, b"<manifest:manifest/>"),
            ("Thumbnails/thumbnail.png", PNG),
        ]);

        for kind in ["text", "spreadsheet", "presentation"] {
            for suffix in ["", "-template"] {
                let mime = format!("application/vnd.oasis.opendocument.{kind}{suffix}");
                assert_eq!(thumbnail(&content, &mime).as_deref(), Some(PNG), "{mime}");
            }
        }
    }

    #[test]
    fn office_open_xml_thumbnail() {
        for (name, image) in [
            ("docProps/thumbnail.jpeg", JPEG),
            ("docProps/thumbnail.jpg", JPEG),
            ("docProps/thumbnail.png", PNG),
        ] {
            let content = package(&[("word/document.xml", b"<w:document/>"), (name, image)]);

            for kind in [
                "wordprocessingml.document",
                "wordprocessingml.template",
                "spreadsheetml.sheet",
                "spreadsheetml.template",
                "presentationml.presentation",
                "presentationml.template",
            ] {
                let mime = format!("application/vnd.openxmlformats-officedocument.{kind}");
                assert_eq!(
                    thumbnail(&content, &mime).as_deref(),
                    Some(image),
                    "{name} {mime}"
                );
            }
        }
    }

    #[test]
    fn no_thumbnail() {
        let content = package(&[("content.xml", b"<office:document-content/>")]);

        assert_eq!(thumbnail(&content, ODT), None);
        assert_eq!(thumbnail(&content, DOCX), None);
    }

    #[test]
    fn not_a_zip() {
        assert_eq!(thumbnail(b"This is not a ZIP archive", ODT), None);
        assert_eq!(thumbnail(b"", DOCX), None);

        // A ZIP archive that is cut short.
        let content = package(&[("Thumbnails/thumbnail.png", PNG)]);
        assert_eq!(thumbnail(&content[..content.len() / 2], ODT), None);
    }

    #[test]
    fn thumbnail_size_limit() {
        let limit = usize::try_from(THUMBNAIL_ZIP_LIMITS.max_entry_bytes).unwrap();
        let mut image = PNG.to_vec();

        image.resize(limit, 0);
        let content = package(&[("Thumbnails/thumbnail.png", &image)]);
        assert_eq!(thumbnail(&content, ODT).map(|t| t.len()), Some(limit));

        image.push(0);
        let content = package(&[("Thumbnails/thumbnail.png", &image)]);
        assert_eq!(thumbnail(&content, ODT), None);
    }

    #[test]
    fn encrypted_open_document() {
        // Even if the thumbnail itself is not encrypted, it would reveal the document.
        let content = package(&[
            (
                OPEN_DOCUMENT_MANIFEST,
                b"<manifest:file-entry><manifest:encryption-data/></manifest:file-entry>",
            ),
            ("Thumbnails/thumbnail.png", PNG),
        ]);

        assert_eq!(thumbnail(&content, ODT), None);
    }

    #[test]
    fn unsupported_image_format() {
        // The signature of a placeable WMF.
        let content = package(&[("docProps/thumbnail.jpeg", b"\xd7\xcd\xc6\x9aimage")]);
        assert_eq!(thumbnail(&content, DOCX), None);

        let content = package(&[("docProps/thumbnail.emf", b"\x01\0\0\0image")]);
        assert_eq!(thumbnail(&content, DOCX), None);
    }

    #[test]
    fn not_a_document() {
        let content = package(&[
            ("Thumbnails/thumbnail.png", PNG),
            ("docProps/thumbnail.jpeg", JPEG),
        ]);

        for mime in ["application/zip", "application/pdf", "image/png"] {
            assert_eq!(thumbnail(&content, mime), None, "{mime}");
        }
    }
}
