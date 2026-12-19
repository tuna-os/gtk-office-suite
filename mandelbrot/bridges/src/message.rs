//! Beeper extensions to message events, as mautrix bridges send them
//! (`event/beeper.go`, `event/message.go` in mautrix-go).
//!
//! Most of them are extra fields in an `m.room.message` content; read them all
//! at once with [`MessageExtras::from_content`]. Two are events of their own:
//! [`Transcription`] and [`ViewLimitedUpdate`].
//!
//! Every field is parsed on its own, so a malformed one never hides the
//! others, and a message without any of them yields an empty
//! [`MessageExtras`].

use ruma::{OwnedEventId, OwnedMxcUri, events::room::EncryptedFile};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::room::{DISAPPEARING_TIMER_EVENT_TYPE, DisappearingTimer, DisappearingType};

/// Message event type of a voice message transcript.
pub const TRANSCRIPTION_EVENT_TYPE: &str = "com.beeper.transcription";
/// Message event type saying how many views of view-once media are left. In
/// a message content, the same key holds the view limit ([`ViewLimited`]).
pub const VIEW_LIMITED_EVENT_TYPE: &str = "com.beeper.view_limited";

const PER_MESSAGE_PROFILE_KEY: &str = "com.beeper.per_message_profile";
const ACTION_MESSAGE_KEY: &str = "com.beeper.action_message";
const LINK_PREVIEWS_KEY: &str = "com.beeper.linkpreviews";
const UNRESOLVED_MEDIA_KEY: &str = "com.beeper.unresolved_media";

/// The content that is displayed for a message: the `m.new_content` of its
/// latest edit when there is one, else the original content.
///
/// `edit_content` is the full content of the latest edit event.
pub fn displayed_content<'a>(original: &'a Value, edit_content: Option<&'a Value>) -> &'a Value {
    edit_content
        .and_then(|edit| edit.get("m.new_content"))
        .filter(|content| content.is_object())
        .unwrap_or(original)
}

/// The event ID a message replies to (`m.relates_to.m.in_reply_to.event_id`),
/// if any.
pub fn reply_to_event_id(content: &Value) -> Option<&str> {
    content
        .get("m.relates_to")?
        .get("m.in_reply_to")?
        .get("event_id")?
        .as_str()
        .filter(|id| !id.is_empty())
}

/// Strip the `"Name: "` fallback prefix from a message's `body` and optional
/// HTML `formatted_body` when `profile` has `has_fallback` and a display name;
/// otherwise return both unchanged.
pub fn strip_profile_fallback_for(
    profile: Option<&PerMessageProfile>,
    body: &str,
    html: Option<&str>,
) -> (String, Option<String>) {
    match profile.and_then(PerMessageProfile::fallback_name) {
        Some(name) => crate::room::strip_profile_fallback(name, body, html),
        None => (body.to_owned(), html.map(str::to_owned)),
    }
}

/// The Beeper extensions of one `m.room.message` content.
#[derive(Clone, Debug, Default)]
pub struct MessageExtras {
    /// Who a bridge relayed this message for
    /// (`com.beeper.per_message_profile`).
    pub per_message_profile: Option<PerMessageProfile>,
    /// What the message stands for, e.g. a call (`com.beeper.action_message`).
    pub action_message: Option<ActionMessage>,
    /// Link previews the bridge bundled (`com.beeper.linkpreviews`, MSC4095).
    /// Only previews with something to show are kept.
    pub link_previews: Vec<LinkPreview>,
    /// Media the bridge didn't download (`com.beeper.unresolved_media`).
    pub unresolved_media: Option<UnresolvedMedia>,
    /// The view limit of view-once media (`com.beeper.view_limited`).
    pub view_limited: Option<ViewLimited>,
    /// The timer after which the message disappears
    /// (`com.beeper.disappearing_timer`).
    pub disappearing: Option<DisappearingTimer>,
}

