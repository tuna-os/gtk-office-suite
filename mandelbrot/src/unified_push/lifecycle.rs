//! The life of the registration of a session: enabled, kept up to date while
//! the application runs, and removed.

use std::{cell::RefCell, collections::HashSet, path::Path, time::Duration};

use futures_util::future::join_all;
use gtk::{gio, glib};
use matrix_sdk::Client;
use rand::distr::{Alphanumeric, SampleString};
use ruma::api::client::push::PusherIds;
use tracing::warn;
use url::Url;

use super::{FILE_NAME, Registration, Registrations, notify, setup};
use crate::spawn_tokio;

/// The length of a registration token.
const TOKEN_LENGTH: usize = 32;
/// How long disabling waits for the homeserver, so that it never blocks a
/// logout.
const DELETE_TIMEOUT: Duration = Duration::from_secs(10);

/// Why push could not be enabled.
#[derive(Debug, thiserror::Error)]
pub(crate) enum EnableError {
    #[error("the gateway is not an https URL")]
    Gateway,
    #[error("the registration could not be saved")]
    Storage,
    #[error("the distributor refused: {0}")]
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
    let mut registration = Registration {
        token: token.clone(),
        session_id: session_id.to_owned(),
        file: Some(data_dir.join(FILE_NAME)),
        distributor: distributor.to_owned(),
        gateway: gateway.into(),
        ..Default::default()
    };
    // The pushers that could not be deleted are still to be deleted. No
    // `await` from here until the registration is in the map.
    let old = registrations.borrow().of_session(session_id);
    if let Some(old) = &old {
        registration.pushers.clone_from(&old.pushers);
    }
    // Over the old file, which stays if this fails.
    registration.save().map_err(|_| EnableError::Storage)?;
    if let Some(old) = old {
        registrations.borrow_mut().by_token.remove(&old.token);
        // Enabled again while the old pushers were being deleted.
        if !old.disabled {
            unregister(Some(connection), &old.distributor, &old.token);
        }
    }
    // Known before we register: the endpoint may come before the reply.
    registrations
        .borrow_mut()
        .by_token
        .insert(token.clone(), registration);

