//! HTTP-level tests of the provisioning and Beeper clients against an
//! in-process mock server.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use mandelbrot_bridges::{
    Error,
    beeper::{
        BATCH_ARCHIVE_PATH, BeeperClient, InboxStateUpdate, batch_archive, set_inbox_done,
        set_inbox_state,
    },
    error::MAX_REPLY_BYTES,
    provisioning::{Backfill, LoginStepType, ProvisioningClient, http_client},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: String,
}

type Route = (u16, String);

/// Serves `routes` (matched by `METHOD path-without-query`) and records every
/// request. Unknown routes get a Matrix-style 404.
async fn serve(routes: Vec<(impl Into<String>, Route)>) -> (String, Arc<Mutex<Vec<Recorded>>>) {
    init_tls();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let routes: Arc<BTreeMap<String, Route>> =
        Arc::new(routes.into_iter().map(|(k, v)| (k.into(), v)).collect());
    let log2 = log.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let routes = routes.clone();
            let log = log2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    let n = sock.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let mut lines = head.split("\r\n");
                let mut first = lines.next().unwrap().split(' ');
                let method = first.next().unwrap().to_owned();
                let target = first.next().unwrap().to_owned();
                let headers: BTreeMap<String, String> = lines
                    .filter_map(|l| l.split_once(": "))
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
                    .collect();
                let len: usize = headers
                    .get("content-length")
                    .map_or(0, |v| v.parse().unwrap());
                while buf.len() < header_end + len {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = String::from_utf8_lossy(&buf[header_end..header_end + len]).to_string();
                let path = target.split('?').next().unwrap();
                let (status, resp) = routes.get(&format!("{method} {path}")).cloned().unwrap_or((
                    404,
                    r#"{"errcode":"M_UNRECOGNIZED","error":"Unrecognized endpoint"}"#.to_owned(),
                ));
                log.lock().unwrap().push(Recorded {
                    method,
                    target,
                    headers,
                    body,
                });
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp}",
                    resp.len()
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), log)
}

/// Installs a rustls crypto provider; the app installs its own at startup.
fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn alice() -> &'static ruma::UserId {
    ruma::user_id!("@alice:example.org")
}

#[tokio::test]
async fn whoami_uses_openid_auth_and_user_id() {
    let (base, log) = serve(vec![(
        "GET /_matrix/provision/v3/whoami",
        (
            200,
            r#"{"network":{"displayname":"Signal","network_id":"signal"},
                "login_flows":[{"id":"qr","name":"QR code","description":"Link as a device"}],
                "homeserver":"example.org","bridge_bot":"@signalbot:example.org",
                "command_prefix":"!signal","logins":[]}"#
                .to_owned(),
        ),
    )])
    .await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "OPENID123").unwrap();
    let whoami = client.whoami().await.unwrap();
    assert_eq!(whoami.network.display_name, "Signal");

    let req = log.lock().unwrap()[0].clone();
    assert_eq!(req.method, "GET");
    assert_eq!(
        req.target,
        "/_matrix/provision/v3/whoami?user_id=%40alice%3Aexample.org"
    );
    assert_eq!(req.headers["authorization"], "Bearer openid:OPENID123");
}

