use std::{
    cell::{Cell, RefCell},
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::Duration,
};

use gtk::{gio, glib};
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    store::RoomLoadSettings,
};
use ruma::{owned_device_id, owned_user_id};
use serde_json::{Value as JsonValue, json};

use super::{lifecycle::*, settings::InvalidGateway, setup::*, *};
use crate::{session::SessionBus, spawn_tokio};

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
fn enabling_push_requires_a_distributor_and_an_https_gateway() {
    assert!(!can_enable_push(None, "https://gateway.example.org"));
    assert!(!can_enable_push(
        Some("org.unifiedpush.Distributor.test"),
        ""
    ));
    assert!(!can_enable_push(
        Some("org.unifiedpush.Distributor.test"),
        "http://gateway.example.org"
    ));
    assert!(can_enable_push(
        Some("org.unifiedpush.Distributor.test"),
        "https://gateway.example.org"
    ));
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
    /// Make the distributor send the endpoint, then fail the registration.
    fail_after_endpoint: Rc<Cell<bool>>,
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
        let fail_after_endpoint = Rc::new(Cell::new(false));
        let failing = fail_after_endpoint.clone();
        let connector = app.unique_name().unwrap();
        // The calls that are never answered.
        let unanswered = RefCell::new(Vec::new());
        let node = gio::DBusNodeInfo::for_xml(DISTRIBUTOR_XML).unwrap();
        distributor
            .register_object(
                DISTRIBUTOR_PATH,
                &node.lookup_interface(DISTRIBUTOR_INTERFACE).unwrap(),
            )
            .method_call(move |connection, _, _, _, method, parameters, invocation| {
                let token = parameters
                    .get::<(String, String, String)>()
                    .map(|(_, token, _)| token);
                let refused = token.as_deref() == Some("refused");
                seen.borrow_mut().push((method.to_owned(), parameters));
                let reply = (method == "Register").then(|| {
                    if refused {
                        ("REGISTRATION_FAILED", "Not allowed").to_variant()
                    } else {
                        ("REGISTRATION_SUCCEEDED", "").to_variant()
                    }
                });
                if token.as_ref().is_some_and(|t| t.starts_with("silent")) {
                    unanswered.borrow_mut().push(invocation);
                } else if let Some(token) = token.filter(|_| failing.get()) {
                    let connector = connector.clone();
                    glib::MainContext::ref_thread_default().spawn_local(async move {
                        connection
                            .call_future(
                                Some(&connector),
                                CONNECTOR_PATH,
                                CONNECTOR_INTERFACE,
                                "NewEndpoint",
                                Some(&(token, ENDPOINT).to_variant()),
                                None,
                                gio::DBusCallFlags::NONE,
                                5000,
                            )
                            .await
                            .unwrap();
                        glib::timeout_future(Duration::from_millis(500)).await;
                        invocation
                            .return_dbus_error("org.freedesktop.DBus.Error.NoReply", "No reply");
                    });
                } else {
                    invocation.return_value(reply.as_ref());
                }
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
            fail_after_endpoint,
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

/// The bodies of the requests a homeserver got to set and delete pushers.
type Pushers = Arc<Mutex<Vec<JsonValue>>>;

/// How the homeserver answers a request about a pusher.
const ACCEPT: u8 = 0;
const REFUSE: u8 = 1;
const HANG: u8 = 2;

/// A client of a homeserver that accepts and records every pusher.
async fn homeserver() -> (Client, Pushers) {
    homeserver_answering(Arc::default()).await
}

/// A client of a homeserver that records every pusher and answers as `answer`
/// says.
async fn homeserver_answering(answer: Arc<AtomicU8>) -> (Client, Pushers) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let pushers = Pushers::default();
    let seen = pushers.clone();
    thread::spawn(move || {
        let mut unanswered = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 4096];
            // The body is a JSON object: read until it is whole.
            let (path, body) = loop {
                let n = stream.read(&mut buf).unwrap();
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request);
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let body = serde_json::from_str::<JsonValue>(body).ok();
                    if body.is_some() || head.starts_with("GET") || n == 0 {
                        break (head.to_owned(), body);
                    }
                }
            };
            let mut status = "200 OK";
            if path.contains("/pushers/set") {
                seen.lock().unwrap().extend(body);
                match answer.load(Ordering::SeqCst) {
                    REFUSE => status = "403 Forbidden",
                    HANG => {
                        unanswered.push(stream);
                        continue;
                    }
                    _ => {}
                }
            }
            let body = json!({
                "versions": ["v1.11"], "errcode": "M_FORBIDDEN", "error": "No"
            })
            .to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });

    let client = spawn_tokio!(async move {
        let client = Client::builder().homeserver_url(url).build().await.unwrap();
        let session = MatrixSession {
            meta: SessionMeta {
                user_id: owned_user_id!("@user:example.org"),
                device_id: owned_device_id!("DEVICE"),
            },
            tokens: SessionTokens {
                access_token: "access".to_owned(),
                refresh_token: None,
            },
        };
        client
            .matrix_auth()
            .restore_session(session, RoomLoadSettings::default())
            .await
            .unwrap();
        client
    })
    .await
    .unwrap();
    (client, pushers)
}

