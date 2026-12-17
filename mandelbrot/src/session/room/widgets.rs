use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    sync::LazyLock,
};

use adw::prelude::*;
use gtk::{
    gio,
    glib::{self, clone, closure_local, subclass::Signal},
    subclass::prelude::*,
};
use matrix_sdk::{
    RoomState, deserialized_responses::RawAnySyncOrStrippedState,
    event_handler::EventHandlerDropGuard,
};
use ruma::{
    api::client::state::get_state_events,
    events::{StateEventType, SyncStateEvent, macros::EventContent},
    serde::Raw,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tracing::{debug, error};

use super::Room;
use crate::{APP_ID, prelude::*, session_list::SessionInfoExt, spawn, spawn_tokio};

/// The Matrix state event type for room widgets.
pub(crate) const WIDGET_STATE_EVENT_TYPE: &str = "im.vector.modular.widgets";

/// Content of an `im.vector.modular.widgets` state event.
///
/// Used as a marker type for registering typed Matrix SDK state event
/// handlers; actual parsing is performed leniently on raw JSON so tombstoned
/// (`{}`) and partially populated widget events never fail deserialization.
#[derive(Clone, Debug, Default, Deserialize, Serialize, EventContent)]
#[ruma_event(type = "im.vector.modular.widgets", kind = State, state_key_type = String)]
#[allow(dead_code, unexpected_cfgs)]
pub(crate) struct ModularWidgetEventContent {
    /// The template URL of the widget.
    #[serde(default)]
    pub(crate) url: Option<String>,
    /// The widget type identifier (e.g. `m.custom`, `jitsi`).
    #[serde(default, rename = "type")]
    pub(crate) widget_type: Option<String>,
    /// Human-readable display name of the widget.
    #[serde(default)]
    pub(crate) name: Option<String>,
    /// Whether the client should wait for the webview load to complete before
    /// considering the widget ready.
    #[serde(default, rename = "waitForIframeLoad")]
    pub(crate) wait_for_iframe_load: Option<bool>,
    /// Arbitrary key-value data associated with the widget.
    #[serde(default)]
    pub(crate) data: Option<BTreeMap<String, Value>>,
    /// Matrix user ID of the creator, if set.
    #[serde(default, rename = "creatorUserId")]
    pub(crate) creator_user_id: Option<String>,
    /// Optional avatar MXC or HTTP URL for the widget.
    #[serde(default)]
    pub(crate) avatar_url: Option<String>,
}

/// Parsed specification of an active Matrix room widget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WidgetSpec {
    /// Unique identifier of the widget (`state_key`).
    pub(crate) id: String,
    /// Raw template URL from the state event.
    pub(crate) url: String,
    /// Widget type string from `content.type`, or empty if omitted.
    pub(crate) widget_type: String,
    /// Display name resolved from `name`, `data.title`, `type`, or `id`.
    pub(crate) name: String,
    /// Optional secondary label (e.g. `data.title` or URL host).
    pub(crate) subtitle: Option<String>,
    /// Whether to wait for the webview page load to finish before showing it.
    pub(crate) wait_for_iframe_load: bool,
    /// Custom `data` fields from the widget state event.
    pub(crate) data: BTreeMap<String, Value>,
    /// Creator MXID if provided.
    #[allow(dead_code)]
    pub(crate) creator_user_id: Option<String>,
    /// Optional widget avatar URL if provided.
    #[allow(dead_code)]
    pub(crate) avatar_url: Option<String>,
}

/// Outcome of parsing an `im.vector.modular.widgets` state event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WidgetUpdate {
    /// The widget is active and has valid configuration.
    Active(WidgetSpec),
    /// The widget was tombstoned, redacted, or invalidated and must be removed.
    Removed(String),
}

