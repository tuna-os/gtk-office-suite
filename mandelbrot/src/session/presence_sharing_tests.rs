//! Tests of what the homeserver is told about the user's own presence, with a
//! minimal homeserver that records the requests.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use gtk::glib;
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, store::RoomLoadSettings,
};
use ruma::{owned_device_id, owned_user_id};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::*;
use crate::spawn_tokio;

const PRESENCE_PATH: &str = "/_matrix/client/v3/presence/@user:matrix.example/status";
const SYNC_PATH: &str = "/_matrix/client/v3/sync";
pub(super) const SLIDING_SYNC_PATH: &str =
    "/_matrix/client/unstable/org.matrix.simplified_msc3575/sync";

/// A request that the homeserver received.
#[derive(Debug, Clone)]
pub(super) struct Request {
    path: String,
    query: String,
    body: String,
}

/// The requests that the homeserver received, in order.
#[derive(Debug, Clone, Default)]
pub(crate) struct Requests(Arc<Mutex<Vec<Request>>>);

impl Requests {
    pub(super) fn with_path(&self, path: &str) -> Vec<Request> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.path == path)
            .cloned()
            .collect()
    }

    /// The presence values that were set, in order.
    fn presences(&self) -> Vec<String> {
        self.with_path(PRESENCE_PATH)
            .iter()
            .map(|request| {
                let body: JsonValue = serde_json::from_str(&request.body).unwrap();
                body["presence"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// Wait until the given number of presence values were set.
    async fn wait_for_presences(&self, count: usize) -> Vec<String> {
        wait_until(|| self.presences().len() >= count).await;
        self.presences()
    }
}

async fn wait_until(condition: impl Fn() -> bool) {
    for _ in 0..500 {
        if condition() {
            return;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for the requests");
}

/// Answer one request.
///
/// A sync request is only answered if it does not wait for changes, so that the
/// sync loops of the session send a single request.
async fn answer(mut stream: TcpStream, requests: Requests) {
    let mut data = Vec::new();
    let request = loop {
        let mut buf = [0; 4096];
        let Ok(n @ 1..) = stream.read(&mut buf).await else {
            return;
        };
        data.extend_from_slice(&buf[..n]);

        let Some(head_len) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&data[..head_len]);
        let body_len = head
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        if data.len() < head_len + 4 + body_len {
            continue;
        }

        let target = head.split_whitespace().nth(1).unwrap_or_default();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        break Request {
            path: path.replace("%40", "@").replace("%3A", ":"),
            query: query.to_owned(),
            body: String::from_utf8_lossy(&data[head_len + 4..]).into_owned(),
        };
    };
    requests.0.lock().unwrap().push(request.clone());

    let response = match request.path.as_str() {
        "/_matrix/client/versions" => Some(json!({ "versions": ["v1.11"] })),
        PRESENCE_PATH => Some(json!({})),
        SYNC_PATH if request.query.contains("timeout=0") => Some(json!({ "next_batch": "1" })),
        SYNC_PATH | SLIDING_SYNC_PATH => std::future::pending().await,
        _ => None,
    };
    let (status, body) = match response {
        Some(body) => ("200 OK", body),
        None => (
            "404 Not Found",
            json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }),
        ),
    };
    let body = body.to_string();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// A logged in client of a new homeserver.
pub(crate) async fn client() -> (Client, Requests) {
    // The app does this at startup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let requests = Requests::default();
    let server_requests = requests.clone();
    let client = spawn_tokio!(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(answer(stream, server_requests.clone()));
            }
        });

        let client = Client::builder().homeserver_url(url).build().await.unwrap();
        client
            .matrix_auth()
            .restore_session(
                MatrixSession {
                    meta: SessionMeta {
                        user_id: owned_user_id!("@user:matrix.example"),
                        device_id: owned_device_id!("DEVICE"),
                    },
                    tokens: SessionTokens {
                        access_token: "token".to_owned(),
                        refresh_token: None,
                    },
                },
                RoomLoadSettings::default(),
            )
            .await
            .unwrap();
        client
    })
    .await
    .unwrap();

    (client, requests)
}

