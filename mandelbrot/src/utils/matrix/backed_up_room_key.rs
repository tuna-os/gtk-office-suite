//! Room keys in a key backup written by other clients (#2854).
//!
//! matrix-sdk decrypts each session it downloads from the backup and parses
//! it as a [`BackedUpRoomKey`]. An entry that does not parse is skipped with
//! "Couldn't decrypt a room key we downloaded from backups", and the messages
//! that session encrypted stay undecryptable.
//!
//! mautrix-go wrote `"forwarding_curve25519_key_chain": null` for a session
//! that was never forwarded (Go encodes a nil slice as `null`) until
//! mautrix/go@0ffe3524 on 2025-05-06. gomuks has uploaded the room keys it
//! receives to the backup since 2024-10-27, so backups written in between,
//! Beeper accounts among them, still hold such entries. matrix-sdk accepts the
//! field missing but not `null`, and it parses the entry inside the backup
//! download with no hook in between, so the fix is upstream:
//! <https://github.com/matrix-org/matrix-rust-sdk/issues/7629>.
//!
//! The fixture is one such entry, built from throwaway keys.

use matrix_sdk_base::crypto::olm::BackedUpRoomKey;
use serde_json::{Value, json};

const NULL_CHAIN: &str = include_str!("backed_up_room_key_null_chain.json");

/// Parse a decrypted backup entry the way matrix-sdk does.
fn parse(entry: &str) -> Result<BackedUpRoomKey, serde_json::Error> {
    serde_json::from_slice(entry.as_bytes())
}

#[test]
fn null_forwarding_chain_is_rejected_by_the_sdk() {
    // This starts failing once matrix-sdk accepts `null` here
    // (matrix-org/matrix-rust-sdk#7629). Then assert that the fixture parses
    // with an empty chain instead.
    let Err(error) = parse(NULL_CHAIN) else {
        panic!("matrix-sdk now accepts a null forwarding chain");
    };
    assert!(
        error
            .to_string()
            .starts_with("invalid type: null, expected a sequence"),
        "{error}"
    );
}

#[test]
fn only_the_null_forwarding_chain_stops_the_fixture_from_parsing() {
    let mut entry: Value = serde_json::from_str(NULL_CHAIN).unwrap();

    entry["forwarding_curve25519_key_chain"] = json!([]);
    parse(&entry.to_string()).expect("an empty chain parses");

    entry
        .as_object_mut()
        .unwrap()
        .remove("forwarding_curve25519_key_chain");
    parse(&entry.to_string()).expect("a missing chain parses");
}
