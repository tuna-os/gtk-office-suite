//! Files encrypted the way Beeper's bridges do it ([MSC4571], FLOE).
//!
//! Media that a bridge leaves on its network, such as Signal's, is encrypted
//! while somebody downloads it, so its hash can't be in the message. The
//! Matrix SDK knows neither this encryption nor a `file` without `hashes`: it
//! fails to read the whole message, and it can't decrypt the file.
//!
//! [MSC4571]: https://github.com/matrix-org/matrix-spec-proposals/pull/4571

use ring::{aead, hmac};
use ruma::{
    events::{
        AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent,
        room::{EncryptedFile, EncryptedFileHashAlgorithm, message::RoomMessageEventContent},
        sticker::StickerEventContent,
    },
    serde::{Base64, Raw, base64::Standard},
};
use serde_json::{Map, Value, json};

/// The `v` of an `EncryptedFile` that is encrypted this way.
pub const VERSION: &str = "com.beeper.floe.v1";

/// The size of every encrypted segment but the last one.
const SEGMENT: usize = 4096;
/// The length in front of every segment.
const PREFIX: usize = 4;
/// The nonce after the length.
const NONCE: usize = 12;
/// What a segment holds besides its ciphertext: length, nonce and tag.
const OVERHEAD: usize = PREFIX + NONCE + 16;
/// AES-256-GCM, SHA-384, segments of 4 KiB and an IV of 32 bytes.
const PARAMS: [u8; 10] = [0, 0, 0, 0, 0x10, 0, 0, 0, 0, 32];
/// The length of the IV in the header.
const IV: usize = 32;
/// The length of the tag in the header.
const HEADER_TAG: usize = 32;
/// One segment key is good for this many segments (as a power of two).
const KEY_ROTATION: u32 = 20;

/// Why a file could not be decrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FloeError {
    /// The message has no usable key or header.
    #[error("the key or header of the encrypted file is missing or malformed")]
    Key,
    /// The data doesn't have the hash that the message gave for it.
    #[error("the hash of the encrypted file differs")]
    Hash,
    /// The header belongs to another key or to other parameters.
    #[error("the header of the encrypted file doesn't match")]
    Header,
    /// The data is not complete.
    #[error("the encrypted file is cut short")]
    Truncated,
    /// A segment is not what was encrypted.
    #[error("the encrypted file was changed")]
    Segment,
}

/// Whether this file is encrypted this way.
pub fn is_floe(file: &EncryptedFile) -> bool {
    file.info.version() == VERSION
}

/// Decrypt the downloaded `data` of the given file.
///
/// The hash is checked when the message has one.
pub fn decrypt_file(file: &EncryptedFile, data: &[u8]) -> Result<Vec<u8>, FloeError> {
    let info = file.info.data();
    let bytes = |name: &str| {
        info.get(name)
            .and_then(Value::as_str)
            .and_then(|text| Base64::<Standard>::parse(text).ok())
            .ok_or(FloeError::Key)
    };
    let sha256 = file
        .hashes
        .get(&EncryptedFileHashAlgorithm::Sha256)
        .map(ruma::events::room::EncryptedFileHash::as_bytes);

    decrypt(
        data,
        bytes("floe_key")?.as_bytes(),
        bytes("floe_header")?.as_bytes(),
        sha256,
    )
}

