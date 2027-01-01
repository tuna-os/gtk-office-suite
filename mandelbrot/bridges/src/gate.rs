//! Deciding which actions to offer in a bridged room (spec R4).
//!
//! [`FeatureGate`] is implemented for `Option<&RoomFeatures>`: a room with
//! no `com.beeper.room_features` event has no known limits, so every check
//! passes. With the event, an action is offered when the network supports it
//! at least partially (see
//! [`SupportLevel::is_usable`](crate::room::SupportLevel::is_usable)).

use std::{collections::BTreeSet, time::Duration};

use ruma::events::room::ImageInfo;

use crate::room::RoomFeatures;

/// Whether a `MatrixRTC` call in a room would reach anyone. The people a bridge
/// stands in for never hear one. Only a bridged group on a server other than
/// Beeper's may have Matrix users besides them.
///
/// `direct` is whether the room is a one-to-one chat.
pub fn call_reaches_anyone(bridged: bool, direct: bool, beeper_account: bool) -> bool {
    !bridged || !(direct || beeper_account)
}

/// The result of checking a file against the room's limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileCheck {
    /// The file can be sent.
    Ok,
    /// The network accepts this type, but not this large.
    TooLarge {
        /// The limit in bytes.
        max_size: u64,
    },
    /// The network doesn't accept this type of file.
    Unsupported,
}

/// What is known about a media file before sending it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaSize {
    /// Width in pixels, for images and videos.
    pub width: Option<u64>,
    /// Height in pixels, for images and videos.
    pub height: Option<u64>,
    /// Duration, for audio and videos.
    pub duration: Option<Duration>,
}

/// The result of checking a media file's dimensions and duration against
/// the room's limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCheck {
    /// Within the limits, or nothing is known.
    Ok,
    /// Wider or taller than the network accepts. A side without a limit
    /// is `None`.
    TooBig {
        /// The width limit in pixels.
        max_width: Option<u32>,
        /// The height limit in pixels.
        max_height: Option<u32>,
    },
    /// Longer than the network accepts.
    TooLong {
        /// The limit in seconds.
        max_duration: u64,
    },
}

/// Whether a file can have a caption, and how long it can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionLimit {
    /// Any caption, or nothing is known.
    Unlimited,
    /// At most this many characters.
    Max(u32),
    /// The network would lose the caption.
    Unsupported,
}

/// How a message's length compares to the network's limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextLength {
    /// No limit, or far from it: nothing to show.
    Fine,
    /// Close to the limit: `remaining` more characters fit.
    Near {
        /// Characters left before the limit.
        remaining: u32,
    },
    /// Over the limit by `excess` characters: the network won't take it.
    Over {
        /// Characters over the limit.
        excess: u32,
    },
}

impl TextLength {
    /// Where a message of `len` characters stands against a limit of `max`.
    ///
    /// The count shows once the message is within a tenth of the limit (at
    /// least the last 20 characters), so short limits warn early enough and
    /// long ones don't distract.
    pub fn of(len: usize, max: u32) -> Self {
        let len = u32::try_from(len).unwrap_or(u32::MAX);
        if len > max {
            return Self::Over { excess: len - max };
        }
        let remaining = max - len;
        if remaining <= (max / 10).max(20) {
            Self::Near { remaining }
        } else {
            Self::Fine
        }
    }

    /// Whether the message can be sent.
    pub fn can_send(self) -> bool {
        !matches!(self, Self::Over { .. })
    }
}

/// Which of the user's reactions to remove before adding another, on a
/// network that keeps at most `max` reactions per user on a message.
///
/// `own` holds the user's current reactions with their timestamps. The
/// oldest go first, as the bridge itself replaces them; with `max` 1 the
/// previous reaction is replaced.
pub fn reactions_to_replace<K>(max: u32, mut own: Vec<(K, u64)>) -> Vec<K> {
    let max = usize::try_from(max).unwrap_or(usize::MAX);
    if max == 0 || own.len() < max {
        return Vec::new();
    }
    own.sort_by_key(|(_, ts)| *ts);
    let excess = own.len() + 1 - max;
    own.into_iter().take(excess).map(|(key, _)| key).collect()
}