/// Client, room, and user values used to substitute widget URL templates per
/// MSC2764 / MSC2873 / MSC4039.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WidgetTemplateContext {
    /// The widget's unique ID (`$matrix_widget_id`).
    pub(crate) widget_id: String,
    /// The local user's MXID (`$matrix_user_id`).
    pub(crate) user_id: String,
    /// The room's ID (`$matrix_room_id`).
    pub(crate) room_id: String,
    /// The local user's display name (`$matrix_display_name`).
    pub(crate) display_name: String,
    /// The local user's avatar URL (`$matrix_avatar_url`).
    pub(crate) avatar_url: String,
    /// The local session's device ID (`$matrix_device_id`,
    /// `$org.matrix.msc2873.matrix_device_id`).
    pub(crate) device_id: String,
    /// Client application ID (`$org.matrix.msc2873.client_id`).
    pub(crate) client_id: String,
    /// Active theme name (`$org.matrix.msc2873.client_theme`).
    pub(crate) client_theme: String,
    /// Active BCP-47 language tag (`$org.matrix.msc2873.client_language`).
    pub(crate) client_language: String,
    /// Homeserver base URL (`$org.matrix.msc4039.matrix_base_url`).
    pub(crate) homeserver_url: String,
}

/// Errors produced when resolving a widget template URL.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub(crate) enum WidgetUrlError {
    /// The substituted string is not a valid URL.
    #[error("Invalid widget URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
    /// The URL uses a scheme other than `http` or `https`.
    #[error("Unsupported widget URL scheme: {0}")]
    UnsupportedScheme(String),
}

