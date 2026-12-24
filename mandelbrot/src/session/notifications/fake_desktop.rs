//! The services of the desktop that get our notifications, on a private
//! session bus.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use gtk::{gio, glib, prelude::*};
use suite_common::notification_portal::{BUS_NAME, INTERFACE, OBJECT_PATH, REPLY_PURPOSE};

/// The notification service that `GLib` uses outside of a sandbox.
const GTK_NAME: &str = "org.gtk.Notifications";

const INTERFACES: &str = r#"<node>
  <interface name="org.freedesktop.portal.Notification">
    <method name="AddNotification">
      <arg type="s" direction="in"/>
      <arg type="a{sv}" direction="in"/>
    </method>
    <method name="RemoveNotification">
      <arg type="s" direction="in"/>
    </method>
    <property name="version" type="u" access="read"/>
    <property name="SupportedOptions" type="a{sv}" access="read"/>
  </interface>
  <interface name="org.gtk.Notifications">
    <method name="AddNotification">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="a{sv}" direction="in"/>
    </method>
    <method name="RemoveNotification">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
    </method>
  </interface>
</node>"#;

/// A notification as the shell receives it.
#[derive(Debug, Clone)]
pub(super) struct Shown {
    pub(super) id: String,
    notification: glib::Variant,
}

impl Shown {
    fn get(&self, key: &str) -> Option<glib::Variant> {
        glib::VariantDict::new(Some(&self.notification)).lookup_value(key, None)
    }

    /// The string with the given key.
    pub(super) fn string(&self, key: &str) -> Option<String> {
        self.get(key)?.get()
    }

    /// The target of the default action.
    pub(super) fn default_target(&self) -> Option<glib::Variant> {
        self.get("default-action-target")
    }

    /// The buttons.
    pub(super) fn buttons(&self) -> Vec<Button> {
        let Some(buttons) = self.get("buttons") else {
            return Vec::new();
        };

        buttons
            .iter()
            .map(|button| {
                let button = glib::VariantDict::new(Some(&button));
                let string = |key| {
                    button
                        .lookup_value(key, None)
                        .and_then(|value| value.get::<String>())
                };

                Button {
                    action: string("action").unwrap(),
                    purpose: string("purpose"),
                    target: button.lookup_value("target", None),
                }
            })
            .collect()
    }
}

/// A button of a notification.
#[derive(Debug, Clone)]
pub(super) struct Button {
    pub(super) action: String,
    pub(super) purpose: Option<String>,
    pub(super) target: Option<glib::Variant>,
}

#[derive(Debug, Default)]
struct State {
    shown: Mutex<Vec<Shown>>,
    removed: Mutex<Vec<String>>,
    refuses_reply_field: AtomicBool,
}

/// The notification portal of a shell, and the notification service that is
/// used outside of a sandbox.
///
/// It runs on its own thread, so that it also answers blocking calls.
pub(super) struct FakeDesktop {
    state: Arc<State>,
    connection: gio::DBusConnection,
    _bus: gio::TestDBus,
}

impl FakeDesktop {
    /// Start the session bus of this process, with a shell that offers a reply
    /// field or not.
    ///
    /// This must be called before anything connects to the session bus.
    pub(super) fn new(offers_reply_field: bool) -> Self {
        let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
        bus.up();
        let address = bus.bus_address().unwrap();

        let state = Arc::new(State::default());
        let (sender, receiver) = mpsc::channel();
        let served = state.clone();
        thread::spawn(move || {
            let context = glib::MainContext::new();
            context
                .with_thread_default(|| {
                    sender
                        .send(serve(&address, &served, offers_reply_field))
                        .unwrap();
                    glib::MainLoop::new(Some(&context), false).run();
                })
                .unwrap();
        });

        Self {
            state,
            connection: receiver.recv().unwrap(),
            _bus: bus,
        }
    }

    /// Refuse the notifications with a reply field from now on.
    pub(super) fn refuse_reply_field(&self) {
        self.state.refuses_reply_field.store(true, Ordering::SeqCst);
    }

    /// The notifications that were shown since the last call.
    pub(super) fn take_shown(&self) -> Vec<Shown> {
        std::mem::take(&mut self.state.shown.lock().unwrap())
    }

    /// Whether the notification with the given ID was withdrawn.
    pub(super) fn was_removed(&self, id: &str) -> bool {
        self.state.removed.lock().unwrap().iter().any(|i| i == id)
    }

    /// Type the given text in the reply field of a notification, as the portal
    /// reports it.
    pub(super) fn type_reply(&self, id: &str, button: &Button, text: &str) {
        let platform_data = glib::VariantDict::new(None);
        platform_data.insert("activation-token", "token");
        let parameters = vec![
            button.target.clone().unwrap(),
            platform_data.end(),
            text.to_variant(),
        ];

        self.connection
            .emit_signal(
                None,
                OBJECT_PATH,
                INTERFACE,
                "ActionInvoked",
                Some(&(id, button.action.as_str(), parameters).to_variant()),
            )
            .unwrap();
    }
}

/// Serve the desktop services on the bus at the given address.
fn serve(address: &str, state: &Arc<State>, offers_reply_field: bool) -> gio::DBusConnection {
    let connection = gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap();
    let node = gio::DBusNodeInfo::for_xml(INTERFACES).unwrap();

    for (path, interface) in [
        (OBJECT_PATH, INTERFACE),
        ("/org/gtk/Notifications", GTK_NAME),
    ] {
        let state = state.clone();
        connection
            .register_object(path, &node.lookup_interface(interface).unwrap())
            .method_call(move |_, _, _, interface, method, parameters, invocation| {
                // The GTK service also gets the ID of the application.
                let first = usize::from(interface == Some(GTK_NAME));
                let id = parameters.child_value(first).get::<String>().unwrap();

                if method == "RemoveNotification" {
                    state.removed.lock().unwrap().push(id);
                    invocation.return_value(None);
                    return;
                }

                let shown = Shown {
                    id,
                    notification: parameters.child_value(first + 1),
                };
                let has_reply_field = shown
                    .buttons()
                    .iter()
                    .any(|button| button.purpose.as_deref() == Some(REPLY_PURPOSE));
                if has_reply_field && state.refuses_reply_field.load(Ordering::SeqCst) {
                    invocation.return_error(gio::DBusError::InvalidArgs, "refused");
                    return;
                }

                state.shown.lock().unwrap().push(shown);
                invocation.return_value(None);
            })
            .property(move |_, _, _, _, property| {
                if property == "version" {
                    return if offers_reply_field { 2u32 } else { 1u32 }.to_variant();
                }
                let options = glib::VariantDict::new(None);
                if offers_reply_field {
                    options.insert("button-purpose", &[REPLY_PURPOSE][..]);
                }
                options.end()
            })
            .build()
            .unwrap();
    }

    for name in [BUS_NAME, GTK_NAME] {
        connection
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "RequestName",
                Some(&(name, 0u32).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .unwrap();
    }

    connection
}