#[tokio::test]
async fn login_flow_user_input_then_qr_then_complete() {
    let (base, log) = serve(vec![
        (
            "POST /_matrix/provision/v3/login/start/phone",
            (
                200,
                r#"{"login_id":"L1","type":"user_input","step_id":"s.phone","txn_id":"T1",
                    "instructions":"Phone","user_input":{"fields":[{"type":"phone_number","id":"phone","name":"Phone"}]}}"#
                    .to_owned(),
            ),
        ),
        (
            "POST /_matrix/provision/v3/login/step/L1/s.phone/user_input",
            (
                200,
                r#"{"login_id":"L1","type":"display_and_wait","step_id":"s.qr","txn_id":"T2",
                    "instructions":"Scan","display_and_wait":{"type":"qr","data":"qrdata"}}"#
                    .to_owned(),
            ),
        ),
        (
            "POST /_matrix/provision/v3/login/step/L1/s.qr/display_and_wait",
            (
                200,
                r#"{"login_id":"L1","type":"complete","step_id":"s.done",
                    "instructions":"Logged in","complete":{"user_login_id":"15550199"}}"#
                    .to_owned(),
            ),
        ),
    ])
    .await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let step = client.start_login("phone", None).await.unwrap();
    assert_eq!(step.kind, LoginStepType::UserInput);

    let mut values = BTreeMap::new();
    values.insert("phone".to_owned(), "+15550199".to_owned());
    let step = client.submit_step(&step, &values).await.unwrap();
    assert_eq!(step.kind, LoginStepType::DisplayAndWait);

    let step = client.wait_step(&step).await.unwrap();
    assert_eq!(step.kind, LoginStepType::Complete);
    assert_eq!(
        step.complete.unwrap().user_login_id.as_deref(),
        Some("15550199")
    );

    let log = log.lock().unwrap();
    assert!(log[1].target.contains("txn_id=T1"));
    assert_eq!(log[1].body, r#"{"phone":"+15550199"}"#);
    assert!(log[2].target.contains("txn_id=T2"));
}

#[tokio::test]
async fn bridge_errors_keep_errcode() {
    let (base, _) = serve(vec![(
        "POST /_matrix/provision/v3/login/start/qr",
        (
            403,
            r#"{"errcode":"FI.MAU.BRIDGE.TOO_MANY_LOGINS","error":"Maximum number of logins exceeded (1)"}"#
                .to_owned(),
        ),
    )])
    .await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();
    let err = client.start_login("qr", None).await.unwrap_err();
    assert_eq!(err.status(), Some(403));
    assert_eq!(err.errcode(), Some("FI.MAU.BRIDGE.TOO_MANY_LOGINS"));
}

