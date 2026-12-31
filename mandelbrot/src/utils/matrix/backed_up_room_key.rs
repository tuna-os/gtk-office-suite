//! What matrix-sdk accepts in a room key restored from the server-side backup
//! (#2854).
//!
//! matrix-sdk decrypts a backup entry and deserializes it into
//! `BackedUpRoomKey` itself, so the app cannot repair an entry on the way. An
//! entry that fails there is skipped and its messages stay undecryptable.
//! These tests pin the behaviour with synthetic entries, so that an SDK upgrade
//! which changes it is noticed. The decision is recorded in
//! `docs/design/bridges-and-beeper.md`.
//!
//! Rejecting a `null` forwarding chain is reported upstream as
//! matrix-org/matrix-rust-sdk#7629. Once an SDK upgrade includes the fix,
//! `null_forwarding_chain_is_rejected_by_the_sdk` fails: it should then assert
//! that the `null` entry parses with an empty chain.

use matrix_sdk_base::crypto::{
    olm::BackedUpRoomKey,
    vodozemac::{
        Curve25519PublicKey,
        megolm::{GroupSession, InboundGroupSession, SessionConfig},
    },
};
use serde_json::{Value, json};

/// A decrypted backup entry made of throwaway keys.
fn entry() -> Value {
    let outbound = GroupSession::new(SessionConfig::version_1());
    let session_key = InboundGroupSession::new(&outbound.session_key(), SessionConfig::version_1())
        .export_at_first_known_index();

    json!({
        "algorithm": "m.megolm.v1.aes-sha2",
        "sender_key": Curve25519PublicKey::from_bytes([1; 32]).to_base64(),
        "session_key": session_key.to_base64(),
        "sender_claimed_keys": {},
        "forwarding_curve25519_key_chain": [],
    })
}

fn parse(entry: Value) -> Result<BackedUpRoomKey, serde_json::Error> {
    serde_json::from_value(entry)
}

#[test]
fn empty_or_missing_forwarding_chain_is_accepted() {
    let empty = entry();
    let mut missing = entry();
    missing
        .as_object_mut()
        .expect("the entry is an object")
        .remove("forwarding_curve25519_key_chain");

    for entry in [empty, missing] {
        let key = parse(entry).expect("the entry should deserialize");
        assert_eq!(key.forwarding_curve25519_key_chain.len(), 0);
    }
}

#[test]
fn null_forwarding_chain_is_rejected_by_the_sdk() {
    let mut entry = entry();
    entry["forwarding_curve25519_key_chain"] = Value::Null;

    // `BackedUpRoomKey` is not `Debug`, so `expect_err` is not available.
    let Err(error) = parse(entry) else {
        panic!(
            "matrix-sdk now accepts a null forwarding chain \
             (matrix-org/matrix-rust-sdk#7629): assert that this entry parses with \
             an empty chain, and update the #2854 decision in \
             docs/design/bridges-and-beeper.md"
        );
    };
    assert!(
        error.to_string().starts_with("invalid type: null"),
        "unexpected error: {error}"
    );
}