/// Parse a raw `im.vector.modular.widgets` state event JSON object into a
/// [`WidgetUpdate`].
///
/// Returns `None` if the event lacks a non-empty `state_key`. Tombstoned
/// (`content: {}`), redacted, or URL-less events return
/// `Some(WidgetUpdate::Removed(state_key))` so existing widgets are removed
/// live.
pub(crate) fn parse_widget_state_event(raw: &Value) -> Option<WidgetUpdate> {
    let state_key = raw
        .get("state_key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())?
        .to_owned();

    if raw
        .get("unsigned")
        .and_then(|unsigned| unsigned.get("redacted_because"))
        .is_some()
    {
        return Some(WidgetUpdate::Removed(state_key));
    }

    let Some(content) = raw.get("content") else {
        return Some(WidgetUpdate::Removed(state_key));
    };

    match parse_widget_content(&state_key, content) {
        Some(spec) => Some(WidgetUpdate::Active(spec)),
        None => Some(WidgetUpdate::Removed(state_key)),
    }
}

/// Parse the `content` object of an `im.vector.modular.widgets` state event.
///
/// Returns `None` for tombstoned (`{}`), missing/empty `url`, or disallowed URL
/// schemes.
pub(crate) fn parse_widget_content(widget_id: &str, content: &Value) -> Option<WidgetSpec> {
    if widget_id.is_empty() {
        return None;
    }

    let obj = content.as_object()?;
    if obj.is_empty() {
        return None;
    }

    let raw_url = obj
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| !u.is_empty())?;

    let parsed = url::Url::parse(raw_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }

    let widget_type = obj
        .get("type")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();

    let data: BTreeMap<String, Value> = obj
        .get("data")
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();

    let explicit_name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let data_title = data
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let name = explicit_name
        .clone()
        .or_else(|| data_title.clone())
        .or_else(|| (!widget_type.is_empty()).then(|| widget_type.clone()))
        .unwrap_or_else(|| widget_id.to_owned());

    let subtitle = if explicit_name.is_some()
        && let Some(title) = data_title.filter(|title| title != &name)
    {
        Some(title)
    } else {
        parsed.host_str().map(ToOwned::to_owned)
    };

    let wait_for_iframe_load = obj
        .get("waitForIframeLoad")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let creator_user_id = obj
        .get("creatorUserId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let avatar_url = obj
        .get("avatar_url")
        .and_then(Value::as_str)
        .or_else(|| data.get("avatar_url").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    Some(WidgetSpec {
        id: widget_id.to_owned(),
        url: raw_url.to_owned(),
        widget_type,
        name,
        subtitle,
        wait_for_iframe_load,
        data,
        creator_user_id,
        avatar_url,
    })
}

/// Percent-encode a template parameter value per RFC 3986 unreserved
/// characters (matching `encodeURIComponent`).
pub(crate) fn encode_uri_component(input: &str) -> String {
    let mut encoded = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Convert a POSIX locale identifier (e.g. `en_US.UTF-8`) into a BCP-47 tag
/// (e.g. `en-US`).
pub(crate) fn posix_locale_to_bcp47(locale: &str) -> String {
    let base = locale.split(['.', '@']).next().unwrap_or(locale).trim();
    if base.is_empty() || base == "C" || base == "POSIX" {
        "en".to_owned()
    } else {
        base.replace('_', "-")
    }
}

/// Substitute MSC2764 / MSC2873 / MSC4039 template variables and `data` scalar
/// fields in `raw_url`.
pub(crate) fn substitute_widget_url(
    raw_url: &str,
    ctx: &WidgetTemplateContext,
    data: &BTreeMap<String, Value>,
) -> Result<url::Url, WidgetUrlError> {
    let mut vars: BTreeMap<&str, String> = BTreeMap::new();

    for (key, value) in data {
        if key.is_empty() {
            continue;
        }
        let scalar = match value {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Null | Value::Array(_) | Value::Object(_) => None,
        };
        if let Some(val) = scalar {
            vars.insert(key.as_str(), val);
        }
    }

    // Standard Matrix variables always take precedence over `data` entries so a
    // state event cannot spoof client or user identity.
    vars.insert("matrix_widget_id", ctx.widget_id.clone());
    vars.insert("matrix_user_id", ctx.user_id.clone());
    vars.insert("matrix_room_id", ctx.room_id.clone());
    vars.insert("matrix_display_name", ctx.display_name.clone());
    vars.insert("matrix_avatar_url", ctx.avatar_url.clone());
    vars.insert("matrix_device_id", ctx.device_id.clone());
    vars.insert("org.matrix.msc2873.matrix_device_id", ctx.device_id.clone());
    vars.insert("org.matrix.msc2873.client_id", ctx.client_id.clone());
    vars.insert("org.matrix.msc2873.client_theme", ctx.client_theme.clone());
    vars.insert(
        "org.matrix.msc2873.client_language",
        ctx.client_language.clone(),
    );
    vars.insert(
        "org.matrix.msc4039.matrix_base_url",
        ctx.homeserver_url.clone(),
    );

    let mut ordered_vars: Vec<(&str, String)> = vars.into_iter().collect();
    ordered_vars.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

    let mut substituted = String::with_capacity(raw_url.len());
    let mut rest = raw_url;

    while let Some(dollar_idx) = rest.find('$') {
        substituted.push_str(&rest[..dollar_idx]);
        let after_dollar = &rest[dollar_idx + 1..];

        let matched = ordered_vars.iter().find(|(key, _)| {
            after_dollar.starts_with(key)
                && after_dollar[key.len()..]
                    .bytes()
                    .next()
                    .is_none_or(|next| !(next.is_ascii_alphanumeric() || next == b'_'))
        });

        if let Some((key, value)) = matched {
            substituted.push_str(&encode_uri_component(value));
            rest = &after_dollar[key.len()..];
        } else {
            substituted.push('$');
            rest = after_dollar;
        }
    }
    substituted.push_str(rest);

    let parsed = url::Url::parse(&substituted)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(WidgetUrlError::UnsupportedScheme(
            parsed.scheme().to_owned(),
        ));
    }

    Ok(parsed)
}

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::RoomWidget)]
    pub struct RoomWidget {
        /// The unique widget ID (`state_key`).
        #[property(get)]
        pub(super) id: RefCell<String>,
        /// The display name of the widget.
        #[property(get)]
        pub(super) name: RefCell<String>,
        /// Optional subtitle of the widget (e.g. `data.title` or URL host).
        #[property(get)]
        pub(super) subtitle: RefCell<Option<String>>,
        /// The widget type identifier.
        #[property(get)]
        pub(super) widget_type: RefCell<String>,
        /// The raw template URL of the widget.
        #[property(get)]
        pub(super) raw_url: RefCell<String>,
        /// Whether to wait for the webview load to complete before displaying.
        #[property(get)]
        pub(super) wait_for_iframe_load: Cell<bool>,
        /// Full parsed widget specification.
        pub(super) spec: RefCell<Option<WidgetSpec>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RoomWidget {
        const NAME: &'static str = "RoomWidget";
        type Type = super::RoomWidget;
    }

    #[glib::derived_properties]
    impl ObjectImpl for RoomWidget {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    Signal::builder("changed").build(),
                    Signal::builder("removed").build(),
                ]
            });
            SIGNALS.as_ref()
        }
    }

    impl RoomWidget {
        /// Replace the current specification and emit notifications for any
        /// changed fields.
        pub(super) fn apply_spec(&self, new_spec: WidgetSpec) {
            if self.spec.borrow().as_ref() == Some(&new_spec) {
                return;
            }

            let obj = self.obj();
            let _guard = obj.freeze_notify();

            if *self.id.borrow() != new_spec.id {
                self.id.replace(new_spec.id.clone());
                obj.notify_id();
            }
            if *self.name.borrow() != new_spec.name {
                self.name.replace(new_spec.name.clone());
                obj.notify_name();
            }
            if *self.subtitle.borrow() != new_spec.subtitle {
                self.subtitle.replace(new_spec.subtitle.clone());
                obj.notify_subtitle();
            }
            if *self.widget_type.borrow() != new_spec.widget_type {
                self.widget_type.replace(new_spec.widget_type.clone());
                obj.notify_widget_type();
            }
            if *self.raw_url.borrow() != new_spec.url {
                self.raw_url.replace(new_spec.url.clone());
                obj.notify_raw_url();
            }
            if self.wait_for_iframe_load.get() != new_spec.wait_for_iframe_load {
                self.wait_for_iframe_load.set(new_spec.wait_for_iframe_load);
                obj.notify_wait_for_iframe_load();
            }

            self.spec.replace(Some(new_spec));
            obj.emit_by_name::<()>("changed", &[]);
        }
    }
}