/// Sync once, and return the presence that the request asks for.
///
/// `None` means online, which is the default of the request.
async fn synced_presence(client: &Client, requests: &Requests) -> Option<String> {
    let client = client.clone();
    spawn_tokio!(async move {
        client
            .sync_once(SyncSettings::default().timeout(Duration::ZERO))
            .await
            .unwrap();
    })
    .await
    .unwrap();

    presence_parameter(requests.with_path(SYNC_PATH).last().unwrap())
}

fn presence_parameter(request: &Request) -> Option<String> {
    request
        .query
        .split('&')
        .find_map(|parameter| parameter.strip_prefix("set_presence="))
        .map(ToOwned::to_owned)
}

/// Let the session start syncing with the given method.
fn start_sync(session: &Session, mode: SyncMode) {
    let imp = session.imp();
    imp.sync_mode.set(mode);
    imp.set_state(SessionState::InitialSync);
    imp.is_homeserver_reachable.set(true);
    imp.sync();
}

/// Set up the client as when a session is restored with the default settings.
async fn set_up(client: &Client) {
    let client = client.clone();
    spawn_tokio!(async move {
        set_up_client(&client, presence::shared_state(false), 100)
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

#[gtk::test]
async fn a_restored_client_syncs_with_the_presence_of_the_setting() {
    let (client, requests) = client().await;

    set_up(&client).await;

    assert_eq!(
        synced_presence(&client, &requests).await.as_deref(),
        Some("offline")
    );
}

#[gtk::test]
async fn presence_is_reported_offline_by_default() {
    let (client, requests) = client().await;
    let session = Session::with_client_for_tests(client.clone());

    session.imp().apply_presence_sharing();

    assert_eq!(requests.wait_for_presences(1).await, ["offline"]);
    assert_eq!(
        synced_presence(&client, &requests).await.as_deref(),
        Some("offline")
    );
}

#[gtk::test]
async fn changing_the_setting_tells_the_homeserver() {
    let (client, requests) = client().await;
    let session = Session::with_client_for_tests(client.clone());
    let settings = session.settings();

    settings.set_share_presence_enabled_for_tests(true);
    assert_eq!(requests.wait_for_presences(1).await, ["online"]);
    assert_eq!(synced_presence(&client, &requests).await, None);

    settings.set_share_presence_enabled_for_tests(false);
    assert_eq!(requests.wait_for_presences(2).await, ["online", "offline"]);
    assert_eq!(
        synced_presence(&client, &requests).await.as_deref(),
        Some("offline")
    );

    // Whatever was sent in between, a quick change ends with the last value.
    settings.set_share_presence_enabled_for_tests(true);
    settings.set_share_presence_enabled_for_tests(false);
    let presences = requests.wait_for_presences(4).await;
    assert_eq!(presences.last().map(String::as_str), Some("offline"));
    assert_eq!(
        synced_presence(&client, &requests).await.as_deref(),
        Some("offline")
    );
}

#[gtk::test]
async fn starting_classic_sync_reports_the_presence() {
    let (client, requests) = client().await;
    set_up(&client).await;
    let session = Session::with_client_for_tests(client);

    // The homeserver does not advertise sliding sync.
    start_sync(&session, SyncMode::Unknown);

    assert_eq!(requests.wait_for_presences(1).await, ["offline"]);
    wait_until(|| !requests.with_path(SYNC_PATH).is_empty()).await;
    assert_eq!(
        presence_parameter(&requests.with_path(SYNC_PATH)[0]).as_deref(),
        Some("offline")
    );
}

#[gtk::test]
async fn starting_sliding_sync_reports_the_presence() {
    let (client, requests) = client().await;
    set_up(&client).await;
    let session = Session::with_client_for_tests(client);

    start_sync(&session, SyncMode::SlidingSync);

    assert_eq!(requests.wait_for_presences(1).await, ["offline"]);
    wait_until(|| !requests.with_path(SLIDING_SYNC_PATH).is_empty()).await;
    for request in requests.with_path(SLIDING_SYNC_PATH) {
        assert_eq!(
            presence_parameter(&request).as_deref(),
            Some("offline"),
            "{request:?}"
        );
    }
}

const RENEWAL_INTERVAL: Duration = Duration::from_millis(100);

/// A session that shares its presence and renews it often.
async fn sharing_session(mode: SyncMode) -> (Session, Requests) {
    let (client, requests) = client().await;
    set_up(&client).await;
    let session = Session::with_client_for_tests(client);
    session
        .imp()
        .presence_renewal_interval
        .set(Some(RENEWAL_INTERVAL));
    session
        .settings()
        .set_share_presence_enabled_for_tests(true);
    start_sync(&session, mode);
    (session, requests)
}

/// Wait for several renewal intervals, and check that no presence is set
/// anymore.
async fn assert_no_more_presences(requests: &Requests) {
    // Requests that were already started may still arrive.
    glib::timeout_future(RENEWAL_INTERVAL * 3).await;
    let presences = requests.presences();
    glib::timeout_future(RENEWAL_INTERVAL * 5).await;
    assert_eq!(requests.presences(), presences);
}

/// The identifier of the running renewal timer.
fn renewal_timer(session: &Session) -> Option<u32> {
    let source = session.imp().presence_renewal_source.borrow();
    source.as_ref().map(glib::SourceId::as_raw)
}

#[gtk::test]
async fn online_status_is_renewed_with_sliding_sync() {
    let (session, requests) = sharing_session(SyncMode::SlidingSync).await;

    // One when the setting changes, one when sync starts, and the renewals.
    let presences = requests.wait_for_presences(5).await;
    assert!(presences.iter().all(|presence| presence == "online"));

    // Starting sync again does not start a second timer.
    let timer = renewal_timer(&session);
    assert!(timer.is_some());
    session.imp().sync();
    assert_eq!(renewal_timer(&session), timer);
}

#[gtk::test]
async fn online_status_is_not_renewed_after_sharing_is_turned_off() {
    let (session, requests) = sharing_session(SyncMode::SlidingSync).await;
    requests.wait_for_presences(4).await;

    session
        .settings()
        .set_share_presence_enabled_for_tests(false);

    wait_until(|| requests.presences().last().is_some_and(|p| p == "offline")).await;
    assert_no_more_presences(&requests).await;
    assert_eq!(requests.presences().last().unwrap(), "offline");

    // Turning sharing on again renews again.
    let count = requests.presences().len();
    session
        .settings()
        .set_share_presence_enabled_for_tests(true);
    requests.wait_for_presences(count + 3).await;
}

#[gtk::test]
async fn online_status_is_renewed_only_while_the_homeserver_is_reachable() {
    let (session, requests) = sharing_session(SyncMode::SlidingSync).await;
    requests.wait_for_presences(4).await;

    session.imp().set_is_homeserver_reachable(false);
    assert_no_more_presences(&requests).await;

    let count = requests.presences().len();
    session.imp().set_is_homeserver_reachable(true);
    requests.wait_for_presences(count + 3).await;
}

#[gtk::test]
async fn online_status_is_not_renewed_after_logout() {
    let (session, requests) = sharing_session(SyncMode::SlidingSync).await;
    requests.wait_for_presences(4).await;

    session.imp().set_state(SessionState::LoggedOut);

    assert_no_more_presences(&requests).await;
}

#[gtk::test]
async fn online_status_is_not_renewed_after_the_session_is_disposed() {
    let (session, requests) = sharing_session(SyncMode::SlidingSync).await;
    requests.wait_for_presences(4).await;

    // SAFETY: the session is not used afterwards.
    unsafe { session.run_dispose() };

    assert_no_more_presences(&requests).await;
}

/// Renewals do not wait for an earlier request, so none can follow it with an
/// outdated status.
#[gtk::test]
async fn renewals_do_not_pile_up_behind_a_running_request() {
    let (session, requests) = sharing_session(SyncMode::SlidingSync).await;
    requests.wait_for_presences(4).await;

    let guard = session.imp().presence_lock.lock().await;
    assert_no_more_presences(&requests).await;
    let count = requests.presences().len();

    session
        .settings()
        .set_share_presence_enabled_for_tests(false);
    drop(guard);

    requests.wait_for_presences(count + 1).await;
    assert_no_more_presences(&requests).await;
    assert_eq!(requests.presences()[count..], ["offline"]);
}

/// Classic sync requests keep the user online.
#[gtk::test]
async fn online_status_is_not_renewed_with_classic_sync() {
    let (_session, requests) = sharing_session(SyncMode::Classic).await;
    requests.wait_for_presences(2).await;
    assert_no_more_presences(&requests).await;
}
