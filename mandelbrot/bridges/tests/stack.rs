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
