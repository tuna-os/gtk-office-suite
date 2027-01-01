//! Against a real, throwaway homeserver. Only built when asked for:
//!
//! ```sh
//! MB_TEST_HOMESERVER=http://127.0.0.1:8008 MB_TEST_USER=wren MB_TEST_PASSWORD=... \
//!     MB_TEST_TRUST_USER=new cargo test -p mandelbrot-core --features live-tests
//! ```
//!
//! `MB_TEST_USER` needs to be in at least one room, and in an unencrypted one
//! named `MB_TEST_ROOM` with `MB_TEST_OTHER` (same password).
//! `MB_TEST_TRUST_USER`, with the same password, must never have signed in with
//! encryption before. `MB_TEST_KEYRING=1` keeps secrets in the Secret Service
//! instead of files.

use std::{
    env,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use mandelbrot_core::{
    Body, Command, Delivery, Engine, Event, MarkStyle, MediaKind, Message, Paths, Recovery,
    RoomSummary, SecretStore, SessionState, Trust, VerificationStep,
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

/// Unlike a process ID, not used again by a later run in a fresh container.
fn stamp() -> u128 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_micros()
}

fn start(paths: &Paths) -> (Engine, Receiver<Event>) {
    let (sender, events) = channel();
    let engine = Engine::start(paths.clone(), move |event| {
        let _ = sender.send(event);
    });
    (engine, events)
}

#[track_caller]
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
    let sent = format!("hello from the live test {}", stamp());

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
                .any(|m| m.body.summary() == sent && m.delivery == Delivery::Sent)
                .then_some(()),
            _ => None,
        });
    };

    engine.send(Command::OpenRoom(room.id.clone()));
    engine.send(Command::Send {
        room_id: room.id.clone(),
        body: sent.clone(),
        reply_to: None,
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
            Event::Verification(VerificationStep::Waiting | VerificationStep::Cancelled) => None,
            Event::Verification(step) => Some(step),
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
    // A request from a device whose keys haven't arrived yet can be dropped,
    // so ask again, as a person would.
    let asked = (0..4).any(|_| {
        third.send(Command::RequestVerification);
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Ok(Event::Verification(VerificationStep::Requested)) =
                first_events.recv_timeout(left)
            {
                return true;
            }
        }
        third.send(Command::CancelVerification);
        false
    });
    assert!(asked, "the request never arrived");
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

/// The first message of the open room that `want` likes.
#[track_caller]
fn message(events: &Receiver<Event>, want: impl Fn(&Message) -> bool) -> Message {
    until(events, |e| match e {
        Event::Timeline { messages, .. } => messages.into_iter().find(|m| want(m)),
        _ => None,
    })
}

/// Two people in a room: what one does to a message, the other sees.
#[test]
fn replies_reactions_receipts_and_files_between_two_people() {
    let var = |name: &str| env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let dir = tempfile::tempdir().unwrap();
    let sign_in = |name: &str, user: String| {
        let (engine, events) = start(&paths(&dir, name));
        engine.send(Command::Login {
            homeserver: var("MB_TEST_HOMESERVER"),
            username: user,
            password: var("MB_TEST_PASSWORD"),
        });
        let wanted = var("MB_TEST_ROOM");
        let room = until(&events, |e| match e {
            Event::Rooms(rooms) => rooms.into_iter().find(|r| r.name == wanted),
            _ => None,
        });
        assert!(!room.is_encrypted, "the room must be unencrypted");
        engine.send(Command::OpenRoom(room.id.clone()));
        (engine, events, room.id)
    };
    let (ours, our_events, room_id) = sign_in("ours", var("MB_TEST_USER"));
    let (theirs, their_events, _) = sign_in("theirs", var("MB_TEST_OTHER"));
    let id = || room_id.clone();
    let word = format!("shears-{}", stamp());
    let ended = |m: &Message| m.body.summary().ends_with(&word);

    ours.send(Command::Send {
        room_id: id(),
        body: format!("**bring** the {word}"),
        reply_to: None,
    });
    let got = message(&their_events, ended);
    let Body::Text(text) = &got.body else {
        panic!("{got:?}")
    };
    assert!(
        text.blocks[0]
            .marks
            .iter()
            .any(|m| m.style == MarkStyle::Bold)
    );

    theirs.send(Command::Send {
        room_id: id(),
        body: format!("which {word}?"),
        reply_to: Some(got.key.clone()),
    });
    theirs.send(Command::React {
        room_id: id(),
        key: got.key.clone(),
        reaction: "👍".into(),
    });
    // Both may come in one update, so they are looked for together.
    let quoted = format!("bring the {word}");
    let reacted = |m: &Message| ended(m) && m.reactions.iter().any(|r| r.key == "👍" && !r.own);
    let (reply, mine) = until(&our_events, |e| match e {
        Event::Timeline { messages, .. } => {
            let reply = messages
                .iter()
                .find(|m| m.reply.as_ref().is_some_and(|q| q.text == quoted));
            let mine = messages.iter().find(|m| reacted(m));
            reply.cloned().zip(mine.cloned())
        }
        _ => None,
    });
    assert!(!reply.own);
    assert_eq!(mine.reactions[0].count, 1);
    // Their own messages say they have read what is above, so only ours can
    // show a receipt.
    let asked = format!("seen the {word}?");
    ours.send(Command::Send {
        room_id: id(),
        body: asked.clone(),
        reply_to: None,
    });
    message(&their_events, |m| m.body.summary() == asked);
    theirs.send(Command::MarkRead { room_id: id() });
    // On it, or on something said since.
    until(&our_events, |e| match e {
        Event::Timeline { messages, .. } => messages
            .iter()
            .skip_while(|m| m.body.summary() != asked)
            .any(|m| !m.read_by.is_empty())
            .then_some(()),
        _ => None,
    });

    let ours_now = mine;
    assert!(ours_now.own && ours_now.editable);
    ours.send(Command::Edit {
        room_id: id(),
        key: ours_now.key.clone(),
        body: format!("leave the {word}"),
    });
    let edited = message(&their_events, |m| {
        m.edited && m.body.summary() == format!("leave the {word}")
    });

    let notes = dir.path().join(format!("{word}.txt"));
    std::fs::write(&notes, b"tide at six").unwrap();
    ours.send(Command::SendFile {
        room_id: id(),
        path: notes,
    });
    let file = message(
        &their_events,
        |m| matches!(&m.body, Body::Media(f) if f.kind == MediaKind::File && f.name.starts_with(&word)),
    );
    let folder = dir.path().join("downloads");
    std::fs::create_dir(&folder).unwrap();
    theirs.send(Command::SaveFile {
        room_id: id(),
        key: file.key,
        folder,
    });
    let saved = until(&their_events, |e| match e {
        Event::Saved(path) => Some(path),
        _ => None,
    });
    assert_eq!(std::fs::read(saved).unwrap(), b"tide at six");

    // A one-pixel picture.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240,
        31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let picture = dir.path().join(format!("{word}.png"));
    std::fs::write(&picture, PNG).unwrap();
    ours.send(Command::SendFile {
        room_id: id(),
        path: picture,
    });
    let image = message(
        &their_events,
        |m| matches!(&m.body, Body::Media(f) if f.kind == MediaKind::Image && f.name.starts_with(&word)),
    );
    theirs.send(Command::FetchPicture {
        room_id: id(),
        key: image.key,
    });
    let data = until(&their_events, |e| match e {
        Event::Picture { data, .. } => Some(data),
        _ => None,
    });
    assert!(data.is_some_and(|d| !d.is_empty()));

    ours.send(Command::Delete {
        room_id: id(),
        key: ours_now.key,
    });
    message(&their_events, |m| {
        m.key == edited.key && m.body == Body::Redacted
    });
    // A new message is announced to the other person, not to its sender.
    let ping = format!("ping {word}");
    ours.send(Command::Send {
        room_id: id(),
        body: ping.clone(),
        reply_to: None,
    });
    let notice = until(&their_events, |e| match e {
        Event::Notice(n) if n.body == ping => Some(n),
        _ => None,
    });
    assert_eq!(notice.room_id, room_id);
    assert!(!notice.sender_name.is_empty());
    ours.send(Command::Logout);
    theirs.send(Command::Logout);
}

/// A bridged room, made by another client, is pinned and threaded.
#[test]
fn pins_threads_and_bridge_marks() {
    let var = |name: &str| env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let word = format!("ferry-{}", stamp());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // Done by `Engine::start`, but this client comes first.
    let _ = rustls::crypto::ring::default_provider().install_default();
    // As a bridge would set the room up.
    runtime.block_on(async {
        use matrix_sdk::ruma::{api::client::room::create_room::v3::Request, serde::Raw};
        let client = matrix_sdk::Client::builder()
            .homeserver_url(var("MB_TEST_HOMESERVER"))
            .build()
            .await
            .unwrap();
        client
            .matrix_auth()
            .login_username(var("MB_TEST_USER"), &var("MB_TEST_PASSWORD"))
            .await
            .unwrap();
        let mut request = Request::new();
        request.name = Some(word.clone());
        let me = client.user_id().unwrap().to_string();
        let device = client.device_id().unwrap().to_string();
        // Someone in a call, as MatrixRTC clients say it.
        let member = Raw::new(&serde_json::json!({
            "type": "org.matrix.msc3401.call.member",
            "state_key": format!("_{me}_{device}_m.call"),
            "content": {
                "application": "m.call",
                "call_id": "",
                "device_id": device,
                "expires": 3_600_000,
                "scope": "m.room",
                "focus_active": {"type": "livekit", "focus_selection": "oldest_membership"},
                "foci_preferred": [{
                    "type": "livekit",
                    "livekit_service_url": "https://calls.example.org",
                    "livekit_alias": "invented",
                }],
            },
        }))
        .unwrap()
        .cast_unchecked();
        request.initial_state = vec![
            member,
            Raw::new(&serde_json::json!({
                "type": "m.bridge",
                "state_key": "invented://bridge",
                "content": {
                    "bridgebot": "@ferrybot:example.org",
                    "protocol": {"id": "ferry", "displayname": "Ferry Post"},
                    "channel": {"id": "1"},
                },
            }))
            .unwrap()
            .cast_unchecked(),
        ];
        client.create_room(request).await.unwrap();
        // The device stays signed in: its call membership is what is tested.
    });

    let dir = tempfile::tempdir().unwrap();
    let (engine, events) = start(&paths(&dir, "one"));
    engine.send(Command::Login {
        homeserver: var("MB_TEST_HOMESERVER"),
        username: var("MB_TEST_USER"),
        password: var("MB_TEST_PASSWORD"),
    });
    let room = |want: &dyn Fn(&RoomSummary) -> bool| {
        until(&events, |e| match e {
            Event::Rooms(rooms) => rooms.into_iter().find(|r| r.name == word && want(r)),
            _ => None,
        })
    };
    let id = room(&|r| r.in_call && r.network.as_ref().is_some_and(|n| n.name == "Ferry Post")).id;

    engine.send(Command::Pin {
        room_id: id.clone(),
        pinned: true,
    });
    room(&|r| r.is_favourite);
    engine.send(Command::Pin {
        room_id: id.clone(),
        pinned: false,
    });
    room(&|r| !r.is_favourite);

    let say = |body: &str| {
        engine.send(Command::Send {
            room_id: id.clone(),
            body: body.into(),
            reply_to: None,
        });
    };
    let shown = |thread: Option<&str>, want: &dyn Fn(&[Message]) -> bool| {
        until(&events, |e| match e {
            Event::Timeline {
                thread: of,
                messages,
                ..
            } if of.as_deref() == thread && want(&messages) => Some(messages),
            _ => None,
        })
    };
    engine.send(Command::OpenRoom(id.clone()));
    say("When does it sail?");
    let messages = shown(None, &|m| {
        m.iter()
            .any(|m| m.event_id.is_some() && m.body.summary() == "When does it sail?")
    });
    let root = messages.last().and_then(|m| m.event_id.clone()).unwrap();

    engine.send(Command::OpenThread {
        room_id: id.clone(),
        root: root.clone(),
    });
    say("At six");
    shown(Some(&root), &|m| {
        m.iter()
            .any(|m| m.body.summary() == "At six" && m.delivery == Delivery::Sent)
    });

    // Back in the room, the answer is summed up on the question.
    engine.send(Command::OpenRoom(id.clone()));
    let messages = shown(None, &|m| {
        m.iter()
            .any(|m| m.thread.as_ref().is_some_and(|t| t.replies == 1))
    });
    assert!(messages.iter().all(|m| m.body.summary() != "At six"));
    engine.send(Command::Logout);
}