/// Which actions a room allows.
pub trait FeatureGate {
    /// Replying to a message.
    fn can_reply(&self) -> bool;
    /// Replying in a thread.
    fn can_thread(&self) -> bool;
    /// Editing a message that is `age` old and was edited `edit_count` times.
    fn can_edit(&self, age: Duration, edit_count: u32) -> bool;
    /// Deleting a message that is `age` old for everyone.
    fn can_delete(&self, age: Duration) -> bool;
    /// Reacting with `key`.
    fn can_react(&self, key: &str) -> bool;
    /// Restricts the reaction picker, if the network only accepts some.
    fn allowed_reactions(&self) -> Option<&[String]>;
    /// Sending a poll.
    fn can_poll(&self) -> bool;
    /// The most answers a poll can have, if the network limits it.
    fn poll_max_options(&self) -> Option<u32>;
    /// The longest a poll answer can be, in characters, if limited.
    fn poll_option_max_length(&self) -> Option<u32>;
    /// Whether duplicate poll answers are allowed.
    fn poll_allows_duplicate_options(&self) -> bool;
    /// Whether poll votes can stay hidden until the poll ends.
    fn poll_allows_hidden_votes(&self) -> bool;
    /// Whether the network only accepts multiple-choice polls.
    fn poll_requires_multiple_choice(&self) -> bool;
    /// Sending a location.
    fn can_send_location(&self) -> bool;
    /// Sending a file of `msgtype` (`m.image`, `m.file`,
    /// `org.matrix.msc3245.voice`, …) with `mime` and `size` bytes.
    fn check_file(&self, msgtype: &str, mime: &str, size: u64) -> FileCheck;
    /// Checks a file of `msgtype` against the network's width, height and
    /// duration limits. What isn't known about the file passes.
    fn check_media(&self, msgtype: &str, media: MediaSize) -> MediaCheck;
    /// Whether any file of `msgtype` can be sent; for showing buttons.
    fn can_send_msgtype(&self, msgtype: &str) -> bool;
    /// Checks the sticker image described by `info` against the network's
    /// type, size and dimension limits. What isn't known about it passes.
    fn check_sticker(&self, info: Option<&ImageInfo>) -> (FileCheck, MediaCheck);
    /// The caption that can go with a file of `msgtype`.
    fn caption_limit(&self, msgtype: &str) -> CaptionLimit;
    /// The longest text message the network accepts, if limited.
    fn max_text_length(&self) -> Option<u32>;
    /// How a text message of `len` characters fits the network's limit.
    fn text_length(&self, len: usize) -> TextLength {
        self.max_text_length()
            .map_or(TextLength::Fine, |max| TextLength::of(len, max))
    }
    /// The most reactions one user can leave on a message, if limited.
    fn max_reactions(&self) -> Option<u32>;
    /// Changing the room state of `event_type` (`m.room.name`, …).
    ///
    /// A bridge that lists no state at all says nothing, so it passes; once
    /// it lists some, a missing type is unsupported, as in mautrix-go.
    fn can_send_state(&self, event_type: &str) -> bool;
    /// Doing member `action` (`invite`, `kick`, `ban`, …) on the network.
    /// Passes when the bridge lists no member actions at all.
    fn can_member_action(&self, action: &str) -> bool;
    /// The formatting in the message `html` that the network would drop, as
    /// mautrix formatting feature names (`bold`, `code_block`, …).
    ///
    /// Empty when the bridge lists no formatting at all; once it lists some,
    /// a feature it leaves out is unsupported, as in mautrix-go.
    fn unsupported_formatting(&self, html: &str) -> Vec<&'static str>;
}

/// The mautrix formatting feature of a link with these attributes: a
/// `matrix.to` link to a user, room or event, or any other link.
///
/// The sigil after `#/` may be percent-encoded, as ruma writes it.
fn matrix_to_link(attrs: &str) -> &'static str {
    let Some((_, target)) = attrs.split_once("https://matrix.to/#/") else {
        return "inline_link";
    };
    let target = target.split(['"', '\'', ' ']).next().unwrap_or_default();
    if target.starts_with('@') || target.starts_with("%40") {
        "user_link"
    } else if !(target.starts_with('#')
        || target.starts_with('!')
        || target.starts_with("%23")
        || target.starts_with("%21"))
    {
        "inline_link"
    } else if target.contains('$') || target.contains("%24") {
        "event_link"
    } else {
        "room_link"
    }
}