glib::wrapper! {
    /// A Matrix widget configured in a room via `im.vector.modular.widgets`.
    pub struct RoomWidget(ObjectSubclass<imp::RoomWidget>);
}

impl RoomWidget {
    /// Construct a new [`RoomWidget`] from the given parsed [`WidgetSpec`].
    pub(crate) fn new(spec: WidgetSpec) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().apply_spec(spec);
        obj
    }

    /// Update this widget in place from an updated state event.
    pub(crate) fn update(&self, spec: WidgetSpec) {
        self.imp().apply_spec(spec);
    }

    /// Notify listeners that this widget was removed from the room.
    pub(crate) fn mark_removed(&self) {
        self.emit_by_name::<()>("removed", &[]);
    }

    /// Return the custom `data` map associated with this widget.
    pub(crate) fn data(&self) -> BTreeMap<String, Value> {
        self.imp()
            .spec
            .borrow()
            .as_ref()
            .map(|spec| spec.data.clone())
            .unwrap_or_default()
    }

    /// Substitute template parameters for the given `room` and return the
    /// resolved HTTP(S) URL.
    pub(crate) fn resolve_url(&self, room: &Room) -> Result<String, WidgetUrlError> {
        let own_member = room.own_member();
        let session = room.session();

        let display_name = if own_member.has_display_name() {
            own_member.display_name()
        } else if let Some(user) = session.as_ref().map(super::Session::user)
            && user.has_display_name()
        {
            user.display_name()
        } else {
            own_member.display_name()
        };

        let avatar_url = own_member
            .avatar_data()
            .image()
            .and_then(|image| image.uri())
            .or_else(|| {
                session
                    .as_ref()
                    .and_then(|session| session.user().avatar_data().image())
                    .and_then(|image| image.uri())
            })
            .map(|uri| uri.to_string())
            .unwrap_or_default();

        let device_id = session
            .as_ref()
            .map(|session| session.device_id().to_string())
            .unwrap_or_default();

        let homeserver_url = session
            .as_ref()
            .map(|session| {
                session
                    .homeserver()
                    .as_str()
                    .trim_end_matches('/')
                    .to_owned()
            })
            .unwrap_or_default();

        let client_theme = if adw::StyleManager::default().is_dark() {
            "dark".to_owned()
        } else {
            "light".to_owned()
        };

        let client_language = glib::language_names()
            .into_iter()
            .find(|lang| lang.as_str() != "C" && lang.as_str() != "POSIX")
            .map(|lang| posix_locale_to_bcp47(lang.as_str()))
            .unwrap_or_else(|| "en".to_owned());

        let ctx = WidgetTemplateContext {
            widget_id: self.id(),
            user_id: own_member.user_id().to_string(),
            room_id: room.room_id().to_string(),
            display_name,
            avatar_url,
            device_id,
            client_id: APP_ID.to_owned(),
            client_theme,
            client_language,
            homeserver_url,
        };

        let data = self.data();
        substitute_widget_url(&self.raw_url(), &ctx, &data).map(String::from)
    }

    /// Connect to the signal emitted when this widget's properties or URL
    /// change.
    pub(crate) fn connect_changed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "changed",
            true,
            closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }

    /// Connect to the signal emitted when this widget is removed from the room.
    pub(crate) fn connect_removed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "removed",
            true,
            closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }
}

