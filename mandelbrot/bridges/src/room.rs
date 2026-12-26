//! Bridge metadata carried in rooms, readable by any client from sync.

use std::{
    collections::BTreeMap,
    num::{NonZeroU32, NonZeroU64},
};

use ruma::{OwnedEventId, OwnedUserId, UserId};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer, de::Error as DeError, ser::SerializeMap,
};

use crate::message::{ViewLimitType, ViewLimited};

/// State event type of MSC2346 bridge info.
pub const BRIDGE_EVENT_TYPE: &str = "m.bridge";
/// The pre-MSC2346 bridge info type that many bridges still send alongside.
pub const HALF_SHOT_BRIDGE_EVENT_TYPE: &str = "uk.half-shot.bridge";
/// State event type of the remote network's capabilities in this room.
pub const ROOM_FEATURES_EVENT_TYPE: &str = "com.beeper.room_features";
/// State event type of the room's disappearing-message timer.
pub const DISAPPEARING_TIMER_EVENT_TYPE: &str = "com.beeper.disappearing_timer";
/// Message event type of bridge delivery receipts.
pub const MESSAGE_SEND_STATUS_EVENT_TYPE: &str = "com.beeper.message_send_status";
/// Room account data saying the chat is muted (`com.beeper.mute`). Bridges
/// read it to mute the chat on the network, and on servers that advertise
/// `com.beeper.account_data_mute` (Beeper's) they write it when the chat is
/// muted there.
pub const MUTE_ACCOUNT_DATA_TYPE: &str = "com.beeper.mute";

/// How long a `com.beeper.mute` content keeps the chat muted, at `now_ms`
/// (milliseconds since the Unix epoch): `None` when it isn't muted,
/// `Some(None)` when muted until unmuted, `Some(Some(ms))` when muted for
/// `ms` more milliseconds.
pub fn mute_remaining(content: &serde_json::Value, now_ms: i64) -> Option<Option<u64>> {
    let until = content
        .get("muted_until")
        .and_then(serde_json::Value::as_i64)?;
    if until < 0 {
        Some(None)
    } else if until > now_ms {
        Some(Some(until.abs_diff(now_ms)))
    } else {
        None
    }
}

/// One section (protocol, network or channel) of a bridge info event.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct BridgeInfoSection {
    /// Stable identifier, such as `whatsapp` for the protocol.
    #[serde(default)]
    pub id: String,
    /// Human-readable name.
    #[serde(
        default,
        rename = "displayname",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
    /// `mxc://` icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    /// Link to the thing on the remote network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_url: Option<String>,
    /// For the channel: the remote account that receives it
    /// (`fi.mau.receiver`).
    #[serde(
        default,
        rename = "fi.mau.receiver",
        skip_serializing_if = "Option::is_none"
    )]
    pub receiver: Option<String>,
    /// For the channel: this chat is a message request the user hasn't
    /// accepted.
    #[serde(default, rename = "com.beeper.message_request")]
    pub message_request: bool,
    /// For the channel: the user blocked the other side.
    #[serde(default, rename = "com.beeper.user_blocked")]
    pub user_blocked: bool,
}

impl BridgeInfoSection {
    /// The display name, or the ID when there is none.
    pub fn name(&self) -> &str {
        self.display_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.id)
    }
}

/// The content of an `m.bridge` / `uk.half-shot.bridge` state event.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct BridgeInfo {
    /// The bridge's bot user.
    #[serde(rename = "bridgebot")]
    pub bridge_bot: OwnedUserId,
    /// Who bridged the room, if a person did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<OwnedUserId>,
    /// The remote protocol (`whatsapp`, `signal`, `telegram`, …).
    #[serde(default)]
    pub protocol: BridgeInfoSection,
    /// The remote network within the protocol (an IRC network, a Discord
    /// guild).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<BridgeInfoSection>,
    /// The remote chat.
    #[serde(default)]
    pub channel: BridgeInfoSection,
    /// Beeper room type (`dm`, `group_dm`, `space`, …).
    #[serde(
        default,
        rename = "com.beeper.room_type",
        skip_serializing_if = "Option::is_none"
    )]
    pub room_type: Option<String>,
    /// Newer Beeper room type field, preferred when present.
    #[serde(
        default,
        rename = "com.beeper.room_type.v2",
        skip_serializing_if = "Option::is_none"
    )]
    pub room_type_v2: Option<String>,
}

impl BridgeInfo {
    /// The Beeper room type, preferring the v2 field.
    pub fn room_type(&self) -> Option<&str> {
        self.room_type_v2
            .as_deref()
            .or(self.room_type.as_deref())
            .filter(|t| !t.is_empty())
    }

    /// Whether the remote chat is a one-to-one conversation.
    pub fn is_dm(&self) -> bool {
        self.room_type() == Some("dm")
    }

    /// The network name to show for this room: the network section if the
    /// protocol has several (an IRC network), else the protocol.
    pub fn network_name(&self) -> &str {
        self.network
            .as_ref()
            .map_or_else(|| self.protocol.name(), BridgeInfoSection::name)
    }

    /// Whether `user` is one of this bridge's own users: its bot, or anyone
    /// else on the bot's server, where the bridge's ghosts live.
    ///
    /// What only a bridge can say in an event (a per-message profile, a
    /// delivery status, a transcript, "don't show this event") counts only
    /// when the sender passes this check. Any member of a room can send
    /// those fields, so believing them from everybody would let one member
    /// write under another member's name. The check cannot tell a ghost from
    /// a person with an account on the bridge's server; it keeps out every
    /// other server.
    pub fn is_bridge_user(&self, user: &UserId) -> bool {
        user.server_name() == self.bridge_bot.server_name()
    }

    /// Whether `user` looks like the ghost of the account this chat is
    /// received on (`fi.mau.receiver`), the user's own side of the network.
    ///
    /// A bridge that does not double puppet keeps that ghost in the room
    /// next to the user. Ghost IDs end with the remote ID (`whatsapp_1555…`),
    /// so this matches the end of the localpart, ignoring case. A remote ID
    /// the bridge escapes in the localpart goes unrecognised, which only
    /// leaves the ghost counted as a person.
    pub fn is_own_ghost(&self, user: &UserId) -> bool {
        let Some(receiver) = self.channel.receiver.as_deref().filter(|r| !r.is_empty()) else {
            return false;
        };
        let localpart = user.localpart();
        self.is_bridge_user(user)
            && localpart.len() > receiver.len()
            && localpart
                .get(localpart.len() - receiver.len() - 1..)
                .and_then(|tail| tail.strip_prefix('_'))
                .is_some_and(|id| id.eq_ignore_ascii_case(receiver))
    }

