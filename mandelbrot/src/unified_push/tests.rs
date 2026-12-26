use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

use gtk::{gio, glib};
use serde_json::json;

use super::{setup::*, *};
use crate::session::SessionBus;

const ROOM: &str = "!room:example.org";
const EVENT: &str = "$event:example.org";

fn payload(value: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

#[test]
fn a_push_names_its_room_and_event() {
    let message = payload(&json!({
        "notification": { "room_id": ROOM, "event_id": EVENT, "counts": { "unread": 1 } }
    }));
    let (room_id, event_id) = parse_push(&message).expect("a valid push");
    assert_eq!(room_id, ROOM);
    assert_eq!(event_id, EVENT);
}

#[test]
fn a_push_without_a_valid_event_is_ignored() {
    for value in [
        json!({ "notification": { "counts": { "unread": 0 } } }),
        json!({ "notification": { "room_id": ROOM } }),
        json!({ "notification": { "event_id": EVENT } }),
        json!({ "notification": { "room_id": "nope", "event_id": EVENT } }),
        json!({ "notification": { "room_id": ROOM, "event_id": "nope" } }),
        json!({ "room_id": ROOM, "event_id": EVENT }),
    ] {
        assert!(parse_push(&payload(&value)).is_none(), "{value}");
    }
    assert!(parse_push(b"not JSON").is_none());
}

#[test]
fn only_an_https_gateway_is_accepted_and_none_is_the_default() {
    assert_eq!(gateway_url(""), Ok(None));
    assert_eq!(gateway_url("  "), Ok(None));
    let url = gateway_url(" https://push.example.org/_matrix/push/v1/notify ");
    assert_eq!(
        url.unwrap().unwrap().as_str(),
        "https://push.example.org/_matrix/push/v1/notify"
    );
    for input in ["http://push.example.org", "push.example.org", "https://"] {
        assert_eq!(gateway_url(input), Err(InvalidGateway), "{input}");
    }
}

#[test]
fn the_pusher_sends_event_ids_only() {
    let gateway = gateway_url("https://gateway.example.org/notify");
    let pusher = pusher(
        &gateway.unwrap().unwrap(),
        "https://push.example.org/endpoint".to_owned(),
        "org.tunaos.mandelbrot".to_owned(),
        "Laptop".to_owned(),
        "en".to_owned(),
    );
    let value = serde_json::to_value(pusher).unwrap();
    assert_eq!(value["kind"], "http");
    assert_eq!(value["pushkey"], "https://push.example.org/endpoint");
    assert_eq!(value["app_id"], "org.tunaos.mandelbrot");
    assert_eq!(
        value["data"],
        json!({ "url": "https://gateway.example.org/notify", "format": "event_id_only" })
    );
}

const DISTRIBUTOR: &str = "org.unifiedpush.Distributor.test";
const ACTIVATABLE_DISTRIBUTOR: &str = "org.unifiedpush.Distributor.activatable";
/// A distributor that runs, but that the bus cannot start.
const RUNNING_DISTRIBUTOR: &str = "org.unifiedpush.Distributor.running";

const DISTRIBUTOR_XML: &str = r#"<node>
  <interface name="org.unifiedpush.Distributor1">
    <method name="Register">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="out"/>
      <arg type="s" direction="out"/>
    </method>
    <method name="Unregister">
      <arg type="s" direction="in"/>
    </method>
  </interface>
</node>"#;

fn connect(address: &str) -> gio::DBusConnection {
    gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap()
}

/// An app with the connector exported and a distributor, on a private bus.
struct Fixture {
    app: gio::DBusConnection,
    distributor: gio::DBusConnection,
    registrations: Rc<RefCell<Registrations>>,
    /// The targets `push-notification` was activated with.
    pushed: Rc<RefCell<Vec<(String, String, String)>>>,
    /// The calls the distributor got.
    calls: Rc<RefCell<Vec<(String, glib::Variant)>>>,
    _actions: gio::SimpleActionGroup,
    _bus: SessionBus,
}

impl Fixture {
    fn new(dir: &Path) -> Self {
        // Distributors that the bus can start: one that does not run, and one
        // that does.
        for name in [ACTIVATABLE_DISTRIBUTOR, DISTRIBUTOR] {
            std::fs::write(
                dir.join(format!("{name}.service")),
                format!("[D-BUS Service]\nName={name}\nExec=/bin/false\n"),
            )
            .unwrap();
        }
        let bus = SessionBus::start(dir);
        let app = connect(bus.address());
        let distributor = connect(bus.address());

        let pushed = Rc::new(RefCell::new(Vec::new()));
        let action = gio::SimpleAction::new(
            "push-notification",
            Some(&<(String, String, String)>::static_variant_type()),
        );
        let seen = pushed.clone();
        action.connect_activate(move |_, target| {
            seen.borrow_mut().push(target.unwrap().get().unwrap());
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&action);

        let registrations = Rc::new(RefCell::new(Registrations::default()));
        export(&app, &actions, registrations.clone()).unwrap();

        let calls = Rc::new(RefCell::new(Vec::new()));
        let seen = calls.clone();
        let node = gio::DBusNodeInfo::for_xml(DISTRIBUTOR_XML).unwrap();
        distributor
            .register_object(
                DISTRIBUTOR_PATH,
                &node.lookup_interface(DISTRIBUTOR_INTERFACE).unwrap(),
            )
            .method_call(move |_, _, _, _, method, parameters, invocation| {
                let refused = parameters
                    .get::<(String, String, String)>()
                    .is_some_and(|(_, token, _)| token == "refused");
                seen.borrow_mut().push((method.to_owned(), parameters));
                let reply = (method == "Register").then(|| {
                    if refused {
                        ("REGISTRATION_FAILED", "Not allowed").to_variant()
                    } else {
                        ("REGISTRATION_SUCCEEDED", "").to_variant()
                    }
                });
                invocation.return_value(reply.as_ref());
            })
            .build()
            .unwrap();
        for name in [DISTRIBUTOR, RUNNING_DISTRIBUTOR] {
            distributor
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

        Self {
            app,
            distributor,
            registrations,
            pushed,
            calls,
            _actions: actions,
            _bus: bus,
        }
    }

    /// Call the connector as the distributor does.
    async fn call(&self, method: &str, parameters: glib::Variant) {
        self.distributor
            .call_future(
                Some(&self.app.unique_name().unwrap()),
                CONNECTOR_PATH,
                CONNECTOR_INTERFACE,
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                5000,
            )
            .await
            .unwrap();
    }

    async fn message(&self, token: &str, message: &[u8]) {
        self.call("Message", (token, message, "id").to_variant())
            .await;
    }
}

fn run(test: impl AsyncFnOnce(Fixture)) {
    let dir = tempfile::tempdir().unwrap();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| context.block_on(test(Fixture::new(dir.path()))))
        .unwrap();
}

#[test]
fn a_message_activates_the_push_notification_of_its_session() {
    run(async |f| {
        f.registrations
            .borrow_mut()
            .insert("token".to_owned(), "session".to_owned());
        let push = payload(&json!({
            "notification": { "room_id": ROOM, "event_id": EVENT }
        }));

        f.message("unknown", &push).await;
        f.message("token", b"not JSON").await;
        f.message("token", &push).await;

        assert_eq!(
            *f.pushed.borrow(),
            [("session".to_owned(), ROOM.to_owned(), EVENT.to_owned())]
        );
    });
}

#[test]
fn the_distributor_sets_the_endpoint_and_can_unregister() {
    run(async |f| {
        f.registrations
            .borrow_mut()
            .insert("token".to_owned(), "session".to_owned());

        let endpoint = "https://push.example.org/endpoint";
        f.call("NewEndpoint", ("token", endpoint).to_variant())
            .await;
        f.call("NewEndpoint", ("unknown", endpoint).to_variant())
            .await;
        assert_eq!(f.registrations.borrow().endpoint("token"), Some(endpoint));
        assert_eq!(f.registrations.borrow().session_id("unknown"), None);

        f.call("Unregistered", ("token",).to_variant()).await;
        assert_eq!(f.registrations.borrow().session_id("token"), None);
    });
}

#[test]
fn a_distributor_is_found_by_name_and_gets_register_and_unregister() {
    run(async |f| {
        assert_eq!(
            distributors(&f.app).await.unwrap(),
            [ACTIVATABLE_DISTRIBUTOR, RUNNING_DISTRIBUTOR, DISTRIBUTOR]
        );

        register(&f.app, DISTRIBUTOR, "org.example.App", "token", "Account")
            .await
            .unwrap();
        unregister(&f.app, DISTRIBUTOR, "token").unwrap();
        for _ in 0..100 {
            if f.calls.borrow().len() == 2 {
                break;
            }
            glib::timeout_future(Duration::from_millis(10)).await;
        }

        let calls = f.calls.borrow();
        assert_eq!(calls[0].0, "Register");
        assert_eq!(
            calls[0].1,
            ("org.example.App", "token", "Account").to_variant()
        );
        assert_eq!(calls[1].0, "Unregister");
        assert_eq!(calls[1].1, ("token",).to_variant());
    });
}

#[test]
fn a_refused_registration_gives_the_reason_of_the_distributor() {
    run(async |f| {
        let result = register(&f.app, DISTRIBUTOR, "org.example.App", "refused", "Account").await;
        assert_eq!(result, Err("Not allowed".to_owned()));
    });
}

#[test]
fn the_registrations_do_not_show_their_secrets() {
    let mut registrations = Registrations::default();
    registrations.insert("secret-token".to_owned(), "session".to_owned());
    assert_eq!(format!("{registrations:?}"), "Registrations { .. }");
}
