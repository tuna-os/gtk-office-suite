//! `UnifiedPush`: the app side of the D-Bus API, so that a push can show a
//! notification without polling (#3175).
//!
//! A distributor on the device calls our connector object,
//! `org.unifiedpush.Connector1`; a `Message` carrying a Matrix push gateway
//! payload activates `app.push-notification`. Only a session that enabled push
//! has a registration, which is saved in its data directory: see the
//! `UnifiedPush` section of `docs/BACKGROUND-NOTIFICATIONS.md`.
//!
//! This is version 1 of the interfaces (`org.unifiedpush.*1`); the signatures
//! are those of the introspection files of `KUnifiedPush`. Nothing here logs a
//! payload, a token or an endpoint.

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
};

use futures_util::lock::Mutex;
use gtk::{gio, glib, prelude::*};
use ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

pub(crate) mod lifecycle;
pub(crate) mod settings;
pub(crate) mod setup;
#[cfg(test)]
mod tests;

/// The object path of the connector, set by the specification.
const CONNECTOR_PATH: &str = "/org/unifiedpush/Connector";
/// The interface distributors call.
const CONNECTOR_INTERFACE: &str = "org.unifiedpush.Connector1";

const CONNECTOR_XML: &str = r#"<node>
  <interface name="org.unifiedpush.Connector1">
    <method name="Message">
      <arg name="token" type="s" direction="in"/>
      <arg name="message" type="ay" direction="in"/>
      <arg name="messageIdentifier" type="s" direction="in"/>
    </method>
    <method name="NewEndpoint">
      <arg name="token" type="s" direction="in"/>
      <arg name="endpoint" type="s" direction="in"/>
    </method>
    <method name="Unregistered">
      <arg name="token" type="s" direction="in"/>
    </method>
  </interface>
</node>"#;

/// The file of a registration, in the data directory of its session.
const FILE_NAME: &str = "push.json";
/// The longest push key that a homeserver accepts.
const MAX_ENDPOINT_LEN: usize = 512;

/// The registration of a session. The token and endpoint are capabilities, so
/// this is saved in a file that only the user can read.
///
/// A disabled registration is kept until its pushers are deleted, so that a
/// delete that could not be done is tried again.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Registration {
    pub(crate) token: String,
    #[serde(skip)]
    pub(crate) session_id: String,
    #[serde(skip)]
    file: Option<PathBuf>,
    distributor: String,
    /// The push gateway the user typed.
    gateway: String,
    endpoint: Option<String>,
    /// The push keys of the pushers that may be on the homeserver.
    #[serde(default)]
    pushers: Vec<String>,
    /// Push was turned off: only the pushers remain to be deleted.
    #[serde(default)]
    disabled: bool,
}

/// The saved registration details needed by Account Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PushSettings {
    pub(crate) enabled: bool,
    pub(crate) distributor: String,
    pub(crate) gateway: String,
}

impl Registration {
    /// The push key that the pusher of this registration should have.
    fn target(&self) -> Option<&str> {
        self.endpoint.as_deref().filter(|_| !self.disabled)
    }

    /// A pusher that should not be on the homeserver, but may be.
    fn stale_pushers(&self) -> impl Iterator<Item = &String> {
        let target = self.target();
        self.pushers
            .iter()
            .filter(move |key| Some(key.as_str()) != target)
    }

    fn save(&self) -> io::Result<()> {
        let Some((file, dir)) = self.file.as_deref().and_then(|f| Some((f, f.parent()?))) else {
            return Ok(());
        };
        // Temporary files are only readable by their owner (0600).
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(&serde_json::to_vec(self)?)?;
        temp.persist(file)?;
        Ok(())
    }

    fn save_or_warn(&self) {
        if let Err(error) = self.save() {
            warn!("Could not save the UnifiedPush registration: {error}");
        }
    }

    fn delete_file(&self) {
        if let Some(file) = &self.file
            && let Err(error) = fs::remove_file(file)
            && error.kind() != io::ErrorKind::NotFound
        {
            warn!("Could not delete the UnifiedPush registration: {error}");
        }
    }
}

