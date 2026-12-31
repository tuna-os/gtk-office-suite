//! Against a real, throwaway homeserver. Ignored unless asked for:
//!
//! ```sh
//! MB_TEST_HOMESERVER=http://127.0.0.1:8008 MB_TEST_USER=wren MB_TEST_PASSWORD=... \
//!     cargo test --test live -- --ignored
//! ```
//!
//! The account needs to be in at least one room.

use std::{
    env,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use mandelbrot_core::{Body, Command, Delivery, Engine, Event, Paths, SessionState};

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
#[ignore = "needs a homeserver"]
fn login_read_send_restore_logout() {
    let var = |name: &str| env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        data: dir.path().join("data"),
        cache: dir.path().join("cache"),
    };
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
}
