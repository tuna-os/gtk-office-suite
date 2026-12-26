//! Turning push on and off: the calls to a distributor and the pusher to set
//! on the homeserver.

use gtk::{gio, glib, prelude::*};
use ruma::{
    api::client::push::{Pusher, PusherIds, PusherInit, PusherKind},
    push::{HttpPusherData, PushFormat},
};
use url::Url;

/// What the bus name of every distributor starts with.
const DISTRIBUTOR_PREFIX: &str = "org.unifiedpush.Distributor.";
/// The object path of a distributor, set by the specification.
pub(super) const DISTRIBUTOR_PATH: &str = "/org/unifiedpush/Distributor";
/// The interface of a distributor.
pub(super) const DISTRIBUTOR_INTERFACE: &str = "org.unifiedpush.Distributor1";

/// The gateway URL the user typed is not an `https` URL.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InvalidGateway;

/// The push gateway the user typed. There is no default: empty means that push
/// is off.
pub(crate) fn gateway_url(input: &str) -> Result<Option<Url>, InvalidGateway> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    Url::parse(input)
        .ok()
        .filter(|url| url.scheme() == "https")
        .map(Some)
        .ok_or(InvalidGateway)
}

/// Whether the user has selected a distributor and an HTTPS gateway.
pub(crate) fn can_enable_push(distributor: Option<&str>, gateway: &str) -> bool {
    distributor.is_some() && gateway_url(gateway).is_ok_and(|url| url.is_some())
}

/// The HTTP pusher that makes the homeserver send pushes to `endpoint` through
/// `gateway`, with event IDs only: never the content of a message.
pub(crate) fn pusher(
    gateway: &Url,
    endpoint: String,
    app_id: String,
    device_display_name: String,
    lang: String,
) -> Pusher {
    let mut data = HttpPusherData::new(gateway.to_string());
    data.format = Some(PushFormat::EventIdOnly);
    PusherInit {
        ids: PusherIds::new(endpoint, app_id),
        kind: PusherKind::Http(data),
        app_display_name: crate::APP_NAME.to_owned(),
        device_display_name,
        profile_tag: None,
        lang,
    }
    .into()
}

/// The bus names of the distributors that run or can be started.
pub(crate) async fn distributors(
    connection: &gio::DBusConnection,
) -> Result<Vec<String>, glib::Error> {
    let mut names = Vec::new();
    for method in ["ListNames", "ListActivatableNames"] {
        let reply = connection
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                None,
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await?;
        let listed = reply.get::<(Vec<String>,)>().unwrap_or_default().0;
        names.extend(
            listed
                .into_iter()
                .filter(|name| name.starts_with(DISTRIBUTOR_PREFIX)),
        );
    }
    names.sort();
    names.dedup();
    Ok(names)
}

/// Register `token` with `distributor` for the application `app_id`. The
/// endpoint arrives later, in a `NewEndpoint` call to the connector.
///
/// The error is the reason the registration failed.
pub(crate) async fn register(
    connection: &gio::DBusConnection,
    distributor: &str,
    app_id: &str,
    token: &str,
    description: &str,
) -> Result<(), String> {
    let reply = connection
        .call_future(
            Some(distributor),
            DISTRIBUTOR_PATH,
            DISTRIBUTOR_INTERFACE,
            "Register",
            Some(&(app_id, token, description).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .map_err(|error| error.to_string())?;

    match reply.get::<(String, String)>() {
        Some((result, _)) if result == "REGISTRATION_SUCCEEDED" => Ok(()),
        Some((_, reason)) => Err(reason),
        None => Err("unexpected reply".to_owned()),
    }
}

/// Tell `distributor` to forget `token`. It sends no reply.
pub(crate) fn unregister(
    connection: &gio::DBusConnection,
    distributor: &str,
    token: &str,
) -> Result<(), glib::Error> {
    let message = gio::DBusMessage::new_method_call(
        Some(distributor),
        DISTRIBUTOR_PATH,
        Some(DISTRIBUTOR_INTERFACE),
        "Unregister",
    );
    message.set_flags(gio::DBusMessageFlags::NO_REPLY_EXPECTED);
    message.set_body(&(token,).to_variant());
    connection.send_message(&message, gio::DBusSendMessageFlags::NONE)?;
    Ok(())
}
