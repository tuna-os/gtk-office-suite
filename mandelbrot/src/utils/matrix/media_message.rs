use std::path::PathBuf;

use adw::prelude::{AlertDialogExt, AlertDialogExtManual};
use gettextrs::gettext;
use gtk::{gio, glib, prelude::*};
use mandelbrot_bridges::floe;
use matrix_sdk::{
    Client, Media,
    media::{MediaFormat, MediaRequestParameters},
};
use ruma::{
    MxcUri,
    events::{
        room::{
            MediaSource as CommonMediaSource,
            message::{
                AudioMessageEventContent, FileMessageEventContent, FormattedBody,
                ImageMessageEventContent, MessageType, VideoMessageEventContent,
            },
        },
        sticker::StickerEventContent,
    },
};
use tracing::{debug, error};

use crate::{
    PROFILE,
    components::ContentType,
    gettext_f,
    prelude::*,
    spawn_tokio, toast,
    utils::{
        File,
        media::{
            FrameDimensions, MediaFileError,
            audio::normalize_waveform,
            image::{
                Blurhash, Image, ImageError, ImageRequestPriority, ImageSource,
                ThumbnailDownloader, ThumbnailSettings,
            },
        },
        received_file, save_data_to_tmp_file,
    },
};

/// Get the filename of a media message.
macro_rules! filename {
    ($message:ident, $mime_fallback:expr) => {{
        let mut filename = $message.filename().to_owned();
        filename.clean_string();

        if filename.is_empty() {
            let mimetype = $message
                .info
                .as_ref()
                .and_then(|info| info.mimetype.as_deref());

            $crate::utils::media::filename_for_mime(mimetype, $mime_fallback)
        } else {
            filename
        }
    }};
}

/// Download the media of a request, using the cache, and decrypt it.
///
/// This is `Media::get_media_content()`, which does not know the encryption of
/// Beeper's bridges (FLOE): those files are fetched as they are and decrypted
/// here.
pub(crate) async fn media_content(
    media: &Media,
    request: &MediaRequestParameters,
) -> Result<Vec<u8>, matrix_sdk::Error> {
    let CommonMediaSource::Encrypted(file) = &request.source else {
        return media.get_media_content(request, true).await;
    };
    if !floe::is_floe(file) {
        return media.get_media_content(request, true).await;
    }

    let data = media
        .get_media_content(
            &MediaRequestParameters {
                source: CommonMediaSource::Plain(file.url.clone()),
                format: MediaFormat::File,
            },
            true,
        )
        .await?;

    floe::decrypt_file(file, &data)
        .map_err(|error| matrix_sdk::Error::UnknownError(Box::new(error)))
}

/// A media message.
#[derive(Debug, Clone)]
pub(crate) enum MediaMessage {
    /// An audio.
    Audio(AudioMessageEventContent),
    /// A file.
    File(FileMessageEventContent),
    /// An image.
    Image(ImageMessageEventContent),
    /// A video.
    Video(VideoMessageEventContent),
    /// A sticker.
    Sticker(Box<StickerEventContent>),
}

impl MediaMessage {
    /// Construct a `MediaMessage` from the given message.
    pub(crate) fn from_message(msgtype: &MessageType) -> Option<Self> {
        match msgtype {
            MessageType::Audio(c) => Some(Self::Audio(c.clone())),
            MessageType::File(c) => Some(Self::File(c.clone())),
            MessageType::Image(c) => Some(Self::Image(c.clone())),
            MessageType::Video(c) => Some(Self::Video(c.clone())),
            _ => None,
        }
    }

    /// The name of the media, as displayed in the interface.
    ///
    /// This is usually the filename in the message, except:
    ///
    /// - For a voice message, it's a placeholder string because file names are
    ///   usually generated randomly.
    /// - For a sticker, this returns the description of the sticker, because
    ///   they do not have a filename.
    pub(crate) fn display_name(&self) -> String {
        match self {
            Self::Audio(c) => {
                if c.voice.is_some() {
                    gettext("Voice Message")
                } else {
                    filename!(c, Some(mime::AUDIO))
                }
            }
            Self::File(c) => filename!(c, None),
            Self::Image(c) => filename!(c, Some(mime::IMAGE)),
            Self::Video(c) => filename!(c, Some(mime::VIDEO)),
            Self::Sticker(c) => c.body.clone(),
        }
    }

