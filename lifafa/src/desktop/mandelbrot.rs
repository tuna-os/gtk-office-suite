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
    call_target(link).is_some()
}

/// What to hand Mandelbrot for the room `link` names, or `None` when it names
/// none. That is the link with only the room and the servers to reach it by:
/// Mandelbrot refuses a link with any argument it does not know, such as the
/// `web-instance` that matrix.to adds, and a refusal would not come back here.
fn call_target(link: &str) -> Option<String> {
    let after = |prefix: &str| {
        link.get(..prefix.len())
            .filter(|start| start.eq_ignore_ascii_case(prefix))
            .map(|_| &link[prefix.len()..])
    };
    let (rest, matrix_to) = match after("matrix:") {
        Some(rest) => (rest, false),
        None => (after("https://matrix.to/#/")?, true),
    };
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.strip_suffix('/').unwrap_or(path);

    let (base, is_alias, id) = if matrix_to {
        // Many clients write the sigil and the colon percent-encoded.
        let id = unescape(path)?;
        let is_alias = id.starts_with('#');
        let id = id.strip_prefix(['#', '!'])?.to_string();
        ("https://matrix.to/#/", is_alias, id)
    } else {
        let (kind, id) = path.split_once('/')?;
        let is_alias = match kind {
            "r" | "room" => true,
            "roomid" => false,
            _ => return None,
        };
        // In a URI, `#` ends the path.
        if id.contains('#') {
            return None;
        }
        ("matrix:", is_alias, unescape(id)?)
    };
    let valid = if is_alias {
        // An alias always names its server; the ID of a newer room does not.
        id.split_once(':')
            .is_some_and(|(name, server)| !name.is_empty() && is_server_name(server))
    } else {
        !id.is_empty()
    };
    // A second part is a message in the room. An identifier has at most 255
    // bytes, with the sigil that `id` is without.
    if !valid
        || id.len() > 254
        || id.contains(|c: char| c == '/' || c.is_whitespace() || c.is_control())
    {
        return None;
    }

    let mut target = format!("{base}{path}");
    let servers = query.split('&').filter(|argument| {
        argument
            .strip_prefix("via=")
            .and_then(unescape)
            .is_some_and(|server| is_server_name(&server))
    });
    for (i, server) in servers.enumerate() {
        target.push(if i == 0 { '?' } else { '&' });
        target.push_str(server);
    }
    Some(target)
}

/// `text` percent-decoded, or `None` when that is not text.
fn unescape(text: &str) -> Option<String> {
    let bytes = glib::Uri::unescape_bytes(text, None).ok()?;
    String::from_utf8(bytes.to_vec()).ok()
}

/// Whether `name` is a Matrix server name: a host name or address, and
/// perhaps a port.
fn is_server_name(name: &str) -> bool {
    let (host, port) = match name.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        Some((address, port)) => {
            if address.parse::<std::net::Ipv6Addr>().is_err() {
                return false;
            }
            (address, port)
        }
        None => {
            let (host, port) = name.split_at(name.find(':').unwrap_or(name.len()));
            if !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
            {
                return false;
            }
            (host, port)
        }
    };
    !host.is_empty()
        && host.len() <= 255
        && (port.is_empty()
            || port
                .strip_prefix(':')
                .is_some_and(|p| !p.starts_with('+') && p.parse::<u16>().is_ok()))
}

/// Show the call screen of the room `link` names in Mandelbrot, or open the
/// link as any other when Mandelbrot is not there.
pub(crate) fn show_call(link: &str, window: Option<&gtk::Window>) {
    let token = window.and_then(|w| {
        WidgetExt::display(w)
            .app_launch_context()
            .startup_notify_id(None::<&gio::AppInfo>, &[])
    });
    let target = call_target(link);
    let args = activate_args(target.as_deref().unwrap_or(link), token.as_deref());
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
            "matrix:r/suite:example.org/",
            "matrix:r/suite%3Aexample.org",
            "https://matrix.to/#/!abc:example.org/",
            "https://matrix.to/#/!abc:example.org/?via=example.org",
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
            // Mandelbrot refuses these.
            "matrix:r/suite:exa_mple.org",
            "https://matrix.to/#/#suite:example.org:port",
            "https://matrix.to/#/!%ff",
            "https://matrix.to/#/!abc%00",
            "https://matrix.to/#/%40alice%3Aexample.org",
            "https://matrix.to/#/!abc:example.org/$event/",
            "matrix:roomid/#abc",
        ] {
            assert!(!is_room_link(other), "{other}");
        }
    }

    #[test]
    fn mandelbrot_gets_only_the_room_and_its_servers() {
        for (link, target) in [
            (
                "https://matrix.to/#/#suite:example.org?web-instance[element.io]=app.element.io",
                "https://matrix.to/#/#suite:example.org",
            ),
            (
                "https://matrix.to/#/!abc:example.org/?via=a.org&x=1&via=[::1]:8448&via=b_c&via=c.org:+1",
                "https://matrix.to/#/!abc:example.org?via=a.org&via=[::1]:8448",
            ),
            (
                "https://matrix.to/#/%23suite%3Aexample.org?via=a.org?via=b.org",
                "https://matrix.to/#/%23suite%3Aexample.org",
            ),
            (
                "MATRIX:roomid/abc:example.org/?action=join&via=a.org%3A8448",
                "matrix:roomid/abc:example.org?via=a.org%3A8448",
            ),
            ("matrix:r/suite:example.org?", "matrix:r/suite:example.org"),
        ] {
            assert_eq!(call_target(link).as_deref(), Some(target), "{link}");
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
