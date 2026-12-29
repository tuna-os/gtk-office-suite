//! Tests of the local index that messages are searched in.

use std::{fs, path::Path, time::Duration};

use futures_util::StreamExt;
use matrix_sdk::{SessionTokens, config::SyncSettings};
use ruma::{event_id, owned_device_id, owned_user_id, room_id};
use url::Url;

use super::pinned_events_tests::Server;
use crate::{secret::StoredSession, utils::matrix::client_with_stored_session};

/// Whether a file under the given directory contains the given bytes.
fn any_file_contains(dir: &Path, needle: &[u8]) -> bool {
    fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            return any_file_contains(&path, needle);
        }
        fs::read(path)
            .unwrap()
            .windows(needle.len())
            .any(|window| window == needle)
    })
}

#[tokio::test]
async fn messages_are_indexed_encrypted_until_logout() {
    // The app does this at startup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let server = Server::default();
    let stored_session = StoredSession {
        homeserver: Url::parse(&server.serve().await).unwrap(),
        user_id: owned_user_id!("@user:matrix.example"),
        device_id: owned_device_id!("DEVICE"),
        id: format!("search-index-test-{}", std::process::id()),
        client_id: None,
        passphrase: "passphrase of the session".to_owned().into(),
    };
    let tokens = SessionTokens {
        access_token: "token".to_owned(),
        refresh_token: None,
    };
    let client = client_with_stored_session(stored_session.clone(), tokens)
        .await
        .unwrap();

    server.receive("the xylophonist arrives at noon");
    client
        .sync_once(SyncSettings::default().timeout(Duration::ZERO))
        .await
        .unwrap();

    // Indexing happens in the background.
    let room = client.get_room(room_id!("!room:matrix.example")).unwrap();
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

    let index_path = stored_session.data_path().join("search-index");
    assert!(index_path.is_dir(), "the index is not kept on disk");
    assert!(!any_file_contains(&index_path, b"xylophonist"));
    // The index does not keep the text as one string even unencrypted, so also
    // check that its description of itself cannot be read.
    assert!(
        !any_file_contains(&index_path, b"\"schema\""),
        "the index is not encrypted"
    );

    stored_session.delete().await;
    assert!(!index_path.exists());
}