/// Decrypt `data` with the given key and header.
///
/// Fails unless the data is exactly what was encrypted, whole.
pub fn decrypt(
    data: &[u8],
    key: &[u8],
    header: &[u8],
    sha256: Option<&[u8]>,
) -> Result<Vec<u8>, FloeError> {
    if sha256.is_some_and(|expected| {
        ring::digest::digest(&ring::digest::SHA256, data).as_ref() != expected
    }) {
        return Err(FloeError::Hash);
    }
    if key.len() != 32 || header.len() != PARAMS.len() + IV + HEADER_TAG {
        return Err(FloeError::Key);
    }

    let (params, rest) = header.split_at(PARAMS.len());
    let (iv, tag) = rest.split_at(IV);
    if params != PARAMS || !same(&derive(key, iv, b"HEADER_TAG:")[..HEADER_TAG], tag) {
        return Err(FloeError::Header);
    }
    let message_key = derive(key, iv, b"MESSAGE_KEY:");

    let segments = data.len().div_ceil(SEGMENT).max(1);
    if data.len() < (segments - 1) * SEGMENT + OVERHEAD {
        return Err(FloeError::Truncated);
    }

    let mut plain = Vec::with_capacity(data.len() - segments * OVERHEAD);
    let mut segment_key = None;
    for (at, segment) in (0_u64..).zip(data.chunks(SEGMENT)) {
        let last = at + 1 == segments as u64;
        let (prefix, rest) = segment.split_at(PREFIX);
        let expected = if last {
            u32::try_from(segment.len()).map_err(|_| FloeError::Truncated)?
        } else {
            u32::MAX
        };
        if prefix != expected.to_be_bytes() {
            return Err(FloeError::Truncated);
        }

        if segment_key.is_none() || at % (1 << KEY_ROTATION) == 0 {
            let first = (at >> KEY_ROTATION) << KEY_ROTATION;
            let purpose = [b"DEK:".as_slice(), &first.to_be_bytes()].concat();
            let key = aead::UnboundKey::new(
                &aead::AES_256_GCM,
                &derive(&message_key, iv, &purpose)[..32],
            )
            .map_err(|_| FloeError::Key)?;
            segment_key = Some(aead::LessSafeKey::new(key));
        }

        let (nonce, sealed) = rest.split_at(NONCE);
        let nonce =
            aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| FloeError::Segment)?;
        let mut aad = [0; 9];
        aad[..8].copy_from_slice(&at.to_be_bytes());
        aad[8] = u8::from(last);

        let mut buffer = sealed.to_vec();
        let opened = segment_key
            .as_ref()
            .ok_or(FloeError::Key)?
            .open_in_place(nonce, aead::Aad::from(aad), &mut buffer)
            .map_err(|_| FloeError::Segment)?;
        plain.extend_from_slice(opened);
    }

    Ok(plain)
}

/// HKDF-Expand with SHA-384, of one block.
fn derive(from: &[u8], iv: &[u8], purpose: &[u8]) -> [u8; 48] {
    let key = hmac::Key::new(hmac::HMAC_SHA384, from);
    let mut context = hmac::Context::with_key(&key);
    for part in [&PARAMS[..], iv, purpose, &[1]] {
        context.update(part);
    }

    let mut block = [0; 48];
    block.copy_from_slice(context.sign().as_ref());
    block
}

/// Compare two secrets of the same length in constant time.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |all, (a, b)| all | (a ^ b)) == 0
}

/// The content of a media message that the SDK couldn't read.
#[derive(Debug, Clone)]
pub enum FloeContent {
    /// An `m.room.message` event.
    Message(Box<RoomMessageEventContent>),
    /// An `m.sticker` event.
    Sticker(Box<StickerEventContent>),
}

/// The given event, with an empty `hashes` map added to each of its FLOE
/// files that has none, so that it can be deserialized.
///
/// Returns `None` if there is nothing to add. Files of other versions are left
/// alone: their hash is what protects them.
pub fn with_floe_hashes(raw: &Raw<AnySyncTimelineEvent>) -> Option<Raw<AnySyncTimelineEvent>> {
    let mut event: Map<String, Value> = raw.deserialize_as_unchecked().ok()?;
    let content = event.get_mut("content")?;

    let mut changed = add_hashes(content);
    if let Some(new_content) = content.get_mut("m.new_content") {
        changed |= add_hashes(new_content);
    }
    if !changed {
        return None;
    }

    serde_json::value::to_raw_value(&event)
        .ok()
        .map(Raw::from_json)
}