    /// Picks the bridge info to use from a room's bridge state events.
    ///
    /// A room can carry several (state key per bridge, and the same info under
    /// both event types). The `m.bridge` events win over `uk.half-shot.bridge`;
    /// within a type, the first parseable one in `events` wins, so callers
    /// should pass events in a stable order. Unparsable events are skipped.
    pub fn select<'a>(
        m_bridge: impl IntoIterator<Item = &'a serde_json::Value>,
        half_shot: impl IntoIterator<Item = &'a serde_json::Value>,
    ) -> Option<Self> {
        m_bridge
            .into_iter()
            .chain(half_shot)
            .find_map(|content| Self::deserialize(content).ok())
    }

    /// Like [`Self::select`], for events given as sender and content: also
    /// returns who sent the event that was picked.
    pub fn select_with_sender<'a, S>(
        m_bridge: impl IntoIterator<Item = (S, &'a serde_json::Value)>,
        half_shot: impl IntoIterator<Item = (S, &'a serde_json::Value)>,
    ) -> Option<(Self, S)> {
        m_bridge
            .into_iter()
            .chain(half_shot)
            .find_map(|(sender, content)| Some((Self::deserialize(content).ok()?, sender)))
    }

    /// Whether to believe this info when it says the chat is one to one
    /// ([`Self::is_dm`]) and the user's own `m.direct` does not.
    ///
    /// Bridge info is room state: whoever may send state in a room can write
    /// it, and whoever makes a room may. Believed from anybody, it lets a
    /// room's admin name themself as the bot and turn the room into the
    /// user's direct chat with another member. The user then finds that room
    /// when they open a chat with that person, and writes where the admin
    /// reads.
    ///
    /// So it counts only when the bot it names sent it (`sender` is who sent
    /// the state event), and that bot is a bridge of the user's account
    /// (`own_bridge`): one the user set up or that their server lists for
    /// them, not one that is only known from room state.
    pub fn says_dm(&self, sender: Option<&UserId>, own_bridge: bool) -> bool {
        own_bridge && self.is_dm() && sender.is_some_and(|sender| self.bridge_bot == sender)
    }

    /// Whether to believe room features (`com.beeper.room_features`) when
    /// they take away what the room's power levels give the user: changing
    /// the name, picture or topic, and inviting, removing or banning a
    /// member.
    ///
    /// Features are room state like the bridge info: whoever may send state
    /// in a room can write both. Believed from anybody, they let a moderator
    /// hide Kick and Ban from everybody in the room, the admins included,
    /// who then cannot remove that moderator.
    ///
    /// So they count only next to bridge info that the bot it names sent
    /// (`info_sender`), when that bot is a bridge of the user's account
    /// (`own_bridge`, as for [`Self::says_dm`]), and only from one of that
    /// bridge's own users (`features_sender`, see [`Self::is_bridge_user`]).
    /// From any other bridge the power levels decide alone.
    pub fn limits_room_powers(
        &self,
        info_sender: Option<&UserId>,
        features_sender: Option<&UserId>,
        own_bridge: bool,
    ) -> bool {
        own_bridge
            && info_sender.is_some_and(|sender| self.bridge_bot == sender)
            && features_sender.is_some_and(|sender| self.is_bridge_user(sender))
    }

    /// Picks the room features to use from a room's
    /// `com.beeper.room_features` events, given as state key, sender and
    /// features. Also returns who sent the event that was picked.
    ///
    /// A bridge keys its features by its own ID (`localhost/whatsapp`), so a
    /// room can carry several events. Features are room state: whoever may
    /// send state in the room can add one, under a state key of their
    /// choice. Picked by state key alone, a member's event with a key that
    /// sorts first replaces the bridge's in a room the bridge really
    /// bridges.
    ///
    /// So an event from one of this bridge's own users
    /// ([`Self::is_bridge_user`]) wins over an event from anybody else,
    /// whatever its key. Among events of the same kind the lowest state key
    /// wins, for a stable choice.
    pub fn select_features<K: Ord, F>(
        &self,
        events: impl IntoIterator<Item = (K, Option<OwnedUserId>, F)>,
    ) -> Option<(Option<OwnedUserId>, F)> {
        events
            .into_iter()
            .min_by(|a, b| {
                let from_elsewhere = |sender: &Option<OwnedUserId>| {
                    !sender
                        .as_deref()
                        .is_some_and(|sender| self.is_bridge_user(sender))
                };
                (from_elsewhere(&a.1), &a.0).cmp(&(from_elsewhere(&b.1), &b.0))
            })
            .map(|(_, sender, features)| (sender, features))
    }
}

/// The other person of a chat that is meant to be one to one, the bridge's
/// own accounts not counted.
///
/// A bridge keeps its bot in every room it bridges, so a chat with one
/// person has three members, and a client that counts members (or names the
/// room after them) takes it for a group. `members` are the room's active
/// members, `direct_targets` the users `m.direct` lists for it, and
/// `bridge_dm` whether the user's bridge says the chat is a DM
/// ([`BridgeInfo::says_dm`]), which stands in for `m.direct` when no bridge
/// wrote it. `is_bridge_account` says whether a user is a bridge's bot or
/// the ghost of the user's own account on the network
/// ([`BridgeInfo::is_own_ghost`]).
///
/// `None` when the room is not a DM, or has more than one other person. The
/// target is kept when it is itself a bot: a chat with the bridge's bot is
/// a DM with it.
pub fn dm_counterpart(
    own: &UserId,
    direct_targets: &[OwnedUserId],
    members: &[OwnedUserId],
    bridge_dm: bool,
    is_bridge_account: impl Fn(&UserId) -> bool,
) -> Option<OwnedUserId> {
    let mut others = members.iter().filter(|member| **member != own);
    match direct_targets {
        [] if !bridge_dm => None,
        [] => {
            let mut people = others.filter(|member| !is_bridge_account(member));
            let person = people.next()?;
            people.next().is_none().then(|| person.clone())
        }
        [target] => others
            .all(|member| member == target || is_bridge_account(member))
            .then(|| target.clone()),
        _ => None,
    }
}

/// How well the remote network supports a feature.
///
/// Mirrors mautrix `CapabilitySupportLevel`: `-2` rejected, `-1` dropped
/// (sent but lost), `0` unsupported (may have a fallback), `1` partial,
/// `2` full. Absent means `0`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(transparent)]
pub struct SupportLevel(pub i8);

impl SupportLevel {
    /// Rejected by the bridge.
    pub const REJECTED: Self = Self(-2);
    /// Silently dropped.
    pub const DROPPED: Self = Self(-1);
    /// Unsupported, but may fall back.
    pub const UNSUPPORTED: Self = Self(0);
    /// Partially supported.
    pub const PARTIAL: Self = Self(1);
    /// Fully supported.
    pub const FULL: Self = Self(2);

    /// At least partially supported: the UI should offer the action.
    pub fn is_usable(self) -> bool {
        self >= Self::PARTIAL
    }

    /// Sending it would fail or lose data: the UI should hide the action.
    pub fn is_lossy(self) -> bool {
        self <= Self::DROPPED
    }
}

/// How a message request can be accepted (`message_request` room feature).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct MessageRequestFeatures {
    /// By sending a message in the chat.
    #[serde(default)]
    pub accept_with_message: SupportLevel,
    /// With an explicit accept (`com.beeper.accept_message_request`).
    #[serde(default)]
    pub accept_with_button: SupportLevel,
}

