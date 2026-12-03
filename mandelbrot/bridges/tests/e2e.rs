//! Live test of the provisioning client against the e2e stack in
//! `tests/e2e/bridges/` (Synapse + the mautrix-go bridgev2 dummy bridge).
//!
//! Built only with the `e2e` feature, since it needs the stack. Run it
//! with `tests/e2e/bridges/run.sh`, or by hand with the stack up:
//! `cargo test --manifest-path mandelbrot/bridges/Cargo.toml --features e2e --test e2e`.
//!
//! `BRIDGES_E2E_HS` (default `http://127.0.0.1:8018`) is Synapse and
//! `BRIDGES_E2E_BRIDGE` (default `http://127.0.0.1:29319`) the bridge.

#![cfg(feature = "e2e")]

use std::{collections::BTreeMap, env};

use mandelbrot_bridges::provisioning::{LoginStepType, ProvisioningClient, http_client};
use ruma::UserId;
use serde_json::{Value, json};

fn var(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_owned())
}

/// Registers a fresh user and returns its ID and an OpenID token for it.
async fn register_with_openid(hs: &str) -> (String, String) {
    let http = reqwest::Client::new();
    let username = format!(
        "e2e{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    let reg: Value = http
        .post(format!("{hs}/_matrix/client/v3/register"))
        .json(&json!({
            "username": username,
            "password": "e2e-password-not-secret",
            "auth": {"type": "m.login.dummy"},
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .expect("register on the e2e Synapse")
        .json()
        .await
        .unwrap();
    let user_id = reg["user_id"].as_str().unwrap().to_owned();
    let access = reg["access_token"].as_str().unwrap();
    let openid: Value = http
        .post(format!("{hs}/_matrix/client/v3/user/{user_id}/openid/request_token"))
        .bearer_auth(access)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .expect("openid request_token")
        .json()
        .await
        .unwrap();
    (user_id, openid["access_token"].as_str().unwrap().to_owned())
}

fn form(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[tokio::test]
async fn dummy_bridge_provisioning_round_trip() {
    let hs = var("BRIDGES_E2E_HS", "http://127.0.0.1:8018");
    let bridge = var("BRIDGES_E2E_BRIDGE", "http://127.0.0.1:29319");

    let (user_id, openid) = register_with_openid(&hs).await;
    let uid = UserId::parse(&user_id).unwrap();
    let client = ProvisioningClient::new(http_client(), &bridge, &uid, openid).unwrap();

    // whoami: the bridge names itself and offers the flows we use; no logins yet.
    let whoami = client.whoami().await.expect("whoami with OpenID auth");
    assert_eq!(whoami.network.network_id, "dummy");
    assert!(whoami.logins.is_empty(), "fresh user has no logins");
    let flows: Vec<_> = whoami.login_flows.iter().map(|f| f.id.as_str()).collect();
    assert!(flows.contains(&"password"), "flows: {flows:?}");
    assert!(flows.contains(&"displayandwait"), "flows: {flows:?}");

    // user_input login.
    let step = client.start_login("password", None).await.unwrap();
    assert_eq!(step.kind, LoginStepType::UserInput);
    let fields = &step.user_input.as_ref().expect("user_input params").fields;
    assert!(fields.iter().any(|f| f.id == "username"));
    assert!(fields.iter().any(|f| f.id == "password"));
    let done = client
        .submit_step(&step, &form(&[("username", "pwuser"), ("password", "hunter2")]))
        .await
        .unwrap();
    assert_eq!(done.kind, LoginStepType::Complete);
    assert_eq!(
        done.complete.and_then(|c| c.user_login_id).as_deref(),
        Some("pwuser")
    );

    // display_and_wait login: a code to show, then wait until the stub
    // "scans" it.
    let step = client.start_login("displayandwait", None).await.unwrap();
    assert_eq!(step.kind, LoginStepType::DisplayAndWait);
    let shown = step.display_and_wait.as_ref().expect("display_and_wait params");
    assert!(shown.data.as_deref().is_some_and(|c| !c.is_empty()));
    let done = client.wait_step(&step).await.unwrap();
    assert_eq!(done.kind, LoginStepType::Complete);
    assert_eq!(
        done.complete.and_then(|c| c.user_login_id).as_deref(),
        Some("dawuser")
    );

    let mut logins = client.logins().await.unwrap();
    logins.sort();
    assert_eq!(logins, ["dawuser", "pwuser"]);

    // contacts and create_dm on the first login.
    let contacts = client.contacts(Some("pwuser")).await.unwrap();
    let mut ids: Vec<_> = contacts.iter().map(|c| c.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["alice", "bob"]);
    assert!(contacts.iter().all(|c| c.mxid.is_some()));

    let dm = client.create_dm("alice", Some("pwuser")).await.unwrap();
    assert!(dm.dm_room_id.is_some(), "create_dm returned no room: {dm:?}");

    // logout both; the bridge forgets them.
    client.logout("pwuser").await.unwrap();
    client.logout("dawuser").await.unwrap();
    assert_eq!(client.logins().await.unwrap(), Vec::<String>::new(), "no logins yet");
}