    /// The filename of the media, used when saving the file.
    ///
    /// This is usually the filename in the message, except:
    ///
    /// - For a voice message, it's a generated name that uses the timestamp of
    ///   the message.
    /// - For a sticker, this returns the description of the sticker, because
    ///   they do not have a filename.
    pub(crate) fn filename(&self, timestamp: &glib::DateTime) -> String {
        match self {
            Self::Audio(c) => {
                let mut filename = filename!(c, Some(mime::AUDIO));

                if c.voice.is_some() {
                    let datetime = timestamp
                        .to_local()
                        .and_then(|local_timestamp| local_timestamp.format("%Y-%m-%d %H-%M-%S"))
                        // Fallback to the timestamp in seconds.
                        .map_or_else(|_| timestamp.second().to_string(), String::from);
                    // Translators: this is the name of the file that the voice message is saved as.
                    // Do NOT translate the content between '{' and '}', this is a variable name
                    // corresponding to a date and time, e.g. "2017-05-21 12-24-03".
                    let name =
                        gettext_f("Voice Message From {datetime}", &[("datetime", &datetime)]);

                    filename = filename
                        .rsplit_once('.')
                        .map(|(_, extension)| format!("{name}.{extension}"))
                        .unwrap_or(name);
                }

                filename
            }
            Self::File(c) => filename!(c, None),
            Self::Image(c) => filename!(c, Some(mime::IMAGE)),
            Self::Video(c) => filename!(c, Some(mime::VIDEO)),
            Self::Sticker(c) => c.body.clone(),
        }
    }

    /// The caption of the media, if any.
    ///
    /// Returns `Some((body, formatted_body))` if the media includes a caption.
    pub(crate) fn caption(&self) -> Option<(String, Option<FormattedBody>)> {
        let mut caption = match self {
            Self::Audio(c) => c
                .caption()
                .map(|caption| (caption.to_owned(), c.formatted.clone())),
            Self::File(c) => c
                .caption()
                .map(|caption| (caption.to_owned(), c.formatted.clone())),
            Self::Image(c) => c
                .caption()
                .map(|caption| (caption.to_owned(), c.formatted.clone())),
            Self::Video(c) => c
                .caption()
                .map(|caption| (caption.to_owned(), c.formatted.clone())),
            Self::Sticker(_) => None,
        };

        caption.take_if(|(caption, formatted)| {
            caption.clean_string();
            formatted.clean_string();

            caption.is_empty()
        });

        caption
    }

    /// Fetch the content of the media with the given client.
    ///
    /// Returns an error if something occurred while fetching the content.
    pub(crate) async fn into_content(self, client: &Client) -> Result<Vec<u8>, matrix_sdk::Error> {
        // Only here: it has a `thumbnail_source` of its own, as
        // `FileMessageExt` does.
        use matrix_sdk::media::MediaEventContent as _;

        let media = client.media();

        macro_rules! content {
            ($event_content:expr) => {{
                let request = MediaRequestParameters {
                    source: $event_content
                        .source()
                        .expect("All media message types have a file"),
                    format: MediaFormat::File,
                };
                $crate::spawn_tokio!(async move { media_content(&media, &request).await })
                    .await
                    .unwrap()
            }};
        }

        match self {
            Self::Audio(c) => content!(c),
            Self::File(c) => content!(c),
            Self::Image(c) => content!(c),
            Self::Video(c) => content!(c),
            Self::Sticker(c) => content!(*c),
        }
    }

    /// Fetch the content of the media with the given client and write it to a
    /// temporary file.
    ///
    /// Returns an error if something occurred while fetching the content.
    pub(crate) async fn into_tmp_file(self, client: &Client) -> Result<File, MediaFileError> {
        let data = self.into_content(client).await?;
        Ok(save_data_to_tmp_file(data).await?)
    }

    /// Open a decrypted, read-only copy of the media in the default app.
    ///
    /// Asks first if the file could run code.
    pub(crate) async fn open(
        self,
        timestamp: &glib::DateTime,
        client: &Client,
        parent: &impl IsA<gtk::Widget>,
    ) {
        let filename = self.filename(timestamp);

        let data = match self.into_content(client).await {
            Ok(data) => data,
            Err(error) => {
                error!("Could not retrieve media file: {error}");
                toast!(parent, error.to_user_facing());

                return;
            }
        };

        if received_file::needs_warning(&filename, &data)
            && !confirm_open(&received_file::file_name(&filename), parent).await
        {
            return;
        }

        open_data_in_default_app(&filename, &data, parent).await;
    }

