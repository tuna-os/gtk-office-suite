//! `UnifiedPush`: the app side of the D-Bus API, so that a push can show a
//! notification without polling (#3175).
//!
//! A distributor on the device calls our connector object,
//! `org.unifiedpush.Connector1`; a `Message` carrying a Matrix push gateway
//! payload activates `app.push-notification`. Nothing registers with a
//! distributor yet, so every call is ignored: see the `UnifiedPush` section of
//! `docs/BACKGROUND-NOTIFICATIONS.md`.
//!
//! This is version 1 of the interfaces (`org.unifiedpush.*1`); the signatures
//! are those of the introspection files of `KUnifiedPush`. Nothing here logs a
//! payload, a token or an endpoint.

use std::{cell::RefCell, collections::HashMap, fmt, rc::Rc};

use gtk::{gio, glib, prelude::*};
use ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};
use serde::Deserialize;
use tracing::{debug, warn};

// Only the tests call these until there is a UI to turn push on (#3175).
#[cfg_attr(not(test), allow(dead_code))]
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

/// The session and endpoint of each registration token.
#[derive(Default)]
pub(crate) struct Registrations(HashMap<String, Registration>);

/// The tokens and endpoints are secrets: keep them out of the logs.
impl fmt::Debug for Registrations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registrations").finish_non_exhaustive()
    }
}

struct Registration {
    session_id: String,
    endpoint: Option<String>,
}

impl Registrations {
    /// Remember that `token` belongs to the session `session_id`.
    #[cfg_attr(not(test), allow(dead_code))] // Nothing registers yet (#3175).
    pub(crate) fn insert(&mut self, token: String, session_id: String) {
        let registration = Registration {
            session_id,
            endpoint: None,
        };
        self.0.insert(token, registration);
    }

    /// Where a push for `token` is sent, once the distributor has said.
    #[cfg(test)]
    fn endpoint(&self, token: &str) -> Option<&str> {
        self.0.get(token)?.endpoint.as_deref()
    }

    /// The session that registered `token`, if any.
    fn session_id(&self, token: &str) -> Option<&str> {
        self.0.get(token).map(|r| r.session_id.as_str())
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
            if let Some((token, endpoint)) = parameters.get::<(String, String)>()
                && let Some(registration) = registrations.borrow_mut().0.get_mut(&token)
            {
                registration.endpoint = Some(endpoint);
            }
        }
        "Unregistered" => {
            if let Some((token,)) = parameters.get::<(String,)>() {
                registrations.borrow_mut().0.remove(&token);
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