mod list_imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::RoomWidgetList)]
    pub struct RoomWidgetList {
        /// The room owning this widget list.
        room: glib::WeakRef<Room>,
        /// Active widgets in the room.
        widgets: RefCell<Vec<RoomWidget>>,
        /// Whether this list is empty.
        #[property(get, explicit_notify)]
        is_empty: Cell<bool>,
        /// Drop guard for the Matrix SDK event handler.
        event_handler_guard: OnceCell<EventHandlerDropGuard>,
        /// Whether a full `/state` fetch from the homeserver has completed.
        server_synced: Cell<bool>,
        /// Whether a `/state` fetch is currently in flight.
        sync_in_flight: Cell<bool>,
        /// IDs updated by live sync while a `/state` fetch was in flight.
        live_touched_during_fetch: RefCell<HashSet<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RoomWidgetList {
        const NAME: &'static str = "RoomWidgetList";
        type Type = super::RoomWidgetList;
        type Interfaces = (gio::ListModel,);
    }

    #[glib::derived_properties]
    impl ObjectImpl for RoomWidgetList {
        fn constructed(&self) {
            self.parent_constructed();
            self.is_empty.set(true);
        }
    }

    impl ListModelImpl for RoomWidgetList {
        fn item_type(&self) -> glib::Type {
            RoomWidget::static_type()
        }

        fn n_items(&self) -> u32 {
            self.widgets.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.widgets
                .borrow()
                .get(position as usize)
                .map(|widget| widget.clone().upcast())
        }
    }

    impl RoomWidgetList {
        /// Set whether the list is empty.
        fn update_is_empty(&self) {
            let is_empty = self.widgets.borrow().is_empty();
            if self.is_empty.get() == is_empty {
                return;
            }

            self.is_empty.set(is_empty);
            self.obj().notify_is_empty();
        }

        /// Initialize the widget list for the given room and subscribe to live
        /// state event updates.
        pub(super) fn init(&self, room: &Room) {
            self.room.set(Some(room));

            let matrix_room = room.matrix_room();

            if self.event_handler_guard.get().is_none() {
                let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
                let handle = matrix_room.add_event_handler(
                    move |raw_event: Raw<SyncStateEvent<ModularWidgetEventContent>>| {
                        let obj_weak = obj_weak.clone();
                        async move {
                            let Ok(value) = raw_event.deserialize_as::<Value>() else {
                                return;
                            };
                            let ctx = glib::MainContext::default();
                            ctx.spawn(async move {
                                spawn!(async move {
                                    if let Some(obj) = obj_weak.upgrade() {
                                        obj.imp().handle_raw_event(&value, true);
                                    }
                                });
                            });
                        }
                    },
                );

                let guard = matrix_room.client().event_handler_drop_guard(handle);
                let _ = self.event_handler_guard.set(guard);
            }

            if !matches!(matrix_room.state(), RoomState::Invited | RoomState::Knocked) {
                self.load_from_store();
            }
        }

        /// Load widget state events currently cached in the SDK state store.
        fn load_from_store(&self) {
            let Some(room) = self.room.upgrade() else {
                return;
            };
            let matrix_room = room.matrix_room().clone();

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let handle = spawn_tokio!(async move {
                        matrix_room
                            .get_state_events(StateEventType::from(WIDGET_STATE_EVENT_TYPE))
                            .await
                    });

                    match handle.await.expect("task was not aborted") {
                        Ok(raw_events) => {
                            for raw in raw_events {
                                let value = match raw {
                                    RawAnySyncOrStrippedState::Sync(ev) => {
                                        ev.deserialize_as::<Value>().ok()
                                    }
                                    RawAnySyncOrStrippedState::Stripped(ev) => {
                                        ev.deserialize_as::<Value>().ok()
                                    }
                                };
                                if let Some(value) = value {
                                    imp.handle_raw_event(&value, false);
                                }
                            }
                        }
                        Err(error) => {
                            error!("Could not load room widget state events: {error}");
                        }
                    }
                }
            ));
        }

        /// Fetch the room's widget state from the homeserver if not already
        /// synced in this session.
        ///
        /// Sliding Sync's default `required_state` does not include
        /// `im.vector.modular.widgets`, so opening a room triggers a one-time
        /// state fetch to populate pre-existing widgets.
        pub(super) fn ensure_synced(&self) {
            if self.server_synced.get() || self.sync_in_flight.get() {
                return;
            }

            let Some(room) = self.room.upgrade() else {
                return;
            };
            let matrix_room = room.matrix_room();
            if matrix_room.state() != RoomState::Joined {
                return;
            }

            let client = matrix_room.client();
            let room_id = matrix_room.room_id().to_owned();
            self.sync_in_flight.set(true);
            self.live_touched_during_fetch.borrow_mut().clear();

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let req = get_state_events::v3::Request::new(room_id.clone());
                    let handle = spawn_tokio!(async move { client.send(req).await });

                    match handle.await.expect("task was not aborted") {
                        Ok(response) => {
                            imp.reconcile_server_state(&response.room_state);
                            imp.server_synced.set(true);
                        }
                        Err(error) => {
                            debug!("Could not fetch room state for widgets in {room_id}: {error}");
                        }
                    }

                    imp.sync_in_flight.set(false);
                    imp.live_touched_during_fetch.borrow_mut().clear();
                }
            ));
        }

        /// Reconcile local widgets with a `/state` response from the
        /// homeserver, skipping any widget IDs updated live while the request
        /// was in flight.
        fn reconcile_server_state(&self, events: &[Raw<ruma::events::AnyStateEvent>]) {
            let touched = self.live_touched_during_fetch.borrow().clone();
            let mut active_from_server = HashSet::new();

            for raw in events {
                let Ok(value) = raw.deserialize_as::<Value>() else {
                    continue;
                };
                if value.get("type").and_then(Value::as_str) != Some(WIDGET_STATE_EVENT_TYPE) {
                    continue;
                }
                let Some(update) = parse_widget_state_event(&value) else {
                    continue;
                };

                let widget_id = match &update {
                    WidgetUpdate::Active(spec) => {
                        active_from_server.insert(spec.id.clone());
                        &spec.id
                    }
                    WidgetUpdate::Removed(id) => id,
                };

                if !touched.contains(widget_id) {
                    self.apply_update(update);
                }
            }

            let stale_ids: Vec<String> = self
                .widgets
                .borrow()
                .iter()
                .map(super::RoomWidget::id)
                .filter(|id| !touched.contains(id) && !active_from_server.contains(id))
                .collect();

            for id in stale_ids {
                self.apply_update(WidgetUpdate::Removed(id));
            }
        }

        /// Parse and apply a single raw `im.vector.modular.widgets` state
        /// event.
        fn handle_raw_event(&self, raw: &Value, is_live: bool) {
            let Some(update) = parse_widget_state_event(raw) else {
                return;
            };

            if is_live && self.sync_in_flight.get() {
                let id = match &update {
                    WidgetUpdate::Active(spec) => spec.id.clone(),
                    WidgetUpdate::Removed(id) => id.clone(),
                };
                self.live_touched_during_fetch.borrow_mut().insert(id);
            }

            self.apply_update(update);
        }

        /// Apply a parsed [`WidgetUpdate`] to the list model.
        fn apply_update(&self, update: WidgetUpdate) {
            match update {
                WidgetUpdate::Active(spec) => {
                    let existing = self
                        .widgets
                        .borrow()
                        .iter()
                        .find(|widget| widget.id() == spec.id)
                        .cloned();

                    if let Some(widget) = existing {
                        widget.update(spec);
                    } else {
                        let widget = RoomWidget::new(spec);
                        let pos = {
                            let mut widgets = self.widgets.borrow_mut();
                            let pos = widgets.len() as u32;
                            widgets.push(widget);
                            pos
                        };
                        self.obj().items_changed(pos, 0, 1);
                        self.update_is_empty();
                    }
                }
                WidgetUpdate::Removed(widget_id) => {
                    let removed = {
                        let mut widgets = self.widgets.borrow_mut();
                        widgets
                            .iter()
                            .position(|widget| widget.id() == widget_id)
                            .map(|pos| (pos as u32, widgets.remove(pos)))
                    };

                    if let Some((pos, widget)) = removed {
                        widget.mark_removed();
                        self.obj().items_changed(pos, 1, 0);
                        self.update_is_empty();
                    }
                }
            }
        }
    }
}