/// Per-message-type file limits from room features.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct FileFeatures {
    /// Support per MIME type (`image/*` and `*/*` wildcards are allowed).
    #[serde(default)]
    pub mime_types: BTreeMap<String, SupportLevel>,
    /// Whether a caption can go with the file.
    #[serde(default)]
    pub caption: SupportLevel,
    /// Maximum size in bytes, if limited.
    #[serde(default)]
    pub max_size: Option<u64>,
    /// Maximum caption length.
    #[serde(default)]
    pub max_caption_length: Option<u32>,
    /// Maximum width of an image or video, in pixels (`0` or absent: no
    /// limit).
    #[serde(default)]
    pub max_width: Option<u32>,
    /// Maximum height of an image or video, in pixels (`0` or absent: no
    /// limit).
    #[serde(default)]
    pub max_height: Option<u32>,
    /// Maximum duration of audio or video, in seconds (`0` or absent: no
    /// limit).
    #[serde(default)]
    pub max_duration: Option<u64>,
    /// View-once limits supported for this file type.
    #[serde(
        default,
        deserialize_with = "deserialize_view_limited_types",
        skip_serializing_if = "Option::is_none"
    )]
    pub view_limited_types: Option<Vec<ViewLimitedType>>,
}

/// A view-once limit supported by a file feature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewLimitedType {
    /// The number of views.
    Count(NonZeroU32),
    /// The duration in milliseconds after opening.
    Time(NonZeroU64),
}

impl<'de> Deserialize<'de> for ViewLimitedType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(rename = "type")]
            kind: ViewLimitType,
            #[serde(default)]
            count: serde_json::Value,
            #[serde(default)]
            time: serde_json::Value,
        }

        let wire = Wire::deserialize(deserializer)?;
        match wire.kind {
            ViewLimitType::Count => wire
                .count
                .as_u64()
                .and_then(|count| u32::try_from(count).ok())
                .and_then(NonZeroU32::new)
                .map(Self::Count)
                .ok_or_else(|| D::Error::custom("view count must be greater than zero")),
            ViewLimitType::Time => wire
                .time
                .as_u64()
                .and_then(NonZeroU64::new)
                .map(Self::Time)
                .ok_or_else(|| D::Error::custom("view duration must be greater than zero")),
            ViewLimitType::Other(_) => Err(D::Error::custom("unsupported view limit type")),
        }
    }
}

impl Serialize for ViewLimitedType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::Count(count) => {
                map.serialize_entry("type", ViewLimitType::Count.as_str())?;
                map.serialize_entry("count", &count.get())?;
            }
            Self::Time(time) => {
                map.serialize_entry("type", ViewLimitType::Time.as_str())?;
                map.serialize_entry("time", &time.get())?;
            }
        }
        map.end()
    }
}

fn deserialize_view_limited_types<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<ViewLimitedType>>, D::Error> {
    Ok(
        Option::<Vec<serde_json::Value>>::deserialize(deserializer)?.and_then(|values| {
            let valid: Vec<_> = values
                .into_iter()
                .filter_map(|value| ViewLimitedType::deserialize(value).ok())
                .collect();
            (!valid.is_empty()).then_some(valid)
        }),
    )
}

impl FileFeatures {
    /// Support for `mime`, using the most specific matching entry.
    pub fn mime_support(&self, mime: &str) -> SupportLevel {
        if let Some(level) = self.mime_types.get(mime) {
            return *level;
        }
        if let Some((major, _)) = mime.split_once('/')
            && let Some(level) = self.mime_types.get(&format!("{major}/*"))
        {
            return *level;
        }
        self.mime_types.get("*/*").copied().unwrap_or_default()
    }

    /// Whether this file type supports the exact outbound view-once limit.
    pub fn supports_view_limited_type(&self, limit: &ViewLimited) -> bool {
        self.view_limited_types
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|supported| match (supported, &limit.kind) {
                (ViewLimitedType::Count(count), ViewLimitType::Count) => {
                    limit.count > 0 && count.get() == limit.count
                }
                (ViewLimitedType::Time(time), ViewLimitType::Time) => {
                    limit.time_ms > 0 && time.get() == limit.time_ms
                }
                _ => false,
            })
    }
}

/// The remote network's capabilities in a room (`com.beeper.room_features`).
///
/// Only the fields the UI gates on are typed; unknown ones are kept in
/// `other`. A room *without* this event has no known limits, so callers
/// should treat `None` as "everything allowed" rather than using
/// `RoomFeatures::default()`, which says "nothing supported".
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RoomFeatures {
    /// Deduplication ID set by the bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Formatting support by feature (`bold`, `code_block`, …).
    #[serde(default)]
    pub formatting: BTreeMap<String, SupportLevel>,
    /// File support by message type (`m.image`, `m.file`,
    /// `org.matrix.msc3245.voice`, `m.sticker`, `fi.mau.gif`, …).
    #[serde(default)]
    pub file: BTreeMap<String, FileFeatures>,
    /// Maximum text length.
    #[serde(default)]
    pub max_text_length: Option<u32>,
    /// Location messages.
    #[serde(default)]
    pub location_message: SupportLevel,
    /// Polls.
    #[serde(default)]
    pub poll: SupportLevel,
    /// Maximum number of answers in a poll (`0` or absent: no limit).
    #[serde(default)]
    pub poll_max_options: Option<u32>,
    /// Maximum length of a poll answer, in characters (`0` or absent: no
    /// limit).
    #[serde(default)]
    pub poll_option_max_length: Option<u32>,
    /// Threads.
    #[serde(default)]
    pub thread: SupportLevel,
    /// Replies.
    #[serde(default)]
    pub reply: SupportLevel,
    /// Edits.
    #[serde(default)]
    pub edit: SupportLevel,
    /// Maximum number of edits per message.
    #[serde(default)]
    pub edit_max_count: Option<u32>,
    /// Maximum age of an editable message, in seconds.
    #[serde(default)]
    pub edit_max_age: Option<u64>,
    /// Deleting for everyone.
    #[serde(default)]
    pub delete: SupportLevel,
    /// Maximum age of a deletable message, in seconds.
    #[serde(default)]
    pub delete_max_age: Option<u64>,
    /// Reactions.
    #[serde(default)]
    pub reaction: SupportLevel,
    /// Maximum reactions per user per message.
    #[serde(default)]
    pub reaction_count: Option<u32>,
    /// If set, the only reactions the network accepts.
    #[serde(default)]
    pub allowed_reactions: Option<Vec<String>>,
    /// Read receipts are bridged.
    #[serde(default)]
    pub read_receipts: bool,
    /// Typing notifications are bridged.
    #[serde(default)]
    pub typing_notifications: bool,
    /// Archiving is bridged.
    #[serde(default)]
    pub archive: bool,
    /// Marking as unread is bridged.
    #[serde(default)]
    pub mark_as_unread: bool,
    /// Deleting the whole chat is bridged (`com.beeper.delete_chat`).
    #[serde(default)]
    pub delete_chat: bool,
    /// The chat can also be deleted for the other side.
    #[serde(default)]
    pub delete_chat_for_everyone: bool,
    /// The other side of a DM can be blocked (`com.beeper.block_user`).
    #[serde(default)]
    pub block_user: bool,
    /// A block can't be undone from Matrix.
    #[serde(default)]
    pub no_unblock: bool,
    /// Blocking can also report the other side as spam.
    #[serde(default)]
    pub report_spam: bool,
    /// How message requests can be accepted, on networks that have them.
    #[serde(default)]
    pub message_request: Option<MessageRequestFeatures>,
    /// Which disappearing-message timers the network allows, if any.
    #[serde(default)]
    pub disappearing_timer: Option<DisappearingTimerCapability>,
    /// Which room state the bridge can change on the network, by event type
    /// (`m.room.name`, `m.room.topic`, `m.room.avatar`, …). Empty when the
    /// bridge doesn't say.
    #[serde(default)]
    pub state: BTreeMap<String, Option<StateFeatures>>,
    /// Which member actions the bridge can carry out on the network
    /// (`invite`, `kick`, `ban`, `leave`, `revoke_invite`). Empty when the
    /// bridge doesn't say.
    #[serde(default)]
    pub member_actions: BTreeMap<String, SupportLevel>,
    /// Fields this version doesn't model.
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

/// Support for changing one kind of room state (mautrix `StateFeatures`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct StateFeatures {
    /// How well the network supports it.
    #[serde(default)]
    pub level: SupportLevel,
}

