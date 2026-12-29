//! Sticker and custom emoji packs: the spec's `m.room.image_pack` state and
//! `m.image_pack.rooms` account data, and the `im.ponies.*` events they grew
//! out of (MSC2545), which have the same shape.
//!
//! The content is written by other people, so an unusable entry is skipped
//! rather than failing the pack around it.

use ruma::{
    OwnedMxcUri, OwnedRoomId,
    events::room::{
        ImageInfo,
        image_pack::{ImagePackMeta, PackUsage},
    },
};
use serde::Deserialize;
use serde_json::{Map, Value};

/// State event types of a room's packs; the state key identifies the pack.
pub const ROOM_PACK_TYPES: [&str; 2] = ["m.room.image_pack", "im.ponies.room_emotes"];
/// Account data type of the user's own pack (never made it into the spec).
pub const USER_PACK_TYPE: &str = "im.ponies.user_emotes";
/// Account data types naming the room packs the user enabled everywhere.
pub const ENABLED_PACKS_TYPES: [&str; 2] = ["m.image_pack.rooms", "im.ponies.emote_rooms"];

/// A pack with at least one usable image.
#[derive(Debug)]
pub struct ImagePack {
    /// `None` when unnamed: a room pack then goes by the room's name.
    pub name: Option<String>,
    /// Whether the images can be sent as stickers.
    pub stickers: bool,
    /// Whether the images can be used inline, as custom emoji.
    pub emoticons: bool,
    pub images: Vec<PackImage>,
}

/// One image of a pack.
#[derive(Debug)]
pub struct PackImage {
    pub shortcode: String,
    pub url: OwnedMxcUri,
    /// The text fallback: the image's body, or else its shortcode.
    pub body: String,
    pub info: Option<ImageInfo>,
}

/// Parses the content of a user or room pack event.
pub fn parse_pack(content: &Value) -> Option<ImagePack> {
    let images: Vec<_> = object(content, "images")?
        .iter()
        .filter_map(|(shortcode, image)| parse_image(shortcode, image))
        .collect();
    if images.is_empty() {
        return None;
    }
    let meta = content
        .get("pack")
        .and_then(|pack| ImagePackMeta::deserialize(pack).ok())
        .unwrap_or_default();
    // No usage given means every usage.
    let allows = |usage| meta.usage.is_empty() || meta.usage.contains(&usage);
    Some(ImagePack {
        stickers: allows(PackUsage::Sticker),
        emoticons: allows(PackUsage::Emoticon),
        name: meta.display_name,
        images,
    })
}

fn parse_image(shortcode: &str, image: &Value) -> Option<PackImage> {
    let url = OwnedMxcUri::from(image.get("url")?.as_str()?);
    if !url.is_valid() {
        return None;
    }
    let body = image.get("body").and_then(Value::as_str);
    Some(PackImage {
        shortcode: shortcode.to_owned(),
        url,
        body: body
            .filter(|b| !b.is_empty())
            .unwrap_or(shortcode)
            .to_owned(),
        info: image
            .get("info")
            .and_then(|info| ImageInfo::deserialize(info).ok()),
    })
}

/// The `(room, state key)` of each pack named by an [`ENABLED_PACKS_TYPES`]
/// content.
pub fn enabled_room_packs(content: &Value) -> Vec<(OwnedRoomId, String)> {
    object(content, "rooms")
        .into_iter()
        .flatten()
        .filter_map(|(room, keys)| Some((OwnedRoomId::try_from(room.as_str()).ok()?, keys)))
        .flat_map(|(room, keys)| {
            let keys = keys.as_object().into_iter().flatten();
            keys.map(move |(key, _)| (room.clone(), key.clone()))
        })
        .collect()
}

fn object<'a>(content: &'a Value, field: &str) -> Option<&'a Map<String, Value>> {
    content.get(field)?.as_object()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn user_pack() {
        let pack = parse_pack(&json!({ "images": {
            "cat": { "url": "mxc://example.org/cat", "info": { "w": 64 } },
            "dog": { "url": "mxc://example.org/dog", "body": "A dog" },
        }}))
        .unwrap();
        assert_eq!(pack.name, None);
        assert!(pack.stickers && pack.emoticons);
        let bodies: Vec<_> = pack.images.iter().map(|i| i.body.as_str()).collect();
        assert_eq!(bodies, ["cat", "A dog"]);
        assert!(pack.images[0].info.is_some());
    }

    #[test]
    fn room_pack() {
        let pack = parse_pack(&json!({
            "pack": { "display_name": "Office", "usage": ["sticker"] },
            "images": { "ok": { "url": "mxc://example.org/ok" } },
        }))
        .unwrap();
        assert_eq!(pack.name.as_deref(), Some("Office"));
        assert!(pack.stickers && !pack.emoticons);
    }

    #[test]
    fn enabled_packs() {
        let packs = enabled_room_packs(&json!({ "rooms": {
            "!a:example.org": { "": {}, "work": {} },
            "not a room": { "x": {} },
            "!b:example.org": 1,
        }}));
        let keys: Vec<_> = packs
            .iter()
            .map(|(r, k)| (r.as_str(), k.as_str()))
            .collect();
        assert_eq!(keys, [("!a:example.org", ""), ("!a:example.org", "work")]);
    }

    #[test]
    fn malformed() {
        for content in [json!(null), json!({}), json!({ "images": [] })] {
            assert!(parse_pack(&content).is_none(), "{content}");
            assert!(enabled_room_packs(&content).is_empty(), "{content}");
        }
        let pack = parse_pack(&json!({
            "pack": { "display_name": 1 },
            "images": {
                "web": { "url": "https://example.org/a.png" },
                "none": {},
                "text": "mxc://example.org/a",
                "info": { "url": "mxc://example.org/b", "info": { "w": -1 } },
            },
        }))
        .unwrap();
        assert_eq!(pack.name, None);
        assert_eq!(pack.images.len(), 1);
        assert!(pack.images[0].info.is_none());
    }
}