const GATEWAY: &str = "https://gateway.example.org/notify";
const ENDPOINT: &str = "https://push.example.org/endpoint";

/// Enable push for the session `session`, whose data is in `data/session`.
async fn enable_session(f: &Fixture, client: &Client, data: &Path) -> String {
    enable_named(f, client, data, "session").await
}

async fn enable_named(f: &Fixture, client: &Client, data: &Path, id: &str) -> String {
    let dir = data.join(id);
    fs::create_dir_all(&dir).unwrap();
    enable(
        &f.app,
        &f.registrations,
        client,
        id,
        &dir,
        DISTRIBUTOR,
        GATEWAY,
    )
    .await
    .unwrap();
    f.registrations.borrow().of_session(id).unwrap().token
}

#[test]
fn saved_push_settings_are_available_to_account_settings() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, _) = homeserver().await;
        enable_session(&f, &client, data.path()).await;

        let mut restored = Registrations::default();
        restored.load(data.path());
        assert_eq!(
            restored.settings_for_session("session"),
            Some(PushSettings {
                enabled: true,
                distributor: DISTRIBUTOR.to_owned(),
                gateway: GATEWAY.to_owned(),
            })
        );
    });
}

/// Forget what is in memory, as when the application starts again.
async fn restart(f: &Fixture, client: &Client, data: &Path) {
    *f.registrations.borrow_mut() = Registrations::default();
    f.registrations.borrow_mut().load(data);
    register_all(&f.app, &f.registrations).await;
    sync_pusher(&f.registrations, client, "session").await;
}

/// The push key of each request, and whether it set the pusher.
fn requests(pushers: &Pushers) -> Vec<(String, bool)> {
    pushers
        .lock()
        .unwrap()
        .iter()
        .map(|body| {
            let key = body["pushkey"].as_str().unwrap().to_owned();
            (key, !body["kind"].is_null())
        })
        .collect()
}

const OTHER_ENDPOINT: &str = "https://push.example.org/other";

fn set(endpoint: &str) -> (String, bool) {
    (endpoint.to_owned(), true)
}

fn deleted(endpoint: &str) -> (String, bool) {
    (endpoint.to_owned(), false)
}

/// Wait for the distributor to have `len` calls.
async fn calls(f: &Fixture, len: usize) -> Vec<String> {
    for _ in 0..100 {
        if f.calls.borrow().len() >= len {
            break;
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    f.calls.borrow().iter().map(|(m, _)| m.clone()).collect()
}

#[test]
fn a_new_endpoint_sets_an_event_id_only_pusher_and_replaces_the_old_one() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, pushers) = homeserver().await;
        let token = enable_session(&f, &client, data.path()).await;
        assert_eq!(calls(&f, 1).await, ["Register"]);

        for endpoint in [ENDPOINT, "https://push.example.org/other"] {
            f.call("NewEndpoint", (&token, endpoint).to_variant()).await;
            sync_pusher(&f.registrations, &client, "session").await;
        }

        let pushers = pushers.lock().unwrap();
        assert_eq!(pushers.len(), 3);
        assert_eq!(pushers[0]["pushkey"], ENDPOINT);
        assert_eq!(pushers[0]["kind"], "http");
        assert_eq!(
            pushers[0]["data"],
            json!({ "url": GATEWAY, "format": "event_id_only" })
        );
        // The old one is deleted before the new one is set.
        assert_eq!(pushers[1]["pushkey"], ENDPOINT);
        assert_eq!(pushers[1]["kind"], JsonValue::Null);
        assert_eq!(pushers[2]["pushkey"], "https://push.example.org/other");
    });
}