    let result = register(connection, distributor, &token).await;
    if result.is_err() {
        // The distributor may have completed it, and the pusher may be set.
        // Not by session: it may have been enabled again meanwhile.
        let disabled = turn_off(Some(connection), registrations, &token);
        if disabled {
            delete_pushers(registrations, client, session_id).await;
        }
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

/// Register again every enabled registration, as the specification asks at each
/// start: the distributor answers with the endpoint. The pushers that are left
/// to delete are tried again.
pub(crate) async fn register_all(
    connection: &gio::DBusConnection,
    registrations: &RefCell<Registrations>,
) {
    let saved: Vec<_> = registrations.borrow().by_token.values().cloned().collect();
    for registration in &saved {
        if registration.stale_pushers().next().is_some() {
            notify(registrations, registration.session_id.clone());
        }
    }
    // Together: a distributor that does not answer holds up no other.
    join_all(saved.into_iter().map(|registration| async move {
        // It may have been turned off meanwhile.
        let token = &registration.token;
        if registrations.borrow().session_id(token).is_none() {
            return;
        }
        if let Err(reason) = register(connection, &registration.distributor, token).await {
            warn!(
                session = registration.session_id,
                "Could not register for push: {reason}"
            );
        }
    }))
    .await;
}

/// Make the pushers of the session match its registration: delete those that
/// should not be there, then set the one of its endpoint. What fails stays
/// saved, to be tried again.
pub(crate) async fn sync_pusher(
    registrations: &RefCell<Registrations>,
    client: &Client,
    session_id: &str,
) {
    let lock = registrations.borrow_mut().lock(session_id);
    let _guard = lock.lock().await;
    // Each is tried once.
    let mut deleted = HashSet::new();
    let mut set = None;
    // Again after each request: the registration may have changed meanwhile.
    loop {
        let Some(registration) = registrations.borrow().of_session(session_id) else {
            return;
        };
        let stale = registration
            .stale_pushers()
            .find(|key| !deleted.contains(*key))
            .cloned();
        if let Some(key) = stale {
            deleted.insert(key.clone());
            if delete_pusher(client, key.clone()).await {
                registrations
                    .borrow_mut()
                    .update(session_id, |r| r.pushers.retain(|k| *k != key));
            }
            continue;
        }
        let Some(endpoint) = registration.target().map(str::to_owned) else {
            return;
        };
        if set.as_ref() == Some(&endpoint) {
            return;
        }
        let Ok(Some(gateway)) = setup::gateway_url(&registration.gateway) else {
            return;
        };
        registrations.borrow_mut().update(session_id, |r| {
            if !r.pushers.contains(&endpoint) {
                r.pushers.push(endpoint.clone());
            }
        });
        set_pusher(client, &gateway, endpoint.clone(), session_id).await;

        // Logged out while the pusher was being set.
        if registrations.borrow().of_session(session_id).is_none() {
            delete_pusher(client, endpoint).await;
            return;
        }
        set = Some(endpoint);
    }
}

async fn set_pusher(client: &Client, gateway: &Url, endpoint: String, session_id: &str) {
    let language = glib::language_names()
        .first()
        .and_then(|name| name.split(['_', '.', '@']).next().map(str::to_owned))
        .filter(|language| language != "C")
        .unwrap_or_else(|| "en".to_owned());
    let pusher = setup::pusher(
        gateway,
        endpoint,
        crate::APP_ID.to_owned(),
        glib::host_name().into(),
        language,
    );
    let client = client.clone();
    let handle = spawn_tokio!(async move { client.pusher().set(pusher, false).await });
    if handle.await.expect("task was not aborted").is_err() {
        // The error could repeat the push key.
        warn!(session = session_id, "Could not set the pusher");
    }
}

/// Delete the pusher with this push key, and return whether it was done.
async fn delete_pusher(client: &Client, endpoint: String) -> bool {
    let ids = PusherIds::new(endpoint, crate::APP_ID.to_owned());
    let client = client.clone();
    let handle = spawn_tokio!(async move { client.pusher().delete(ids).await });
    let deleted = handle.await.expect("task was not aborted").is_ok();
    if !deleted {
        warn!("Could not delete the pusher");
    }
    deleted
}

/// [`sync_pusher()`] for a registration that was turned off, without waiting
/// long for the homeserver.
async fn delete_pushers(registrations: &RefCell<Registrations>, client: &Client, session_id: &str) {
    let delete = sync_pusher(registrations, client, session_id);
    if glib::future_with_timeout(DELETE_TIMEOUT, delete)
        .await
        .is_err()
    {
        warn!("Timed out while deleting the pusher");
    }
}

/// Turn push off for `token` and tell its distributor. Returns whether it was
/// on.
fn turn_off(
    connection: Option<&gio::DBusConnection>,
    registrations: &RefCell<Registrations>,
    token: &str,
) -> bool {
    let Some(registration) = registrations.borrow_mut().disable(token) else {
        return false;
    };
    unregister(connection, &registration.distributor, token);
    true
}

fn unregister(connection: Option<&gio::DBusConnection>, distributor: &str, token: &str) {
    if let Some(connection) = connection
        && let Err(error) = setup::unregister(connection, distributor, token)
    {
        warn!("Could not unregister from the distributor: {error}");
    }
}

/// Remove the saved registration of a session and tell its distributor, without
/// a request to the homeserver: for a session that is already logged out.
pub(crate) fn forget(
    connection: Option<&gio::DBusConnection>,
    registrations: &RefCell<Registrations>,
    session_id: &str,
) {
    let Some(registration) = registrations.borrow().of_session(session_id) else {
        return;
    };
    turn_off(connection, registrations, &registration.token);
    registrations.borrow_mut().remove(&registration.token);
}

/// Disable push for a session, while its access token is still valid. A
/// failure is only logged, and the pusher is deleted later.
pub(crate) async fn disable(
    connection: Option<&gio::DBusConnection>,
    registrations: &RefCell<Registrations>,
    client: &Client,
    session_id: &str,
) {
    let Some(registration) = registrations.borrow().of_session(session_id) else {
        return;
    };
    turn_off(connection, registrations, &registration.token);
    delete_pushers(registrations, client, session_id).await;
}