/// The mautrix formatting features that the message `html` uses.
///
/// This reads tag names and a few attributes; it is not a full HTML parser,
/// but the composer only produces simple, well-formed markup.
pub fn html_formatting(html: &str) -> BTreeSet<&'static str> {
    let mut used = BTreeSet::new();
    let mut pre_depth = 0usize;
    let mut rest = html;

    while let Some(start) = rest.find('<') {
        let tag = &rest[start + 1..];
        let end = tag.find('>').unwrap_or(tag.len());
        let (closing, tag) = match tag[..end].strip_prefix('/') {
            Some(tag) => (true, tag),
            None => (false, &tag[..end]),
        };
        rest = &rest[(start + 1 + end).min(rest.len())..];

        let name_len = tag
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(tag.len());
        let name = tag[..name_len].to_ascii_lowercase();
        let attrs = &tag[name_len..];

        if name == "pre" {
            if closing {
                pre_depth = pre_depth.saturating_sub(1);
            } else {
                pre_depth += 1;
            }
        }
        if closing {
            continue;
        }

        let feature = match name.as_str() {
            "strong" | "b" => "bold",
            "em" | "i" => "italic",
            "u" => "underline",
            "del" | "s" | "strike" => "strikethrough",
            "pre" => "code_block",
            "code" if pre_depth > 0 => {
                if attrs.contains("language-") {
                    used.insert("code_block.syntax_highlighting");
                }
                continue;
            }
            "code" => "inline_code",
            "blockquote" => "blockquote",
            "ul" => "unordered_list",
            "ol" => "ordered_list",
            "hr" => "horizontal_line",
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "headers",
            "sup" => "superscript",
            "sub" => "subscript",
            "table" => "table",
            "details" => "details_summary",
            "a" => matrix_to_link(attrs),
            "img" if attrs.contains("data-mx-emoticon") => "custom_emoji",
            "span" if attrs.contains("data-mx-spoiler") => "spoiler",
            _ => continue,
        };
        used.insert(feature);
    }

    used
}

fn within(age: Duration, max_secs: Option<u64>) -> bool {
    max_secs.is_none_or(|max| age.as_secs() <= max)
}

impl FeatureGate for Option<&RoomFeatures> {
    fn can_reply(&self) -> bool {
        self.is_none_or(|f| f.reply.is_usable())
    }

    fn can_thread(&self) -> bool {
        self.is_none_or(|f| f.thread.is_usable())
    }

    fn can_edit(&self, age: Duration, edit_count: u32) -> bool {
        self.is_none_or(|f| {
            f.edit.is_usable()
                && within(age, f.edit_max_age)
                && f.edit_max_count
                    .filter(|max| *max > 0)
                    .is_none_or(|max| edit_count < max)
        })
    }

    fn can_delete(&self, age: Duration) -> bool {
        self.is_none_or(|f| f.delete.is_usable() && within(age, f.delete_max_age))
    }

    fn can_react(&self, key: &str) -> bool {
        self.is_none_or(|f| f.allows_reaction(key))
    }

    fn allowed_reactions(&self) -> Option<&[String]> {
        self.and_then(|f| f.allowed_reactions.as_deref())
    }

    fn can_poll(&self) -> bool {
        self.is_none_or(|f| f.poll.is_usable())
    }

    fn poll_max_options(&self) -> Option<u32> {
        self.and_then(|f| f.poll_max_options).filter(|max| *max > 0)
    }

    fn poll_option_max_length(&self) -> Option<u32> {
        self.and_then(|f| f.poll_option_max_length)
            .filter(|max| *max > 0)
    }

    fn poll_allows_duplicate_options(&self) -> bool {
        self.is_none_or(|f| f.poll_duplicate_options.is_usable())
    }

    fn poll_allows_hidden_votes(&self) -> bool {
        self.is_none_or(|f| f.poll_hidden_votes.is_usable())
    }

    fn poll_requires_multiple_choice(&self) -> bool {
        self.is_some_and(|f| f.poll_multiple_choice_only)
    }

    fn can_send_location(&self) -> bool {
        self.is_none_or(|f| f.location_message.is_usable())
    }

    fn can_send_state(&self, event_type: &str) -> bool {
        self.is_none_or(|f| {
            f.state.is_empty()
                || f.state
                    .get(event_type)
                    .copied()
                    .flatten()
                    .is_some_and(|state| state.level.is_usable())
        })
    }

    fn can_member_action(&self, action: &str) -> bool {
        self.is_none_or(|f| {
            f.member_actions.is_empty()
                || f.member_actions
                    .get(action)
                    .is_some_and(|level| level.is_usable())
        })
    }

