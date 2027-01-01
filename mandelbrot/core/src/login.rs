//! Signing in: with a password, in the browser (OAuth 2.0 or single sign-on),
//! or by showing a QR code to a device that already is. Each ends with a saved
//! session.

use std::net::{Ipv4Addr, Ipv6Addr};

use futures_util::StreamExt;
use matrix_sdk::{
    Client,
    authentication::oauth::{
        ClientRegistrationData,
        qrcode::{GeneratedQrProgress, LoginProgress},
        registration::{ApplicationType, ClientMetadata, Localized, OAuthGrantType},
    },
    ruma::{api::client::session::get_login_types::v3::LoginType, serde::Raw},
    utils::local_server::{LocalServerBuilder, LocalServerResponse},
};
use rand::distr::{Alphanumeric, SampleString};
use tokio::sync::mpsc;
use tracing::warn;
use url::Url;

use crate::{
    Event, Paths, check_homeserver_url,
    engine::{Listener, Task, build_client},
    storage::{PublicSession, Secrets, StoredSession},
};

/// The name the homeserver's session list shows for this device.
const DEVICE_NAME: &str = "Mandelbrot (Rune preview)";
const HOMEPAGE: &str = "https://github.com/tuna-os/gtk-office-suite";
const LANDING_PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Mandelbrot</title>\
    <p>Signed in. You can close this page and go back to Mandelbrot.</p>";

/// How far a login that needs the user elsewhere has got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginStep {
    /// Open this address in a browser and sign in there.
    Browser(String),
    /// Show these bytes as a QR code, to scan with a signed-in device.
    QrCode(Vec<u8>),
    /// The other device shows a two-digit code: ask for it.
    CheckCode,
    /// Approve on the other device, which may show this code.
    Confirm(String),
}

/// A way of signing in.
pub(crate) enum Method {
    Password {
        username: String,
        password: String,
    },
    Browser,
    Qr {
        check_code: mpsc::UnboundedReceiver<u8>,
    },
}

/// Signs in and saves the session. Nothing is kept if it fails.
pub(crate) async fn run(
    paths: Paths,
    homeserver: String,
    method: Method,
    listener: Listener,
) -> Result<Client, String> {
    let result = sign_in(&paths, homeserver.trim(), method, &listener).await;
    if result.is_err() {
        clean_up(&paths).await;
    }
    result
}

/// Removes what a login that didn't finish left behind.
pub(crate) async fn clean_up(paths: &Paths) {
    if let Err(error) = paths.clear().await {
        warn!("Could not clean up after a login: {error}");
    }
}

