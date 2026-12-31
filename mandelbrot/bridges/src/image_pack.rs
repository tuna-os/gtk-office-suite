//! Sticker and custom emoji packs: the spec's `m.room.image_pack` state and
//! `m.image_pack.rooms` account data, and the `im.ponies.*` events they grew
//! out of (MSC2545), which have the same shape.
//!
//! The content is written by other people, so an unusable entry is skipped
//! rather than failing the pack around it.

use std::collections::BTreeSet;

use ruma::{
    OwnedMxcUri, OwnedRoomId,
    events::{
        room::{
            ImageInfo,
            image_pack::{ImagePackMeta, PackUsage},
            message::{Relation, RoomMessageEventContentWithoutRelation},
        },
        sticker::{StickerEventContent, StickerEventContentWithoutRelation},
    },
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::custom_emoji::name_emoji;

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
#[derive(Clone, Debug)]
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

/// A pack event read from a room's state.
#[derive(Clone, Debug)]
pub struct RoomPackEvent {
    pub room_id: OwnedRoomId,
    /// One of [`ROOM_PACK_TYPES`].
    pub event_type: String,
    pub state_key: String,
    pub content: Value,
}

/// A pack offered for one usage.
#[derive(Clone, Debug)]
pub struct OfferedPack {
    /// The room of the pack, or `None` for the user's own pack.
    pub room_id: Option<OwnedRoomId>,
    pub name: Option<String>,
    pub images: Vec<PackImage>,
}

/// The packs to offer for `usage`: the user's own, then the current `room`'s,
/// then those `enabled` everywhere.
///
/// A pack is identified by its room and state key, so it is listed once, and
/// the stable event type wins over the `im.ponies` one, even if it was
/// emptied or redacted.
///
/// Custom emoji get shortcodes that are typable and unique, which may differ
/// from the names in their packs.
pub fn offered_packs(
    usage: &PackUsage,
    user: Option<&Value>,
    room: Vec<RoomPackEvent>,
    enabled: Vec<RoomPackEvent>,
) -> Vec<OfferedPack> {
    let user = user.and_then(|content| offered_pack(usage, None, content));
    let mut packs: Vec<_> = user.into_iter().collect();
    let mut seen = BTreeSet::new();

    for mut events in [room, enabled] {
        events.sort_by_cached_key(|event| {
            (
                event.room_id.clone(),
                event.state_key.clone(),
                event.event_type != ROOM_PACK_TYPES[0],
            )
        });
        for event in events {
            if seen.insert((event.room_id.clone(), event.state_key)) {
                packs.extend(offered_pack(usage, Some(event.room_id), &event.content));
            }
        }
    }

    if *usage == PackUsage::Emoticon {
        name_emoji(&mut packs);
    }

    packs
}

fn offered_pack(
    usage: &PackUsage,
    room_id: Option<OwnedRoomId>,
    content: &Value,
) -> Option<OfferedPack> {
    parse_pack(content)
        .filter(|pack| match usage {
            PackUsage::Emoticon => pack.emoticons,
            _ => pack.stickers,
        })
        .map(|pack| OfferedPack {
            room_id,
            name: pack.name,
            images: pack.images,
        })
}

/// The content of the `m.sticker` event that sends `image`.
pub fn sticker_content(image: &PackImage) -> StickerEventContent {
    StickerEventContent::new(
        image.body.clone(),
        image.info.clone().unwrap_or_default(),
        image.url.clone(),
    )
}

/// The reply or thread relation of a message, for a sticker.
pub fn sticker_relation(
    relation: Option<Relation<RoomMessageEventContentWithoutRelation>>,
) -> Option<Relation<StickerEventContentWithoutRelation>> {
    match relation? {
        Relation::Reply(reply) => Some(Relation::Reply(reply)),
        Relation::Thread(thread) => Some(Relation::Thread(thread)),
        _ => None,
    }
}

fn object<'a>(content: &'a Value, field: &str) -> Option<&'a Map<String, Value>> {
    content.get(field)?.as_object()
}

#[cfg(test)]
mod tests {
    use ruma::events::{
        relation::{InReplyTo, Reply, Thread},
        room::message::RoomMessageEventContent,
    };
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

    fn event(room: &str, event_type: &str, state_key: &str, name: &str) -> RoomPackEvent {
        RoomPackEvent {
            room_id: OwnedRoomId::try_from(room).unwrap(),
            event_type: event_type.to_owned(),
            state_key: state_key.to_owned(),
            content: json!({
                "pack": { "display_name": name },
                "images": { "a": { "url": "mxc://example.org/a" } },
            }),
        }
    }

    fn names(packs: &[OfferedPack]) -> Vec<&str> {
        packs.iter().filter_map(|p| p.name.as_deref()).collect()
    }

    const STABLE: &str = ROOM_PACK_TYPES[0];
    const LEGACY: &str = ROOM_PACK_TYPES[1];

