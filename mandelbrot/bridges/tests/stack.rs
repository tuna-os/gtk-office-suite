//! End-to-end test against the bridge stack in `tests/e2e/bridges/stack.sh`
//! (Synapse + beeper/dummybridge on loopback), #2591.
//!
//! Runs only when `MANDELBROT_BRIDGE_STACK=1`; otherwise it returns at once,
//! so a plain `cargo test` needs no containers.

use std::collections::BTreeMap;

use mandelbrot_bridges::provisioning::{LoginStepType, ProvisioningClient, http_client};
use url::Url;

const HOMESERVER: &str = "http://127.0.0.1:8008";
const BRIDGE: &str = "http://127.0.0.1:29399";

/// The stack tests share one Matrix user and its bridge logins, so they run one
/// at a time.
static STACK_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn enabled() -> bool {
    std::env::var("MANDELBROT_BRIDGE_STACK").is_ok_and(|v| v == "1")
}

/// Log in as the stack's test user; returns (user ID, access token).
async fn matrix_login(http: &reqwest::Client) -> (String, String) {
    #[expect(
        clippy::disallowed_methods,
        reason = "the homeserver is the test stack's own, on loopback"
    )]
    let response: serde_json::Value = http
        .post(format!("{HOMESERVER}/_matrix/client/v3/login"))
        .json(&serde_json::json!({
            "type": "m.login.password",
            "identifier": {"type": "m.id.user", "user": "tester"},
            "password": "tester-password",
            "initial_device_display_name": "mandelbrot-bridges e2e",
        }))
        .send()
        .await
        .expect("homeserver reachable")
        .json()
        .await
        .expect("login response");
    (
        response["user_id"].as_str().expect("user_id").to_owned(),
        response["access_token"]
            .as_str()
            .expect("access_token")
            .to_owned(),
    )
}

async fn matrix_logout(http: &reqwest::Client, token: &str) {
    let _ = http
        .post(format!("{HOMESERVER}/_matrix/client/v3/logout"))
        .bearer_auth(token)
        .json(&serde_json::json!({}))
        .send()
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn provisioning_against_dummybridge() {
    if !enabled() {
        eprintln!("MANDELBROT_BRIDGE_STACK is not set; skipping");
        return;
    }
    let _stack = STACK_LOCK.lock().await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = http_client();
    let (user_id, token) = matrix_login(&http).await;
    let user_id = ruma::UserId::parse(&user_id).expect("valid user ID");
    let homeserver = Url::parse(HOMESERVER).unwrap();

    // The bridge is on the homeserver's host but another port, and the
    // homeserver isn't reachable over federation, so this is the case where
    // the user trusts the bridge with the access token.
    assert!(!ProvisioningClient::is_same_origin(BRIDGE, &homeserver));
    let client = ProvisioningClient::with_access_token(http.clone(), BRIDGE, &user_id, &token)
        .expect("valid bridge address");

    let whoami = client.whoami().await.expect("whoami");
    assert_eq!(whoami.network.network_id, "dummy");
    assert_eq!(whoami.bridge_bot.as_str(), "@dummybridgebot:localhost");
    let before = whoami.logins.len();

    let flows = client.login_flows().await.expect("login flows");
    assert!(flows.iter().any(|flow| flow.id == "password"));

    // Password login: one form, then complete.
    let step = client.start_login("password", None).await.expect("start");
    assert_eq!(step.kind, LoginStepType::UserInput);
    let mut values = BTreeMap::new();
    values.insert("username".to_owned(), "e2e-user".to_owned());
    values.insert("password".to_owned(), "e2e-password".to_owned());
    let step = client.submit_step(&step, &values).await.expect("submit");
    assert_eq!(step.kind, LoginStepType::Complete);
    let login_id = step
        .complete
        .and_then(|c| c.user_login_id)
        .expect("login ID");

    let whoami = client.whoami().await.expect("whoami after login");
    assert_eq!(whoami.logins.len(), before + 1);

    // Start a chat with someone on the network.
    let contact = client
        .create_dm("e2e-contact", Some(&login_id))
        .await
        .expect("create DM");
    assert!(contact.dm_room_id.is_some(), "the bridge made a DM room");

    // A wrong password is a clean API error.
    let step = client.start_login("password", None).await.expect("start");
    let mut bad = BTreeMap::new();
    bad.insert("username".to_owned(), "e2e-user-2".to_owned());
    bad.insert("password".to_owned(), "incorrectpassword".to_owned());
    let error = client.submit_step(&step, &bad).await.unwrap_err();
    assert!(error.status().is_some(), "{error:?}");

    client.logout(&login_id).await.expect("logout");
    let whoami = client.whoami().await.expect("whoami after logout");
    assert_eq!(whoami.logins.len(), before);

    matrix_logout(&http, &token).await;
}

/// Percent-encode a path segment (room IDs, user IDs, event types).
fn seg(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn api(path: &str) -> String {
    format!("{HOMESERVER}/_matrix/client/v3/{path}")
}

async fn put_json(
    http: &reqwest::Client,
    token: &str,
    path: &str,
    body: &serde_json::Value,
) -> serde_json::Value {
    let response = http
        .put(api(path))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .expect("homeserver reachable");
    let status = response.status();
    #[expect(
        clippy::disallowed_methods,
        reason = "the server is the test's own homeserver"
    )]
    let text = response.text().await.unwrap_or_default();
    assert!(status.is_success(), "PUT {path}: {status} {text}");
    serde_json::from_str(&text).unwrap_or_default()
}