#[tokio::test]
async fn create_dm_escapes_identifier_and_passes_login() {
    let (base, log) = serve(vec![(
        "POST /_matrix/provision/v3/create_dm/+1%20555%200100",
        (
            200,
            r#"{"id":"15550100","name":"Bob","mxid":"@whatsapp_15550100:example.org","dm_room_mxid":"!dm:example.org"}"#
                .to_owned(),
        ),
    )])
    .await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();
    let contact = client
        .create_dm("+1 555 0100", Some("15550199"))
        .await
        .unwrap();
    assert_eq!(contact.dm_room_id.unwrap().as_str(), "!dm:example.org");
    assert!(log.lock().unwrap()[0].target.contains("login_id=15550199"));
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let (base, log) = serve(vec![(
        "GET /_matrix/provision/v3/whoami",
        (307, String::new()),
    )])
    .await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();
    let err = client.whoami().await.unwrap_err();
    assert!(matches!(err, Error::Api(_)), "{err:?}");
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn backfill_outcomes() {
    let room = ruma::room_id!("!portal:example.org");
    let path = "POST /_matrix/provision/v3/backfill/!portal:example.org";
    let client = |base: &str| ProvisioningClient::new(http_client(), base, alice(), "tok").unwrap();

    // A batch was fetched.
    let (base, log) = serve(vec![(path, (200, "{}".to_owned()))]).await;
    assert_eq!(
        client(&base).backfill(room).await.unwrap(),
        Backfill::Fetched
    );
    let req = log.lock().unwrap()[0].clone();
    assert_eq!(req.method, "POST");
    assert!(req.target.contains("user_id=%40alice%3Aexample.org"));

    // Nothing older on the network.
    let (base, _) = serve(vec![(path, (204, String::new()))]).await;
    assert_eq!(
        client(&base).backfill(room).await.unwrap(),
        Backfill::NoMoreHistory
    );

    // No batch sending on this homeserver, or manual backfill off.
    let (base, _) = serve(vec![(
        path,
        (
            404,
            r#"{"errcode":"M_UNRECOGNIZED","error":"Homeserver does not support batch sending historical messages"}"#
                .to_owned(),
        ),
    )])
    .await;
    assert_eq!(
        client(&base).backfill(room).await.unwrap(),
        Backfill::Unsupported
    );

    // Not a portal of this bridge.
    let (base, _) = serve(vec![(
        path,
        (
            404,
            r#"{"errcode":"M_NOT_FOUND","error":"Portal not found"}"#.to_owned(),
        ),
    )])
    .await;
    assert_eq!(
        client(&base).backfill(room).await.unwrap(),
        Backfill::Unsupported
    );

    // An endpoint the bridge doesn't have (the mock's default 404).
    let (base, _) = serve(Vec::<(&str, Route)>::new()).await;
    assert_eq!(
        client(&base).backfill(room).await.unwrap(),
        Backfill::Unsupported
    );

    // Too slow this time: an error, so it can be retried.
    let (base, _) = serve(vec![(
        path,
        (
            504,
            r#"{"errcode":"FI.MAU.BRIDGE_BACKFILL_TIMEOUT","error":"Backfill did not complete within 25 seconds"}"#
                .to_owned(),
        ),
    )])
    .await;
    let err = client(&base).backfill(room).await.unwrap_err();
    assert_eq!(err.errcode(), Some("FI.MAU.BRIDGE_BACKFILL_TIMEOUT"));
}

#[tokio::test]
async fn beeper_email_code_login() {
    let (base, log) = serve(vec![
        (
            "POST /user/login",
            (
                200,
                r#"{"request":"R1","type":["email"],"expires":"2026-12-01T12:00:00Z"}"#.to_owned(),
            ),
        ),
        ("POST /user/login/email", (200, String::new())),
        (
            "POST /user/login/response",
            (403, r#"{"error":"invalid code","retries":2}"#.to_owned()),
        ),
    ])
    .await;
    let client = BeeperClient::with_base_url(http_client(), &base).unwrap();
    let request = client.start_login().await.unwrap();
    assert_eq!(request.id, "R1");
    client
        .send_login_email(&request, "alice@example.org")
        .await
        .unwrap();
    let err = client
        .send_login_code(&request, " 123456 ")
        .await
        .unwrap_err();
    match err {
        Error::Api(api) => {
            assert_eq!(api.status, 403);
            assert_eq!(api.retries, Some(2));
        }
        other => panic!("unexpected {other:?}"),
    }

    let log = log.lock().unwrap();
    assert!(log[0].headers["authorization"].starts_with("Bearer BEEPER-PRIVATE-API"));
    let sent: serde_json::Value = serde_json::from_str(&log[2].body).unwrap();
    assert_eq!(sent["response"], "123456");
    assert_eq!(sent["onlyExistingAccounts"], true);
}

fn appservice_response() -> String {
    r#"{
        "as_token": "as",
        "hs_token": "hs",
        "id": "sh-whatsapp",
        "namespaces": {"user_ids": [{"exclusive": true, "regex": "@whatsapp_.*:beeper.local"}]},
        "rate_limited": false,
        "receive_ephemeral": true,
        "sender_localpart": "whatsappbot",
        "url": "websocket"
    }"#
    .to_owned()
}

#[tokio::test]
async fn self_hosted_registration_matches_bbctl() {
    let (base, log) = serve(vec![
        (
            "PUT /_hungryserv/alice/_matrix/asmux/mxauth/appservice/alice/sh-whatsapp",
            (200, appservice_response()),
        ),
        (
            "POST /bridgebox/alice/bridge/sh-whatsapp/bridge_state",
            (200, "{}".to_owned()),
        ),
    ])
    .await;
    let client = BeeperClient::with_base_url(http_client(), &base).unwrap();
    let homeserver = url::Url::parse(&base).unwrap();
    let registration = client
        .register_self_hosted(
            &homeserver,
            "alice",
            "matrix-token",
            "sh-whatsapp",
            "whatsapp",
        )
        .await
        .unwrap();

    assert_eq!(registration.as_token(), Some("as"));
    assert_eq!(registration.hs_token(), Some("hs"));
    assert_eq!(registration.sender_localpart(), Some("whatsappbot"));
    assert_eq!(
        registration.bot_user_id().as_deref(),
        Some("@whatsappbot:beeper.local")
    );
    assert_eq!(
        registration.websocket_url().as_deref(),
        Some(
            format!("{base}/_hungryserv/alice/_matrix/client/unstable/fi.mau.as_sync")
                .replace("http:", "ws:")
                .as_str()
        )
    );

    let log = log.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].method, "PUT");
    assert_eq!(log[0].headers["authorization"], "Bearer matrix-token");
    let body: serde_json::Value = serde_json::from_str(&log[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "push": false,
            "receive_ephemeral": true,
            "self_hosted": true,
        })
    );

    // The state uses the appservice token and Beeper's cloud bridge type.
    assert_eq!(log[1].headers["authorization"], "Bearer as");
    let state: serde_json::Value = serde_json::from_str(&log[1].body).unwrap();
    assert_eq!(
        state,
        serde_json::json!({
            "stateEvent": "STARTING",
            "reason": "SELF_HOST_REGISTERED",
            "isSelfHosted": true,
            "bridgeType": "whatsapp",
        })
    );
}

