//! A SQLite store written by matrix-sdk 0.20.1 opens under the release this
//! workspace is on (#3265), with the same device keys and data. Mandelbrot
//! shares that release and store format (ADR 0013), so the store is opened the
//! way Mandelbrot opens it: a passphrase and a separate cache directory.
//!
//! `fixtures/store-0.20.1/` was written by the `write_store_fixture` example,
//! built at the last commit on 0.20.1 (c911285a9). To write one for a later
//! release, copy that example and `tests/store_fixture/` to a checkout on that
//! release, declare the example there as in `Cargo.toml`, and run:
//!
//! `cargo run -p dcp-matrix --features sqlite --example write_store_fixture -- DIR`

#![recursion_limit = "256"]

mod store_fixture;

use std::path::Path;

use store_fixture::{KEY, open};

const FILES: [(&str, &str); 4] = [
    ("data", "matrix-sdk-state.sqlite3"),
    ("data", "matrix-sdk-crypto.sqlite3"),
    ("cache", "matrix-sdk-event-cache.sqlite3"),
    ("cache", "matrix-sdk-media.sqlite3"),
];
#[tokio::test]
async fn a_store_written_by_0_20_opens() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store-0.20.1");
    // Opening migrates the files in place, so work on a copy.
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("store-upgrade-{}", std::process::id()));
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
    let identity = client
        .encryption()
        .ed25519_key()
        .await
        .expect("device keys");
    assert_eq!(
        identity.as_bytes(),
        written,
        "the device must keep the identity 0.20.1 gave it"
    );

    drop(client);
    let _ = std::fs::remove_dir_all(&tmp);
}