/// Whether two reaction keys are the same emoji, ignoring the emoji
/// presentation selector (U+FE0F) that clients add or drop inconsistently
/// (`👍️` vs `👍`).
pub fn same_reaction(a: &str, b: &str) -> bool {
    const VS16: char = '\u{fe0f}';
    a.chars()
        .filter(|c| *c != VS16)
        .eq(b.chars().filter(|c| *c != VS16))
}

impl RoomFeatures {
    /// Whether a reaction with `key` can be sent.
    pub fn allows_reaction(&self, key: &str) -> bool {
        self.reaction.is_usable()
            && self
                .allowed_reactions
                .as_ref()
                .is_none_or(|allowed| allowed.iter().any(|a| same_reaction(a, key)))
    }

    /// Whether a message of `msgtype` with `mime` can be sent, and the
    /// maximum size if limited. `None` when the type isn't supported at all.
    pub fn file_limit(&self, msgtype: &str, mime: &str) -> Option<Option<u64>> {
        let features = self.file.get(msgtype)?;
        features
            .mime_support(mime)
            .is_usable()
            .then_some(features.max_size)
    }
}

open_string_enum! {
    /// Delivery outcome in a message send status event.
    pub enum MessageSendStatusKind {
        /// Delivered to the remote network.
        Success => "SUCCESS",
        /// Still being delivered.
        Pending => "PENDING",
        /// Failed; the bridge may retry or the user can resend.
        FailRetriable => "FAIL_RETRIABLE",
        /// Failed for good.
        FailPermanent => "FAIL_PERMANENT",
    }
}

open_string_enum! {
    /// Why a message failed to bridge.
    pub enum MessageSendStatusReason {
        /// Generic failure.
        GenericError => "m.event_not_handled",
        /// The remote network can't represent this event.
        Unsupported => "com.beeper.unsupported_event",
        /// The bridge couldn't decrypt it.
        Undecryptable => "com.beeper.undecryptable_event",
        /// Too old to bridge.
        TooOld => "m.event_too_old",
        /// The remote network returned an error.
        NetworkError => "m.foreign_network_error",
        /// The user isn't allowed to do this on the remote network.
        NoPermission => "m.no_permission",
        /// The bridge is down.
        BridgeUnavailable => "m.bridge_unavailable",
    }
}

/// The `m.relates_to` of a message send status event.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct StatusRelatesTo {
    /// Always `m.reference`.
    #[serde(default)]
    pub rel_type: Option<String>,
    /// The event this status is about.
    pub event_id: OwnedEventId,
}

/// A `com.beeper.message_send_status` event: whether one of our messages made
/// it to the remote network.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct MessageSendStatus {
    /// The remote network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// The message this is about.
    #[serde(rename = "m.relates_to")]
    pub relates_to: StatusRelatesTo,
    /// The outcome.
    pub status: MessageSendStatusKind,
    /// Machine-readable failure reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<MessageSendStatusReason>,
    /// Text that may be shown to the user.
    ///
    /// The bridge's `error` and `internal_error` fields aren't modeled on
    /// purpose: mautrix says they are for bug reports, not for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The retry this status is about, if the bridge retried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_retry: Option<OwnedEventId>,
    /// Users the message was delivered to. `None` means delivery to
    /// individual users isn't tracked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_to_users: Option<Vec<OwnedUserId>>,
}

impl MessageSendStatus {
    /// Whether the message reached the remote network and, if the bridge
    /// tracks per-user delivery, at least one user.
    pub fn is_delivered(&self) -> bool {
        matches!(self.status, MessageSendStatusKind::Success)
            && self
                .delivered_to_users
                .as_ref()
                .is_none_or(|u| !u.is_empty())
    }

    /// A short, user-facing explanation of a failure.
    pub fn failure_text(&self) -> Option<String> {
        if !matches!(
            self.status,
            MessageSendStatusKind::FailPermanent | MessageSendStatusKind::FailRetriable
        ) {
            return None;
        }
        if let Some(msg) = self.message.as_deref().filter(|m| !m.is_empty()) {
            return Some(msg.to_owned());
        }
        let network = self.network.as_deref().unwrap_or("the remote network");
        Some(match &self.reason {
            Some(MessageSendStatusReason::Unsupported) => {
                format!("Not supported on {network}")
            }
            Some(MessageSendStatusReason::TooOld) => "Too old to send".to_owned(),
            Some(MessageSendStatusReason::NoPermission) => {
                format!("Not allowed on {network}")
            }
            Some(MessageSendStatusReason::BridgeUnavailable) => {
                "The bridge is unavailable".to_owned()
            }
            Some(MessageSendStatusReason::Undecryptable) => {
                "The bridge could not decrypt this message".to_owned()
            }
            _ => format!("Could not deliver to {network}"),
        })
    }
}

open_string_enum! {
    /// When a disappearing message starts its timer.
    pub enum DisappearingType {
        /// After the reader reads it.
        AfterRead => "after_read",
        /// After the recipient reads it.
        AfterReadByRecipient => "after_read_by_recipient",
        /// After it is sent.
        AfterSend => "after_send",
    }
}

/// A disappearing-message timer (`com.beeper.disappearing_timer`). The state
/// event content is `{}` when disappearing messages are off.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DisappearingTimer {
    /// When the timer starts.
    #[serde(rename = "type")]
    pub kind: DisappearingType,
    /// Duration in milliseconds.
    pub timer: u64,
}