#[test]
fn a_restart_reloads_the_registration_from_a_private_file() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, _) = homeserver().await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;

        let file = data.path().join("session/push.json");
        let mode = fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let mut restarted = Registrations::default();
        restarted.load(data.path());
        assert_eq!(restarted.session_id(&token), Some("session"));
        assert_eq!(restarted.endpoint(&token), Some(ENDPOINT));

        register_all(&f.app, &RefCell::new(restarted)).await;
        assert_eq!(calls(&f, 2).await, ["Register", "Register"]);
        let calls = f.calls.borrow();
        assert_eq!(calls[0].1, calls[1].1);
    });
}

#[test]
fn an_endpoint_that_is_too_long_is_refused() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, pushers) = homeserver().await;
        let token = enable_session(&f, &client, data.path()).await;

        let long = format!("https://push.example.org/{}", "a".repeat(512));
        f.call("NewEndpoint", (&token, long).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        assert_eq!(f.registrations.borrow().endpoint(&token), None);
        assert!(pushers.lock().unwrap().is_empty());
    });
}

#[test]
fn disabling_deletes_the_pusher_and_the_state_and_unregisters() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, pushers) = homeserver().await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        disable(Some(&f.app), &f.registrations, &client, "session").await;

        assert_eq!(calls(&f, 2).await, ["Register", "Unregister"]);
        assert_eq!(f.registrations.borrow().session_id(&token), None);
        assert!(!data.path().join("session/push.json").exists());
        let pushers = pushers.lock().unwrap();
        assert_eq!(pushers.len(), 2);
        assert_eq!(pushers[1]["pushkey"], ENDPOINT);
        assert_eq!(pushers[1]["kind"], JsonValue::Null);
    });
}

#[test]
fn a_refused_registration_leaves_no_state() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, _) = homeserver().await;
        let result = enable(
            &f.app,
            &f.registrations,
            &client,
            "session",
            data.path(),
            "org.unifiedpush.Distributor.missing",
            GATEWAY,
        )
        .await;

        assert!(matches!(result, Err(EnableError::Distributor(_))));
        assert!(f.registrations.borrow().of_session("session").is_none());
        assert!(!data.path().join("push.json").exists());
    });
}

#[test]
fn without_a_configuration_nothing_is_called() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        fs::create_dir(data.path().join("session")).unwrap();
        let (client, pushers) = homeserver().await;
        f.registrations.borrow_mut().load(data.path());

        register_all(&f.app, &f.registrations).await;
        sync_pusher(&f.registrations, &client, "session").await;
        disable(Some(&f.app), &f.registrations, &client, "session").await;
        glib::timeout_future(Duration::from_millis(100)).await;

        assert!(f.calls.borrow().is_empty());
        assert!(pushers.lock().unwrap().is_empty());
    });
}

#[test]
fn a_registration_that_fails_after_its_endpoint_leaves_no_pusher() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, pushers) = homeserver().await;
        let registrations = Rc::downgrade(&f.registrations);
        let syncing = client.clone();
        f.registrations.borrow_mut().connect_changed(move |_| {
            let registrations = registrations.upgrade().unwrap();
            let client = syncing.clone();
            glib::MainContext::ref_thread_default().spawn_local(async move {
                sync_pusher(&registrations, &client, "session").await;
            });
        });
        f.fail_after_endpoint.set(true);

        let result = enable(
            &f.app,
            &f.registrations,
            &client,
            "session",
            data.path(),
            DISTRIBUTOR,
            GATEWAY,
        )
        .await;

        assert!(matches!(result, Err(EnableError::Distributor(_))));
        assert_eq!(requests(&pushers), [set(ENDPOINT), deleted(ENDPOINT)]);
        assert_eq!(calls(&f, 2).await, ["Register", "Unregister"]);
        assert!(!data.path().join("push.json").exists());
    });
}

#[test]
fn a_distributor_that_does_not_answer_does_not_hold_up_the_others() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        for token in ["silent-1", "silent-2"] {
            let dir = data.path().join(token);
            fs::create_dir(&dir).unwrap();
            let saved = json!({
                "token": token,
                "distributor": DISTRIBUTOR,
                "gateway": GATEWAY,
                "endpoint": null,
            });
            fs::write(dir.join("push.json"), saved.to_string()).unwrap();
        }
        f.registrations.borrow_mut().load(data.path());

        let registrations = f.registrations.clone();
        let app = f.app.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            register_all(&app, &registrations).await;
        });

        assert_eq!(calls(&f, 2).await, ["Register", "Register"]);
    });
}