#[tokio::test]
async fn registration_state_and_bridge_type_match_bbctl() {
    for (bridge, bridge_type, expected_state, expected_type) in [
        ("sh-custom", "", "RUNNING", None),
        ("sh-irc", "heisenbridge", "RUNNING", Some("heisenbridge")),
        ("sh-discord", "discord", "STARTING", Some("discordgo")),
        ("sh-slack", "slack", "STARTING", Some("slackgo")),
        ("sh-instagram", "instagram", "STARTING", Some("instagramgo")),
        ("sh-facebook", "facebook", "STARTING", Some("facebookgo")),
        ("sh-meta", "meta", "STARTING", Some("facebookgo")),
        (
            "sh-googlechat",
            "googlechat",
            "STARTING",
            Some("googlechat"),
        ),
        ("sh-gmessages", "gmessages", "STARTING", Some("gmessages")),
        ("sh-gvoice", "gvoice", "STARTING", Some("gvoice")),
        ("sh-imessage", "imessage", "STARTING", Some("imessage")),
        (
            "sh-imessagego",
            "imessagego",
            "STARTING",
            Some("imessagego"),
        ),
        // bbctl's special names match the whole bridge name, which is why
        // its sh- names start as RUNNING too.
        ("sh-imessagecloud", "", "RUNNING", None),
        ("sh-androidsms", "", "RUNNING", None),
    ] {
        let (base, log) = serve(vec![
            (
                format!("PUT /_hungryserv/alice/_matrix/asmux/mxauth/appservice/alice/{bridge}"),
                (200, appservice_response()),
            ),
            (
                format!("POST /bridgebox/alice/bridge/{bridge}/bridge_state"),
                (200, "{}".to_owned()),
            ),
        ])
        .await;
        let client = BeeperClient::with_base_url(http_client(), &base).unwrap();
        let homeserver = url::Url::parse(&base).unwrap();
        client
            .register_self_hosted(&homeserver, "alice", "matrix-token", bridge, bridge_type)
            .await
            .unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log[0].method, "PUT");
        assert!(log[0].target.ends_with(&format!(
            "/_hungryserv/alice/_matrix/asmux/mxauth/appservice/alice/{bridge}"
        )));
        assert_eq!(log[0].headers["authorization"], "Bearer matrix-token");
        let body: serde_json::Value = serde_json::from_str(&log[0].body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "push": false,
                "receive_ephemeral": true,
                "self_hosted": true,
            }),
            "{bridge}"
        );

        // The state call uses the appservice token.
        assert_eq!(log[1].method, "POST");
        assert!(
            log[1]
                .target
                .ends_with(&format!("/bridgebox/alice/bridge/{bridge}/bridge_state"))
        );
        assert_eq!(log[1].headers["authorization"], "Bearer as", "{bridge}");
        let state: serde_json::Value = serde_json::from_str(&log[1].body).unwrap();
        assert_eq!(state["stateEvent"], expected_state, "{bridge}");
        assert_eq!(
            state.get("bridgeType").and_then(|v| v.as_str()),
            expected_type,
            "{bridge}"
        );
    }
}