impl MessageExtras {
    /// Read the extensions from a message content.
    pub fn from_content(content: &Value) -> Self {
        let Some(content) = content.as_object() else {
            return Self::default();
        };
        Self {
            per_message_profile: field(content, PER_MESSAGE_PROFILE_KEY),
            action_message: field(content, ACTION_MESSAGE_KEY),
            link_previews: content
                .get(LINK_PREVIEWS_KEY)
                .and_then(Value::as_array)
                .map(|previews| {
                    previews
                        .iter()
                        .filter_map(|p| LinkPreview::deserialize(p).ok())
                        .filter(LinkPreview::has_content)
                        .collect()
                })
                .unwrap_or_default(),
            unresolved_media: content
                .get(UNRESOLVED_MEDIA_KEY)
                .filter(|v| v.is_object())
                .cloned()
                .map(UnresolvedMedia),
            view_limited: content
                .get(VIEW_LIMITED_EVENT_TYPE)
                .and_then(ViewLimited::from_value),
            disappearing: content
                .get(DISAPPEARING_TIMER_EVENT_TYPE)
                .and_then(DisappearingTimer::from_state),
        }
    }

    /// What is left of the extensions when the sender is not one of the
    /// room's bridge users (`BridgeInfo::is_bridge_user`): the link previews,
    /// which any client may bundle with its own message (MSC4095).
    ///
    /// The rest is a bridge speaking: whose message this is, that it stands
    /// for a call, that its media is still on the network or may be opened
    /// once, when it disappears. Any member of a room can write those
    /// fields, so from anyone else they are dropped.
    #[must_use]
    pub fn kept_from_any_sender(self) -> Self {
        Self {
            link_previews: self.link_previews,
            ..Self::default()
        }
    }

    /// Whether the content has none of the extensions.
    pub fn is_empty(&self) -> bool {
        self.per_message_profile.is_none()
            && self.action_message.is_none()
            && self.link_previews.is_empty()
            && self.unresolved_media.is_none()
            && self.view_limited.is_none()
            && self.disappearing.is_none()
    }
}

/// How many milliseconds are left before a message with `timer` disappears,
/// when the timer is known to be running.
///
/// Only an `after_send` timer runs from a time the client knows: the
/// message's `sent_ms` (its `origin_server_ts`). The other kinds start when
/// somebody reads the message, so there is nothing to count down and this
/// returns `None`. A timer that has run out gives `Some(0)`.
pub fn disappearing_remaining_ms(
    timer: &DisappearingTimer,
    sent_ms: u64,
    now_ms: u64,
) -> Option<u64> {
    (timer.kind == DisappearingType::AfterSend)
        .then(|| sent_ms.saturating_add(timer.timer).saturating_sub(now_ms))
}

fn field<T: DeserializeOwned>(content: &Map<String, Value>, key: &str) -> Option<T> {
    T::deserialize(content.get(key)?).ok()
}

/// An `mxc://` URI, dropped when it isn't valid.
fn valid_mxc<'de, D: Deserializer<'de>>(d: D) -> Result<Option<OwnedMxcUri>, D::Error> {
    Ok(Option::<String>::deserialize(d)?
        .map(OwnedMxcUri::from)
        .filter(|uri| uri.is_valid()))
}

/// An encrypted file, dropped when it doesn't parse.
fn lenient_file<'de, D: Deserializer<'de>>(d: D) -> Result<Option<EncryptedFile>, D::Error> {
    Ok(Option::<Value>::deserialize(d)?.and_then(|v| EncryptedFile::deserialize(v).ok()))
}

/// A number that some bridges send as a string (mautrix `IntOrString`).
fn int_or_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    })
}

/// Text that is empty or only whitespace counts as missing.
fn non_empty<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// An image a bridge attached to a message: plain or encrypted.
#[derive(Clone, Debug)]
pub enum BridgedImage {
    /// An unencrypted `mxc://` URI.
    Plain(OwnedMxcUri),
    /// An encrypted file; its URI is inside.
    Encrypted(Box<EncryptedFile>),
}

impl BridgedImage {
    /// The image from its two possible fields; the encrypted one wins.
    fn pick(plain: Option<&OwnedMxcUri>, encrypted: Option<&EncryptedFile>) -> Option<Self> {
        encrypted
            .filter(|file| file.url.is_valid())
            .map(|file| Self::Encrypted(Box::new(file.clone())))
            .or_else(|| plain.map(|uri| Self::Plain(uri.clone())))
    }

    /// The `mxc://` URI of the image.
    pub fn uri(&self) -> &OwnedMxcUri {
        match self {
            Self::Plain(uri) => uri,
            Self::Encrypted(file) => &file.url,
        }
    }
}