/// The registration of each token.
#[derive(Default)]
pub(crate) struct Registrations {
    by_token: HashMap<String, Registration>,
    /// Told the session whose pushers have to be changed.
    on_change: Option<Rc<dyn Fn(String)>>,
    /// Held while the pushers of a session are changed, so that one change is
    /// over before the next starts.
    locks: HashMap<String, Rc<Mutex<()>>>,
}

/// The tokens and endpoints are secrets: keep them out of the logs.
impl fmt::Debug for Registrations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registrations").finish_non_exhaustive()
    }
}

impl Registrations {
    /// Remember that `token` belongs to the session `session_id`, without
    /// saving it.
    #[cfg(test)]
    pub(crate) fn insert(&mut self, token: String, session_id: String) {
        let registration = Registration {
            token: token.clone(),
            session_id,
            ..Default::default()
        };
        self.by_token.insert(token, registration);
    }

    /// Call `f` with the ID of a session when its pushers have to be changed.
    pub(crate) fn connect_changed(&mut self, f: impl Fn(String) + 'static) {
        self.on_change = Some(Rc::new(f));
    }

    /// Load the registrations saved in the session directories in `data_path`.
    pub(crate) fn load(&mut self, data_path: &Path) {
        let Ok(entries) = fs::read_dir(data_path) else {
            return;
        };
        for entry in entries.flatten() {
            let file = entry.path().join(FILE_NAME);
            let Ok(bytes) = fs::read(&file) else {
                continue;
            };
            let Ok(mut registration) = serde_json::from_slice::<Registration>(&bytes) else {
                warn!("Ignored an invalid UnifiedPush registration");
                continue;
            };
            let Ok(session_id) = entry.file_name().into_string() else {
                continue;
            };
            registration.session_id = session_id;
            registration.file = Some(file);
            self.by_token
                .insert(registration.token.clone(), registration);
        }
    }

    /// Where a push for `token` is sent, once the distributor has said.
    #[cfg(test)]
    fn endpoint(&self, token: &str) -> Option<&str> {
        self.by_token.get(token)?.endpoint.as_deref()
    }

    /// The session that registered `token`, if push is enabled for it.
    fn session_id(&self, token: &str) -> Option<&str> {
        self.by_token
            .get(token)
            .filter(|r| !r.disabled)
            .map(|r| r.session_id.as_str())
    }

    /// The registration of the session `session_id`, if it enabled push or
    /// still has pushers to delete.
    pub(crate) fn of_session(&self, session_id: &str) -> Option<Registration> {
        self.by_token
            .values()
            .find(|r| r.session_id == session_id)
            .cloned()
    }

    /// Settings for the session, including a disabled registration whose
    /// pusher still needs deleting.
    pub(crate) fn settings_for_session(&self, session_id: &str) -> Option<PushSettings> {
        let registration = self
            .by_token
            .values()
            .find(|registration| registration.session_id == session_id)?;
        Some(PushSettings {
            enabled: !registration.disabled,
            distributor: registration.distributor.clone(),
            gateway: registration.gateway.clone(),
        })
    }

    /// The lock of the pushers of the session `session_id`.
    fn lock(&mut self, session_id: &str) -> Rc<Mutex<()>> {
        self.locks.entry(session_id.to_owned()).or_default().clone()
    }

    /// Forget the registration of `token`, and delete its file.
    fn remove(&mut self, token: &str) -> Option<Registration> {
        let registration = self.by_token.remove(token)?;
        registration.delete_file();
        Some(registration)
    }

    /// Turn push off for `token`, and return the registration if it was on.
    /// It is forgotten once no pusher is left.
    fn disable(&mut self, token: &str) -> Option<Registration> {
        let registration = self.by_token.get_mut(token).filter(|r| !r.disabled)?;
        registration.disabled = true;
        registration.endpoint = None;
        let disabled = registration.clone();
        if disabled.pushers.is_empty() {
            self.remove(token);
        } else {
            disabled.save_or_warn();
        }
        Some(disabled)
    }

    /// Save the endpoint of `token`, and return its session. An endpoint that
    /// is too long replaces the previous one, but cannot be used.
    fn set_endpoint(&mut self, token: &str, endpoint: String) -> Option<String> {
        let registration = self.by_token.get_mut(token).filter(|r| !r.disabled)?;
        registration.endpoint = if endpoint.len() > MAX_ENDPOINT_LEN {
            warn!("Ignored a push endpoint that is too long");
            None
        } else {
            Some(endpoint)
        };
        registration.save_or_warn();
        Some(registration.session_id.clone())
    }

