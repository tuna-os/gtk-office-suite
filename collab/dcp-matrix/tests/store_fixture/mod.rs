//! What `store_upgrade` and the `write_store_fixture` example share: how the
//! store is opened, and the key of the value the fixture holds.

use std::path::Path;

use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::ruma::{device_id, user_id};
use matrix_sdk::store::RoomLoadSettings;
use matrix_sdk::{Client, SessionMeta, SessionTokens};

pub const KEY: &[u8] = b"store-upgrade";

/// Signs in to a store under `dir`. Nothing here talks to a server.
pub async fn open(dir: &Path) -> Client {
    let client = Client::builder()
        .homeserver_url("http://127.0.0.1:9")
        .sqlite_store_with_cache_path(
            dir.join("data"),
            dir.join("cache"),
            Some("fixture passphrase"),
        )
        .build()
        .await
        .expect("the store opens");
    let session = MatrixSession {
        meta: SessionMeta {
            user_id: user_id!("@fixture:example.org").to_owned(),
            device_id: device_id!("FIXTURE").to_owned(),
        },
        tokens: SessionTokens {
            access_token: "not-a-token".to_owned(),
            refresh_token: None,
        },
    };
    client
        .matrix_auth()
        .restore_session(session, RoomLoadSettings::default())
        .await
        .expect("the session is restored");
    client
}
