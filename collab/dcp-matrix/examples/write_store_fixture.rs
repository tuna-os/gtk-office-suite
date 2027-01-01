//! Writes the store that `tests/store_upgrade.rs` opens, under the directory
//! given as the argument. Run it on the release the fixture is for.

#![recursion_limit = "256"]

#[path = "../tests/store_fixture/mod.rs"]
mod store_fixture;

use store_fixture::{KEY, open};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let out = std::env::args_os()
        .nth(1)
        .expect("usage: write_store_fixture DIR");
    let client = open(out.as_ref()).await;
    let identity = client
        .encryption()
        .ed25519_key()
        .await
        .expect("device keys");
    client
        .state_store()
        .set_custom_value(KEY, identity.into_bytes())
        .await
        .expect("written");
}