#[tokio::test]
async fn self_hosted_appservice_can_be_read_and_deleted() {
    let (base, log) = serve(vec![
        (
            "GET /_hungryserv/alice/_matrix/asmux/mxauth/appservice/alice/sh-whatsapp",
            (200, appservice_response()),
        ),
        (
            "DELETE /_hungryserv/alice/_matrix/asmux/mxauth/appservice/alice/sh-whatsapp",
            (200, "{}".to_owned()),
        ),
        ("DELETE /bridge/sh-whatsapp", (200, "{}".to_owned())),
    ])
    .await;
    let client = BeeperClient::with_base_url(http_client(), &base).unwrap();
    let homeserver = url::Url::parse(&base).unwrap();
    let registration = client
        .get_self_hosted(&homeserver, "alice", "matrix-token", "sh-whatsapp")
        .await
        .unwrap();
    assert_eq!(registration.as_token(), Some("as"));
    client
        .delete_self_hosted(&homeserver, "alice", "matrix-token", "sh-whatsapp")
        .await
        .unwrap();

    let log = log.lock().unwrap();
    assert_eq!(log[0].method, "GET");
    assert_eq!(
        log[0].target,
        "/_hungryserv/alice/_matrix/asmux/mxauth/appservice/alice/sh-whatsapp"
    );
    assert_eq!(log[1].method, "DELETE");
    assert_eq!(log[2].method, "DELETE");
    assert_eq!(log[2].target, "/bridge/sh-whatsapp");
}

#[tokio::test]
async fn invalid_self_hosted_names_are_rejected_before_requests() {
    let (base, log) = serve(Vec::<(String, Route)>::new()).await;
    let client = BeeperClient::with_base_url(http_client(), &base).unwrap();
    let homeserver = url::Url::parse(&base).unwrap();
    let err = client
        .get_self_hosted(&homeserver, "alice", "token", "whatsapp")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidEndpoint(_)));
    assert!(log.lock().unwrap().is_empty());
}

/// Answers every request to one login step with `reply`, except that it
/// drops the connection without answering the first `drops` times. Returns
/// the base URL and the request targets it saw.
async fn serve_flaky(drops: usize, reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    init_tls();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let targets = Arc::new(Mutex::new(Vec::new()));
    let seen = targets.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = sock.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i + 4);
                }
            };
            let Some(header_end) = header_end else {
                continue;
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let target = head.split(' ').nth(1).unwrap_or_default().to_owned();
            let attempt = {
                let mut seen = seen.lock().unwrap();
                seen.push(target);
                seen.len()
            };
            if attempt <= drops {
                // Hang up without an answer, as a flaky network would.
                drop(sock);
                continue;
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), targets)
}

fn phone_step(txn_id: Option<&str>) -> mandelbrot_bridges::provisioning::LoginStep {
    serde_json::from_value(serde_json::json!({
        "login_id": "L1",
        "type": "user_input",
        "step_id": "s.phone",
        "txn_id": txn_id,
        "user_input": {"fields": [{"type": "phone_number", "id": "phone", "name": "Phone"}]},
    }))
    .unwrap()
}