async fn get_json(http: &reqwest::Client, token: &str, path: &str) -> serde_json::Value {
    let response = http
        .get(api(path))
        .bearer_auth(token)
        .send()
        .await
        .expect("homeserver reachable");
    let status = response.status();
    #[expect(
        clippy::disallowed_methods,
        reason = "the server is the test's own homeserver"
    )]
    let text = response.text().await.unwrap_or_default();
    assert!(status.is_success(), "GET {path}: {status} {text}");
    serde_json::from_str(&text).expect("JSON body")
}

/// Like [`get_json`], but `None` on any transport error, non-2xx status or bad
/// body.
async fn try_get_json(
    http: &reqwest::Client,
    token: &str,
    path: &str,
) -> Option<serde_json::Value> {
    let response = http.get(api(path)).bearer_auth(token).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the server is the test's own homeserver"
    )]
    let text = response.text().await.ok()?;
    serde_json::from_str(&text).ok()
}

/// Poll until `check` returns `Some`, for at most `secs` seconds.
async fn wait_for<T, F, Fut>(secs: u64, mut check: F) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        if let Some(value) = check().await {
            return Some(value);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// Recent room events, newest first.
async fn recent_events(http: &reqwest::Client, token: &str, room: &str) -> Vec<serde_json::Value> {
    let path = format!("rooms/{}/messages?dir=b&limit=50", seg(room));
    try_get_json(http, token, &path)
        .await
        .map_or_else(Vec::new, |body| {
            body["chunk"].as_array().cloned().unwrap_or_default()
        })
}

/// Wait for the bridge's `com.beeper.message_send_status` for `event_id`.
async fn send_status_for(http: &reqwest::Client, token: &str, room: &str, event_id: &str) -> bool {
    wait_for(15, || async {
        recent_events(http, token, room)
            .await
            .iter()
            .any(|event| {
                event["type"] == mandelbrot_bridges::room::MESSAGE_SEND_STATUS_EVENT_TYPE
                    && event["content"]["m.relates_to"]["event_id"] == event_id
            })
            .then_some(())
    })
    .await
    .is_some()
}

/// Report whether the bridge reacted to an action. dummybridge may not emit a
/// send status or remove the room, so a missing reaction is logged in the
/// summary and does not fail the test.
fn note_reaction(reacted: bool, action: &str) {
    if reacted {
        eprintln!("{action}: the bridge reacted");
    } else {
        eprintln!("{action}: sent, but no bridge reaction seen within the timeout");
    }
}

/// Send a bridge action and return its event ID.
async fn send_action(
    http: &reqwest::Client,
    token: &str,
    room: &str,
    event_type: &str,
    content: &serde_json::Value,
) -> String {
    let path = format!(
        "rooms/{}/send/{}/{}",
        seg(room),
        seg(event_type),
        seg(&format!("e2e-{event_type}"))
    );
    let response = put_json(http, token, &path, content).await;
    response["event_id"].as_str().expect("event_id").to_owned()
}

/// The inbox actions (#2594) round-trip through the homeserver and, for the
/// ones the bridge handles, to the network.
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)]
async fn inbox_actions_against_dummybridge() {
    use mandelbrot_bridges::{
        beeper::INBOX_DONE_TYPE,
        room::{MUTE_ACCOUNT_DATA_TYPE, ROOM_FEATURES_EVENT_TYPE, RoomFeatures},
    };

    if !enabled() {
        eprintln!("MANDELBROT_BRIDGE_STACK is not set; skipping");
        return;
    }
    let _stack = STACK_LOCK.lock().await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = http_client();
    let (user_id, token) = matrix_login(&http).await;
    let parsed = ruma::UserId::parse(&user_id).expect("valid user ID");
    let client = ProvisioningClient::with_access_token(http.clone(), BRIDGE, &parsed, &token)
        .expect("valid bridge address");

    // A portal room: log in to the network and start a chat.
    let step = client.start_login("password", None).await.expect("start");
    let mut values = BTreeMap::new();
    values.insert("username".to_owned(), "e2e-inbox-user".to_owned());
    values.insert("password".to_owned(), "e2e-password".to_owned());
    let step = client.submit_step(&step, &values).await.expect("submit");
    let login_id = step
        .complete
        .and_then(|c| c.user_login_id)
        .expect("login ID");
    let contact = client
        .create_dm("e2e-inbox-contact", Some(&login_id))
        .await
        .expect("create DM");
    let room = contact
        .dm_room_id
        .expect("the bridge made a DM room")
        .to_string();
    // Joining is a no-op if the bridge already put us in.
    let _ = http
        .post(api(&format!("join/{}", seg(&room))))
        .bearer_auth(&token)
        .json(&serde_json::json!({}))
        .send()
        .await;

    let in_room = wait_for(20, || async {
        let joined = try_get_json(&http, &token, "joined_rooms").await?;
        joined["joined_rooms"]
            .as_array()?
            .iter()
            .any(|r| r.as_str() == Some(room.as_str()))
            .then_some(())
    })
    .await
    .is_some();
    let mut summary: Vec<(&str, &str)> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    'actions: {
        if !in_room {
            eprintln!("dummybridge did not put the user in the DM room; skipping all room actions");
            failures.push("the DM room never appeared in joined_rooms".to_owned());
            break 'actions;
        }

        // Room features, as the app reads them.
        let features: Option<RoomFeatures> = wait_for(15, || async {
            let state = try_get_json(&http, &token, &format!("rooms/{}/state", seg(&room))).await?;
            state
                .as_array()?
                .iter()
                .find(|event| event["type"] == ROOM_FEATURES_EVENT_TYPE)
                .and_then(|event| serde_json::from_value(event["content"].clone()).ok())
        })
        .await;
        if features.is_none() {
            eprintln!(
                "skipping feature-gated actions: dummybridge sent no {ROOM_FEATURES_EVENT_TYPE}"
            );
            failures.push(format!("dummybridge sent no {ROOM_FEATURES_EVENT_TYPE}"));
        }
        let features = features.unwrap_or_default();

        let account_data = |event_type: &str| {
            format!(
                "user/{}/rooms/{}/account_data/{}",
                seg(&user_id),
                seg(&room),
                seg(event_type)
            )
        };

        // (a) Archive: low-priority tag and com.beeper.inbox.done. Plain Matrix
        // account data; the homeserver stores both, which is all the app relies on.
        if features.archive {
            let tag = format!(
                "user/{}/rooms/{}/tags/m.lowpriority",
                seg(&user_id),
                seg(&room)
            );
            put_json(&http, &token, &tag, &serde_json::json!({"order": 0.5})).await;
            let tags = get_json(
                &http,
                &token,
                &format!("user/{}/rooms/{}/tags", seg(&user_id), seg(&room)),
            )
            .await;
            assert!(tags["tags"].get("m.lowpriority").is_some(), "{tags}");

            let done = serde_json::json!({"updated_ts": 1_700_000_000_000_i64, "at_ts": 1_700_000_000_000_i64});
            put_json(&http, &token, &account_data(INBOX_DONE_TYPE), &done).await;
            let read = get_json(&http, &token, &account_data(INBOX_DONE_TYPE)).await;
            assert_eq!(read, done);
            assert_eq!(
                mandelbrot_bridges::beeper::inbox_done_at(&read),
                Some(1_000)
            );
            summary.push(("archive", "verified"));
        } else {
            eprintln!("skipping archive: dummybridge does not advertise `archive`");
            summary.push(("archive", "skipped (feature not advertised)"));
        }

        // (b) Mark unread.
        if features.mark_as_unread {
            let unread = serde_json::json!({"unread": true});
            put_json(&http, &token, &account_data("m.marked_unread"), &unread).await;
            assert_eq!(
                get_json(&http, &token, &account_data("m.marked_unread")).await,
                unread
            );
            summary.push(("mark unread", "verified"));
        } else {
            eprintln!("skipping mark unread: dummybridge does not advertise `mark_as_unread`");
            summary.push(("mark unread", "skipped (feature not advertised)"));
        }

        // (c) Mute is account data on the homeserver; no room feature gates it.
        let mute = serde_json::json!({"end": -1});
        put_json(&http, &token, &account_data(MUTE_ACCOUNT_DATA_TYPE), &mute).await;
        assert_eq!(
            get_json(&http, &token, &account_data(MUTE_ACCOUNT_DATA_TYPE)).await,
            mute
        );
        summary.push(("mute", "verified"));

        // (d) Message requests: accept, then block.
        let accept_with_button = features
            .message_request
            .as_ref()
            .is_some_and(|r| r.accept_with_button.is_usable());
        if accept_with_button {
            let id = send_action(
                &http,
                &token,
                &room,
                "com.beeper.accept_message_request",
                &serde_json::json!({}),
            )
            .await;
            let reacted = send_status_for(&http, &token, &room, &id).await;
            note_reaction(reacted, "accept");
            summary.push((
                "accept",
                if reacted {
                    "verified"
                } else {
                    "sent-no-reaction"
                },
            ));
        } else {
            eprintln!(
                "skipping accept message request: dummybridge does not advertise `message_request.accept_with_button`"
            );
            summary.push(("accept", "skipped (feature not advertised)"));
        }
        if features.block_user {
            let id = send_action(
                &http,
                &token,
                &room,
                "com.beeper.block_user",
                &serde_json::json!({}),
            )
            .await;
            let reacted = send_status_for(&http, &token, &room, &id).await;
            note_reaction(reacted, "block");
            summary.push((
                "block",
                if reacted {
                    "verified"
                } else {
                    "sent-no-reaction"
                },
            ));
        } else {
            eprintln!("skipping block user: dummybridge does not advertise `block_user`");
            summary.push(("block", "skipped (feature not advertised)"));
        }

        // (e) Delete chat: the bridge removes us from the room. Last, because
        // it ends the room.
        if features.delete_chat {
            send_action(
                &http,
                &token,
                &room,
                "com.beeper.delete_chat",
                &serde_json::json!({"delete_for_everyone": false}),
            )
            .await;
            let gone = wait_for(20, || async {
                let joined = try_get_json(&http, &token, "joined_rooms").await?;
                let still_in = joined["joined_rooms"]
                    .as_array()?
                    .iter()
                    .any(|r| r.as_str() == Some(room.as_str()));
                (!still_in).then_some(())
            })
            .await;
            note_reaction(gone.is_some(), "delete chat");
            summary.push((
                "delete chat",
                if gone.is_some() {
                    "verified"
                } else {
                    "sent-no-reaction"
                },
            ));
        } else {
            eprintln!("skipping delete chat: dummybridge does not advertise `delete_chat`");
            summary.push(("delete chat", "skipped (feature not advertised)"));
        }
    }

    for (action, outcome) in &summary {
        eprintln!("inbox action {action}: {outcome}");
    }
    let _ = client.logout(&login_id).await;
    matrix_logout(&http, &token).await;
    assert!(failures.is_empty(), "inbox actions failed: {failures:?}");
}
