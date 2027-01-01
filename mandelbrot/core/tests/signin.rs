//! Signing in through a homeserver that hands it to Matrix Authentication
//! Service. Only built when asked for:
//!
//! ```sh
//! MB_TEST_MAS=http://127.0.0.1:18492 MB_TEST_SSO=http://127.0.0.1:18494 \
//!     MB_TEST_PASSWORD=... MB_TEST_USER=wren MB_TEST_QR_USER=new \
//!     cargo test -p mandelbrot-core --features live-tests --test signin
//! ```
//!
//! `MB_TEST_SSO` is the same server without its OAuth 2.0 metadata, so that
//! single sign-on is used. `MB_TEST_QR_USER` must never have signed in with
//! encryption before. `python3` plays the person in the browser.

use std::{
    env,
    process::Command as Process,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use mandelbrot_core::{Command, Engine, Event, LoginStep, Paths, SecretStore, SessionState, Trust};
use matrix_sdk::{
    Client,
    authentication::oauth::qrcode::{GrantLoginProgress, QrCodeData, QrProgress},
    encryption::EncryptionSettings,
};

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

fn start(dir: &tempfile::TempDir) -> (Engine, Receiver<Event>) {
    let paths = Paths {
        data: dir.path().join("data"),
        cache: dir.path().join("cache"),
        secrets: SecretStore::PlainFile,
    };
    let (sender, events) = channel();
    let engine = Engine::start(paths, move |event| {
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

fn approve(url: &str, user: &str, code: &str) {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/approve.py");
    let status = Process::new("python3")
        .args(["-I", script, url, user, &var("MB_TEST_PASSWORD"), code])
        .status()
        .expect("python3 runs");
    assert!(status.success(), "the browser did not get through");
}

#[track_caller]
fn logged_in(events: &Receiver<Event>) {
    until(events, |e| match e {
        Event::Session(SessionState::LoggedIn { .. }) => Some(()),
        Event::Session(SessionState::LoggedOut) => panic!("the login failed"),
        _ => None,
    });
}

/// Signs in through the browser, restarts, and signs out.
fn through_the_browser(homeserver: &str, expect: &str) {
    let dir = tempfile::tempdir().unwrap();
    let (engine, events) = start(&dir);
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedOut)).then_some(())
    });
    engine.send(Command::LoginInBrowser {
        homeserver: homeserver.into(),
    });
    let url = until(&events, |e| match e {
        Event::Login(LoginStep::Browser(url)) => Some(url),
        _ => None,
    });
    assert!(url.contains(expect), "{url}");
    approve(&url, &var("MB_TEST_USER"), "");
    logged_in(&events);
    drop(engine);

    let (engine, events) = start(&dir);
    logged_in(&events);
    until(&events, |e| matches!(e, Event::Online(true)).then_some(()));
    engine.send(Command::Logout);
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedOut)).then_some(())
    });
    assert!(!dir.path().join("data/session.json").exists());
}

#[test]
fn oauth_in_the_browser() {
    through_the_browser(&var("MB_TEST_MAS"), "code_challenge");
}

#[test]
fn single_sign_on_in_the_browser() {
    through_the_browser(&var("MB_TEST_SSO"), "sso/redirect");
}

#[test]
fn a_login_can_be_given_up() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, events) = start(&dir);
    engine.send(Command::LoginInBrowser {
        homeserver: var("MB_TEST_MAS"),
    });
    until(&events, |e| {
        matches!(e, Event::Login(LoginStep::Browser(_))).then_some(())
    });
    engine.send(Command::CancelLogin);
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedOut)).then_some(())
    });
    assert!(!dir.path().join("data/session.json").exists());
    assert!(!dir.path().join("data/matrix-store").exists());
}

/// A signed-in device scans the code this one shows (MSC4108).
#[test]
fn a_qr_code_signs_in_and_verifies() {
    let homeserver = var("MB_TEST_MAS");
    let user = var("MB_TEST_QR_USER");
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // Done by `Engine::start`, but this client comes first.
    let _ = rustls::crypto::ring::default_provider().install_default();
    // The device that is already signed in, as another client would be.
    let old = runtime.block_on(async {
        let client = Client::builder()
            .homeserver_url(&homeserver)
            .with_encryption_settings(EncryptionSettings {
                auto_enable_cross_signing: true,
                ..Default::default()
            })
            .build()
            .await
            .unwrap();
        client
            .matrix_auth()
            .login_username(&user, &var("MB_TEST_PASSWORD"))
            .await
            .unwrap();
        client
            .encryption()
            .wait_for_e2ee_initialization_tasks()
            .await;
        client.sync_once(Default::default()).await.unwrap();
        client
    });

    let (engine, events) = start(&dir);
    engine.send(Command::LoginWithQrCode {
        homeserver: homeserver.clone(),
    });
    let code = until(&events, |e| match e {
        Event::Login(LoginStep::QrCode(bytes)) => Some(bytes),
        _ => None,
    });

    let (check_code, mut wanted) = tokio::sync::mpsc::unbounded_channel::<u8>();
    // The code the new device shows, typed in on the homeserver's page.
    let (user_code, shown) = tokio::sync::oneshot::channel::<String>();
    let granting = runtime.spawn({
        let user = user.clone();
        async move {
            let data = QrCodeData::from_bytes(&code).expect("a Matrix QR code");
            let oauth = old.oauth();
            let grant = oauth.grant_login_with_qr_code().scan(&data);
            let mut progress = grant.subscribe_to_progress();
            let steps = tokio::spawn(async move {
                let mut shown = Some(shown);
                while let Some(state) = progress.next().await {
                    match state {
                        GrantLoginProgress::EstablishingSecureChannel(QrProgress {
                            check_code: digits,
                        }) => {
                            let _ = check_code.send(digits);
                        }
                        GrantLoginProgress::WaitingForAuth {
                            verification_uri,
                            continuation_sender,
                        } => {
                            let (url, user) = (verification_uri.to_string(), user.clone());
                            let code = shown.take().expect("asked once").await.unwrap();
                            tokio::task::spawn_blocking(move || approve(&url, &user, &code))
                                .await
                                .unwrap();
                            continuation_sender.confirm().await.unwrap();
                        }
                        _ => {}
                    }
                }
            });
            grant.await.expect("the grant succeeds");
            steps.abort();
        }
    });

    let digits = runtime.block_on(wanted.recv()).expect("a check code");
    until(&events, |e| {
        matches!(e, Event::Login(LoginStep::CheckCode)).then_some(())
    });
    engine.send(Command::CheckCode(digits));
    let code = until(&events, |e| match e {
        Event::Login(LoginStep::Confirm(code)) => Some(code),
        _ => None,
    });
    user_code.send(code).unwrap();
    logged_in(&events);
    // The other device hands over the keys with the login.
    until(&events, |e| {
        matches!(
            e,
            Event::Trust(Trust {
                verified: Some(true),
                ..
            })
        )
        .then_some(())
    });
    runtime.block_on(granting).unwrap();
    engine.send(Command::Logout);
    until(&events, |e| {
        matches!(e, Event::Session(SessionState::LoggedOut)).then_some(())
    });
}
