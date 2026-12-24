//! Handing a Matrix room link to Mandelbrot, the suite's Matrix client, for
//! **Join Meeting** (#3283). Fork-only code.
//!
//! The link goes to Mandelbrot's `start-call` action, over
//! `org.freedesktop.Application.ActivateAction`, which starts Mandelbrot when
//! it is installed but not running. The action only shows the room's call
//! screen: joining, the camera and the microphone stay the person's choice
//! there. Inside Flatpak the call needs `--talk-name=org.tunaos.mandelbrot`.

use adw::prelude::*;
use gtk::{gio, glib};

/// Mandelbrot's application id: its bus name, and its object path below.
const NAME: &str = "org.tunaos.mandelbrot";
const PATH: &str = "/org/tunaos/mandelbrot";

/// Whether `link` is a `matrix:` URI or matrix.to link that names a room, and
/// not a user or a message.
pub(crate) fn is_room_link(link: &str) -> bool {
    let after = |prefix: &str| {
        link.get(..prefix.len())
            .filter(|start| start.eq_ignore_ascii_case(prefix))
            .map(|_| link[prefix.len()..].split('?').next().unwrap_or_default())
    };
    // An alias always names its server; the ID of a newer room does not.
    let alias = |id: &str| {
        id.split_once(':')
            .is_some_and(|(name, server)| !name.is_empty() && !server.is_empty())
    };
    if let Some(path) = after("matrix:") {
        return match path.split_once('/') {
            Some((_, id)) if id.contains('/') => false,
            Some(("r" | "room", id)) => alias(id),
            Some(("roomid", id)) => !id.is_empty(),
            _ => false,
        };
    }
    let Some(id) = after("https://matrix.to/#/") else {
        return false;
    };
    // Many clients write the sigil and the colon percent-encoded.
    let Some(id) = glib::Uri::unescape_string(id, None) else {
        return false;
    };
    if id.contains('/') {
        return false;
    }
    match id.split_at_checked(1) {
        Some(("#", rest)) => alias(rest),
        Some(("!", rest)) => !rest.is_empty(),
        _ => false,
    }
}

/// Show the call screen of the room `link` names in Mandelbrot, or open the
/// link as any other when Mandelbrot is not there.
pub(crate) fn show_call(link: &str, window: Option<&gtk::Window>) {
    let token = window.and_then(|w| {
        WidgetExt::display(w)
            .app_launch_context()
            .startup_notify_id(None::<&gio::AppInfo>, &[])
    });
    let args = activate_args(link, token.as_deref());
    let link = link.to_string();
    let window = window.map(|w| w.downgrade());
    glib::spawn_future_local(async move {
        let result = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => {
                bus.call_future(
                    Some(NAME),
                    PATH,
                    "org.freedesktop.Application",
                    "ActivateAction",
                    Some(&args),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
            }
            Err(e) => Err(e),
        };
        let Err(e) = result else { return };
        tracing::debug!("Mandelbrot did not take the call link: {e}");
        if !may_have_arrived(&e) {
            let window = window.and_then(|w| w.upgrade());
            open(&link, window.as_ref());
        }
    });
}

/// Open `link` in the desktop's app for it.
pub(crate) fn open(link: &str, window: Option<&gtk::Window>) {
    gtk::UriLauncher::new(link).launch(window, gio::Cancellable::NONE, |_| {});
}

/// The ActivateAction call's arguments (`(sava{sv})`): the action, the link
/// as its parameter, and the token that lets Mandelbrot's window take focus.
fn activate_args(link: &str, token: Option<&str>) -> glib::Variant {
    let platform = glib::VariantDict::new(None);
    if let Some(token) = token {
        platform.insert("activation-token", token);
        platform.insert("desktop-startup-id", token);
    }
    glib::Variant::tuple_from_iter([
        "start-call".to_variant(),
        glib::Variant::array_from_iter::<glib::Variant>([link.to_variant().to_variant()]),
        platform.end(),
    ])
}

/// Whether the call may have reached Mandelbrot although it failed: one that
/// is slow to answer still shows the call screen, and opening the link as
/// well would put the room's preview over it.
fn may_have_arrived(e: &glib::Error) -> bool {
    e.matches(gio::IOErrorEnum::TimedOut)
        || e.matches(gio::DBusError::NoReply)
        || e.matches(gio::DBusError::Timeout)
        || e.matches(gio::DBusError::TimedOut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_room_is_told_from_a_user_a_message_and_other_text() {
        for room in [
            "matrix:r/suite:example.org",
            "MATRIX:roomid/abc:example.org?via=example.org",
            "matrix:roomid/31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM",
            "https://matrix.to/#/#suite:example.org",
            "https://matrix.to/#/%23suite%3Aexample.org",
            "https://matrix.to/#/!abc:example.org?via=example.org",
        ] {
            assert!(is_room_link(room), "{room}");
        }
        for other in [
            "",
            "matrix:",
            "matrix:r/",
            "matrix:r/suite",
            "matrix:roomid/",
            "matrix:u/alice:example.org",
            "matrix:roomid/abc:example.org/e/event",
            "https://matrix.to/#/",
            "https://matrix.to/#/!",
            "https://matrix.to/#/@alice:example.org",
            "https://matrix.to/#/!abc:example.org/$event",
            "https://example.org/?u=https://matrix.to/#/!abc:example.org",
            "é",
        ] {
            assert!(!is_room_link(other), "{other}");
        }
    }

    #[test]
    fn the_call_names_start_call_with_the_link() {
        let link = "matrix:r/suite:example.org";
        let args = activate_args(link, Some("tok"));
        assert_eq!(args.type_().as_str(), "(sava{sv})");
        assert_eq!(args.child_value(0).str(), Some("start-call"));
        let params = args.child_value(1);
        assert_eq!(params.n_children(), 1);
        assert_eq!(
            params.child_value(0).as_variant().unwrap().str(),
            Some(link)
        );
        let platform = glib::VariantDict::new(Some(&args.child_value(2)));
        assert_eq!(
            platform
                .lookup::<String>("activation-token")
                .unwrap()
                .as_deref(),
            Some("tok")
        );
        assert_eq!(activate_args(link, None).child_value(2).n_children(), 0);
    }

    #[test]
    fn the_link_opens_as_before_unless_mandelbrot_may_have_it() {
        let error = |code| glib::Error::new(code, "");
        assert!(!may_have_arrived(&error(gio::DBusError::ServiceUnknown)));
        assert!(!may_have_arrived(&error(gio::DBusError::AccessDenied)));
        assert!(may_have_arrived(&error(gio::DBusError::NoReply)));
        assert!(may_have_arrived(&glib::Error::new(
            gio::IOErrorEnum::TimedOut,
            ""
        )));
    }
}