    /// Save the content of the media to a file selected by the user.
    ///
    /// Shows a dialog to the user to select a file on the system.
    pub(crate) async fn save_to_file(
        self,
        timestamp: &glib::DateTime,
        client: &Client,
        parent: &impl IsA<gtk::Widget>,
    ) {
        let filename = self.filename(timestamp);

        let data = match self.into_content(client).await {
            Ok(data) => data,
            Err(error) => {
                error!("Could not retrieve media file: {error}");
                toast!(parent, error.to_user_facing());

                return;
            }
        };

        let dialog = gtk::FileDialog::builder()
            .title(gettext("Save File"))
            .modal(true)
            .accept_label(gettext("Save"))
            .initial_name(filename)
            .build();

        match dialog
            .save_future(parent.root().and_downcast_ref::<gtk::Window>())
            .await
        {
            Ok(file) => {
                // The file can be big or on a slow disk, do not block the UI.
                if let Err((_, error)) = file
                    .replace_contents_future(
                        data,
                        None,
                        false,
                        gio::FileCreateFlags::REPLACE_DESTINATION,
                    )
                    .await
                {
                    error!("Could not save file: {error}");
                    toast!(parent, gettext("Could not save file"));
                }
            }
            Err(error) => {
                if error.matches(gtk::DialogError::Dismissed) {
                    debug!("File dialog dismissed by user");
                } else {
                    error!("Could not access file: {error}");
                    toast!(parent, gettext("Could not access file"));
                }
            }
        }
    }
}

/// The directory of the decrypted copies that other apps were given.
fn opened_files_dir() -> PathBuf {
    received_file::staging_root(
        std::env::var("FLATPAK_ID").ok().as_deref(),
        &glib::user_runtime_dir(),
        PROFILE.dir_name().as_ref(),
    )
}

/// Remove the decrypted copies that other apps were given.
pub(crate) fn remove_opened_files() {
    received_file::purge(&opened_files_dir());
}

/// Warn that the file could run code, and ask whether to open it.
async fn confirm_open(filename: &str, parent: &impl IsA<gtk::Widget>) -> bool {
    let dialog = adw::AlertDialog::builder()
        .default_response("cancel")
        .heading(gettext("Open This File?"))
        .body(gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name.
            "“{filename}” may be a program or contain code that can harm your computer. Only open it if you trust the sender.",
            &[("filename", filename)],
        ))
        .build();
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("open", &gettext("Open Anyway")),
    ]);
    dialog.set_response_appearance("open", adw::ResponseAppearance::Destructive);

    dialog.choose_future(Some(parent)).await == "open"
}

/// Open a read-only copy of `data`, called `filename`, in the default app.
///
/// This does not warn first: the caller has to have checked that the file
/// cannot run code, as for a calendar file that was read as one.
pub(crate) async fn open_data_in_default_app(
    filename: &str,
    data: &[u8],
    parent: &impl IsA<gtk::Widget>,
) {
    let path = match received_file::stage(&opened_files_dir(), filename, data) {
        Ok(path) => path,
        Err(error) => {
            error!("Could not write file to open: {error}");
            toast!(parent, gettext("Could not open file"));

            return;
        }
    };

    if let Err(error) = open_with_default_app(path.clone()).await {
        received_file::unstage(&path);

        if matches!(
            error,
            ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)
        ) {
            debug!("App chooser dismissed by user");
        } else {
            error!("Could not open file: {error}");
            toast!(parent, gettext("Could not open file"));
        }
    }
}

/// Hand the file to the default app through the `OpenURI` portal, read-only.
async fn open_with_default_app(path: PathBuf) -> Result<(), ashpd::Error> {
    spawn_tokio!(async move {
        let file = std::fs::File::open(path)?;
        ashpd::desktop::open_uri::OpenFileRequest::default()
            .send_file(&file)
            .await?
            .response()
    })
    .await
    .expect("task was not aborted")
}

impl From<AudioMessageEventContent> for MediaMessage {
    fn from(value: AudioMessageEventContent) -> Self {
        Self::Audio(value)
    }
}

impl From<FileMessageEventContent> for MediaMessage {
    fn from(value: FileMessageEventContent) -> Self {
        Self::File(value)
    }
}

