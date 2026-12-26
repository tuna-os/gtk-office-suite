//! The life of the registration of a session: enabled, kept up to date while
//! the application runs, and removed.

use std::{cell::RefCell, path::Path, time::Duration};

use gtk::{gio, glib};
use matrix_sdk::Client;
use rand::distr::{Alphanumeric, SampleString};
use ruma::api::client::push::PusherIds;
use tracing::warn;

use super::{FILE_NAME, Registration, Registrations, setup};
use crate::spawn_tokio;

/// The length of a registration token.
const TOKEN_LENGTH: usize = 32;
/// How long disabling waits for the homeserver, so that it never blocks a
/// logout.
const DELETE_TIMEOUT: Duration = Duration::from_secs(10);

/// Why push could not be enabled.
#[derive(Debug)]
// Only the tests read this until there is a UI (#3175).
#[allow(dead_code)]
pub(crate) enum EnableError {
    /// The gateway is not an `https` URL.
    Gateway,
    /// The registration could not be saved.
    Storage,
    /// The distributor refused, for this reason.
    Distributor(String),
}

/// Enable push for a session, whose data is in `data_dir`. The pusher is set
/// once the distributor sends the endpoint.
// Only the tests call this until there is a UI to turn push on (#3175).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn enable(
    connection: &gio::DBusConnection,
    registrations: &RefCell<Registrations>,
    client: &Client,
    session_id: &str,
    data_dir: &Path,
    distributor: &str,
    gateway: &str,
) -> Result<(), EnableError> {
    let Ok(Some(gateway)) = setup::gateway_url(gateway) else {
        return Err(EnableError::Gateway);
    };
    disable(Some(connection), registrations, client, session_id).await;

    let token = Alphanumeric.sample_string(&mut rand::rng(), TOKEN_LENGTH);
    let registration = Registration {
        token: token.clone(),
        session_id: session_id.to_owned(),
        file: Some(data_dir.join(FILE_NAME)),
        distributor: distributor.to_owned(),
        gateway: gateway.into(),
        ..Default::default()
    };
    registration.save().map_err(|_| EnableError::Storage)?;
    // Known before we register: the endpoint may come before the reply.
    registrations
        .borrow_mut()
        .by_token
        .insert(token.clone(), registration);

    let result = register(connection, distributor, &token).await;
    if result.is_err() {
        registrations.borrow_mut().remove(&token);
    }
    result.map_err(EnableError::Distributor)
}

async fn register(
    connection: &gio::DBusConnection,
    distributor: &str,
    token: &str,
) -> Result<(), String> {
    let app_id = crate::APP_ID;
    setup::register(connection, distributor, app_id, token, crate::APP_NAME).await
}

/// Register again every saved registration, as the specification asks at each
/// start. The distributor answers with the endpoint.
pub(crate) async fn register_all(
    connection: &gio::DBusConnection,
    registrations: &RefCell<Registrations>,
) {
    let saved: Vec<_> = registrations.borrow().by_token.values().cloned().collect();
    for registration in saved {
        let result = register(connection, &registration.distributor, &registration.token).await;
        if let Err(reason) = result {
            warn!(
                session = registration.session_id,
                "Could not register for push: {reason}"
            );
        }
    }
}

/// Set the pusher of the session for its saved endpoint, if it has one.
pub(crate) async fn sync_pusher(
    registrations: &RefCell<Registrations>,
    client: &Client,
    session_id: &str,
) {
    let lock = registrations.borrow().lock.clone();
    let _guard = lock.lock().await;
    let Some(registration) = registrations.borrow().of_session(session_id) else {
        return;
    };
    let (Some(endpoint), Ok(Some(gateway))) = (
        registration.endpoint,
        setup::gateway_url(&registration.gateway),
    ) else {
        return;
    };

    registrations
        .borrow_mut()
        .set_pusher(&registration.token, endpoint.clone());
    if let Some(old) = registration.pusher
        && old != endpoint
    {
        delete_pusher(client, old).await;
    }

    let language = glib::language_names()
        .first()
        .and_then(|name| name.split(['_', '.', '@']).next().map(str::to_owned))
        .filter(|language| language != "C")
        .unwrap_or_else(|| "en".to_owned());
    let pusher = setup::pusher(
        &gateway,
        endpoint.clone(),
        crate::APP_ID.to_owned(),
        glib::host_name().into(),
        language,
    );
    let pusher_client = client.clone();
    let handle = spawn_tokio!(async move { pusher_client.pusher().set(pusher, false).await });
    if handle.await.expect("task was not aborted").is_err() {
        // The error could repeat the push key.
        warn!(session = session_id, "Could not set the pusher");
    }

    // Disabled while the pusher was being set.
    if registrations
        .borrow()
        .session_id(&registration.token)
        .is_none()
    {
        delete_pusher(client, endpoint).await;
    }
}

async fn delete_pusher(client: &Client, endpoint: String) {
    let ids = PusherIds::new(endpoint, crate::APP_ID.to_owned());
    let client = client.clone();
    let handle = spawn_tokio!(async move { client.pusher().delete(ids).await });
    if handle.await.expect("task was not aborted").is_err() {
        warn!("Could not delete the pusher");
    }
}

/// Delete the pusher of a registration that is already removed.
pub(crate) async fn delete_pusher_of(
    registrations: &RefCell<Registrations>,
    client: &Client,
    registration: Registration,
) {
    let Some(endpoint) = registration.pusher else {
        return;
    };
    let lock = registrations.borrow().lock.clone();
    let delete = async {
        let _guard = lock.lock().await;
        delete_pusher(client, endpoint).await;
    };
    if glib::future_with_timeout(DELETE_TIMEOUT, delete)
        .await
        .is_err()
    {
        warn!("Timed out while deleting the pusher");
    }
}

/// Remove the saved registration of a session and tell its distributor, without
/// a request to the homeserver: for a session that is already logged out.
pub(crate) fn forget(
    connection: Option<&gio::DBusConnection>,
    registrations: &RefCell<Registrations>,
    session_id: &str,
) -> Option<Registration> {
    let token = registrations.borrow().of_session(session_id)?.token;
    let registration = registrations.borrow_mut().remove(&token)?;
    if let Some(connection) = connection
        && let Err(error) = setup::unregister(connection, &registration.distributor, &token)
    {
        warn!("Could not unregister from the distributor: {error}");
    }
    Some(registration)
}

/// Disable push for a session, while its access token is still valid. A
/// failure is only logged.
pub(crate) async fn disable(
    connection: Option<&gio::DBusConnection>,
    registrations: &RefCell<Registrations>,
    client: &Client,
    session_id: &str,
) {
    if let Some(registration) = forget(connection, registrations, session_id) {
        delete_pusher_of(registrations, client, registration).await;
    }
}
