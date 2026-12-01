//! Deciding which actions to offer in a bridged room (spec R4).
//!
//! [`FeatureGate`] is implemented for `Option<&RoomFeatures>`: a room with
//! no `com.beeper.room_features` event has no known limits, so every check
//! passes. With the event, an action is offered when the network supports it
//! at least partially (see
//! [`SupportLevel::is_usable`](crate::room::SupportLevel::is_usable)).

use std::time::Duration;

use crate::room::RoomFeatures;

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
    /// Sending a location.
    fn can_send_location(&self) -> bool;
    /// Sending a file of `msgtype` (`m.image`, `m.file`,
    /// `org.matrix.msc3245.voice`, …) with `mime` and `size` bytes.
    fn check_file(&self, msgtype: &str, mime: &str, size: u64) -> FileCheck;
    /// Whether any file of `msgtype` can be sent; for showing buttons.
    fn can_send_msgtype(&self, msgtype: &str) -> bool;
    /// The longest text message the network accepts, if limited.
    fn max_text_length(&self) -> Option<u32>;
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
                && f.edit_max_count.is_none_or(|max| edit_count < max)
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

    fn can_send_location(&self) -> bool {
        self.is_none_or(|f| f.location_message.is_usable())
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

    fn can_send_msgtype(&self, msgtype: &str) -> bool {
        self.is_none_or(|f| {
            f.file.get(msgtype).is_some_and(|file| {
                file.mime_types.is_empty() || file.mime_types.values().any(|l| l.is_usable())
            })
        })
    }

    fn max_text_length(&self) -> Option<u32> {
        self.and_then(|f| f.max_text_length)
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
    fn edit_count_limit() {
        let f: RoomFeatures =
            serde_json::from_value(json!({"edit": 2, "edit_max_count": 2})).unwrap();
        let g = Some(&f);
        assert!(g.can_edit(Duration::ZERO, 1));
        assert!(!g.can_edit(Duration::ZERO, 2));
    }
}