    fn unsupported_formatting(&self, html: &str) -> Vec<&'static str> {
        let Some(features) = self.filter(|f| !f.formatting.is_empty()) else {
            return Vec::new();
        };
        html_formatting(html)
            .into_iter()
            .filter(|feature| {
                !features
                    .formatting
                    .get(*feature)
                    .is_some_and(|level| level.is_usable())
            })
            .collect()
    }

    fn check_file(&self, msgtype: &str, mime: &str, size: u64) -> FileCheck {
        let Some(features) = self else {
            return FileCheck::Ok;
        };
        match features.file_limit(msgtype, mime) {
            None => FileCheck::Unsupported,
            Some(Some(max_size)) if size > max_size => FileCheck::TooLarge { max_size },
            Some(_) => FileCheck::Ok,
        }
    }

    fn check_media(&self, msgtype: &str, media: MediaSize) -> MediaCheck {
        let Some(limits) = self.and_then(|f| f.file.get(msgtype)) else {
            return MediaCheck::Ok;
        };
        // `0` means no limit, as absent does.
        let max_width = limits.max_width.filter(|&max| max > 0);
        let max_height = limits.max_height.filter(|&max| max > 0);
        let over = |value: Option<u64>, max: Option<u32>| {
            value
                .zip(max)
                .is_some_and(|(value, max)| value > u64::from(max))
        };
        if over(media.width, max_width) || over(media.height, max_height) {
            return MediaCheck::TooBig {
                max_width,
                max_height,
            };
        }
        match (media.duration, limits.max_duration.filter(|&max| max > 0)) {
            (Some(duration), Some(max_duration))
                if duration > Duration::from_secs(max_duration) =>
            {
                MediaCheck::TooLong { max_duration }
            }
            _ => MediaCheck::Ok,
        }
    }

    fn can_send_msgtype(&self, msgtype: &str) -> bool {
        self.is_none_or(|f| {
            f.file.get(msgtype).is_some_and(|file| {
                file.mime_types.is_empty() || file.mime_types.values().any(|l| l.is_usable())
            })
        })
    }

    fn check_sticker(&self, info: Option<&ImageInfo>) -> (FileCheck, MediaCheck) {
        const STICKER: &str = "m.sticker";
        if !self.can_send_msgtype(STICKER) {
            return (FileCheck::Unsupported, MediaCheck::Ok);
        }

        let size = info.and_then(|info| info.size).map(u64::from);
        let mime = info
            .and_then(|info| info.mimetype.as_deref())
            .filter(|mime| !mime.is_empty());
        let file = if let Some(mime) = mime {
            self.check_file(STICKER, mime, size.unwrap_or_default())
        } else {
            let max_size = self.and_then(|f| f.file.get(STICKER)?.max_size);
            match max_size.zip(size) {
                Some((max_size, size)) if size > max_size => FileCheck::TooLarge { max_size },
                _ => FileCheck::Ok,
            }
        };
        let media = MediaSize {
            width: info.and_then(|info| info.width).map(u64::from),
            height: info.and_then(|info| info.height).map(u64::from),
            duration: None,
        };

        (file, self.check_media(STICKER, media))
    }

    fn caption_limit(&self, msgtype: &str) -> CaptionLimit {
        match self.and_then(|f| f.file.get(msgtype)) {
            Some(file) if file.caption.is_lossy() => CaptionLimit::Unsupported,
            // `0` means no limit, as absent does.
            Some(file) => file
                .max_caption_length
                .filter(|&max| max > 0)
                .map_or(CaptionLimit::Unlimited, CaptionLimit::Max),
            None => CaptionLimit::Unlimited,
        }
    }

    fn max_text_length(&self) -> Option<u32> {
        // mautrix omits zero, meaning no limit.
        self.and_then(|f| f.max_text_length).filter(|max| *max > 0)
    }

    fn max_reactions(&self) -> Option<u32> {
        self.and_then(|f| f.reaction_count).filter(|max| *max > 0)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn whatsapp() -> RoomFeatures {
        serde_json::from_value(json!({
            "file": {
                "m.image": {"mime_types": {"image/jpeg": 2, "image/png": 1}, "max_size": 1000},
                "org.matrix.msc3245.voice": {"mime_types": {"audio/ogg": 2}},
                "m.sticker": {"mime_types": {"image/webp": -1}}
            },
            "reply": 2, "edit": 2, "edit_max_age": 900, "delete": 2, "delete_max_age": 172_800,
            "reaction": 2, "allowed_reactions": ["👍", "❤️"], "thread": -2, "poll": 1,
            "max_text_length": 65536
        }))
        .unwrap()
    }

    #[test]
    fn calls_reach_nobody_on_a_bridged_network() {
        // Not bridged: a call reaches whoever is in the room.
        assert!(call_reaches_anyone(false, true, true));
        assert!(call_reaches_anyone(false, false, false));
        // A bridged chat with one person, and every bridged chat of a Beeper
        // account.
        assert!(!call_reaches_anyone(true, true, false));
        assert!(!call_reaches_anyone(true, false, true));
        // A bridged group elsewhere may have Matrix users.
        assert!(call_reaches_anyone(true, false, false));
    }

    #[test]
    fn caption_limit_follows_the_file_type() {
        let f: RoomFeatures = serde_json::from_value(json!({ "file": {
            "m.image": { "caption": 2, "max_caption_length": 100 },
            "m.video": { "caption": 2, "max_caption_length": 0 },
            "m.audio": { "caption": -1 },
            "m.file": { "max_caption_length": 5 },
        }}))
        .unwrap();
        let g = Some(&f);
        assert_eq!(g.caption_limit("m.image"), CaptionLimit::Max(100));
        assert_eq!(g.caption_limit("m.video"), CaptionLimit::Unlimited);
        // The network would lose the caption.
        assert_eq!(g.caption_limit("m.audio"), CaptionLimit::Unsupported);
        // Without a support level the bridge may still have a fallback.
        assert_eq!(g.caption_limit("m.file"), CaptionLimit::Max(5));
        // Nothing is said about this type, or there is no bridge.
        assert_eq!(g.caption_limit("m.sticker"), CaptionLimit::Unlimited);
        let none: Option<&RoomFeatures> = None;
        assert_eq!(none.caption_limit("m.image"), CaptionLimit::Unlimited);
    }

    #[test]
    fn no_features_allows_everything() {
        let none: Option<&RoomFeatures> = None;
        assert!(none.can_reply());
        assert!(none.can_thread());
        assert!(none.can_edit(Duration::from_secs(10_000_000), 99));
        assert!(none.can_react("🦀"));
        assert_eq!(
            none.check_file("m.video", "video/mp4", u64::MAX),
            FileCheck::Ok
        );
        assert!(none.allowed_reactions().is_none());
        assert!(none.max_text_length().is_none());
        assert_eq!(none.text_length(1_000_000), TextLength::Fine);
        assert!(none.max_reactions().is_none());
    }

    #[test]
    fn whatsapp_limits() {
        let f = whatsapp();
        let g = Some(&f);
        assert!(g.can_reply());
        assert!(!g.can_thread());
        assert!(g.can_poll());
        assert!(!g.can_send_location());
        assert!(g.can_edit(Duration::from_secs(60), 0));
        assert!(!g.can_edit(Duration::from_secs(901), 0));
        assert!(g.can_delete(Duration::from_secs(3600)));
        assert!(!g.can_delete(Duration::from_secs(172_801)));
        assert!(g.can_react("👍"));
        assert!(!g.can_react("🦀"));
        assert_eq!(g.allowed_reactions().map(<[String]>::len), Some(2));
        assert_eq!(g.check_file("m.image", "image/jpeg", 10), FileCheck::Ok);
        assert_eq!(
            g.check_file("m.image", "image/jpeg", 1001),
            FileCheck::TooLarge { max_size: 1000 }
        );
        assert_eq!(
            g.check_file("m.image", "image/gif", 10),
            FileCheck::Unsupported
        );
        assert_eq!(
            g.check_file("m.video", "video/mp4", 10),
            FileCheck::Unsupported
        );
        assert!(g.can_send_msgtype("org.matrix.msc3245.voice"));
        assert!(!g.can_send_msgtype("m.sticker"));
        assert!(!g.can_send_msgtype("m.video"));
        assert_eq!(g.max_text_length(), Some(65536));
    }

    #[test]
    fn sticker_limits() {
        fn info(value: serde_json::Value) -> ImageInfo {
            serde_json::from_value(value).unwrap()
        }
        let f: RoomFeatures = serde_json::from_value(json!({ "file": { "m.sticker": {
            "mime_types": {"image/webp": 2, "image/png": -1},
            "max_size": 1000, "max_width": 512, "max_height": 256,
        }}}))
        .unwrap();
        let g = Some(&f);
        let check = |value| g.check_sticker(Some(&info(value)));
        let ok = (FileCheck::Ok, MediaCheck::Ok);

        assert_eq!(
            check(json!({"mimetype": "image/webp", "size": 1000, "w": 512, "h": 256})),
            ok
        );
        assert_eq!(
            check(json!({"mimetype": "image/png"})).0,
            FileCheck::Unsupported
        );
        let too_large = FileCheck::TooLarge { max_size: 1000 };
        assert_eq!(
            check(json!({"mimetype": "image/webp", "size": 1001})).0,
            too_large
        );
        // The size counts even if the type isn't given.
        assert_eq!(check(json!({"size": 1001})).0, too_large);
        let too_big = MediaCheck::TooBig {
            max_width: Some(512),
            max_height: Some(256),
        };
        assert_eq!(check(json!({"w": 513})).1, too_big);
        assert_eq!(check(json!({"h": 257})).1, too_big);

        // What the pack doesn't say passes.
        assert_eq!(check(json!({})), ok);
        assert_eq!(check(json!({"mimetype": ""})), ok);
        assert_eq!(g.check_sticker(None), ok);

        // A network without any usable sticker type takes none.
        let whatsapp = whatsapp();
        assert_eq!(
            Some(&whatsapp).check_sticker(None).0,
            FileCheck::Unsupported
        );
        let none: Option<&RoomFeatures> = None;
        assert_eq!(
            none.check_sticker(Some(&info(json!({"size": 1_000_000})))),
            ok
        );
    }

    #[test]
    fn edit_count_limit() {
        let f: RoomFeatures =
            serde_json::from_value(json!({"edit": 2, "edit_max_count": 2})).unwrap();
        let g = Some(&f);
        assert!(g.can_edit(Duration::ZERO, 1));
        assert!(!g.can_edit(Duration::ZERO, 2));
    }

    #[test]
    fn poll_limits() {
        let f: RoomFeatures = serde_json::from_value(json!({
            "poll": 1, "poll_max_options": 12, "poll_option_max_length": 100
        }))
        .unwrap();
        let g = Some(&f);
        assert!(g.can_poll());
        assert_eq!(g.poll_max_options(), Some(12));
        assert_eq!(g.poll_option_max_length(), Some(100));
        assert!(!f.other.contains_key("poll_max_options"));

        let none: Option<&RoomFeatures> = None;
        assert_eq!(none.poll_max_options(), None);
        assert_eq!(none.poll_option_max_length(), None);
    }

    #[test]
    fn duplicate_poll_answers_follow_the_room_feature() {
        let none: Option<&RoomFeatures> = None;
        assert!(none.poll_allows_duplicate_options());

        let absent: RoomFeatures = serde_json::from_value(json!({})).unwrap();
        assert!(!Some(&absent).poll_allows_duplicate_options());

        for (level, expected) in [(-2, false), (0, false), (1, true), (2, true)] {
            let features: RoomFeatures = serde_json::from_value(json!({
                "poll_duplicate_options": level
            }))
            .unwrap();
            assert_eq!(Some(&features).poll_allows_duplicate_options(), expected);
        }
    }

    #[test]
    fn hidden_poll_votes_follow_the_room_feature() {
        let none: Option<&RoomFeatures> = None;
        assert!(none.poll_allows_hidden_votes());

        let absent: RoomFeatures = serde_json::from_value(json!({})).unwrap();
        assert!(!Some(&absent).poll_allows_hidden_votes());

        for (level, expected) in [(-2, false), (0, false), (1, true), (2, true)] {
            let features: RoomFeatures = serde_json::from_value(json!({
                "poll_hidden_votes": level
            }))
            .unwrap();
            assert_eq!(Some(&features).poll_allows_hidden_votes(), expected);
        }
    }

    #[test]
    fn multiple_choice_only_polls_follow_the_room_feature() {
        let none: Option<&RoomFeatures> = None;
        assert!(!none.poll_requires_multiple_choice());

        let absent: RoomFeatures = serde_json::from_value(json!({})).unwrap();
        assert!(!Some(&absent).poll_requires_multiple_choice());

        for only in [false, true] {
            let features: RoomFeatures = serde_json::from_value(json!({
                "poll_multiple_choice_only": only
            }))
            .unwrap();
            assert_eq!(Some(&features).poll_requires_multiple_choice(), only);
            assert!(!features.other.contains_key("poll_multiple_choice_only"));
        }
    }

    #[test]
    fn zero_limits_mean_unlimited() {
        let f: RoomFeatures = serde_json::from_value(json!({
            "edit": 2, "edit_max_count": 0, "max_text_length": 0, "reaction": 2, "reaction_count": 0,
            "poll_max_options": 0, "poll_option_max_length": 0
        }))
        .unwrap();
        let g = Some(&f);
        assert!(g.can_edit(Duration::ZERO, 50));
        assert!(g.max_text_length().is_none());
        assert!(g.max_reactions().is_none());
        assert!(g.poll_max_options().is_none());
        assert!(g.poll_option_max_length().is_none());
    }

    #[test]
    fn text_length_thresholds() {
        // A tenth of the limit…
        assert_eq!(TextLength::of(0, 65536), TextLength::Fine);
        assert_eq!(TextLength::of(58_982, 65536), TextLength::Fine);
        assert_eq!(
            TextLength::of(58_983, 65536),
            TextLength::Near { remaining: 6553 }
        );
        assert_eq!(
            TextLength::of(65536, 65536),
            TextLength::Near { remaining: 0 }
        );
        assert_eq!(TextLength::of(65538, 65536), TextLength::Over { excess: 2 });
        // …but at least the last 20 characters.
        assert_eq!(TextLength::of(29, 50), TextLength::Fine);
        assert_eq!(TextLength::of(30, 50), TextLength::Near { remaining: 20 });
        assert!(TextLength::of(50, 50).can_send());
        assert!(!TextLength::of(51, 50).can_send());

        let f: RoomFeatures = serde_json::from_value(json!({"max_text_length": 100})).unwrap();
        assert_eq!(Some(&f).text_length(101), TextLength::Over { excess: 1 });
    }

    #[test]
    fn reaction_count_replaces_oldest() {
        // One reaction per user: the previous one goes.
        assert_eq!(reactions_to_replace(1, vec![("👍", 5)]), vec!["👍"]);
        assert_eq!(
            reactions_to_replace(1, Vec::<(&str, u64)>::new()),
            [] as [&str; 0]
        );
        // Room for one more.
        assert_eq!(
            reactions_to_replace(3, vec![("a", 1), ("b", 2)]),
            [] as [&str; 0]
        );
        // Full: the oldest goes.
        assert_eq!(
            reactions_to_replace(2, vec![("new", 9), ("old", 1)]),
            vec!["old"]
        );
        // Over the limit already (the limit shrank): back down to max - 1.
        assert_eq!(
            reactions_to_replace(2, vec![("c", 3), ("a", 1), ("b", 2)]),
            vec!["a", "b"]
        );
        // No limit.
        assert_eq!(reactions_to_replace(0, vec![("a", 1)]), [] as [&str; 0]);
    }

    #[test]
    fn media_dimension_and_duration_limits() {
        let f: RoomFeatures = serde_json::from_value(json!({
            "file": {
                "m.image": {"mime_types": {"image/*": 2}, "max_width": 4096, "max_height": 0},
                "m.video": {"mime_types": {"video/*": 2}, "max_width": 1920, "max_height": 1080,
                            "max_duration": 600},
                "m.audio": {"mime_types": {"audio/*": 2}, "max_duration": 0}
            }
        }))
        .unwrap();
        let g = Some(&f);
        let media = |width, height, secs: Option<u64>| MediaSize {
            width,
            height,
            duration: secs.map(Duration::from_secs),
        };

        // Within the limits, at the limits, or nothing known.
        assert_eq!(
            g.check_media("m.video", media(Some(1920), Some(1080), Some(600))),
            MediaCheck::Ok
        );
        assert_eq!(
            g.check_media("m.video", MediaSize::default()),
            MediaCheck::Ok
        );
        // A `0` height means no limit.
        assert_eq!(
            g.check_media("m.image", media(Some(100), Some(99_999), None)),
            MediaCheck::Ok
        );
        assert_eq!(
            g.check_media("m.image", media(Some(4097), Some(10), None)),
            MediaCheck::TooBig {
                max_width: Some(4096),
                max_height: None
            }
        );
        assert_eq!(
            g.check_media("m.video", media(Some(1280), Some(1081), Some(10))),
            MediaCheck::TooBig {
                max_width: Some(1920),
                max_height: Some(1080)
            }
        );
        assert_eq!(
            g.check_media("m.video", media(None, None, Some(601))),
            MediaCheck::TooLong { max_duration: 600 }
        );
        // A `0` duration means no limit; an unlisted type has none either.
        assert_eq!(
            g.check_media("m.audio", media(None, None, Some(86_400))),
            MediaCheck::Ok
        );
        assert_eq!(
            g.check_media("m.file", media(Some(u64::MAX), None, None)),
            MediaCheck::Ok
        );
        let none: Option<&RoomFeatures> = None;
        assert_eq!(
            none.check_media("m.video", media(Some(u64::MAX), None, None)),
            MediaCheck::Ok
        );
    }

    #[test]
    fn room_state_and_member_actions() {
        let f: RoomFeatures = serde_json::from_value(json!({
            "state": {
                "m.room.name": {"level": 2},
                "m.room.topic": {"level": 0},
                "m.room.avatar": null
            },
            "member_actions": {"invite": 2, "kick": 1, "ban": -2}
        }))
        .unwrap();
        let g = Some(&f);
        assert!(g.can_send_state("m.room.name"));
        assert!(!g.can_send_state("m.room.topic"));
        assert!(!g.can_send_state("m.room.avatar"));
        // Listed some state, but not this type.
        assert!(!g.can_send_state("m.room.join_rules"));
        assert!(g.can_member_action("invite"));
        assert!(g.can_member_action("kick"));
        assert!(!g.can_member_action("ban"));
        assert!(!g.can_member_action("revoke_invite"));

        // A bridge that says nothing about state or members gates nothing.
        let silent: RoomFeatures = serde_json::from_value(json!({"reply": 2})).unwrap();
        assert!(Some(&silent).can_send_state("m.room.topic"));
        assert!(Some(&silent).can_member_action("ban"));
        let none: Option<&RoomFeatures> = None;
        assert!(none.can_send_state("m.room.name"));
        assert!(none.can_member_action("kick"));
    }

    #[test]
    fn custom_emoji_are_formatting() {
        let emoji = r#"a <img data-mx-emoticon src="mxc://example.org/a" alt=":a:">"#;
        assert_eq!(html_formatting(emoji), BTreeSet::from(["custom_emoji"]));
        // Other images are not.
        assert!(html_formatting(r#"<img src="mxc://example.org/a">"#).is_empty());

        let f: RoomFeatures =
            serde_json::from_value(json!({ "formatting": { "bold": 2 } })).unwrap();
        assert_eq!(Some(&f).unsupported_formatting(emoji), ["custom_emoji"]);
    }

    #[test]
    fn formatting_in_html() {
        let html = concat!(
            "<p><strong>a</strong> <em>b</em> <del>c</del> <code>d</code></p>",
            "<pre><code class=\"language-rust\">fn x() {}</code></pre>",
            "<blockquote>q</blockquote><ul><li>u</li></ul><ol><li>o</li></ol>",
            "<h2>h</h2><a href=\"https://example.org\">l</a>",
            "<a href=\"https://matrix.to/#/@alice:example.org\">Alice</a>",
            "<a href=\"https://matrix.to/#/!room:example.org/$event\">e</a>",
            "<span data-mx-spoiler>s</span>",
        );
        let used: Vec<_> = html_formatting(html).into_iter().collect();
        assert_eq!(
            used,
            [
                "blockquote",
                "bold",
                "code_block",
                "code_block.syntax_highlighting",
                "event_link",
                "headers",
                "inline_code",
                "inline_link",
                "italic",
                "ordered_list",
                "spoiler",
                "strikethrough",
                "unordered_list",
                "user_link",
            ]
        );
        assert!(html_formatting("plain text").is_empty());
        // ruma percent-encodes the sigil in matrix.to links.
        for (link, feature) in [
            ("https://matrix.to/#/%40alice:example.org", "user_link"),
            ("https://matrix.to/#/%23room:example.org", "room_link"),
            ("https://matrix.to/#/%21room:example.org", "room_link"),
            (
                "https://matrix.to/#/%21room:example.org/%24event",
                "event_link",
            ),
            ("https://matrix.to/#/#room:example.org", "room_link"),
            ("https://matrix.to/#/", "inline_link"),
        ] {
            let html = format!("<a href=\"{link}\">x</a>");
            assert_eq!(
                html_formatting(&html).into_iter().collect::<Vec<_>>(),
                [feature],
                "{link}"
            );
        }
        // Code inside a block is the block, not inline code.
        assert_eq!(
            html_formatting("<pre><code>x</code></pre>")
                .into_iter()
                .collect::<Vec<_>>(),
            ["code_block"]
        );
    }

    #[test]
    fn unsupported_formatting_follows_the_map() {
        let f: RoomFeatures = serde_json::from_value(json!({
            "formatting": {"bold": 2, "italic": 1, "code_block": -1}
        }))
        .unwrap();
        let g = Some(&f);
        assert_eq!(
            g.unsupported_formatting("<strong>a</strong><em>b</em>"),
            Vec::<&str>::new()
        );
        assert_eq!(
            g.unsupported_formatting("<strong>a</strong><pre><code>c</code></pre><u>u</u>"),
            ["code_block", "underline"]
        );

        // No formatting list, or no features: nothing is dropped.
        let silent: RoomFeatures = serde_json::from_value(json!({"reply": 2})).unwrap();
        assert_eq!(
            Some(&silent).unsupported_formatting("<u>u</u>"),
            Vec::<&str>::new()
        );
        let none: Option<&RoomFeatures> = None;
        assert_eq!(none.unsupported_formatting("<u>u</u>"), Vec::<&str>::new());
    }
}
