//! A SQLite store written by matrix-sdk 0.20.1 opens under the release this
//! workspace is on (#3265), with the same device keys and data. Mandelbrot
//! shares that release and store format (ADR 0013), so the store is opened the
//! way Mandelbrot opens it: a passphrase and a separate cache directory.
//!
//! `fixtures/store-0.20.1/` was written by `write_the_fixture` below, built at
//! the last commit on 0.20.1 (c911285a9). To write one for a later release,
//! copy this file to a checkout on that release and run it there:
//!
//! `STORE_FIXTURE_OUT=DIR cargo test -p dcp-matrix --features sqlite --test store_upgrade -- --ignored`

#![recursion_limit = "256"]

use std::path::Path;

use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::ruma::{device_id, user_id};
use matrix_sdk::store::RoomLoadSettings;
use matrix_sdk::{Client, SessionMeta, SessionTokens};

const FILES: [(&str, &str); 4] = [
    ("data", "matrix-sdk-state.sqlite3"),
    ("data", "matrix-sdk-crypto.sqlite3"),
    ("cache", "matrix-sdk-event-cache.sqlite3"),
    ("cache", "matrix-sdk-media.sqlite3"),
];
const KEY: &[u8] = b"store-upgrade";

/// Signs in to a store under `dir`. Nothing here talks to a server.
async fn open(dir: &Path) -> Client {
    let client = Client::builder()
        .homeserver_url("http://127.0.0.1:9")
        .sqlite_store_with_cache_path(dir.join("data"), dir.join("cache"), Some("fixture passphrase"))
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

#[tokio::test]
#[ignore = "writes the fixture; run it on the release the fixture is for"]
async fn write_the_fixture() {
    let out = std::path::PathBuf::from(std::env::var_os("STORE_FIXTURE_OUT").expect("STORE_FIXTURE_OUT"));
    let client = open(&out).await;
    let identity = client.encryption().ed25519_key().await.expect("device keys");
    client
        .state_store()
        .set_custom_value(KEY, identity.into_bytes())
        .await
        .expect("written");
}

#[tokio::test]
async fn a_store_written_by_0_20_opens() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store-0.20.1");
    // Opening migrates the files in place, so work on a copy.
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("store-upgrade-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    for (dir, name) in FILES {
        std::fs::create_dir_all(tmp.join(dir)).unwrap();
        std::fs::copy(fixture.join(dir).join(name), tmp.join(dir).join(name)).unwrap();
    }

    let client = open(&tmp).await;
    let written = client
        .state_store()
        .get_custom_value(KEY)
        .await
        .expect("readable")
        .expect("the old value is there");
    let identity = client.encryption().ed25519_key().await.expect("device keys");
    assert_eq!(
        identity.as_bytes(),
        written,
        "the device must keep the identity 0.20.1 gave it"
    );

    drop(client);
    let _ = std::fs::remove_dir_all(&tmp);
}
