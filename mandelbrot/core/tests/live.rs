//! Against a real, throwaway homeserver. Only built when asked for:
//!
//! ```sh
//! MB_TEST_HOMESERVER=http://127.0.0.1:8008 MB_TEST_USER=wren MB_TEST_PASSWORD=... \
//!     MB_TEST_TRUST_USER=new cargo test -p mandelbrot-core --features live-tests
//! ```
//!
//! `MB_TEST_USER` needs to be in at least one room. `MB_TEST_TRUST_USER`, with
//! the same password, must never have signed in with encryption before.
//! `MB_TEST_KEYRING=1` keeps secrets in the Secret Service instead of files.

use std::{
    env,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use mandelbrot_core::{
    Body, Command, Delivery, Engine, Event, Paths, Recovery, SecretStore, SessionState, Trust,
    VerificationStep,
};

fn paths(dir: &tempfile::TempDir, name: &str) -> Paths {
    Paths {
        data: dir.path().join(name).join("data"),
        cache: dir.path().join(name).join("cache"),
        secrets: match env::var("MB_TEST_KEYRING").as_deref() {
            Ok("1") => SecretStore::Keyring,
            _ => SecretStore::PlainFile,
        },
    }
}

fn start(paths: &Paths) -> (Engine, Receiver<Event>) {
    let (sender, events) = channel();
    let engine = Engine::start(paths.clone(), move |event| {
        let _ = sender.send(event);
    });
    (engine, events)
}

fn until<T>(events: &Receiver<Event>, mut want: impl FnMut(Event) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("timed out");
        let event = events.recv_timeout(left).expect("timed out");
        if let Event::Error(error) = &event {
            eprintln!("engine: {error}");
        }
        if let Some(value) = want(event) {
            return value;
        }
    }
}

#[test]
fn login_read_send_restore_logout() {
    let var = |name: &str| env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir, "one");
    let sent = format!("hello from the live test {}", std::process::id());

    let (engine, events) = start(&paths);
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedOut)).then_some(())
    });

    engine.send(Command::Login {
        homeserver: var("MB_TEST_HOMESERVER"),
        username: var("MB_TEST_USER"),
        password: "certainly not the password".into(),
    });
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedOut)).then_some(())
    });

    engine.send(Command::Login {
        homeserver: var("MB_TEST_HOMESERVER"),
        username: var("MB_TEST_USER"),
        password: var("MB_TEST_PASSWORD"),
    });
    let room = until(&events, |e| match e {
        Event::Rooms(rooms) => rooms.into_iter().find(|r| r.last_activity > 0),
        _ => None,
    });

    // A second engine must not open the same data.
    let (second, second_events) = start(&paths);
    until(&second_events, |e| {
        matches!(e, Event::Session(SessionState::Unavailable)).then_some(())
    });
    drop(second);

    let delivered = |events: &Receiver<Event>| {
        until(events, |e| match e {
            Event::Timeline { messages, .. } => messages
                .iter()
                .any(|m| m.body == Body::Text(sent.clone()) && m.delivery == Delivery::Sent)
                .then_some(()),
            _ => None,
        });
    };

    engine.send(Command::OpenRoom(room.id.clone()));
    engine.send(Command::Send {
        room_id: room.id.clone(),
        body: sent.clone(),
    });
    delivered(&events);
    drop(engine);

    let (engine, events) = start(&paths);
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedIn { .. })).then_some(())
    });
    engine.send(Command::OpenRoom(room.id));
    delivered(&events);

    engine.send(Command::Logout);
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedOut)).then_some(())
    });
    assert!(!paths.data.join("session.json").exists());
    assert!(!paths.data.join("matrix-store").exists());
    assert!(!paths.data.join("secrets.json").exists());
}

/// Two more devices of one account: the second recovers with the key the first
/// makes, the third is verified by comparing emoji with the first.
#[test]
fn recovery_and_verification_between_devices() {
    let var = |name: &str| env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let login = Command::Login {
        homeserver: var("MB_TEST_HOMESERVER"),
        username: var("MB_TEST_TRUST_USER"),
        password: var("MB_TEST_PASSWORD"),
    };
    let again = || Command::Login {
        homeserver: var("MB_TEST_HOMESERVER"),
        username: var("MB_TEST_TRUST_USER"),
        password: var("MB_TEST_PASSWORD"),
    };
    let dir = tempfile::tempdir().unwrap();
    let paths = |name: &str| paths(&dir, name);
    let trusted = |events: &Receiver<Event>, want: fn(Trust) -> bool| {
        until(events, |e| {
            matches!(e, Event::Trust(t) if want(t)).then_some(())
        })
    };
    let step = |events: &Receiver<Event>| {
        until(events, |e| match e {
            Event::Verification(step) if step != VerificationStep::Waiting => Some(step),
            _ => None,
        })
    };

    // The first device makes the account's identity and a recovery key.
    let (first, first_events) = start(&paths("first"));
    first.send(login);
    trusted(&first_events, |t| {
        t.verified == Some(true) && t.recovery == Recovery::Disabled
    });
    first.send(Command::SetUpRecovery);
    let key = until(&first_events, |e| match e {
        Event::RecoveryKey(key) => Some(key),
        _ => None,
    });

    let (second, second_events) = start(&paths("second"));
    second.send(again());
    trusted(&second_events, |t| t.verified == Some(false));
    second.send(Command::Recover(key));
    trusted(&second_events, |t| {
        t.verified == Some(true) && t.recovery == Recovery::Enabled
    });
    second.send(Command::Logout);
    drop(second);

    let (third, third_events) = start(&paths("third"));
    third.send(again());
    trusted(&third_events, |t| t.verified == Some(false));
    third.send(Command::RequestVerification);
    assert_eq!(step(&first_events), VerificationStep::Requested);
    first.send(Command::AcceptVerification);
    let (VerificationStep::Emoji(a), VerificationStep::Emoji(b)) =
        (step(&first_events), step(&third_events))
    else {
        panic!("no emoji to compare");
    };
    assert_eq!(a, b);
    assert_eq!(a.len(), 7);
    first.send(Command::ConfirmVerification(true));
    third.send(Command::ConfirmVerification(true));
    assert_eq!(step(&first_events), VerificationStep::Done);
    trusted(&third_events, |t| t.verified == Some(true));
    third.send(Command::Logout);
    first.send(Command::Logout);
}