async fn sign_in(
    paths: &Paths,
    homeserver: &str,
    method: Method,
    listener: &Listener,
) -> Result<Client, String> {
    let insecure = || "The homeserver must use HTTPS".to_owned();
    // Refuse before anything is requested over plain HTTP.
    if homeserver.contains("://") && !Url::parse(homeserver).is_ok_and(|u| check_homeserver_url(&u))
    {
        return Err(insecure());
    }
    paths
        .check_secret_store()
        .await
        .map_err(|e| e.to_string())?;
    // What is left of an earlier account can't be used by a new device.
    paths.clear().await.map_err(|e| e.to_string())?;
    let passphrase = Alphanumeric.sample_string(&mut rand::rng(), 32);

    let client = build_client(paths, homeserver, &passphrase).await?;
    // Discovery can lead to another URL than the one typed.
    if !check_homeserver_url(&client.homeserver()) {
        return Err(insecure());
    }

    match method {
        Method::Password { username, password } => {
            client
                .matrix_auth()
                .login_username(username.trim(), &password)
                .initial_device_display_name(DEVICE_NAME)
                .await
                .map_err(|error| format!("Could not sign in: {error}"))?;
        }
        Method::Browser => in_browser(&client, listener).await?,
        Method::Qr { check_code } => by_qr_code(&client, check_code, listener).await?,
    }

    let (meta, tokens, client_id) = if let Some(session) = client.oauth().full_session() {
        let id = session.client_id.as_str().to_owned();
        (session.user.meta, session.user.tokens, Some(id))
    } else {
        let session = client
            .matrix_auth()
            .session()
            .ok_or("The server did not give a session")?;
        (session.meta, session.tokens, None)
    };
    paths
        .save(&StoredSession {
            public: PublicSession {
                homeserver: client.homeserver().to_string(),
                meta,
                client_id,
            },
            secrets: Secrets { passphrase, tokens },
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(client)
}

/// OAuth 2.0 where the homeserver has it, single sign-on where it doesn't.
async fn in_browser(client: &Client, listener: &Listener) -> Result<(), String> {
    let failed = |error: &dyn std::fmt::Display| format!("Could not sign in: {error}");
    let oauth = client.oauth();
    if oauth.server_metadata().await.is_ok() {
        let (redirect_uri, redirect) = LocalServerBuilder::new()
            .response(LocalServerResponse::Html(LANDING_PAGE.into()))
            .spawn()
            .await
            .map_err(|e| failed(&e))?;
        let authorization = oauth
            .login(redirect_uri, None, Some(registration()), None)
            .build()
            .await
            .map_err(|e| failed(&e))?;
        listener(Event::Login(LoginStep::Browser(
            authorization.url.to_string(),
        )));
        let query = redirect
            .await
            .ok_or("The browser did not come back with an answer")?;
        return oauth
            .finish_login(query.into())
            .await
            .map_err(|e| failed(&e));
    }

    let types = client
        .matrix_auth()
        .get_login_types()
        .await
        .map_err(|e| failed(&e))?;
    if !types.flows.iter().any(|f| matches!(f, LoginType::Sso(_))) {
        return Err("This homeserver has no sign-in in the browser; use your password".into());
    }
    let listener = listener.clone();
    client
        .matrix_auth()
        .login_sso(move |url| {
            listener(Event::Login(LoginStep::Browser(url)));
            async { Ok(()) }
        })
        .initial_device_display_name(DEVICE_NAME)
        .await
        .map_err(|e| failed(&e))?;
    Ok(())
}

/// Shows a code for a signed-in device to scan (MSC4108).
async fn by_qr_code(
    client: &Client,
    mut check_code: mpsc::UnboundedReceiver<u8>,
    listener: &Listener,
) -> Result<(), String> {
    let oauth = client.oauth();
    match oauth.check_qr_login_support().await {
        Ok(support) if support.can_generate() => {}
        Ok(_) => return Err("This homeserver can’t sign in with a QR code".into()),
        Err(error) => return Err(format!("Could not reach the homeserver: {error}")),
    }
    let registration = registration();
    let login = oauth.login_with_qr_code(Some(&registration)).generate();
    let mut progress = login.subscribe_to_progress();
    let shown = listener.clone();
    let _steps = Task::new(tokio::spawn(async move {
        while let Some(state) = progress.next().await {
            match state {
                LoginProgress::EstablishingSecureChannel(GeneratedQrProgress::QrReady(data)) => {
                    shown(Event::Login(LoginStep::QrCode(data.to_bytes())));
                }
                LoginProgress::EstablishingSecureChannel(GeneratedQrProgress::QrScanned(
                    sender,
                )) => {
                    shown(Event::Login(LoginStep::CheckCode));
                    if let Some(code) = check_code.recv().await
                        && sender.send(code).await.is_err()
                    {
                        warn!("The check code was not taken");
                    }
                }
                LoginProgress::WaitingForToken { user_code } => {
                    shown(Event::Login(LoginStep::Confirm(user_code)));
                }
                _ => {}
            }
        }
    }));
    login
        .await
        .map_err(|error| format!("Could not sign in with the QR code: {error}"))
}

/// How the app introduces itself to an OAuth 2.0 server.
fn registration() -> ClientRegistrationData {
    let url = |address: String| Url::parse(&address).expect("a fixed address");
    let mut metadata = ClientMetadata::new(
        ApplicationType::Native,
        vec![
            OAuthGrantType::AuthorizationCode {
                redirect_uris: vec![
                    url(format!("http://{}/", Ipv4Addr::LOCALHOST)),
                    url(format!("http://[{}]/", Ipv6Addr::LOCALHOST)),
                ],
            },
            // Needed to sign in with a QR code.
            OAuthGrantType::DeviceCode,
        ],
        Localized::new(url(HOMEPAGE.into()), None),
    );
    metadata.client_name = Some(Localized::new("Mandelbrot".to_owned(), None));
    Raw::new(&metadata)
        .expect("client metadata is plain data")
        .into()
}
