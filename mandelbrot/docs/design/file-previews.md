# Previews of files

Status: receiving is implemented; sending is not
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

What remains for the sending side:

* `load_attachment_info` returns no thumbnail for files that are not images or videos. Once it
  returns one, check that it is uploaded encrypted in an encrypted room.
* `AttachmentDialog` must show the preview before sending, since it reveals content of the document.