impl From<StickerEventContent> for MediaMessage {
    fn from(value: StickerEventContent) -> Self {
        Self::Sticker(value.into())
    }
}

/// A visual media message.
#[derive(Debug, Clone)]
pub(crate) enum VisualMediaMessage {
    /// An image.
    Image(ImageMessageEventContent),
    /// A video.
    Video(VideoMessageEventContent),
    /// A sticker.
    Sticker(Box<StickerEventContent>),
}

impl VisualMediaMessage {
    /// Construct a `VisualMediaMessage` from the given message.
    pub(crate) fn from_message(msgtype: &MessageType) -> Option<Self> {
        match msgtype {
            MessageType::Image(c) => Some(Self::Image(c.clone())),
            MessageType::Video(c) => Some(Self::Video(c.clone())),
            _ => None,
        }
    }

    /// The filename of the media.
    ///
    /// For a sticker, this returns the description of the sticker.
    pub(crate) fn filename(&self) -> String {
        match self {
            Self::Image(c) => filename!(c, Some(mime::IMAGE)),
            Self::Video(c) => filename!(c, Some(mime::VIDEO)),
            Self::Sticker(c) => c.body.clone(),
        }
    }

    /// The dimensions of the media, if any.
    pub(crate) fn dimensions(&self) -> Option<FrameDimensions> {
        let (width, height) = match self {
            Self::Image(c) => c.info.as_ref().map(|i| (i.width, i.height))?,
            Self::Video(c) => c.info.as_ref().map(|i| (i.width, i.height))?,
            Self::Sticker(c) => (c.info.width, c.info.height),
        };
        FrameDimensions::from_options(width, height)
    }

    /// Whether this is a video with a thumbnail that can be shown without
    /// downloading the video.
    ///
    /// Returns `false` if the source of the thumbnail is the video itself.
    pub(crate) fn has_video_thumbnail(&self) -> bool {
        let Self::Video(content) = self else {
            return false;
        };

        content
            .info
            .as_ref()
            .and_then(|info| info.thumbnail_source.as_ref())
            .is_some_and(|thumbnail| {
                media_source_uri(thumbnail) != media_source_uri(&content.source)
            })
    }

    /// The type of the media.
    pub(crate) fn visual_media_type(&self) -> VisualMediaType {
        match self {
            Self::Image(_) => VisualMediaType::Image,
            Self::Sticker(_) => VisualMediaType::Sticker,
            Self::Video(_) => VisualMediaType::Video,
        }
    }

    /// The content type of the media.
    pub(crate) fn content_type(&self) -> ContentType {
        match self {
            Self::Image(_) | Self::Sticker(_) => ContentType::Image,
            Self::Video(_) => ContentType::Video,
        }
    }

    /// Get the Blurhash of the media, if any.
    pub(crate) fn blurhash(&self) -> Option<Blurhash> {
        match self {
            Self::Image(image_content) => image_content.info.as_deref()?.blurhash.clone(),
            Self::Sticker(sticker_content) => sticker_content.info.blurhash.clone(),
            Self::Video(video_content) => video_content.info.as_deref()?.blurhash.clone(),
        }
        .map(Blurhash)
    }

    /// Fetch a thumbnail of the media with the given client and thumbnail
    /// settings.
    ///
    /// This might not return a thumbnail at the requested size, depending on
    /// the message and the homeserver.
    ///
    /// Returns `Ok(None)` if no thumbnail could be retrieved and no fallback
    /// could be downloaded. This only applies to video messages.
    ///
    /// Returns an error if something occurred while fetching the content or
    /// loading it.
    pub(crate) async fn thumbnail(
        &self,
        client: Client,
        settings: ThumbnailSettings,
        priority: ImageRequestPriority,
    ) -> Result<Option<Image>, ImageError> {
        let downloader = match &self {
            Self::Image(c) => {
                let image_info = c.info.as_deref();
                ThumbnailDownloader {
                    main: ImageSource {
                        source: (&c.source).into(),
                        info: image_info.map(Into::into),
                    },
                    alt: image_info.and_then(|i| {
                        i.thumbnail_source.as_ref().map(|s| ImageSource {
                            source: s.into(),
                            info: i.thumbnail_info.as_deref().map(Into::into),
                        })
                    }),
                }
            }
            Self::Video(c) => {
                let Some(video_info) = c.info.as_deref() else {
                    return Ok(None);
                };
                let Some(thumbnail_source) = video_info.thumbnail_source.as_ref() else {
                    return Ok(None);
                };

                ThumbnailDownloader {
                    main: ImageSource {
                        source: thumbnail_source.into(),
                        info: video_info.thumbnail_info.as_deref().map(Into::into),
                    },
                    alt: None,
                }
            }
            Self::Sticker(c) => {
                let image_info = &c.info;
                ThumbnailDownloader {
                    main: ImageSource {
                        source: (&c.source).into(),
                        info: Some(image_info.into()),
                    },
                    alt: image_info.thumbnail_source.as_ref().map(|s| ImageSource {
                        source: s.into(),
                        info: image_info.thumbnail_info.as_deref().map(Into::into),
                    }),
                }
            }
        };

        downloader
            .download(client, settings, priority)
            .await
            .map(Some)
    }

