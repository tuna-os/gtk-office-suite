//! Tests of the local index that messages are searched in.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::StreamExt;
use matrix_sdk::{Client, SessionTokens, config::SyncSettings};
use ruma::{RoomId, event_id, owned_device_id, owned_user_id, room_id};
use url::Url;

use super::pinned_events_tests::Server;
use crate::{secret::StoredSession, utils::matrix::client_with_stored_session};

/// The files under the given directory, at any depth.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_in(&path));
        } else {
            files.push(path);
        }
    }
    files
}

/// Whether the given file contains the given bytes.
fn file_contains(path: &Path, needle: &[u8]) -> bool {
    match fs::read(path) {
        Ok(content) => content.windows(needle.len()).any(|window| window == needle),
        // The client is still running, so its temporary files can vanish.
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => panic!("cannot read {}: {error}", path.display()),
    }
}

/// A session on the given homeserver, whose ID starts with the given name.
async fn new_stored_session(server: &Server, name: &str) -> StoredSession {
    // The app does this at startup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    StoredSession {
        homeserver: Url::parse(&server.serve().await).unwrap(),
        user_id: owned_user_id!("@user:matrix.example"),
        device_id: owned_device_id!("DEVICE"),
        id: format!("{name}-{}", std::process::id()),
        client_id: None,
        passphrase: "passphrase of the session".to_owned().into(),
    }
}

/// Receive a message in the given room with the client of the app, and wait
/// until it is found by its text.
async fn receive_and_find(server: &Server, session: &StoredSession, room_id: &RoomId) -> Client {
    let tokens = SessionTokens {
        access_token: "token".to_owned(),
        refresh_token: None,
    };
    let client = client_with_stored_session(session.clone(), tokens)
        .await
        .unwrap();

    server.set_room_id(room_id);
    server.receive("the xylophonist arrives at noon");
    client
        .sync_once(SyncSettings::default().timeout(Duration::ZERO))
        .await
        .unwrap();

    // Indexing happens in the background.
    let room = client.get_room(room_id).unwrap();
    let mut found = Vec::new();
    for _ in 0..250 {
        let mut pages = Box::pin(room.search_messages("xylophonist".to_owned()));
        if let Some(page) = pages.next().await {
            found = page.unwrap().events;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let found: Vec<_> = found.into_iter().map(|(_, event_id)| event_id).collect();
    assert_eq!(found, [event_id!("$incoming")]);

    client
}

#[tokio::test]
async fn messages_are_searchable_without_an_index_on_disk() {
    let server = Server::default();
    let session = new_stored_session(&server, "search-index-test").await;

    let client = receive_and_find(&server, &session, room_id!("!room:matrix.example")).await;

    let mut files = files_in(&session.data_path());
    files.extend(files_in(&session.cache_path()));
    drop(client);
    let has_index = files.iter().any(|path| path.ends_with("meta.json"));
    let has_text = files.iter().any(|path| file_contains(path, b"xylophonist"));
    session.delete().await;

    assert!(!has_index, "the index is kept on disk: {files:?}");
    assert!(!has_text, "the text of the message can be read on disk");
}

/// The homeserver chooses the IDs of rooms, and they can look like paths.
#[tokio::test]
async fn a_room_id_cannot_reach_other_folders() {
    let server = Server::default();
    let session = new_stored_session(&server, "search-index-path-test").await;

    // A folder next to the one of the session, as another session has. The
    // `meta.json` makes the SDK take it for an index that it cannot open.
    let other_name = format!("search-index-other-{}", std::process::id());
    let other = session.data_path().with_file_name(&other_name);
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("keep"), "keep").unwrap();
    fs::write(other.join("meta.json"), "{}").unwrap();

    let room_id = format!("!a/../../../{other_name}");
    let room_id = <&RoomId>::try_from(room_id.as_str()).unwrap();
    receive_and_find(&server, &session, room_id).await;

    let mut files = files_in(&other);
    files.sort();
    let expected = [other.join("keep"), other.join("meta.json")];
    fs::remove_dir_all(&other).unwrap();
    session.delete().await;

    assert_eq!(files, expected);
}