/// The profile a bridge relayed a message under
/// (`com.beeper.per_message_profile`).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PerMessageProfile {
    /// The bridge's ID for this profile.
    #[serde(default)]
    pub id: String,
    /// The name to show.
    #[serde(default, rename = "displayname", deserialize_with = "non_empty")]
    pub display_name: Option<String>,
    /// The avatar, unencrypted.
    #[serde(default, deserialize_with = "valid_mxc")]
    pub avatar_url: Option<OwnedMxcUri>,
    /// The avatar, encrypted.
    #[serde(default, deserialize_with = "lenient_file")]
    pub avatar_file: Option<EncryptedFile>,
    /// Whether the name is also in front of the text.
    #[serde(default)]
    pub has_fallback: bool,
}

impl PerMessageProfile {
    /// Read `com.beeper.per_message_profile` from a message `content` object.
    pub fn from_content(content: &Value) -> Option<Self> {
        field(content.as_object()?, PER_MESSAGE_PROFILE_KEY)
    }

    /// The avatar, if there is one.
    pub fn avatar(&self) -> Option<BridgedImage> {
        BridgedImage::pick(self.avatar_url.as_ref(), self.avatar_file.as_ref())
    }

    /// The display name when the bridge also put `"Name: "` in front of the
    /// text (`has_fallback`).
    pub fn fallback_name(&self) -> Option<&str> {
        self.has_fallback
            .then_some(self.display_name.as_deref())
            .flatten()
    }
}

open_string_enum! {
    /// What an action message stands for.
    pub enum ActionMessageType {
        /// A call on the remote network.
        Call => "call",
    }
}

open_string_enum! {
    /// The media of a call.
    pub enum CallType {
        /// Voice only.
        Voice => "voice",
        /// With video.
        Video => "video",
    }
}

/// A message that stands for an action on the remote network
/// (`com.beeper.action_message`); its body describes it, e.g. “Missed voice
/// call”.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ActionMessage {
    /// What it stands for.
    #[serde(rename = "type")]
    pub kind: ActionMessageType,
    /// For a call, its media.
    #[serde(default)]
    pub call_type: Option<CallType>,
}

impl ActionMessage {
    /// Whether this is about a call.
    pub fn is_call(&self) -> bool {
        self.kind == ActionMessageType::Call
    }

    /// Whether this is about a video call.
    pub fn is_video_call(&self) -> bool {
        self.is_call() && self.call_type == Some(CallType::Video)
    }
}

/// A link preview a bridge bundled with a message
/// (`com.beeper.linkpreviews`, MSC4095).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct LinkPreview {
    /// The URL in the text that this previews.
    #[serde(default, deserialize_with = "non_empty")]
    pub matched_url: Option<String>,
    /// The canonical URL of the page.
    #[serde(default, rename = "og:url", deserialize_with = "non_empty")]
    pub canonical_url: Option<String>,
    /// Page title.
    #[serde(default, rename = "og:title", deserialize_with = "non_empty")]
    pub title: Option<String>,
    /// Page description.
    #[serde(default, rename = "og:description", deserialize_with = "non_empty")]
    pub description: Option<String>,
    /// Site name.
    #[serde(default, rename = "og:site_name", deserialize_with = "non_empty")]
    pub site_name: Option<String>,
    /// Unencrypted image.
    #[serde(default, rename = "og:image", deserialize_with = "valid_mxc")]
    pub image_url: Option<OwnedMxcUri>,
    /// Encrypted image.
    #[serde(
        default,
        rename = "beeper:image:encryption",
        deserialize_with = "lenient_file"
    )]
    pub image_encryption: Option<EncryptedFile>,
    /// Image MIME type.
    #[serde(default, rename = "og:image:type", deserialize_with = "non_empty")]
    pub image_type: Option<String>,
    /// Image size in bytes.
    #[serde(
        default,
        rename = "matrix:image:size",
        deserialize_with = "int_or_string"
    )]
    pub image_size: Option<u64>,
    /// Image width in pixels.
    #[serde(default, rename = "og:image:width", deserialize_with = "int_or_string")]
    pub image_width: Option<u64>,
    /// Image height in pixels.
    #[serde(
        default,
        rename = "og:image:height",
        deserialize_with = "int_or_string"
    )]
    pub image_height: Option<u64>,
    /// BlurHash of the image.
    #[serde(
        default,
        rename = "matrix:image:blurhash",
        deserialize_with = "non_empty"
    )]
    pub image_blurhash: Option<String>,
}

