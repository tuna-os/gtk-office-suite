//! Files that messages carry, and people's and rooms' pictures.

use std::{
    collections::HashSet,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use matrix_sdk::{
    Client,
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{
        OwnedMxcUri, UInt,
        events::room::{MediaSource, message::MessageType},
    },
};
use matrix_sdk_ui::timeline::{MsgLikeKind, Timeline, TimelineItemContent};
use mime_guess::Mime;
use tokio::sync::mpsc;

use crate::{
    Event,
    engine::{Listener, Task},
    timeline::find,
};

/// Pictures larger than this aren't fetched to be shown.
const SHOWN_LIMIT: u64 = 20 * 1024 * 1024;

async fn message_type(timeline: &Timeline, key: &str) -> Option<MessageType> {
    let item = find(timeline, key).await?;
    let TimelineItemContent::MsgLike(content) = item.as_event()?.content() else {
        return None;
    };
    match &content.kind {
        MsgLikeKind::Message(message) => Some(message.msgtype().clone()),
        _ => None,
    }
}

async fn download(
    client: &Client,
    source: MediaSource,
    format: MediaFormat,
) -> Result<Vec<u8>, String> {
    client
        .media()
        // The cache is the encrypted store's.
        .get_media_content(&MediaRequestParameters { source, format }, true)
        .await
        .map_err(|error| format!("Could not download: {error}"))
}

/// The picture to show for an image message, encoded as it was sent.
pub(crate) async fn picture(
    client: &Client,
    timeline: &Timeline,
    key: &str,
) -> Result<Vec<u8>, String> {
    let Some(MessageType::Image(image)) = message_type(timeline, key).await else {
        return Err("That picture is gone".into());
    };
    let info = image.info.as_deref();
    if let Some(thumbnail) = info.and_then(|i| i.thumbnail_source.clone()) {
        return download(client, thumbnail, MediaFormat::File).await;
    }
    if info
        .and_then(|i| i.size)
        .is_some_and(|size| u64::from(size) > SHOWN_LIMIT)
    {
        return Err("The picture is too large to show".into());
    }
    let format = match &image.source {
        // The server can scale what it can read.
        MediaSource::Plain(_) => MediaFormat::Thumbnail(MediaThumbnailSettings::new(
            UInt::from(800_u32),
            UInt::from(600_u32),
        )),
        MediaSource::Encrypted(_) => MediaFormat::File,
    };
    download(client, image.source.clone(), format).await
}

/// Writes a message's file into `folder`, never over another.
pub(crate) async fn save(
    client: &Client,
    timeline: &Timeline,
    key: &str,
    folder: &Path,
) -> Result<PathBuf, String> {
    let (source, name) = match message_type(timeline, key).await {
        Some(MessageType::Image(m)) => (m.source.clone(), m.filename().to_owned()),
        Some(MessageType::Video(m)) => (m.source.clone(), m.filename().to_owned()),
        Some(MessageType::Audio(m)) => (m.source.clone(), m.filename().to_owned()),
        Some(MessageType::File(m)) => (m.source.clone(), m.filename().to_owned()),
        _ => return Err("That file is gone".into()),
    };
    let data = download(client, source, MediaFormat::File).await?;
    write_new(folder, &name, &data).map_err(|error| format!("Could not save the file: {error}"))
}

/// The last part of a name someone else chose, made harmless.
fn file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim_start_matches(['.', ' ']);
    let mut end = clean.len().min(200);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    match &clean[..end] {
        "" => "file".to_owned(),
        clean => clean.to_owned(),
    }
}

fn write_new(folder: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    let name = file_name(name);
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) => (stem, format!(".{extension}")),
        None => (name.as_str(), String::new()),
    };
    for number in 1..1000 {
        let path = folder.join(match number {
            1 => name.clone(),
            n => format!("{stem} ({n}){extension}"),
        });
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(data)?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Sends the file at `path` to the room.
pub(crate) async fn send_file(timeline: &Timeline, path: PathBuf) -> Result<(), String> {
    let mime: Mime = mime_guess::from_path(&path).first_or_octet_stream();
    timeline
        .send_attachment(path, mime, Default::default())
        .use_send_queue()
        .await
        .map_err(|error| format!("The file was not sent: {error}"))
}

/// Fetches avatars into the cache as they are asked for, each once, and says
/// where they are.
pub(crate) fn avatars(
    client: Client,
    folder: PathBuf,
    listener: Listener,
) -> (mpsc::UnboundedSender<String>, Task) {
    let (sender, mut wanted) = mpsc::unbounded_channel::<String>();
    let task = tokio::spawn(async move {
        let mut seen = HashSet::new();
        let folder = Arc::new(folder);
        if let Err(error) = fs::create_dir_all(&*folder) {
            tracing::warn!("Could not make the avatar cache: {error}");
            return;
        }
        while let Some(uri) = wanted.recv().await {
            if !seen.insert(uri.clone()) {
                continue;
            }
            // The address is a server's word: keep only what is safe in a file name.
            let name: String = uri
                .trim_start_matches("mxc://")
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .take(200)
                .collect();
            let path = folder.join(name);
            if !path.exists() {
                let source = MediaSource::Plain(OwnedMxcUri::from(uri.as_str()));
                let size = MediaThumbnailSettings::new(UInt::from(192_u32), UInt::from(192_u32));
                let data = download(&client, source, MediaFormat::Thumbnail(size)).await;
                match data.and_then(|d| fs::write(&path, d).map_err(|e| e.to_string())) {
                    Ok(()) => {}
                    Err(error) => {
                        tracing::debug!("No avatar: {error}");
                        continue;
                    }
                }
            }
            listener(Event::Avatar { uri, path });
        }
    });
    (sender, Task::new(task))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_files_stay_in_the_folder_and_overwrite_nothing() {
        assert_eq!(file_name("../../.bashrc"), "bashrc");
        assert_eq!(file_name("..\\x/.."), "file");
        assert_eq!(file_name("tide\ntable.pdf"), "tidetable.pdf");
        let folder = tempfile::tempdir().unwrap();
        let first = write_new(folder.path(), "a.txt", b"one").unwrap();
        let second = write_new(folder.path(), "a.txt", b"two").unwrap();
        assert_eq!(second, folder.path().join("a (2).txt"));
        assert_eq!(fs::read(first).unwrap(), b"one");
    }
}
