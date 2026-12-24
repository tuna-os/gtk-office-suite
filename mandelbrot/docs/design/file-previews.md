# Previews of files

Status: receiving is implemented; sending is implemented for documents that contain a thumbnail
([#3288](https://github.com/tuna-os/gtk-office-suite/issues/3288)).

## Principle

The sender makes the preview and attaches it to the `m.file` event as
`info.thumbnail_url`, or `info.thumbnail_file` when it is encrypted. The receiver only shows that
image. Rendering a received document would run a complex parser on untrusted data, so Mandelbrot
does not do it.

## Receiving

`FileMessageExt::thumbnail_source` picks the image from the event, and `MessageFile` downloads it
through `ThumbnailDownloader`, like every other image. The row shows only the name of the file when:

* the event has no thumbnail, or names the document itself as its thumbnail;
* **Media Previews** hides media in this room;
* the row is compact, for example in a reply;
* the thumbnail could not be loaded.

## Sending: where the first page can come from

The Flatpak has no filesystem access. A file to send arrives through the file chooser portal, as a
path of the document portal. These are the ways to get an image of its first page:

| Source | Needs | Limits |
|---|---|---|
| The thumbnail inside the document: `Thumbnails/thumbnail.png` (OpenDocument), `docProps/thumbnail.jpeg` (Office Open XML) | Reading one ZIP entry; no permission | Optional: LibreOffice writes one in an ODT and none in a DOCX. PDF has no equivalent in common use. It can be older than the content if another program edited the file. |
| The desktop's thumbnail cache | `--filesystem=xdg-cache/thumbnails:ro` | Exposes the thumbnails of all the user's files to an app with network access. The cache is keyed by the host's URI, so GIO's `thumbnail::path` does not find it for a portal path; the `user.document-portal.host-path` attribute gives the host path. Holds only what a file manager already showed. |
| A thumbnail portal | None exists in xdg-desktop-portal | |
| `suite-convert` in Mandelbrot's Flatpak | Another binary in the bundle | Works for every format the suite opens. Runs on the user's own file, but that file may have come from someone else, so it needs a sandbox of its own. |

Recommendation: start with the thumbnail inside the document. It needs no permission and no
renderer. Add `suite-convert` later if too many files have none. Do not open the thumbnail cache.

## Sending: what is implemented

The thumbnail inside the document is attached to the event. No renderer and no permission were
added.

1. When the user picks a file, `load_document_preview` looks for the thumbnail. The dialog is already
   open, **Cancel** works, and **Send** becomes available when the lookup has finished.
2. `utils/media/document.rs` reads the ZIP member on a separate thread, within the limits of
   `suite_common_core::zip_guard` (4 MiB for the thumbnail). It supports the text, spreadsheet and
   presentation formats of OpenDocument and Office Open XML, and their templates. It accepts only
   data that starts like a PNG or JPEG image.
3. `ImagePreview` decodes the image with glycin and encodes it again as WebP. The embedded bytes are
   never uploaded as they are.
4. `AttachmentDialog` shows the decoded image, with the **Include Preview** switch, on by default.
   The thumbnail that is sent was made from the image that is shown; the document is not read again
   for it.

The file is sent without a preview, as before, if the document has no thumbnail, is encrypted, is
not a valid ZIP archive, or has a thumbnail that is too large or cannot be decoded. An OpenDocument
file is encrypted if its manifest says so, even if its thumbnail is not.

The helper is only called for a file that the user is about to send. It must not be used for a
received document.

### Encryption

Mandelbrot has no upload or encryption code of its own for this. Read in the locked version,
matrix-sdk 0.20.1:

* `Room::make_attachment_type` puts the thumbnail in the `info` of the `m.file` event.
* The send queue uploads the thumbnail as a `QueuedRequestKind::MediaUpload` of its own, before the
  file (`src/send_queue/upload.rs`). Every such request goes through `upload_encrypted_file` when the
  room is encrypted (`src/send_queue/mod.rs`), so the source is a `MediaSource::Encrypted`.
* `update_media_msgtype_after_upload` then sets that source as the `thumbnail_source` of the file,
  which is serialized as `info.thumbnail_file`.

No test covers this in Mandelbrot: it would need the SDK's mock homeserver, which is not a
dependency.

## What remains

* Documents without an embedded thumbnail, such as a DOCX from LibreOffice, and PDFs have no preview.
  The open question is whether to add a sandboxed `suite-convert` for them.