/// Remove the "Name: " fallback a bridge adds in front of a relayed message
/// whose per-message profile has `has_fallback`, so the name isn't shown
/// twice. `name` is the profile's display name.
///
/// The HTML fallback is `<strong data-mx-profile-fallback>Name: </strong>` at
/// the start; sanitizers often drop the attribute, so a bare `<strong>` with
/// exactly that text is removed too.
pub fn strip_profile_fallback(
    name: &str,
    body: &str,
    html: Option<&str>,
) -> (String, Option<String>) {
    let prefix = format!("{name}: ");
    let body = body.strip_prefix(&prefix).unwrap_or(body).to_owned();
    let html = html.map(|html| strip_html_fallback(name, html).unwrap_or_else(|| html.to_owned()));
    (body, html)
}

fn strip_html_fallback(name: &str, html: &str) -> Option<String> {
    let rest = html.trim_start().strip_prefix("<strong")?;
    let tag_end = rest.find('>')?;
    let attrs = rest[..tag_end].trim();
    let attrs = attrs
        .strip_prefix("data-mx-profile-fallback")
        .unwrap_or(attrs)
        .trim_start_matches("=\"\"")
        .trim();
    if !attrs.is_empty() {
        return None;
    }
    let rest = &rest[tag_end + 1..];
    let close = rest.find("</strong")?;
    let inner = &rest[..close];
    if inner != format!("{}: ", escape_html(name)) && inner != format!("{name}: ") {
        return None;
    }
    let after = &rest[close..];
    Some(after[after.find('>')? + 1..].to_owned())
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// The disappearing-message timers a network allows.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct DisappearingTimerCapability {
    /// When the timer may start.
    #[serde(default)]
    pub types: Vec<DisappearingType>,
    /// The allowed durations in milliseconds; empty means any.
    #[serde(default)]
    pub timers: Vec<u64>,
    /// Whether "off" is sent as no event content rather than `{}`.
    #[serde(default)]
    pub omit_empty_timer: bool,
}

impl DisappearingTimer {
    /// The state event content for `timer`, where `None` turns disappearing
    /// messages off.
    pub fn state_content(timer: Option<&Self>) -> serde_json::Value {
        match timer {
            Some(timer) => serde_json::json!({
                "type": timer.kind.as_str(),
                "timer": timer.timer,
            }),
            None => serde_json::json!({}),
        }
    }