/// Add the missing `hashes` of the FLOE files of the given content.
fn add_hashes(content: &mut Value) -> bool {
    let add = |file: Option<&mut Value>| {
        let Some(file) = file.and_then(Value::as_object_mut) else {
            return false;
        };
        if file.get("v").and_then(Value::as_str) != Some(VERSION) || file.contains_key("hashes") {
            return false;
        }
        file.insert("hashes".to_owned(), json!({}));
        true
    };

    let file = add(content.get_mut("file"));
    let thumbnail = add(content
        .get_mut("info")
        .and_then(|info| info.get_mut("thumbnail_file")));
    file || thumbnail
}

/// Read a media message that the SDK couldn't read because one of its FLOE
/// files has no hash.
///
/// Returns `None` for every other event, and for edits: what they replace is
/// shown as it was.
pub fn read_floe_content(raw: &Raw<AnySyncTimelineEvent>) -> Option<FloeContent> {
    let AnySyncTimelineEvent::MessageLike(event) = with_floe_hashes(raw)?.deserialize().ok()?
    else {
        return None;
    };
    let is_edit = raw
        .get_field::<Value>("content")
        .ok()
        .flatten()
        .is_some_and(|content| content["m.relates_to"]["rel_type"] == "m.replace");
    if is_edit {
        return None;
    }

    match event {
        AnySyncMessageLikeEvent::RoomMessage(SyncMessageLikeEvent::Original(event)) => {
            Some(FloeContent::Message(Box::new(event.content)))
        }
        AnySyncMessageLikeEvent::Sticker(SyncMessageLikeEvent::Original(event)) => {
            Some(FloeContent::Sticker(Box::new(event.content)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use ruma::events::room::{MediaSource, message::MessageType};

    use super::*;

    /// Made with the FLOE code of the bridges themselves (mautrix-go 0.34.0):
    /// byte `i` of each file is `i * 7 % 251`.
    const SAMPLES: &str = include_str!("../tests/fixtures/floe.json");

    struct Sample {
        size: usize,
        key: String,
        header: String,
        sha256: String,
        data: Vec<u8>,
    }

    fn samples() -> Vec<Sample> {
        serde_json::from_str::<Vec<Value>>(SAMPLES)
            .unwrap()
            .into_iter()
            .map(|sample| {
                let text = |name: &str| sample[name].as_str().unwrap().to_owned();
                Sample {
                    size: usize::try_from(sample["size"].as_u64().unwrap()).unwrap(),
                    key: text("key"),
                    header: text("header"),
                    sha256: text("sha256"),
                    data: Base64::<Standard>::parse(text("data"))
                        .unwrap()
                        .into_inner(),
                }
            })
            .collect()
    }

    fn file(sample: &Sample, hash: Option<&str>) -> Value {
        let mut file = json!({
            "v": VERSION,
            "url": "mxc://signal.example.org/photo",
            "floe_key": sample.key,
            "floe_header": sample.header,
        });
        if let Some(hash) = hash {
            file["hashes"] = json!({ "sha256": hash });
        }
        file
    }

    fn open(sample: &Sample, hash: Option<&str>, data: &[u8]) -> Result<Vec<u8>, FloeError> {
        let mut file = file(sample, hash);
        if hash.is_none() {
            file["hashes"] = json!({});
        }
        decrypt_file(&serde_json::from_value(file).unwrap(), data)
    }

    fn event(event_type: &str, content: &Value) -> Raw<AnySyncTimelineEvent> {
        serde_json::from_value(json!({
            "type": event_type,
            "event_id": "$photo",
            "sender": "@signal_alex:example.org",
            "origin_server_ts": 1_700_000_000_000_u64,
            "content": content,
        }))
        .unwrap()
    }

    #[test]
    fn files_of_the_bridges_open() {
        let samples = samples();
        assert_eq!(
            samples.iter().map(|s| s.size).collect::<Vec<_>>(),
            [0, 11, 4064, 4065, 8128, 10000]
        );

        for sample in &samples {
            let expected: Vec<u8> = (0..sample.size)
                .map(|i| u8::try_from(i * 7 % 251).unwrap())
                .collect();
            assert_eq!(open(sample, None, &sample.data).unwrap(), expected);
            assert_eq!(
                open(sample, Some(&sample.sha256), &sample.data).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn a_file_that_is_not_what_was_sent_does_not_open() {
        let samples = samples();
        let sample = samples.last().unwrap();
        let data = &sample.data;

        for at in [0, 5, 20, 4096, data.len() - 1] {
            let mut changed = data.clone();
            changed[at] = changed[at].wrapping_add(1);
            assert!(open(sample, None, &changed).is_err(), "byte {at}");
        }
        for length in [0, 10, 4096, 8192, data.len() - 1] {
            assert!(open(sample, None, &data[..length]).is_err(), "{length}");
        }
        let swapped = [&data[4096..8192], &data[..4096], &data[8192..]].concat();
        assert!(open(sample, None, &swapped).is_err());

        assert_eq!(
            open(sample, Some(&samples[0].sha256), data),
            Err(FloeError::Hash)
        );

        let mut other_key = file(sample, None);
        other_key["floe_key"] = json!(samples[0].key);
        other_key["hashes"] = json!({});
        let other_key: EncryptedFile = serde_json::from_value(other_key).unwrap();
        assert_eq!(decrypt_file(&other_key, data), Err(FloeError::Header));

        let no_key: EncryptedFile = serde_json::from_value(json!({
            "v": VERSION, "url": "mxc://signal.example.org/photo", "hashes": {},
        }))
        .unwrap();
        assert_eq!(decrypt_file(&no_key, data), Err(FloeError::Key));
    }

    #[test]
    fn a_photo_without_a_hash_is_read() {
        let samples = samples();
        let raw = event(
            "m.room.message",
            &json!({
                "msgtype": "m.image",
                "body": "The lake",
                "filename": "image.png",
                "info": { "thumbnail_file": file(&samples[1], None) },
                "file": file(&samples[1], None),
            }),
        );
        assert!(raw.deserialize().is_err(), "ruma requires the hashes");

        let Some(FloeContent::Message(content)) = read_floe_content(&raw) else {
            panic!("the photo should be read");
        };
        let MessageType::Image(image) = content.msgtype else {
            panic!("unexpected message type");
        };
        assert_eq!(image.body, "The lake");
        let MediaSource::Encrypted(source) = image.source else {
            panic!("unexpected source");
        };
        assert!(is_floe(&source));
        assert_eq!(decrypt_file(&source, &samples[1].data).unwrap().len(), 11);
        assert!(image.info.unwrap().thumbnail_source.is_some());
    }

    #[test]
    fn a_sticker_without_a_hash_is_read() {
        let samples = samples();
        let raw = event(
            "m.sticker",
            &json!({ "body": "cat", "info": {}, "file": file(&samples[1], None) }),
        );
        assert!(matches!(
            read_floe_content(&raw),
            Some(FloeContent::Sticker(_))
        ));
    }

    #[test]
    fn other_events_are_left_to_the_sdk() {
        let samples = samples();
        // An edit is not shown beside what it replaces.
        let photo =
            json!({ "msgtype": "m.image", "body": "a.png", "file": file(&samples[1], None) });
        let mut edit = photo.clone();
        edit["m.new_content"] = photo;
        edit["m.relates_to"] = json!({ "rel_type": "m.replace", "event_id": "$other" });
        assert!(read_floe_content(&event("m.room.message", &edit)).is_none());

        // A v2 file without its hash stays unreadable.
        let v2 = json!({
            "msgtype": "m.image",
            "body": "a.png",
            "file": { "v": "v2", "url": "mxc://example.org/a" },
        });
        assert!(with_floe_hashes(&event("m.room.message", &v2)).is_none());

        // With its hash, the SDK reads the message itself.
        let hashed = json!({
            "msgtype": "m.image",
            "body": "a.png",
            "file": file(&samples[1], Some(&samples[1].sha256)),
        });
        let raw = event("m.room.message", &hashed);
        assert!(raw.deserialize().is_ok());
        assert!(read_floe_content(&raw).is_none());
    }
}