const NEXT_STEP: &str = r#"{"login_id":"L1","type":"complete","step_id":"s.done","complete":{}}"#;

#[tokio::test]
async fn submit_step_retries_once_with_the_same_txn_id() {
    let (base, targets) = serve_flaky(1, NEXT_STEP).await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let values = BTreeMap::from([("phone".to_owned(), "+15550199".to_owned())]);
    let step = client
        .submit_step(&phone_step(Some("T1")), &values)
        .await
        .unwrap();
    assert_eq!(step.kind, LoginStepType::Complete);

    let targets = targets.lock().unwrap();
    assert_eq!(targets.len(), 2);
    assert!(targets.iter().all(|t| t.contains("txn_id=T1")));
    assert_eq!(targets[0], targets[1]);
}

#[tokio::test]
async fn submit_step_gives_up_after_one_retry() {
    let (base, targets) = serve_flaky(2, NEXT_STEP).await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let values = BTreeMap::new();
    let err = client
        .submit_step(&phone_step(Some("T1")), &values)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Http(_)), "{err:?}");
    assert_eq!(targets.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn submit_step_without_txn_id_is_not_resent() {
    let (base, targets) = serve_flaky(1, NEXT_STEP).await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let values = BTreeMap::new();
    let err = client
        .submit_step(&phone_step(None), &values)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Http(_)), "{err:?}");
    assert_eq!(targets.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn inbox_state_and_batch_archive_round_trip() {
    let inbox_route = "PUT /_matrix/client/unstable/com.beeper.inbox/user/@alice:beeper.com/rooms/!r1:beeper.com/inbox_state";
    let batch_route = format!("POST {BATCH_ARCHIVE_PATH}");
    let (base, log) = serve(vec![
        (inbox_route.to_owned(), (200, "{}".to_owned())),
        (batch_route, (200, "{}".to_owned())),
    ])
    .await;
    let homeserver = url::Url::parse(&base).unwrap();
    let http = http_client();

    set_inbox_state(
        &http,
        &homeserver,
        "@alice:beeper.com",
        "!r1:beeper.com",
        "tok",
        InboxStateUpdate {
            done: Some(true),
            marked_unread: Some(false),
            now_ms: 1700,
        },
    )
    .await
    .unwrap();

    set_inbox_done(
        &http,
        &homeserver,
        "@alice:beeper.com",
        "!r1:beeper.com",
        "tok",
        false,
        1700,
    )
    .await
    .unwrap();

    batch_archive(
        &http,
        &homeserver,
        &["!r1:beeper.com", "!r2:beeper.com"],
        "tok",
        1700,
    )
    .await
    .unwrap();

    let log = log.lock().unwrap();
    assert_eq!(log.len(), 3);
    assert_eq!(log[0].method, "PUT");
    assert_eq!(log[0].headers["authorization"], "Bearer tok");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&log[0].body).unwrap(),
        serde_json::json!({"done": {"at_delta": 0}, "marked_unread": false})
    );

    assert_eq!(log[1].method, "PUT");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&log[1].body).unwrap(),
        serde_json::json!({"done": {"at_delta": -1700}})
    );

    assert_eq!(log[2].method, "POST");
    assert_eq!(log[2].target, BATCH_ARCHIVE_PATH);
    assert_eq!(log[2].headers["authorization"], "Bearer tok");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&log[2].body).unwrap(),
        serde_json::json!({"rooms": ["!r1:beeper.com", "!r2:beeper.com"], "done": {"at_ts": 1700}})
    );
}