    /// Parses a timer state event, mapping the "off" content `{}` to `None`.
    pub fn from_state(content: &serde_json::Value) -> Option<Self> {
        Self::deserialize(content).ok().filter(|t| t.timer > 0)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_features_match_view_limited_types() {
        use serde_json::json;

        use crate::message::ViewLimited;

        let features: FileFeatures = serde_json::from_value(json!({
            "view_limited_types": [
                {"type": "count", "count": 1, "time": "irrelevant"},
                {"type": "time", "time": 30_000, "count": "irrelevant"}
            ]
        }))
        .unwrap();

        let count =
            ViewLimited::from_value(&json!({"type": "count", "count": 1, "time": 1})).unwrap();
        let time =
            ViewLimited::from_value(&json!({"type": "time", "time": 30_000, "count": 1})).unwrap();
        let unsupported_count =
            ViewLimited::from_value(&json!({"type": "count", "count": 2})).unwrap();

        assert!(features.supports_view_limited_type(&count));
        assert!(features.supports_view_limited_type(&time));
        assert!(!features.supports_view_limited_type(&unsupported_count));

        let null: FileFeatures =
            serde_json::from_value(json!({"view_limited_types": null})).unwrap();
        assert!(!null.supports_view_limited_type(&count));
        let room: RoomFeatures = serde_json::from_value(json!({
            "file": {"m.image": {"view_limited_types": null}}
        }))
        .unwrap();
        assert!(room.file["m.image"].view_limited_types.is_none());

        let invalid: FileFeatures = serde_json::from_value(json!({
            "view_limited_types": [
                {"type": "count", "count": 0},
                {"type": "time", "time": 0},
                {"type": "count"},
                {"type": "time"},
                {"type": "future", "count": 1}
            ]
        }))
        .unwrap();
        assert_eq!(invalid.view_limited_types, None);

        assert_eq!(
            serde_json::to_value(&features).unwrap()["view_limited_types"],
            json!([
                {"type": "count", "count": 1},
                {"type": "time", "time": 30_000}
            ])
        );

        let unsupported: FileFeatures = serde_json::from_value(json!({
            "view_limited_types": [{"type": "future", "count": 1}]
        }))
        .unwrap();
        assert!(!unsupported.supports_view_limited_type(&count));
    }

    #[test]
    fn room_features_read_chat_actions() {
        let features: RoomFeatures = serde_json::from_value(serde_json::json!({
            "block_user": true,
            "report_spam": true,
            "delete_chat": true,
            "delete_chat_for_everyone": true,
            "message_request": {"accept_with_button": 2}
        }))
        .unwrap();
        assert!(features.block_user && features.report_spam && !features.no_unblock);
        assert!(features.delete_chat_for_everyone);
        let request = features.message_request.unwrap();
        assert!(request.accept_with_button.is_usable());
        assert!(!request.accept_with_message.is_usable());
    }

    #[test]
    fn mute_remaining_reads_muted_until() {
        use serde_json::json;
        assert_eq!(mute_remaining(&json!({}), 1000), None);
        assert_eq!(mute_remaining(&json!({"muted_until": 0}), 1000), None);
        assert_eq!(
            mute_remaining(&json!({"muted_until": -1}), 1000),
            Some(None)
        );
        assert_eq!(mute_remaining(&json!({"muted_until": 500}), 1000), None);
        assert_eq!(
            mute_remaining(&json!({"muted_until": 4000}), 1000),
            Some(Some(3000))
        );
    }

    use serde_json::json;

    use super::*;

    fn whatsapp_dm() -> serde_json::Value {
        json!({
            "bridgebot": "@whatsappbot:example.org",
            "creator": "@whatsappbot:example.org",
            "protocol": {
                "id": "whatsapp",
                "displayname": "WhatsApp",
                "avatar_url": "mxc://maunium.net/NeXNQarUbrlYBiPCpprYsRqr",
                "external_url": "https://www.whatsapp.com/"
            },
            "channel": {
                "id": "15550100@s.whatsapp.net",
                "displayname": "Alice",
                "fi.mau.receiver": "15550199"
            },
            "com.beeper.room_type": "dm",
            "com.beeper.room_type.v2": "dm"
        })
    }

    #[test]
    fn parses_mautrix_bridge_info() {
        let info: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        assert_eq!(info.bridge_bot.as_str(), "@whatsappbot:example.org");
        assert_eq!(info.network_name(), "WhatsApp");
        assert_eq!(info.channel.receiver.as_deref(), Some("15550199"));
        assert!(info.is_dm());
    }

    #[test]
    fn bridge_users_are_the_bot_and_its_server() {
        let info: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        let user = |id: &str| UserId::parse(id).unwrap();
        assert!(info.is_bridge_user(&user("@whatsappbot:example.org")));
        assert!(info.is_bridge_user(&user("@whatsapp_15550100:example.org")));
        // Someone else in the room, on another server.
        assert!(!info.is_bridge_user(&user("@mallory:elsewhere.example")));
        // The same local part on another server is not the bot.
        assert!(!info.is_bridge_user(&user("@whatsappbot:elsewhere.example")));
        // A server name that only starts or ends like the bot's.
        assert!(!info.is_bridge_user(&user("@whatsappbot:example.org.evil.example")));
        assert!(!info.is_bridge_user(&user("@whatsappbot:evilexample.org")));
        // A port is part of the server name.
        assert!(!info.is_bridge_user(&user("@whatsappbot:example.org:8448")));
    }

    #[test]
    fn network_section_wins_for_irc() {
        let info: BridgeInfo = serde_json::from_value(json!({
            "bridgebot": "@heisenbridge:example.org",
            "protocol": {"id": "irc", "displayname": "IRC"},
            "network": {"id": "libera", "displayname": "Libera.Chat"},
            "channel": {"id": "#gnome"}
        }))
        .unwrap();
        assert_eq!(info.network_name(), "Libera.Chat");
        assert_eq!(info.channel.name(), "#gnome");
        assert!(!info.is_dm());
    }

    #[test]
    fn select_prefers_m_bridge_and_skips_garbage() {
        let garbage = json!({"protocol": "nope"});
        let half_shot = json!({
            "bridgebot": "@old:example.org",
            "protocol": {"id": "telegram"},
            "channel": {"id": "1"}
        });
        let picked = BridgeInfo::select([&garbage, &whatsapp_dm()], [&half_shot]).unwrap();
        assert_eq!(picked.protocol.id, "whatsapp");

        let fallback = BridgeInfo::select([&garbage], [&half_shot]).unwrap();
        assert_eq!(fallback.protocol.id, "telegram");
        assert!(BridgeInfo::select([&garbage], []).is_none());
    }

    #[test]
    fn each_bridge_names_its_own_network() {
        // mautrix-signal: protocol only, `m.bridge`.
        let signal = json!({
            "bridgebot": "@signalbot:example.org",
            "protocol": {"id": "signal", "displayname": "Signal"},
            "channel": {"id": "+15550100", "displayname": "Alex"}
        });
        // Heisenbridge: `uk.half-shot.bridge` only, the IRC network is the
        // `network` section and the protocol is plain IRC.
        let irc = json!({
            "bridgebot": "@heisenbridge:example.org",
            "protocol": {"id": "irc", "displayname": "IRC"},
            "network": {"id": "libera", "displayname": "Libera.Chat"},
            "channel": {"id": "#rust", "external_url": "https://libera.chat/"}
        });
        let signal = BridgeInfo::select([&signal], []).unwrap();
        assert_eq!(signal.network_name(), "Signal");
        assert_eq!(signal.channel.name(), "Alex");
        let irc = BridgeInfo::select([], [&irc]).unwrap();
        assert_eq!(irc.network_name(), "Libera.Chat");
        assert_eq!(irc.channel.name(), "#rust");
        let wa: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        assert_eq!(wa.network_name(), "WhatsApp");
    }

    #[test]
    fn an_unbridged_room_has_no_bridge_info() {
        assert!(BridgeInfo::select([], []).is_none());
    }

    #[test]
    fn room_features_gate_actions() {
        let features: RoomFeatures = serde_json::from_value(json!({
            "id": "fi.mau.whatsapp.capabilities.2025_01",
            "formatting": {"bold": 1, "italic": 1, "code_block": 2},
            "file": {
                "m.image": {
                    "mime_types": {"image/jpeg": 2, "image/png": 1, "image/*": -1},
                    "caption": 2,
                    "max_size": 104_857_600
                },
                "m.file": {"mime_types": {"*/*": 2}, "max_size": 2_147_483_648_u64}
            },
            "reply": 2,
            "edit": 2,
            "edit_max_age": 900,
            "delete": 2,
            "reaction": 2,
            "reaction_count": 1,
            "thread": -2,
            "read_receipts": true,
            "some_future_field": {"x": 1}
        }))
        .unwrap();

        assert!(features.edit.is_usable());
        assert_eq!(features.edit_max_age, Some(900));
        assert!(features.thread.is_lossy());
        assert!(!features.poll.is_usable());
        assert!(features.allows_reaction("👍"));
        assert_eq!(
            features.file_limit("m.image", "image/jpeg"),
            Some(Some(104_857_600))
        );
        assert_eq!(features.file_limit("m.image", "image/heic"), None);
        assert_eq!(
            features.file_limit("m.file", "application/pdf"),
            Some(Some(2_147_483_648))
        );
        assert_eq!(features.file_limit("m.video", "video/mp4"), None);
        assert!(features.other.contains_key("some_future_field"));
    }

    #[test]
    fn restricted_reactions() {
        let features: RoomFeatures =
            serde_json::from_value(json!({"reaction": 2, "allowed_reactions": ["❤️", "👍"]}))
                .unwrap();
        assert!(features.allows_reaction("👍"));
        assert!(!features.allows_reaction("🦀"));
        // With or without the emoji presentation selector.
        assert!(features.allows_reaction("👍\u{fe0f}"));
        assert!(features.allows_reaction("❤"));
        assert!(!same_reaction("👍", "👎"));
    }

    #[test]
    fn message_send_status_is_delivered() {
        let parse =
            |v: serde_json::Value| -> MessageSendStatus { serde_json::from_value(v).unwrap() };
        let rel = json!({"event_id": "$abc"});
        assert!(parse(json!({"m.relates_to": rel, "status": "SUCCESS"})).is_delivered());
        assert!(
            parse(
                json!({"m.relates_to": rel, "status": "SUCCESS", "delivered_to_users": ["@a:b.c"]})
            )
            .is_delivered()
        );
        assert!(
            !parse(json!({"m.relates_to": rel, "status": "SUCCESS", "delivered_to_users": []}))
                .is_delivered()
        );
        assert!(!parse(json!({"m.relates_to": rel, "status": "PENDING"})).is_delivered());
        assert!(!parse(json!({"m.relates_to": rel, "status": "FAIL_PERMANENT"})).is_delivered());
    }

    #[test]
    fn message_send_status_failure_text() {
        let status: MessageSendStatus = serde_json::from_value(json!({
            "network": "Signal",
            "m.relates_to": {"rel_type": "m.reference", "event_id": "$abc"},
            "status": "FAIL_PERMANENT",
            "reason": "com.beeper.unsupported_event",
            "internal_error": "stack trace the user must not see"
        }))
        .unwrap();
        assert_eq!(status.status, MessageSendStatusKind::FailPermanent);
        assert_eq!(
            status.failure_text().as_deref(),
            Some("Not supported on Signal")
        );

        let ok: MessageSendStatus = serde_json::from_value(json!({
            "m.relates_to": {"event_id": "$abc"},
            "status": "SUCCESS",
            "delivered_to_users": []
        }))
        .unwrap();
        assert!(ok.failure_text().is_none());
        assert_eq!(ok.delivered_to_users, Some(vec![]));

        let future: MessageSendStatus = serde_json::from_value(json!({
            "m.relates_to": {"event_id": "$abc"},
            "status": "QUEUED_ON_MARS"
        }))
        .unwrap();
        assert_eq!(
            future.status,
            MessageSendStatusKind::Other("QUEUED_ON_MARS".to_owned())
        );
    }

    #[test]
    fn profile_fallback_is_stripped() {
        let (body, html) = strip_profile_fallback(
            "Ann & Bo",
            "Ann & Bo: hello",
            Some("<strong data-mx-profile-fallback>Ann &amp; Bo: </strong>hello <em>there</em>"),
        );
        assert_eq!(body, "hello");
        assert_eq!(html.as_deref(), Some("hello <em>there</em>"));

        // After a sanitizer dropped the attribute.
        let (body, html) =
            strip_profile_fallback("Ann", "Ann: hi", Some("<strong>Ann: </strong>hi"));
        assert_eq!((body.as_str(), html.as_deref()), ("hi", Some("hi")));

        // Someone else's bold text stays.
        let (_, html) = strip_profile_fallback("Ann", "Bob: hi", Some("<strong>Bob: </strong>hi"));
        assert_eq!(html.as_deref(), Some("<strong>Bob: </strong>hi"));
        let (body, html) = strip_profile_fallback("Ann", "hi", None);
        assert_eq!((body.as_str(), html), ("hi", None));
    }

    #[test]
    fn disappearing_timer_capability_and_content() {
        let features: RoomFeatures = serde_json::from_value(json!({
            "disappearing_timer": {
                "types": ["after_read", "after_send"],
                "timers": [86_400_000, 604_800_000]
            }
        }))
        .unwrap();
        let cap = features.disappearing_timer.unwrap();
        assert_eq!(cap.types[0], DisappearingType::AfterRead);
        assert_eq!(cap.timers, vec![86_400_000, 604_800_000]);

        let timer = DisappearingTimer {
            kind: DisappearingType::AfterSend,
            timer: 3_600_000,
        };
        assert_eq!(
            DisappearingTimer::state_content(Some(&timer)),
            json!({"type": "after_send", "timer": 3_600_000})
        );
        assert_eq!(DisappearingTimer::state_content(None), json!({}));
    }

    #[test]
    fn disappearing_timer_off_is_none() {
        assert_eq!(DisappearingTimer::from_state(&json!({})), None);
        let on = DisappearingTimer::from_state(&json!({"type": "after_read", "timer": 86_400_000}))
            .unwrap();
        assert_eq!(on.kind, DisappearingType::AfterRead);
    }

    fn ids(ids: &[&str]) -> Vec<OwnedUserId> {
        ids.iter().map(|id| UserId::parse(id).unwrap()).collect()
    }

    fn counterpart(targets: &[&str], members: &[&str], bridge_dm: bool) -> Option<OwnedUserId> {
        let own = UserId::parse("@me:example.org").unwrap();
        dm_counterpart(&own, &ids(targets), &ids(members), bridge_dm, |user| {
            user.localpart().ends_with("bot")
        })
    }

    #[test]
    fn the_users_own_ghost_is_recognised_by_the_receiver() {
        let info: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        let user = |id: &str| UserId::parse(id).unwrap();
        // The receiver is `15550199`.
        assert!(info.is_own_ghost(&user("@whatsapp_15550199:example.org")));
        assert!(!info.is_own_ghost(&user("@whatsapp_15550100:example.org")));
        // Not the end of the ID, and not on the bridge's server.
        assert!(!info.is_own_ghost(&user("@whatsapp_155501990:example.org")));
        assert!(!info.is_own_ghost(&user("@whatsapp_15550199:elsewhere.example")));
        assert!(!info.is_own_ghost(&user("@15550199:example.org")));
        // No receiver, no own ghost.
        let mut other = info.clone();
        other.channel.receiver = None;
        assert!(!other.is_own_ghost(&user("@whatsapp_15550199:example.org")));
    }

    #[test]
    fn a_dm_claim_counts_only_from_the_users_own_bridge() {
        let info: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        let user = |id: &str| UserId::parse(id).unwrap();
        let bot = user("@whatsappbot:example.org");
        assert!(info.says_dm(Some(&bot), true));
        // A bridge that is only known from room state.
        assert!(!info.says_dm(Some(&bot), false));
        // Someone else wrote the state event that names the user's bridge:
        // a ghost of that bridge, another member, or nobody we know of.
        assert!(!info.says_dm(Some(&user("@whatsapp_15550100:example.org")), true));
        assert!(!info.says_dm(Some(&user("@mallory:elsewhere.example")), true));
        assert!(!info.says_dm(None, true));
        // The bridge says it is a group.
        let mut group = info.clone();
        group.room_type = Some("group_dm".to_owned());
        group.room_type_v2 = None;
        assert!(!group.says_dm(Some(&bot), true));
    }

    #[test]
    fn a_room_admin_cannot_make_the_room_a_dm_with_another_member() {
        // Mallory made the room, invited us and Alice, and wrote bridge info
        // that names herself as the bot of a DM.
        let own = UserId::parse("@me:example.org").unwrap();
        let mallory = UserId::parse("@mallory:elsewhere.example").unwrap();
        let alice = UserId::parse("@alice:example.org").unwrap();
        let members = ids(&[own.as_str(), mallory.as_str(), alice.as_str()]);
        let info: BridgeInfo = serde_json::from_value(json!({
            "bridgebot": mallory,
            "protocol": { "id": "x" },
            "channel": { "id": "x" },
            "com.beeper.room_type": "dm",
        }))
        .unwrap();
        let is_bridge_account = |user: &UserId| info.bridge_bot == user || info.is_own_ghost(user);

        // Taken at its word, the info leaves Mallory out and makes the room
        // our chat with Alice.
        assert_eq!(
            dm_counterpart(&own, &[], &members, info.is_dm(), is_bridge_account),
            Some(alice)
        );
        // Mallory is not a bridge of ours, so her word does not count, and
        // the room is the group it is.
        let bridge_dm = info.says_dm(Some(&mallory), false);
        assert_eq!(
            dm_counterpart(&own, &[], &members, bridge_dm, is_bridge_account),
            None
        );
    }

    #[test]
    fn power_limits_count_only_from_the_users_own_bridge() {
        let info: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        let user = |id: &str| UserId::parse(id).unwrap();
        let bot = user("@whatsappbot:example.org");
        let ghost = user("@whatsapp_15550100:example.org");
        let mallory = user("@mallory:elsewhere.example");
        // The bridge of the account wrote both events: the features as the
        // bot, or as one of its ghosts.
        assert!(info.limits_room_powers(Some(&bot), Some(&bot), true));
        assert!(info.limits_room_powers(Some(&bot), Some(&ghost), true));
        // A bridge that is only known from room state.
        assert!(!info.limits_room_powers(Some(&bot), Some(&bot), false));
        // Someone else wrote the bridge info that names the user's bridge.
        assert!(!info.limits_room_powers(Some(&ghost), Some(&bot), true));
        assert!(!info.limits_room_powers(Some(&mallory), Some(&bot), true));
        assert!(!info.limits_room_powers(None, Some(&bot), true));
        // The bridge wrote the info, and a member of the room the features.
        assert!(!info.limits_room_powers(Some(&bot), Some(&mallory), true));
        assert!(!info.limits_room_powers(Some(&bot), None, true));
    }

    #[test]
    fn the_bridges_own_features_win_over_a_members() {
        let info: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        let user = |id: &str| Some(UserId::parse(id).unwrap());
        let bot = user("@whatsappbot:example.org");
        let ghost = user("@whatsapp_15550100:example.org");
        let mallory = user("@mallory:elsewhere.example");

        // Mallory's state key sorts before the bridge's. The bridge's event
        // is picked all the same, whether the bot or a ghost sent it.
        for bridge_user in [&bot, &ghost] {
            let picked = info.select_features([
                ("!first", mallory.clone(), "mallory's"),
                ("localhost/whatsapp", bridge_user.clone(), "the bridge's"),
            ]);
            assert_eq!(picked, Some((bridge_user.clone(), "the bridge's")));
        }
        // The order the events come in does not matter.
        let picked = info.select_features([
            ("localhost/whatsapp", bot.clone(), "the bridge's"),
            ("!first", mallory.clone(), "mallory's"),
        ]);
        assert_eq!(picked, Some((bot.clone(), "the bridge's")));

        // Among the bridge's own events, the lowest state key.
        let picked = info.select_features([
            ("b", bot.clone(), "second"),
            ("a", ghost.clone(), "first"),
            ("!", mallory.clone(), "mallory's"),
        ]);
        assert_eq!(picked, Some((ghost, "first")));

        // With nothing from the bridge, the lowest state key among the
        // rest, as before. An event without a sender is nobody's.
        let picked = info.select_features([("b", mallory.clone(), "second"), ("a", None, "first")]);
        assert_eq!(picked, Some((None, "first")));
        let picked = info.select_features([("a", None, "nobody's"), ("b", bot.clone(), "ours")]);
        assert_eq!(picked, Some((bot, "ours")));

        let none: [(&str, Option<OwnedUserId>, &str); 0] = [];
        assert_eq!(info.select_features(none), None);
    }

    #[test]
    fn a_moderator_cannot_hide_kick_and_ban_from_the_room() {
        use crate::gate::FeatureGate;

        // Mallory, a moderator, wrote bridge info that names herself as the
        // bot, and features that list one member action and leave out the
        // rest.
        let mallory = UserId::parse("@mallory:elsewhere.example").unwrap();
        let info: BridgeInfo = serde_json::from_value(json!({
            "bridgebot": mallory,
            "protocol": { "id": "x" },
            "channel": { "id": "x" },
        }))
        .unwrap();
        let features: RoomFeatures =
            serde_json::from_value(json!({ "member_actions": { "leave": 2 } })).unwrap();

        // Taken at their word, the features hide Kick and Ban from everybody.
        let at_their_word = Some(&features);
        assert!(!at_their_word.can_member_action("kick"));
        assert!(!at_their_word.can_member_action("ban"));
        // Mallory is not a bridge of ours, so her features take nothing
        // away, and the power levels decide.
        let believed = info.limits_room_powers(Some(&mallory), Some(&mallory), false);
        let limits = believed.then_some(&features);
        assert!(limits.can_member_action("kick"));
        assert!(limits.can_member_action("ban"));
    }

    #[test]
    fn the_sender_of_the_picked_bridge_info_is_kept() {
        let dm = whatsapp_dm();
        let bad = json!({ "protocol": { "id": "x" } });
        let picked = BridgeInfo::select_with_sender(
            [("@first:example.org", &bad), ("@second:example.org", &dm)],
            [("@third:example.org", &dm)],
        );
        // The first event that parses, as `select` picks it.
        let (info, sender) = picked.unwrap();
        assert_eq!(Some(info), BridgeInfo::select([&bad, &dm], [&dm]));
        assert_eq!(sender, "@second:example.org");
        // The older event type is used when there is no `m.bridge`.
        let picked = BridgeInfo::select_with_sender([], [("@third:example.org", &dm)]);
        assert_eq!(picked.unwrap().1, "@third:example.org");
        assert!(BridgeInfo::select_with_sender([("@first:example.org", &bad)], []).is_none());
    }

    #[test]
    fn a_dm_with_the_users_own_ghost_is_still_a_dm() {
        let own = UserId::parse("@me:example.org").unwrap();
        let members = ids(&[
            "@me:example.org",
            "@whatsapp_15550199:example.org",
            "@whatsapp_15550100:example.org",
            "@whatsappbot:example.org",
        ]);
        let info: BridgeInfo = serde_json::from_value(whatsapp_dm()).unwrap();
        let counterpart = dm_counterpart(&own, &[], &members, true, |user| {
            info.bridge_bot == user || info.is_own_ghost(user)
        });
        assert_eq!(
            counterpart,
            UserId::parse("@whatsapp_15550100:example.org").ok()
        );
    }

    #[test]
    fn a_bridged_dm_is_a_chat_with_the_ghost_not_the_bot() {
        let members = [
            "@me:example.org",
            "@whatsapp_1:example.org",
            "@whatsappbot:example.org",
        ];
        let ghost = UserId::parse("@whatsapp_1:example.org").unwrap();
        // m.direct names the ghost.
        assert_eq!(
            counterpart(&["@whatsapp_1:example.org"], &members, false),
            Some(ghost.clone())
        );
        // m.direct names nobody, but the bridge says DM.
        assert_eq!(counterpart(&[], &members, true), Some(ghost));
        // Neither says so: a room of three.
        assert_eq!(counterpart(&[], &members, false), None);
    }

    #[test]
    fn a_group_stays_a_group() {
        let members = [
            "@me:example.org",
            "@whatsapp_1:example.org",
            "@whatsapp_2:example.org",
            "@whatsappbot:example.org",
        ];
        assert_eq!(counterpart(&[], &members, true), None);
        assert_eq!(
            counterpart(&["@whatsapp_1:example.org"], &members, false),
            None
        );
        // Two targets are a group chat with two people.
        assert_eq!(
            counterpart(
                &["@whatsapp_1:example.org", "@whatsapp_2:example.org"],
                &members[..3],
                true
            ),
            None
        );
    }

    #[test]
    fn the_management_room_is_a_dm_with_the_bot() {
        let bot = UserId::parse("@whatsappbot:example.org").unwrap();
        assert_eq!(
            counterpart(
                &["@whatsappbot:example.org"],
                &["@me:example.org", "@whatsappbot:example.org"],
                false
            ),
            Some(bot)
        );
    }

    #[test]
    fn a_dm_whose_other_person_left_is_still_a_dm() {
        let ghost = UserId::parse("@whatsapp_1:example.org").unwrap();
        assert_eq!(
            counterpart(
                &["@whatsapp_1:example.org"],
                &["@me:example.org", "@whatsappbot:example.org"],
                true
            ),
            Some(ghost)
        );
        // With no target and nobody else, there is nobody to name.
        assert_eq!(
            counterpart(&[], &["@me:example.org", "@whatsappbot:example.org"], true),
            None
        );
    }
}