    /// Fetch the content of the media with the given client and write it to a
    /// temporary file.
    ///
    /// Returns an error if something occurred while fetching the content or
    /// saving the content to a file.
    pub(crate) async fn into_tmp_file(self, client: &Client) -> Result<File, MediaFileError> {
        MediaMessage::from(self).into_tmp_file(client).await
    }

    /// Save the content of the media to a file selected by the user.
    ///
    /// Shows a dialog to the user to select a file on the system.
    pub(crate) async fn save_to_file(
        self,
        timestamp: &glib::DateTime,
        client: &Client,
        parent: &impl IsA<gtk::Widget>,
    ) {
        MediaMessage::from(self)
            .save_to_file(timestamp, client, parent)
            .await;
    }
}

impl From<ImageMessageEventContent> for VisualMediaMessage {
    fn from(value: ImageMessageEventContent) -> Self {
        Self::Image(value)
    }
}

impl From<VideoMessageEventContent> for VisualMediaMessage {
    fn from(value: VideoMessageEventContent) -> Self {
        Self::Video(value)
    }
}

impl From<StickerEventContent> for VisualMediaMessage {
    fn from(value: StickerEventContent) -> Self {
        Self::Sticker(value.into())
    }
}

impl From<Box<StickerEventContent>> for VisualMediaMessage {
    fn from(value: Box<StickerEventContent>) -> Self {
        Self::Sticker(value)
    }
}

impl From<VisualMediaMessage> for MediaMessage {
    fn from(value: VisualMediaMessage) -> Self {
        match value {
            VisualMediaMessage::Image(c) => Self::Image(c),
            VisualMediaMessage::Video(c) => Self::Video(c),
            VisualMediaMessage::Sticker(c) => Self::Sticker(c),
        }
    }
}

/// The type of a visual media message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisualMediaType {
    /// An image.
    Image,
    /// A video.
    Video,
    /// A sticker.
    Sticker,
}

/// Extension trait for audio messages.
pub(crate) trait AudioMessageExt {
    /// Get the normalized waveform in this audio message, if any.
    ///
    /// A normalized waveform is a waveform containing only values between 0 and
    /// 1.
    fn normalized_waveform(&self) -> Option<Vec<f32>>;
}

impl AudioMessageExt for AudioMessageEventContent {
    fn normalized_waveform(&self) -> Option<Vec<f32>> {
        let waveform = &self.audio.as_ref()?.waveform;

        if waveform.is_empty() {
            return None;
        }

        Some(normalize_waveform(
            waveform
                .iter()
                .map(|amplitude| u64::from(amplitude.get()) as f64)
                .collect(),
        ))
    }
}

/// Extension trait for file messages.
pub(crate) trait FileMessageExt {
    /// The image that the sender attached to this file message as a preview of
    /// the file, if any.
    ///
    /// Returns `None` if the source of the preview is the file itself, so that
    /// the file is never downloaded to make a preview.
    fn thumbnail_source(&self) -> Option<ImageSource<'_>>;
}

impl FileMessageExt for FileMessageEventContent {
    fn thumbnail_source(&self) -> Option<ImageSource<'_>> {
        let info = self.info.as_deref()?;
        let source = info.thumbnail_source.as_ref()?;

        if media_source_uri(source) == media_source_uri(&self.source) {
            return None;
        }

        Some(ImageSource {
            source: source.into(),
            info: info.thumbnail_info.as_deref().map(Into::into),
        })
    }
}