glib::wrapper! {
    /// Observable list of active widgets in a [`Room`].
    pub struct RoomWidgetList(ObjectSubclass<list_imp::RoomWidgetList>)
        @implements gio::ListModel;
}

impl RoomWidgetList {
    /// Construct a new empty [`RoomWidgetList`].
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Initialize this widget list for the given `room`.
    pub(super) fn init(&self, room: &Room) {
        self.imp().init(room);
    }

    /// Ensure the widget list has been synced from the homeserver at least
    /// once.
    pub(crate) fn ensure_synced(&self) {
        self.imp().ensure_synced();
    }
}

impl Default for RoomWidgetList {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_context() -> WidgetTemplateContext {
        WidgetTemplateContext {
            widget_id: "poll-widget_1".to_owned(),
            user_id: "@alice:example.org".to_owned(),
            room_id: "!room123:example.org".to_owned(),
            display_name: "Alice & Bob".to_owned(),
            avatar_url: "mxc://example.org/abc123".to_owned(),
            device_id: "DEV123".to_owned(),
            client_id: "org.tunaos.mandelbrot".to_owned(),
            client_theme: "dark".to_owned(),
            client_language: "en-US".to_owned(),
            homeserver_url: "https://matrix.example.org".to_owned(),
        }
    }

    #[test]
    fn parse_active_element_web_widget() {
        let event = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "widget-1",
            "sender": "@alice:example.org",
            "content": {
                "type": "m.custom",
                "url": "https://widgets.example.org/app?user=$matrix_user_id&room=$matrix_room_id",
                "name": "Team Dashboard",
                "waitForIframeLoad": false,
                "data": {
                    "title": "Q4 Metrics",
                    "boardId": 42,
                    "readOnly": true
                },
                "creatorUserId": "@alice:example.org",
                "avatar_url": "mxc://example.org/widget-icon"
            }
        });

        let parsed = parse_widget_state_event(&event).expect("event should parse");
        assert_eq!(
            parsed,
            WidgetUpdate::Active(WidgetSpec {
                id: "widget-1".to_owned(),
                url: "https://widgets.example.org/app?user=$matrix_user_id&room=$matrix_room_id"
                    .to_owned(),
                widget_type: "m.custom".to_owned(),
                name: "Team Dashboard".to_owned(),
                subtitle: Some("Q4 Metrics".to_owned()),
                wait_for_iframe_load: false,
                data: BTreeMap::from([
                    ("boardId".to_owned(), json!(42)),
                    ("readOnly".to_owned(), json!(true)),
                    ("title".to_owned(), json!("Q4 Metrics")),
                ]),
                creator_user_id: Some("@alice:example.org".to_owned()),
                avatar_url: Some("mxc://example.org/widget-icon".to_owned()),
            })
        );
    }

    #[test]
    fn parse_tombstoned_and_redacted_widgets_as_removed() {
        let tombstone = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "widget-1",
            "content": {}
        });
        assert_eq!(
            parse_widget_state_event(&tombstone),
            Some(WidgetUpdate::Removed("widget-1".to_owned()))
        );

        let empty_url = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "widget-2",
            "content": {
                "type": "m.custom",
                "url": "   ",
                "name": "Removed"
            }
        });
        assert_eq!(
            parse_widget_state_event(&empty_url),
            Some(WidgetUpdate::Removed("widget-2".to_owned()))
        );

        let redacted = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "widget-3",
            "content": {
                "type": "m.custom",
                "url": "https://widgets.example.org/"
            },
            "unsigned": {
                "redacted_because": { "event_id": "$redaction" }
            }
        });
        assert_eq!(
            parse_widget_state_event(&redacted),
            Some(WidgetUpdate::Removed("widget-3".to_owned()))
        );
    }

    #[test]
    fn parse_rejects_non_http_schemes_and_missing_state_key() {
        let js_scheme = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "bad-widget",
            "content": {
                "type": "m.custom",
                "url": "javascript:alert(1)"
            }
        });
        assert_eq!(
            parse_widget_state_event(&js_scheme),
            Some(WidgetUpdate::Removed("bad-widget".to_owned()))
        );

        let file_scheme = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "bad-file",
            "content": {
                "type": "m.custom",
                "url": "file:///etc/passwd"
            }
        });
        assert_eq!(
            parse_widget_state_event(&file_scheme),
            Some(WidgetUpdate::Removed("bad-file".to_owned()))
        );

        let empty_key = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "",
            "content": {
                "url": "https://widgets.example.org/"
            }
        });
        assert_eq!(parse_widget_state_event(&empty_key), None);
    }

    #[test]
    fn parse_defaults_name_and_wait_for_iframe_load() {
        let minimal = json!({
            "type": "im.vector.modular.widgets",
            "state_key": "etherpad_1",
            "content": {
                "type": "m.etherpad",
                "url": "https://pad.example.org/p/room"
            }
        });

        let WidgetUpdate::Active(spec) =
            parse_widget_state_event(&minimal).expect("minimal widget should parse")
        else {
            panic!("expected active widget");
        };

        assert_eq!(spec.name, "m.etherpad");
        assert_eq!(spec.subtitle.as_deref(), Some("pad.example.org"));
        assert!(spec.wait_for_iframe_load);
        assert!(spec.data.is_empty());
    }

    #[test]
    fn substitute_all_msc2764_and_data_variables() {
        let ctx = sample_context();
        let data = BTreeMap::from([
            ("conferenceId".to_owned(), json!("conf/42")),
            ("isAudioOnly".to_owned(), json!(false)),
            ("matrix_user_id".to_owned(), json!("@spoofed:evil.org")),
        ]);

        let raw = "https://widget.example.org/app/$matrix_room_id.html\
            ?user=$matrix_user_id\
            &room=$matrix_room_id\
            &name=$matrix_display_name\
            &avatar=$matrix_avatar_url\
            &device=$matrix_device_id\
            &mscDevice=$org.matrix.msc2873.matrix_device_id\
            &widget=$matrix_widget_id\
            &client=$org.matrix.msc2873.client_id\
            &theme=$org.matrix.msc2873.client_theme\
            &lang=$org.matrix.msc2873.client_language\
            &base=$org.matrix.msc4039.matrix_base_url\
            &conf=$conferenceId\
            &audio=$isAudioOnly\
            &keep=$unknown_var\
            &partial=$matrix_user_id_extra";

        let resolved = substitute_widget_url(raw, &ctx, &data).expect("URL should substitute");
        assert_eq!(
            resolved.as_str(),
            "https://widget.example.org/app/%21room123%3Aexample.org.html\
            ?user=%40alice%3Aexample.org\
            &room=%21room123%3Aexample.org\
            &name=Alice%20%26%20Bob\
            &avatar=mxc%3A%2F%2Fexample.org%2Fabc123\
            &device=DEV123\
            &mscDevice=DEV123\
            &widget=poll-widget_1\
            &client=org.tunaos.mandelbrot\
            &theme=dark\
            &lang=en-US\
            &base=https%3A%2F%2Fmatrix.example.org\
            &conf=conf%2F42\
            &audio=false\
            &keep=$unknown_var\
            &partial=$matrix_user_id_extra"
        );
    }

    #[test]
    fn posix_locale_conversion() {
        assert_eq!(posix_locale_to_bcp47("en_US.UTF-8"), "en-US");
        assert_eq!(posix_locale_to_bcp47("fr_FR@euro"), "fr-FR");
        assert_eq!(posix_locale_to_bcp47("C"), "en");
        assert_eq!(posix_locale_to_bcp47("de"), "de");
    }
}
