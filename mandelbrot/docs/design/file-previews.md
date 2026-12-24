# Previews of files

Status: receiving and sending are implemented
([#3288](https://github.com/tuna-os/gtk-office-suite/issues/3288)).

## Principle

The sender makes the preview and attaches it to the `m.file` event as
`info.thumbnail_url`, or `info.thumbnail_file` when it is encrypted. The receiver only shows that
image. Rendering a received document would run a complex parser on untrusted data, so Mandelbrot
does not do it. It may render a document that the user is about to send, in a sandbox of its own.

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

Decision: use the thumbnail inside the document first, and Mandelbrot's own `suite-convert`, in a
sandbox of its own, when there is none. Most DOCX, XLSX and PPTX files have no thumbnail. Do not
open the thumbnail cache.

## Sending: what is implemented

1. When the user picks a file, `load_document_preview` looks for a preview. The dialog is already
   open, **Cancel** works, and **Send** becomes available when the lookup has finished.
2. `utils/media/document.rs` reads the thumbnail inside the document on a separate thread, within the
   limits of `suite_common_core::zip_guard` (4 MiB for the thumbnail). It supports the text,
   spreadsheet and presentation formats of OpenDocument and Office Open XML, and their templates. It
   accepts only data that starts like a PNG or JPEG image.
3. If there is no thumbnail that can be decoded, `utils/media/document_render.rs` renders the first
   page. This covers DOCX, XLSX, PPTX, ODT, ODS and ODP, not templates.
4. `ImagePreview` decodes the image of either source with glycin and encodes it again as WebP. The
   bytes of the source are never uploaded as they are.
5. `AttachmentDialog` shows the decoded image, with the **Include Preview** switch, on by default,
   and says which source it comes from. The thumbnail that is sent was made from the image that is
   shown; the document is not read again for it.

The file is sent without a preview, as before, if neither source gives an image. An encrypted
document gets no preview and is not passed to the renderer: an OpenDocument file is encrypted if its
manifest says so, even if its thumbnail is not, and a password-protected Office Open XML file is an
OLE compound file. A file that cannot be read as a ZIP archive is not rendered either, because it is
not known whether it is encrypted.

Both helpers are only called for a file that the user is about to send. They must not be used for a
received document.

### The renderer's sandbox

The Flatpak contains `suite-convert`, built from this repository, without the thumbnailer entry.
Mandelbrot runs it as

```sh
flatpak-spawn --sandbox --no-network --watch-bus /app/bin/suite-convert \
    --from <format> --to png --page 1 --size 800 - -
```

The new sandbox has no network and none of the app's files. The document goes to it on stdin and the
image comes back on stdout, so no path is exposed, and the arguments contain nothing of the user's.
No permission was added. Outside Flatpak nothing is rendered: there is no unsandboxed fallback.

| Limit | Value |
|---|---|
| Size of the document | 20 MiB |
| Size of the image | 8 MiB |
| Time | 10 seconds |

The process is killed when it passes a limit and when the user cancels the dialog; `--watch-bus`
makes the portal kill the sandbox with it. A failure, a non-zero exit or output that is not a PNG
image only means that there is no preview.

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

PDFs and templates without an embedded thumbnail have no preview. This is possible later work,
outside [#3288](https://github.com/tuna-os/gtk-office-suite/issues/3288).

No test runs the renderer through the Flatpak portal; the tests use stand-in commands.