    #[test]
    fn collects_user_then_room_then_enabled_packs() {
        let user = json!({
            "pack": { "display_name": "Mine" },
            "images": { "a": { "url": "mxc://example.org/a" } },
        });
        let room = vec![
            event("!here:example.org", STABLE, "b", "Room B"),
            event("!here:example.org", STABLE, "a", "Room A"),
        ];
        let enabled = vec![
            event("!other:example.org", STABLE, "", "Other"),
            event("!here:example.org", STABLE, "a", "Room A"),
        ];
        let packs = offered_packs(&PackUsage::Sticker, Some(&user), room, enabled);
        assert_eq!(names(&packs), ["Mine", "Room A", "Room B", "Other"]);
        assert_eq!(packs[0].room_id, None);
        assert_eq!(packs[3].room_id.as_deref().unwrap(), "!other:example.org");
    }

    #[test]
    fn stable_type_preferred() {
        let room = vec![
            event("!here:example.org", LEGACY, "", "Legacy"),
            event("!here:example.org", STABLE, "", "Stable"),
            event("!here:example.org", LEGACY, "old", "Only legacy"),
        ];
        let packs = offered_packs(&PackUsage::Sticker, None, room, Vec::new());
        assert_eq!(names(&packs), ["Stable", "Only legacy"]);
    }

    #[test]
    fn drops_empty_redacted_and_emoji_only_packs() {
        let mut redacted = event("!here:example.org", STABLE, "redacted", "");
        redacted.content = json!({});
        let mut empty = event("!here:example.org", STABLE, "empty", "");
        empty.content = json!({ "images": {} });
        let mut emoji = event("!here:example.org", STABLE, "emoji", "");
        emoji.content["pack"]["usage"] = json!(["emoticon"]);
        // A removed stable pack doesn't bring back its old legacy copy.
        let mut removed = event("!here:example.org", STABLE, "removed", "");
        removed.content = json!({});
        let old = event("!here:example.org", LEGACY, "removed", "Old");
        let user = json!({ "images": {} });
        let room = vec![redacted, empty, emoji, old, removed];
        assert!(offered_packs(&PackUsage::Sticker, Some(&user), room, Vec::new()).is_empty());
    }

    #[test]
    fn collects_emoji_packs() {
        let user = json!({
            "pack": { "display_name": "Mine", "usage": ["emoticon"] },
            "images": { "a": { "url": "mxc://example.org/a" } },
        });
        let mut stickers = event("!here:example.org", STABLE, "s", "Stickers only");
        stickers.content["pack"]["usage"] = json!(["sticker"]);
        let room = vec![
            stickers,
            event("!here:example.org", LEGACY, "a", "Legacy"),
            event("!here:example.org", STABLE, "a", "Both"),
        ];
        let enabled = vec![
            event("!here:example.org", STABLE, "a", "Both"),
            event("!other:example.org", STABLE, "", "Other"),
        ];
        let packs = offered_packs(&PackUsage::Emoticon, Some(&user), room, enabled);
        assert_eq!(names(&packs), ["Mine", "Both", "Other"]);
    }

    #[test]
    fn sticker_from_pack_image() {
        let pack = parse_pack(&json!({ "images": {
            "cat": { "url": "mxc://example.org/cat", "body": "A cat", "info": { "w": 64 } },
            "dog": { "url": "mxc://example.org/dog" },
        }}))
        .unwrap();
        let content = serde_json::to_value(sticker_content(&pack.images[0])).unwrap();
        assert_eq!(
            content,
            json!({ "body": "A cat", "url": "mxc://example.org/cat", "info": { "w": 64 } })
        );
        let content = serde_json::to_value(sticker_content(&pack.images[1])).unwrap();
        assert_eq!(
            content,
            json!({ "body": "dog", "url": "mxc://example.org/dog", "info": {} })
        );
    }

    #[test]
    fn sticker_keeps_reply_and_thread_relations() {
        let event_id = ruma::owned_event_id!("$a:example.org");
        let root = ruma::owned_event_id!("$root:example.org");
        for relation in [
            Relation::Reply(Reply::new(InReplyTo::new(event_id.clone()))),
            Relation::Thread(Thread::plain(root, event_id)),
        ] {
            let message = json!({ "msgtype": "m.text", "body": "" });
            let mut message: RoomMessageEventContent = serde_json::from_value(message).unwrap();
            message.relates_to = Some(relation);
            let mut content = sticker_content(
                &parse_pack(&json!({
                    "images": { "a": { "url": "mxc://example.org/a" } },
                }))
                .unwrap()
                .images[0],
            );
            content.relates_to = sticker_relation(message.relates_to.clone());
            assert_eq!(
                serde_json::to_value(content).unwrap()["m.relates_to"],
                serde_json::to_value(message).unwrap()["m.relates_to"],
            );
        }
    }
}