    /// Change the registration of the session `session_id` and save it, or
    /// forget it if it is disabled and no pusher is left.
    fn update(&mut self, session_id: &str, change: impl FnOnce(&mut Registration)) {
        let Some(registration) = self
            .by_token
            .values_mut()
            .find(|r| r.session_id == session_id)
        else {
            return;
        };
        change(registration);
        if registration.disabled && registration.pushers.is_empty() {
            let token = registration.token.clone();
            self.remove(&token);
        } else {
            registration.save_or_warn();
        }
    }
}

/// The body of a Matrix push gateway request, as far as we read it.
#[derive(Deserialize)]
struct Push {
    notification: PushNotification,
}

#[derive(Deserialize)]
struct PushNotification {
    room_id: Option<String>,
    event_id: Option<String>,
}

/// The room and event of a Matrix push gateway payload, or `None` when it is
/// malformed or does not name an event, like a payload with only counts.
fn parse_push(message: &[u8]) -> Option<(OwnedRoomId, OwnedEventId)> {
    let push: Push = serde_json::from_slice(message).ok()?;
    let room_id = RoomId::parse(push.notification.room_id?).ok()?;
    let event_id = EventId::parse(push.notification.event_id?).ok()?;
    Some((room_id, event_id))
}

fn notify(registrations: &RefCell<Registrations>, session_id: String) {
    // Not borrowed while it runs.
    let on_change = registrations.borrow().on_change.clone();
    if let Some(on_change) = on_change {
        on_change(session_id);
    }
}

/// Handle a call of a distributor. Anyone on the session bus can make one, so
/// only the tokens we know, which are secret, have any effect.
fn handle_call(
    method: &str,
    parameters: &glib::Variant,
    actions: &gio::ActionGroup,
    registrations: &RefCell<Registrations>,
) {
    match method {
        "Message" => {
            let Some((token, message, _id)) = parameters.get::<(String, Vec<u8>, String)>() else {
                return;
            };
            let Some(session_id) = registrations.borrow().session_id(&token).map(str::to_owned)
            else {
                debug!("Ignored a push for an unknown registration");
                return;
            };
            let Some((room_id, event_id)) = parse_push(&message) else {
                debug!("Ignored a push that names no event");
                return;
            };
            let target = (session_id, room_id.as_str(), event_id.as_str()).to_variant();
            actions.activate_action("push-notification", Some(&target));
        }
        "NewEndpoint" => {
            if let Some((token, endpoint)) = parameters.get::<(String, String)>() {
                let session_id = registrations.borrow_mut().set_endpoint(&token, endpoint);
                if let Some(session_id) = session_id {
                    notify(registrations, session_id);
                }
            }
        }
        "Unregistered" => {
            if let Some((token,)) = parameters.get::<(String,)>() {
                let registration = registrations.borrow_mut().disable(&token);
                if let Some(registration) = registration {
                    notify(registrations, registration.session_id);
                }
            }
        }
        // GDBus only passes on the methods of the interface description.
        _ => {}
    }
}

/// Export the connector object on `connection`. A valid push activates
/// `push-notification` in `actions`.
pub(crate) fn export(
    connection: &gio::DBusConnection,
    actions: &impl IsA<gio::ActionGroup>,
    registrations: Rc<RefCell<Registrations>>,
) -> Result<(), glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(CONNECTOR_XML)?;
    let Some(interface) = node.lookup_interface(CONNECTOR_INTERFACE) else {
        warn!("UnifiedPush: the connector interface is missing from its description");
        return Ok(());
    };
    // Weak: the connection belongs to the application that has the actions.
    let actions = actions.upcast_ref::<gio::ActionGroup>().downgrade();
    connection
        .register_object(CONNECTOR_PATH, &interface)
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            if let Some(actions) = actions.upgrade() {
                handle_call(method, &parameters, &actions, &registrations);
            }
            // Distributors do not wait for this.
            invocation.return_value(None);
        })
        .build()?;
    Ok(())
}
