//! Loading of the metadata and thumbnail of a file to send as an attachment.

use gtk::prelude::*;
use matrix_sdk::attachment::{AttachmentInfo, BaseFileInfo, Thumbnail};

use crate::utils::media::{
    FileInfo,
    audio::load_audio_info,
    document::{PreviewSource, load_embedded_thumbnail, preview_from_sources},
    document_render::render_first_page,
    image::{ImageInfoLoader, ImagePreview},
    video::load_video_info,
};

/// Load the preview of the given file, if it is a document that has one.
///
/// The thumbnail embedded in the document is used if there is one, otherwise
/// the first page is rendered. This must only be used for a file that the user
/// is about to send.
///
/// Returns `None` immediately if the file is not a supported document. `widget`
/// is used to get the scale factor and renderer when generating the thumbnail.
pub(super) async fn load_document_preview(
    file: &gtk::gio::File,
    file_info: &FileInfo,
    widget: &impl IsA<gtk::Widget>,
) -> Option<(ImagePreview, PreviewSource)> {
    let path = file.path()?;
    let thumbnail = load_embedded_thumbnail(path.clone(), &file_info.mime).await;
    preview_from_sources(
        thumbnail,
        |bytes| ImagePreview::load(bytes, widget),
        render_first_page(path, &file_info.mime),
    )
    .await
}

/// Load the [`AttachmentInfo`] and the optional thumbnail of the given file.
///
/// The kind of info depends on the MIME type of the file. `widget` is used to
/// get the scale factor when generating thumbnails.
pub(super) async fn load_attachment_info(
    file: &gtk::gio::File,
    file_info: &FileInfo,
    widget: &impl IsA<gtk::Widget>,
) -> (AttachmentInfo, Option<Thumbnail>) {
    let size = file_info.size.map(Into::into);

    match file_info.mime.type_() {
        mime::IMAGE => {
            let (mut info, thumbnail) = ImageInfoLoader::from(file.clone())
                .load_info_and_thumbnail(file_info.size, widget)
                .await;
            info.size = size;

            (AttachmentInfo::Image(info), thumbnail)
        }
        mime::VIDEO => {
            let (mut info, thumbnail) = load_video_info(file, widget).await;
            info.size = size;
            (AttachmentInfo::Video(info), thumbnail)
        }
        mime::AUDIO => {
            let mut info = load_audio_info(file).await;
            info.size = size;
            (AttachmentInfo::Audio(info), None)
        }
        _ => (AttachmentInfo::File(BaseFileInfo { size }), None),
    }
}