/// The URI of the given media source.
fn media_source_uri(source: &CommonMediaSource) -> &MxcUri {
    match source {
        CommonMediaSource::Plain(uri) => uri,
        CommonMediaSource::Encrypted(file) => &file.url,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value as JsonValue, json};

    use super::*;
    use crate::utils::media::image::MediaSource;

    /// Construct an encrypted file with the given URI, as found in an event.
    fn encrypted_file(uri: &str) -> JsonValue {
        json!({
            "url": uri,
            "key": {
                "kty": "oct",
                "key_ops": ["encrypt", "decrypt"],
                "alg": "A256CTR",
                "k": "aWF6-32KGYaC3A_FEUCk1Bt0JA37zP0wrStgmdCaW-0",
                "ext": true,
            },
            "iv": "w+sE15fzSc0AAAAAAAAAAA",
            "hashes": { "sha256": "fdSLu/YkRx3Wyh3KQabP3rd6+SFiKg5lsJZQHtkSAYA" },
            "v": "v2",
        })
    }

    /// Construct the content of an `m.file` event with the given info.
    fn file_message(info: &JsonValue) -> FileMessageEventContent {
        let content = json!({
            "msgtype": "m.file",
            "body": "report.odt",
            "url": "mxc://localhost/document",
            "info": info,
        });

        match serde_json::from_value(content).expect("content should be valid") {
            MessageType::File(content) => content,
            msgtype => panic!("unexpected message type: {msgtype:?}"),
        }
    }

    /// Construct an `m.video` message with the given info.
    fn video_message(info: &JsonValue) -> VisualMediaMessage {
        let content = json!({
            "msgtype": "m.video",
            "body": "clip.webm",
            "url": "mxc://localhost/video",
            "info": info,
        });
        let msgtype = serde_json::from_value(content).expect("content should be valid");

        VisualMediaMessage::from_message(&msgtype).expect("message should be visual media")
    }

    #[test]
    fn video_thumbnail() {
        let message = video_message(&json!({ "thumbnail_url": "mxc://localhost/thumbnail" }));
        assert!(message.has_video_thumbnail());

        let message = video_message(&json!({
            "thumbnail_file": encrypted_file("mxc://localhost/thumbnail"),
        }));
        assert!(message.has_video_thumbnail());

        let message = video_message(&json!({ "size": 1024 }));
        assert!(!message.has_video_thumbnail());

        let message = video_message(&json!({ "thumbnail_url": "mxc://localhost/video" }));
        assert!(!message.has_video_thumbnail());
    }

    #[test]
    fn file_plain_thumbnail() {
        let message = file_message(&json!({
            "thumbnail_url": "mxc://localhost/thumbnail",
            "thumbnail_info": { "mimetype": "image/png", "w": 181, "h": 256 },
        }));

        let thumbnail = message.thumbnail_source().expect("thumbnail should be set");
        assert!(thumbnail.info.is_some());
        let MediaSource::Common(CommonMediaSource::Plain(uri)) = thumbnail.source else {
            panic!("unexpected source: {:?}", thumbnail.source);
        };
        assert_eq!(uri, "mxc://localhost/thumbnail");
    }

    #[test]
    fn file_encrypted_thumbnail() {
        let message = file_message(&json!({
            "thumbnail_file": encrypted_file("mxc://localhost/thumbnail"),
        }));

        let thumbnail = message.thumbnail_source().expect("thumbnail should be set");
        assert!(thumbnail.info.is_none());
        let MediaSource::Common(CommonMediaSource::Encrypted(file)) = thumbnail.source else {
            panic!("unexpected source: {:?}", thumbnail.source);
        };
        assert_eq!(file.url, "mxc://localhost/thumbnail");
    }

    #[test]
    fn file_no_thumbnail() {
        let message = file_message(&json!({ "mimetype": "application/pdf", "size": 1024 }));
        assert!(message.thumbnail_source().is_none());
    }

    #[test]
    fn file_thumbnail_is_not_the_document() {
        let message = file_message(&json!({ "thumbnail_url": "mxc://localhost/document" }));
        assert!(message.thumbnail_source().is_none());

        let message = file_message(&json!({
            "thumbnail_file": encrypted_file("mxc://localhost/document"),
        }));
        assert!(message.thumbnail_source().is_none());
    }
}