#[tokio::test]
async fn inbox_state_propagates_api_error() {
    let inbox_route = "PUT /_matrix/client/unstable/com.beeper.inbox/user/@alice:beeper.com/rooms/!r1:beeper.com/inbox_state";
    let (base, _log) = serve(vec![(
        inbox_route,
        (
            403,
            r#"{"errcode":"M_FORBIDDEN","error":"not allowed"}"#.to_owned(),
        ),
    )])
    .await;
    let homeserver = url::Url::parse(&base).unwrap();
    let err = set_inbox_done(
        &http_client(),
        &homeserver,
        "@alice:beeper.com",
        "!r1:beeper.com",
        "tok",
        true,
        1700,
    )
    .await
    .unwrap_err();
    assert_eq!(err.status(), Some(403));
    assert_eq!(err.errcode(), Some("M_FORBIDDEN"));
}

const WHOAMI: &str = r#"{"network":{"displayname":"Signal","network_id":"signal"},
    "homeserver":"example.org","bridge_bot":"@signalbot:example.org","logins":[]}"#;

/// Answers one request with `status` and a body of `fill` spaces followed by
/// `tail`.
///
/// The task returns how many bytes of the body the connection took before it
/// ended. That tells a reply that was refused at the limit from one that was
/// read to its end and refused then.
async fn serve_long(
    status: u16,
    fill: usize,
    tail: &'static str,
) -> (String, tokio::task::JoinHandle<usize>) {
    init_tls();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let sent = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        let mut chunk = [0u8; 4096];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut chunk).await.unwrap();
            if n == 0 {
                return 0;
            }
            head.extend_from_slice(&chunk[..n]);
        }
        let reply = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            fill + tail.len()
        );
        sock.write_all(reply.as_bytes()).await.unwrap();
        let spaces = vec![b' '; 64 * 1024];
        let mut sent = 0;
        while sent < fill {
            let piece = &spaces[..spaces.len().min(fill - sent)];
            if sock.write_all(piece).await.is_err() {
                return sent;
            }
            sent += piece.len();
        }
        if sock.write_all(tail.as_bytes()).await.is_ok() {
            sent += tail.len();
        }
        sent
    });
    (format!("http://127.0.0.1:{}", addr.port()), sent)
}

#[tokio::test]
async fn a_reply_of_exactly_the_limit_is_read() {
    let (base, _) = serve_long(200, MAX_REPLY_BYTES - WHOAMI.len(), WHOAMI).await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let whoami = client.whoami().await.unwrap();
    assert_eq!(whoami.network.display_name, "Signal");
}

#[tokio::test]
async fn a_reply_one_byte_over_the_limit_is_refused() {
    let (base, _) = serve_long(200, MAX_REPLY_BYTES - WHOAMI.len() + 1, WHOAMI).await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let err = client.whoami().await.unwrap_err();
    assert!(matches!(err, Error::Decode(_)), "{err:?}");
    assert!(err.to_string().contains("longer than"), "{err}");
}

#[tokio::test]
async fn a_long_reply_is_not_read_to_its_end() {
    let (base, sent) = serve_long(200, 4 * MAX_REPLY_BYTES, WHOAMI).await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let err = client.whoami().await.unwrap_err();
    assert!(matches!(err, Error::Decode(_)), "{err:?}");
    // The server offered four times the limit. What it got to send is the
    // limit and what was on its way when the reading stopped.
    let sent = sent.await.unwrap();
    assert!(sent < 2 * MAX_REPLY_BYTES, "the server sent {sent} bytes");
}

#[tokio::test]
async fn a_long_error_reply_keeps_its_status_and_is_not_read_to_its_end() {
    let (base, sent) = serve_long(502, 4 * MAX_REPLY_BYTES, WHOAMI).await;
    let client = ProvisioningClient::new(http_client(), &base, alice(), "tok").unwrap();

    let err = client.whoami().await.unwrap_err();
    assert!(matches!(err, Error::Api(_)), "{err:?}");
    assert_eq!(err.status(), Some(502));
    assert_eq!(err.errcode(), None);
    let sent = sent.await.unwrap();
    assert!(sent < 2 * MAX_REPLY_BYTES, "the server sent {sent} bytes");
}