#[test]
fn an_unregistered_with_no_ready_session_deletes_the_pusher_after_a_restart() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, pushers) = homeserver().await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        // Nothing syncs the pusher, as when the session is not ready.
        f.call("Unregistered", (&token,).to_variant()).await;
        assert_eq!(f.registrations.borrow().session_id(&token), None);
        restart(&f, &client, data.path()).await;

        assert_eq!(requests(&pushers), [set(ENDPOINT), deleted(ENDPOINT)]);
        assert!(!data.path().join("session/push.json").exists());
        // It is not registered again.
        assert_eq!(calls(&f, 1).await, ["Register"]);
    });
}

#[test]
fn a_delete_that_failed_on_disable_is_retried() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let answer = Arc::new(AtomicU8::new(ACCEPT));
        let (client, pushers) = homeserver_answering(answer.clone()).await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        answer.store(REFUSE, Ordering::SeqCst);
        disable(Some(&f.app), &f.registrations, &client, "session").await;
        answer.store(ACCEPT, Ordering::SeqCst);
        restart(&f, &client, data.path()).await;

        assert_eq!(
            requests(&pushers),
            [set(ENDPOINT), deleted(ENDPOINT), deleted(ENDPOINT)]
        );
        assert!(!data.path().join("session/push.json").exists());
        assert_eq!(calls(&f, 2).await, ["Register", "Unregister"]);
    });
}

#[test]
fn a_delete_that_failed_survives_enabling_again() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let answer = Arc::new(AtomicU8::new(ACCEPT));
        let (client, pushers) = homeserver_answering(answer.clone()).await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        answer.store(REFUSE, Ordering::SeqCst);
        let token = enable_session(&f, &client, data.path()).await;
        answer.store(ACCEPT, Ordering::SeqCst);
        f.call("NewEndpoint", (&token, OTHER_ENDPOINT).to_variant())
            .await;
        sync_pusher(&f.registrations, &client, "session").await;

        assert_eq!(
            requests(&pushers),
            [
                set(ENDPOINT),
                deleted(ENDPOINT),
                deleted(ENDPOINT),
                set(OTHER_ENDPOINT)
            ]
        );
    });
}

#[test]
fn a_delete_of_a_replaced_endpoint_that_failed_is_retried() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let answer = Arc::new(AtomicU8::new(ACCEPT));
        let (client, pushers) = homeserver_answering(answer.clone()).await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        answer.store(REFUSE, Ordering::SeqCst);
        f.call("NewEndpoint", (&token, OTHER_ENDPOINT).to_variant())
            .await;
        sync_pusher(&f.registrations, &client, "session").await;
        answer.store(ACCEPT, Ordering::SeqCst);
        sync_pusher(&f.registrations, &client, "session").await;

        assert_eq!(
            requests(&pushers),
            [
                set(ENDPOINT),
                deleted(ENDPOINT),
                set(OTHER_ENDPOINT),
                deleted(ENDPOINT),
                set(OTHER_ENDPOINT)
            ]
        );
    });
}

#[test]
fn a_slow_homeserver_does_not_hold_up_another_session() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (slow, slow_pushers) = homeserver_answering(Arc::new(AtomicU8::new(HANG))).await;
        let (client, pushers) = homeserver().await;
        let slow_token = enable_named(&f, &slow, data.path(), "slow").await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        f.call("NewEndpoint", (&slow_token, OTHER_ENDPOINT).to_variant())
            .await;
        let registrations = f.registrations.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            sync_pusher(&registrations, &slow, "slow").await;
        });
        for _ in 0..500 {
            if !slow_pushers.lock().unwrap().is_empty() {
                break;
            }
            glib::timeout_future(Duration::from_millis(10)).await;
        }

        disable(Some(&f.app), &f.registrations, &client, "session").await;

        assert_eq!(requests(&pushers), [set(ENDPOINT), deleted(ENDPOINT)]);
    });
}

#[test]
fn an_endpoint_that_becomes_too_long_loses_its_pusher() {
    run(async |f| {
        let data = tempfile::tempdir().unwrap();
        let (client, pushers) = homeserver().await;
        let token = enable_session(&f, &client, data.path()).await;
        f.call("NewEndpoint", (&token, ENDPOINT).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        let long = format!("https://push.example.org/{}", "a".repeat(512));
        f.call("NewEndpoint", (&token, long).to_variant()).await;
        sync_pusher(&f.registrations, &client, "session").await;

        assert_eq!(f.registrations.borrow().endpoint(&token), None);
        assert_eq!(requests(&pushers), [set(ENDPOINT), deleted(ENDPOINT)]);
    });
}