impl LinkPreview {
    /// The link to open: the canonical URL, else the matched one. Only
    /// `http` and `https` links are returned.
    pub fn url(&self) -> Option<&str> {
        [&self.canonical_url, &self.matched_url]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .find(|url| is_web_url(url))
    }

    /// The host of [`Self::url`], to show when there is no site name.
    pub fn host(&self) -> Option<&str> {
        let url = self.url()?;
        let rest = url.split_once("://")?.1;
        let host = rest.split(['/', '?', '#']).next()?;
        let host = host.rsplit('@').next()?;
        let host = host.strip_prefix("www.").unwrap_or(host);
        (!host.is_empty()).then_some(host)
    }

    /// The image, if there is one.
    pub fn image(&self) -> Option<BridgedImage> {
        BridgedImage::pick(self.image_url.as_ref(), self.image_encryption.as_ref())
    }

    /// Whether there is anything to show besides the link.
    pub fn has_content(&self) -> bool {
        self.title.is_some() || self.description.is_some() || self.image().is_some()
    }
}

fn is_web_url(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Media a bridge left on the network until someone asks for it
/// (`com.beeper.unresolved_media`).
///
/// The bridge expects the field back verbatim when resolving it, so it is
/// kept as raw JSON.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct UnresolvedMedia(pub Value);

impl UnresolvedMedia {
    /// The kind of placeholder (`permanent`, …), if the bridge says.
    pub fn kind(&self) -> Option<&str> {
        self.0.get("kind").and_then(Value::as_str)
    }

    /// The type of the media (`image`, `video`, …), if the bridge says.
    pub fn media_type(&self) -> Option<&str> {
        self.0
            .get("media_type")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
    }
}

open_string_enum! {
    /// How view-once media is limited.
    pub enum ViewLimitType {
        /// A number of views.
        Count => "count",
        /// A time after the first view.
        Time => "time",
    }
}

/// The view limit of view-once media (`com.beeper.view_limited` in a message
/// content).
///
/// The bridge expects the field back verbatim when it is opened, so the raw
/// JSON is kept too.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewLimited {
    /// How it is limited.
    pub kind: ViewLimitType,
    /// For [`ViewLimitType::Count`], the number of views.
    pub count: u32,
    /// How long it can be seen after opening, in milliseconds, if limited.
    pub time_ms: u64,
    raw: Value,
}

impl ViewLimited {
    /// Parse the field; `None` unless it is a valid limit.
    pub fn from_value(value: &Value) -> Option<Self> {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(rename = "type")]
            kind: ViewLimitType,
            #[serde(default)]
            count: u32,
            #[serde(default)]
            time: u64,
        }
        let wire = Wire::deserialize(value).ok()?;
        let valid = match wire.kind {
            ViewLimitType::Count => wire.count > 0,
            ViewLimitType::Time => wire.time > 0,
            ViewLimitType::Other(_) => false,
        };
        valid.then(|| Self {
            kind: wire.kind,
            count: wire.count,
            time_ms: wire.time,
            raw: value.clone(),
        })
    }

    /// The field as the bridge sent it.
    pub fn raw(&self) -> &Value {
        &self.raw
    }
}

impl Serialize for ViewLimited {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.raw.serialize(s)
    }
}

/// How many views of view-once media are left (a `com.beeper.view_limited`
/// event).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewLimitedUpdate {
    /// The view-once message.
    pub event_id: OwnedEventId,
    /// The views left.
    pub remaining_count: u32,
}

impl ViewLimitedUpdate {
    /// Parse the content of a `com.beeper.view_limited` event.
    pub fn from_content(content: &Value) -> Option<Self> {
        #[derive(Deserialize)]
        struct Wire {
            remaining_count: u32,
            #[serde(rename = "m.relates_to")]
            relates_to: Relation,
        }
        let wire = Wire::deserialize(content).ok()?;
        Some(Self {
            event_id: wire.relates_to.event_id,
            remaining_count: wire.remaining_count,
        })
    }
}

#[derive(Deserialize)]
struct Relation {
    event_id: OwnedEventId,
}

/// A transcript of a voice message (a `com.beeper.transcription` event).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transcription {
    /// The voice message.
    pub event_id: OwnedEventId,
    /// The transcript.
    pub text: String,
    /// The model that made it, if the bridge says.
    pub model: Option<String>,
}

impl Transcription {
    /// Parse the content of a `com.beeper.transcription` event. `None`
    /// without a related event or any text.
    pub fn from_content(content: &Value) -> Option<Self> {
        #[derive(Deserialize)]
        struct Text {
            body: String,
            #[serde(default)]
            mimetype: Option<String>,
        }
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default, rename = "m.text")]
            text: Vec<Text>,
            #[serde(default, rename = "com.beeper.transcription.model")]
            model: Option<String>,
            #[serde(rename = "com.beeper.relates_to")]
            relates_to: Relation,
        }
        let wire = Wire::deserialize(content).ok()?;
        let text = wire
            .text
            .iter()
            .find(|t| t.mimetype.as_deref().is_none_or(|m| m == "text/plain"))
            .map(|t| t.body.trim())
            .filter(|t| !t.is_empty())?
            .to_owned();
        Some(Self {
            event_id: wire.relates_to.event_id,
            text,
            model: wire.model.filter(|m| !m.is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn message_disappearing_timer_is_read() {
        let extras = MessageExtras::from_content(&json!({
            "body": "hi",
            "com.beeper.disappearing_timer": {"type": "after_send", "timer": 60_000},
        }));
        let timer = extras.disappearing.clone().unwrap();
        assert_eq!(timer.kind, DisappearingType::AfterSend);
        assert_eq!(timer.timer, 60_000);
        assert!(!extras.is_empty());
        // Any sender may write the field, so only a bridge's is believed.
        assert!(extras.kept_from_any_sender().disappearing.is_none());
        assert!(MessageExtras::from_content(&json!({"body": "hi"})).is_empty());
        // `{}` is "off", not a timer.
        let off = MessageExtras::from_content(&json!({"com.beeper.disappearing_timer": {}}));
        assert!(off.disappearing.is_none());
    }

    #[test]
    fn disappearing_remaining_counts_down_only_after_send() {
        let after_send = DisappearingTimer {
            kind: DisappearingType::AfterSend,
            timer: 60_000,
        };
        assert_eq!(
            disappearing_remaining_ms(&after_send, 1_000, 21_000),
            Some(40_000)
        );
        assert_eq!(
            disappearing_remaining_ms(&after_send, 1_000, 99_000),
            Some(0)
        );
        let after_read = DisappearingTimer {
            kind: DisappearingType::AfterRead,
            timer: 60_000,
        };
        assert_eq!(disappearing_remaining_ms(&after_read, 1_000, 21_000), None);
    }

    fn encrypted_file(url: &str) -> Value {
        json!({
            "url": url,
            "key": {
                "kty": "oct",
                "key_ops": ["encrypt", "decrypt"],
                "alg": "A256CTR",
                "k": "qcHVMSgYg-71CauWBezXI5qkaRb0LuIy-Wx5kIaHMIA",
                "ext": true
            },
            "iv": "X85+XgHN+HEAAAAAAAAAAA",
            "hashes": { "sha256": "5qG4fFnbbVdlAB1Q72JDKwCagV6Dbkx9uds4rSak37c" },
            "v": "v2"
        })
    }

    #[test]
    fn plain_message_has_no_extras() {
        let extras = MessageExtras::from_content(&json!({"msgtype": "m.text", "body": "hi"}));
        assert!(extras.is_empty());
        assert!(MessageExtras::from_content(&json!("not an object")).is_empty());
    }

    #[test]
    fn only_link_previews_are_kept_from_any_sender() {
        let extras = MessageExtras::from_content(&json!({
            "msgtype": "m.image",
            "body": "photo.jpg",
            "com.beeper.per_message_profile": {
                "id": "alice",
                "displayname": "Alice",
                "avatar_url": "mxc://example.org/alice"
            },
            "com.beeper.action_message": {"type": "call", "call_type": "voice"},
            "com.beeper.unresolved_media": {"type": "image"},
            "com.beeper.view_limited": {"type": "count", "count": 1},
            "com.beeper.linkpreviews": [
                {"matched_url": "https://example.org/", "og:title": "Example"}
            ]
        }));
        // The bridge's own event: all of it counts.
        assert!(extras.per_message_profile.is_some());
        assert!(extras.action_message.is_some());
        assert!(extras.unresolved_media.is_some());
        assert!(extras.view_limited.is_some());
        assert_eq!(extras.link_previews.len(), 1);

        // The same content from another member of the room.
        let extras = extras.kept_from_any_sender();
        assert!(extras.per_message_profile.is_none());
        assert!(extras.action_message.is_none());
        assert!(extras.unresolved_media.is_none());
        assert!(extras.view_limited.is_none());
        assert_eq!(extras.link_previews.len(), 1);
    }

    #[test]
    fn call_action_message() {
        let extras = MessageExtras::from_content(&json!({
            "msgtype": "m.notice",
            "body": "Missed video call",
            "com.beeper.action_message": {"type": "call", "call_type": "video"}
        }));
        let action = extras.action_message.unwrap();
        assert!(action.is_call());
        assert!(action.is_video_call());

        let voice: ActionMessage =
            serde_json::from_value(json!({"type": "call", "call_type": "voice"})).unwrap();
        assert!(voice.is_call() && !voice.is_video_call());
        let other: ActionMessage = serde_json::from_value(json!({"type": "poke"})).unwrap();
        assert!(!other.is_call());
    }

    #[test]
    fn per_message_profile_avatars() {
        let extras = MessageExtras::from_content(&json!({
            "com.beeper.per_message_profile": {
                "id": "ann",
                "displayname": "Ann",
                "avatar_url": "mxc://example.org/abc",
                "has_fallback": true
            }
        }));
        let profile = extras.per_message_profile.unwrap();
        assert_eq!(profile.display_name.as_deref(), Some("Ann"));
        assert!(profile.has_fallback);
        assert!(
            matches!(profile.avatar(), Some(BridgedImage::Plain(uri)) if uri == "mxc://example.org/abc")
        );

        let profile: PerMessageProfile = serde_json::from_value(json!({
            "id": "bo",
            "displayname": "  ",
            "avatar_url": "not a uri",
            "avatar_file": encrypted_file("mxc://example.org/enc")
        }))
        .unwrap();
        assert_eq!(profile.display_name, None);
        assert_eq!(profile.avatar_url, None);
        let avatar = profile.avatar().unwrap();
        assert!(matches!(avatar, BridgedImage::Encrypted(_)));
        assert_eq!(avatar.uri().as_str(), "mxc://example.org/enc");

        // A broken encrypted file doesn't hide the plain avatar.
        let profile: PerMessageProfile = serde_json::from_value(json!({
            "avatar_url": "mxc://example.org/abc",
            "avatar_file": {"url": "mxc://example.org/enc"}
        }))
        .unwrap();
        assert!(
            matches!(profile.avatar(), Some(BridgedImage::Plain(uri)) if uri == "mxc://example.org/abc")
        );
    }

    #[test]
    fn link_previews() {
        let extras = MessageExtras::from_content(&json!({
            "body": "look https://example.org/a",
            "com.beeper.linkpreviews": [
                {
                    "matched_url": "https://example.org/a",
                    "og:url": "https://www.example.org/a?x=1",
                    "og:title": "A page",
                    "og:description": "About things",
                    "og:image": "mxc://example.org/img",
                    "og:image:width": "640",
                    "og:image:height": 480,
                    "matrix:image:size": 1234
                },
                {
                    "matched_url": "https://example.org/b",
                    "og:title": "Secret",
                    "beeper:image:encryption": encrypted_file("mxc://example.org/enc"),
                    "matrix:image:blurhash": "LEHV6nWB2yk8pyo0adR*.7kCMdnj"
                },
                // Nothing to show.
                {"matched_url": "https://example.org/c"},
                // Not a preview.
                "garbage"
            ]
        }));
        assert_eq!(extras.link_previews.len(), 2);
        let a = &extras.link_previews[0];
        assert_eq!(a.url(), Some("https://www.example.org/a?x=1"));
        assert_eq!(a.host(), Some("example.org"));
        assert_eq!((a.image_width, a.image_height), (Some(640), Some(480)));
        assert_eq!(a.image_size, Some(1234));
        assert!(
            matches!(a.image(), Some(BridgedImage::Plain(uri)) if uri == "mxc://example.org/img")
        );
        let b = &extras.link_previews[1];
        assert_eq!(b.url(), Some("https://example.org/b"));
        assert!(matches!(b.image(), Some(BridgedImage::Encrypted(_))));
        assert!(b.image_blurhash.is_some());
    }

    #[test]
    fn link_preview_url_must_be_web() {
        let preview: LinkPreview = serde_json::from_value(json!({
            "matched_url": "javascript:alert(1)",
            "og:url": "file:///etc/passwd",
            "og:title": "Nope"
        }))
        .unwrap();
        assert_eq!(preview.url(), None);
        assert_eq!(preview.host(), None);

        let preview: LinkPreview = serde_json::from_value(json!({
            "og:url": "file:///etc/passwd",
            "matched_url": "HTTP://user@Example.org:8080/x",
        }))
        .unwrap();
        assert_eq!(preview.url(), Some("HTTP://user@Example.org:8080/x"));
        assert_eq!(preview.host(), Some("Example.org:8080"));
    }

    #[test]
    fn unresolved_media_is_kept_verbatim() {
        let marker = json!({
            "kind": "permanent",
            "media_type": "video",
            "fi.mau.instagram.base_part": {"msgtype": "m.image", "body": "x"}
        });
        let extras = MessageExtras::from_content(&json!({
            "msgtype": "m.image",
            "com.beeper.unresolved_media": marker
        }));
        let media = extras.unresolved_media.unwrap();
        assert_eq!(media.kind(), Some("permanent"));
        assert_eq!(media.media_type(), Some("video"));
        assert_eq!(serde_json::to_value(&media).unwrap(), marker);
    }

    #[test]
    fn view_limited_media() {
        let extras = MessageExtras::from_content(&json!({
            "msgtype": "m.image",
            "com.beeper.view_limited": {"type": "count", "count": 1}
        }));
        let limit = extras.view_limited.unwrap();
        assert_eq!(limit.kind, ViewLimitType::Count);
        assert_eq!(limit.count, 1);
        assert_eq!(
            serde_json::to_value(&limit).unwrap(),
            json!({"type": "count", "count": 1})
        );

        let timed = ViewLimited::from_value(&json!({"type": "time", "time": 10_000})).unwrap();
        assert_eq!(timed.time_ms, 10_000);

        assert!(ViewLimited::from_value(&json!({"type": "count", "count": 0})).is_none());
        assert!(ViewLimited::from_value(&json!({"type": "time"})).is_none());
        assert!(ViewLimited::from_value(&json!({"type": "forever"})).is_none());
        assert!(ViewLimited::from_value(&json!(true)).is_none());
    }

    #[test]
    fn view_limited_update() {
        let update = ViewLimitedUpdate::from_content(&json!({
            "remaining_count": 2,
            "m.relates_to": {"rel_type": "m.reference", "event_id": "$abc"}
        }))
        .unwrap();
        assert_eq!(update.event_id.as_str(), "$abc");
        assert_eq!(update.remaining_count, 2);
        assert!(ViewLimitedUpdate::from_content(&json!({"remaining_count": 2})).is_none());
    }

    #[test]
    fn transcription() {
        let t = Transcription::from_content(&json!({
            "m.text": [
                {"mimetype": "text/html", "body": "<p>Hello</p>"},
                {"body": " Hello there "}
            ],
            "com.beeper.transcription.model": "whisper",
            "com.beeper.relates_to": {"event_id": "$voice", "rel_type": "m.reference"}
        }))
        .unwrap();
        assert_eq!(t.event_id.as_str(), "$voice");
        assert_eq!(t.text, "Hello there");
        assert_eq!(t.model.as_deref(), Some("whisper"));

        // Nothing to show.
        assert!(
            Transcription::from_content(&json!({
                "m.text": [{"body": "  "}],
                "com.beeper.relates_to": {"event_id": "$voice"}
            }))
            .is_none()
        );
        // m.relates_to is not what bridges use.
        assert!(
            Transcription::from_content(&json!({
                "m.text": [{"body": "Hi"}],
                "m.relates_to": {"event_id": "$voice"}
            }))
            .is_none()
        );
    }

    #[test]
    fn displayed_content_follows_edits() {
        let original = json!({"body": "old", "com.beeper.unresolved_media": {"kind": "permanent"}});
        let edit = json!({
            "body": "* new",
            "m.new_content": {"msgtype": "m.video", "body": "new"},
            "m.relates_to": {"rel_type": "m.replace", "event_id": "$orig"}
        });
        let shown = displayed_content(&original, Some(&edit));
        assert_eq!(shown["body"], "new");
        assert!(
            MessageExtras::from_content(shown)
                .unresolved_media
                .is_none()
        );
        assert_eq!(displayed_content(&original, None), &original);
        assert_eq!(
            displayed_content(&original, Some(&json!({"body": "no new content"}))),
            &original
        );
    }

    #[test]
    fn reply_to_relayed_message_strips_quote_fallback() {
        let relayed = json!({
            "event_id": "$relayed",
            "sender": "@discordbot:example.org",
            "content": {
                "msgtype": "m.text",
                "body": "Ann & Bo: hello there",
                "format": "org.matrix.custom.html",
                "formatted_body": "<strong data-mx-profile-fallback>Ann &amp; Bo: </strong>hello <em>there</em>",
                "com.beeper.per_message_profile": {
                    "id": "ann",
                    "displayname": "Ann & Bo",
                    "avatar_url": "mxc://example.org/ann",
                    "has_fallback": true
                }
            }
        });
        let plain_reply = json!({
            "event_id": "$reply_plain",
            "sender": "@carol:example.org",
            "content": {
                "msgtype": "m.text",
                "body": "hi Ann",
                "m.relates_to": {
                    "m.in_reply_to": {"event_id": "$relayed"}
                }
            }
        });

        assert_eq!(reply_to_event_id(&plain_reply["content"]), Some("$relayed"));

        let quoted_profile = PerMessageProfile::from_content(&relayed["content"]);
        let quoted_name = quoted_profile
            .as_ref()
            .and_then(|p| p.display_name.as_deref());
        assert_eq!(quoted_name, Some("Ann & Bo"));
        let (quoted_body, quoted_html) = strip_profile_fallback_for(
            quoted_profile.as_ref(),
            relayed["content"]["body"].as_str().unwrap(),
            relayed["content"]["formatted_body"].as_str(),
        );
        assert_eq!(quoted_body, "hello there");
        assert_eq!(quoted_html.as_deref(), Some("hello <em>there</em>"));

        let reply_profile = PerMessageProfile::from_content(&plain_reply["content"]);
        let (reply_body, reply_html) = strip_profile_fallback_for(
            reply_profile.as_ref(),
            plain_reply["content"]["body"].as_str().unwrap(),
            None,
        );
        assert_eq!((reply_body.as_str(), reply_html), ("hi Ann", None));

        // A relayed message that is itself a reply strips both parts.
        let relayed_reply = json!({
            "event_id": "$reply_relayed",
            "sender": "@discordbot:example.org",
            "content": {
                "msgtype": "m.text",
                "body": "Bob: sounds good",
                "formatted_body": "<strong>Bob: </strong>sounds good",
                "com.beeper.per_message_profile": {
                    "id": "bob",
                    "displayname": "Bob",
                    "has_fallback": true
                },
                "m.relates_to": {
                    "m.in_reply_to": {"event_id": "$relayed"}
                }
            }
        });
        let relayed_reply_profile = PerMessageProfile::from_content(&relayed_reply["content"]);
        let (body, html) = strip_profile_fallback_for(
            relayed_reply_profile.as_ref(),
            relayed_reply["content"]["body"].as_str().unwrap(),
            relayed_reply["content"]["formatted_body"].as_str(),
        );
        assert_eq!(body, "sounds good");
        assert_eq!(html.as_deref(), Some("sounds good"));

        // Without `has_fallback`, the sender name still overrides the quote
        // header, while literal `"Ann: "` in the text stays intact.
        let no_fallback = json!({
            "msgtype": "m.text",
            "body": "Ann: literal colon",
            "com.beeper.per_message_profile": {
                "id": "ann",
                "displayname": "Ann",
                "has_fallback": false
            }
        });
        let no_fallback_profile = PerMessageProfile::from_content(&no_fallback);
        let name = no_fallback_profile
            .as_ref()
            .and_then(|p| p.display_name.as_deref());
        assert_eq!(name, Some("Ann"));
        let (body, _) = strip_profile_fallback_for(
            no_fallback_profile.as_ref(),
            no_fallback["body"].as_str().unwrap(),
            None,
        );
        assert_eq!(body, "Ann: literal colon");

        // A non-bridge member cannot forge `com.beeper.per_message_profile`.
        let spoofed = MessageExtras::from_content(&relayed["content"]).kept_from_any_sender();
        let (body, html) = strip_profile_fallback_for(
            spoofed.per_message_profile.as_ref(),
            relayed["content"]["body"].as_str().unwrap(),
            relayed["content"]["formatted_body"].as_str(),
        );
        assert_eq!(body, "Ann & Bo: hello there");
        assert_eq!(
            html.as_deref(),
            Some("<strong data-mx-profile-fallback>Ann &amp; Bo: </strong>hello <em>there</em>")
        );
    }
}
