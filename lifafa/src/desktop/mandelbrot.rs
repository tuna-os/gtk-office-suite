//! Handing Matrix links and user IDs to Mandelbrot, the suite's Matrix
//! client, for **Join Meeting** (#3283) and **Message** on a contact (#3287).
//! Fork-only code.
//!
//! Actions go over `org.freedesktop.Application.ActivateAction`, which starts
//! Mandelbrot when it is installed but not running: `start-call` shows a
//! room's call screen (joining stays the person's choice), and `open-room`
//! selects an existing direct chat or opens the user's profile dialog so the
//! person chooses before creating one. Nothing is joined, sent or created
//! from here. Inside Flatpak the calls and bus check need
//! `--talk-name=org.tunaos.mandelbrot`.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
};

use adw::prelude::*;
use futures::future::{FutureExt, LocalBoxFuture, Shared};
use gtk::{gio, glib};

/// Mandelbrot's application id: its bus name, and its object path below.
const NAME: &str = "org.tunaos.mandelbrot";
const PATH: &str = "/org/tunaos/mandelbrot";

/// Whether Mandelbrot is listed among the session bus's running or startable
/// names (`ListNames` or `ListActivatableNames`).
fn mandelbrot_listed(names: &[String]) -> bool {
    names.iter().any(|name| name == NAME)
}

/// An answer that is looked up once and then shared.
#[derive(Default)]
struct Lookup {
    /// The answer, once the lookup is done.
    answer: Cell<Option<bool>>,
    /// The lookup, while it runs, for those who ask in the meantime.
    pending: RefCell<Option<Shared<LocalBoxFuture<'static, bool>>>>,
}

impl Lookup {
    /// The answer, if the lookup is done.
    fn known(&self) -> Option<bool> {
        self.answer.get()
    }

    /// The lookup to wait for. `start` is called only by the first caller;
    /// later callers get the same lookup.
    fn join(
        &self,
        start: impl FnOnce() -> LocalBoxFuture<'static, bool>,
    ) -> Shared<LocalBoxFuture<'static, bool>> {
        self.pending
            .borrow_mut()
            .get_or_insert_with(|| start().shared())
            .clone()
    }

    /// Keep the answer of a finished lookup.
    fn finish(&self, answer: bool) {
        self.answer.set(Some(answer));
        self.pending.take();
    }
}

thread_local! {
    static INSTALLED: Rc<Lookup> = Rc::default();
}

/// Whether Mandelbrot is installed, if that is already known.
pub(crate) fn installed_if_known() -> Option<bool> {
    INSTALLED.with(|lookup| lookup.known())
}

/// Whether Mandelbrot is installed: its name is on the session bus, running or
/// startable. Inside Flatpak this needs `--talk-name=org.tunaos.mandelbrot`.
pub(crate) fn installed() -> impl Future<Output = bool> {
    let lookup = INSTALLED.with(Rc::clone);
    installed_with(lookup, || ask_the_bus().boxed_local())
}

/// The body of [`installed()`], with the lookup and the way to start it given,
/// so that the tests go through the same path as the app.
fn installed_with(
    lookup: Rc<Lookup>,
    start: impl FnOnce() -> LocalBoxFuture<'static, bool>,
) -> LocalBoxFuture<'static, bool> {
    if let Some(answer) = lookup.known() {
        return async move { answer }.boxed_local();
    }

    let pending = lookup.join(start);
    async move {
        let answer = pending.await;
        lookup.finish(answer);
        answer
    }
    .boxed_local()
}

async fn ask_the_bus() -> bool {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    let mut names = Vec::new();
    for method in ["ListNames", "ListActivatableNames"] {
        let reply = bus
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
            .await;
        if let Ok(reply) = reply {
            names.extend(reply.get::<(Vec<String>,)>().unwrap_or_default().0);
        }
    }
    mandelbrot_listed(&names)
}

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
    let target = call_target(link);
    activate(
        "start-call",
        target.as_deref().unwrap_or(link),
        link,
        window,
    );
}

/// What to hand Mandelbrot's `open-room` action for a Matrix user ID
/// (`@localpart:server`): a `matrix:u/<localpart>:<server>` URI so that
/// localparts with `/` or other URI-reserved characters survive intact and the
/// fallback `UriLauncher` receives a valid URI.
fn user_chat_target(user_id: &str) -> String {
    if let Some((localpart, server)) = user_id.strip_prefix('@').and_then(|r| r.split_once(':')) {
        format!(
            "matrix:u/{}:{server}",
            glib::Uri::escape_string(localpart, None, false)
        )
    } else {
        user_id.to_string()
    }
}

/// Open a chat with `user_id` in Mandelbrot (`open-room`): selects an existing
/// direct chat or shows the user's profile dialog so the person chooses before
/// creating one. Nothing is sent or created here.
pub(crate) fn open_chat(user_id: &str, window: Option<&gtk::Window>) {
    let target = user_chat_target(user_id);
    activate("open-room", &target, &target, window);
}

fn activate(action: &'static str, target: &str, fallback_link: &str, window: Option<&gtk::Window>) {
    let token = window.and_then(|w| {
        WidgetExt::display(w)
            .app_launch_context()
            .startup_notify_id(None::<&gio::AppInfo>, &[])
    });
    let args = activate_args(action, target, token.as_deref());
    let link = fallback_link.to_string();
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
        tracing::debug!("Mandelbrot did not take {action}: {e}");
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

/// The ActivateAction call's arguments (`(sava{sv})`): the action, the target
/// as its parameter, and the token that lets Mandelbrot's window take focus.
fn activate_args(action: &str, target: &str, token: Option<&str>) -> glib::Variant {
    let platform = glib::VariantDict::new(None);
    if let Some(token) = token {
        platform.insert("activation-token", token);
        platform.insert("desktop-startup-id", token);
    }
    glib::Variant::tuple_from_iter([
        action.to_variant(),
        glib::Variant::array_from_iter::<glib::Variant>([target.to_variant().to_variant()]),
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
        let args = activate_args("start-call", link, Some("tok"));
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
        assert_eq!(
            activate_args("start-call", link, None)
                .child_value(2)
                .n_children(),
            0
        );
    }

    #[test]
    fn the_chat_call_names_open_room_with_the_user_uri() {
        assert_eq!(
            user_chat_target("@ada:example.org"),
            "matrix:u/ada:example.org"
        );
        assert_eq!(
            user_chat_target("@ada/work:example.org:8448"),
            "matrix:u/ada%2Fwork:example.org:8448"
        );
        assert_eq!(
            user_chat_target("@ada:[2001:db8::1]:8448"),
            "matrix:u/ada:[2001:db8::1]:8448"
        );

        let target = user_chat_target("@ada:example.org");
        let args = activate_args("open-room", &target, Some("tok"));
        assert_eq!(args.type_().as_str(), "(sava{sv})");
        assert_eq!(args.child_value(0).str(), Some("open-room"));
        let params = args.child_value(1);
        assert_eq!(params.n_children(), 1);
        assert_eq!(
            params.child_value(0).as_variant().unwrap().str(),
            Some("matrix:u/ada:example.org")
        );
        let platform = glib::VariantDict::new(Some(&args.child_value(2)));
        assert_eq!(
            platform
                .lookup::<String>("activation-token")
                .unwrap()
                .as_deref(),
            Some("tok")
        );
        assert_eq!(
            activate_args("open-room", &target, None)
                .child_value(2)
                .n_children(),
            0
        );
    }

    #[test]
    fn mandelbrot_is_installed_when_the_bus_lists_it() {
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(mandelbrot_listed(&names(&[
            ":1.5",
            "org.tunaos.mandelbrot"
        ])));
        assert!(!mandelbrot_listed(&names(&[
            ":1.5",
            "org.tunaos.mandelbrot.Devel",
            "org.tunaos.letters"
        ])));
        assert!(!mandelbrot_listed(&[]));
    }

    async fn yield_once() {
        let mut yielded = false;
        std::future::poll_fn(|cx| {
            if yielded {
                std::task::Poll::Ready(())
            } else {
                yielded = true;
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        })
        .await;
    }

    fn ask(lookup: &Rc<Lookup>, callers: usize, answer: bool) -> (Vec<bool>, usize) {
        let started = Rc::new(Cell::new(0));
        let asks = (0..callers).map(|_| {
            let started = started.clone();
            installed_with(lookup.clone(), move || {
                started.set(started.get() + 1);
                async move {
                    yield_once().await;
                    answer
                }
                .boxed_local()
            })
        });
        let answers = glib::MainContext::new().block_on(futures::future::join_all(asks));
        (answers, started.get())
    }

    #[test]
    fn many_callers_asking_at_once_start_one_lookup() {
        let lookup = Rc::new(Lookup::default());
        let (answers, started) = ask(&lookup, 12, true);
        assert_eq!(started, 1);
        assert_eq!(answers, vec![true; 12]);
    }

    #[test]
    fn the_answer_is_kept_after_the_lookup() {
        let lookup = Rc::new(Lookup::default());
        assert_eq!(lookup.known(), None);
        let (answers, started) = ask(&lookup, 2, false);
        assert_eq!((answers, started), (vec![false; 2], 1));
        assert_eq!(lookup.known(), Some(false));
        assert!(lookup.pending.borrow().is_none());
    }

    #[test]
    fn a_known_answer_starts_no_lookup() {
        let lookup = Rc::new(Lookup::default());
        ask(&lookup, 1, true);
        let (answers, started) = ask(&lookup, 3, false);
        assert_eq!((answers, started), (vec![true; 3], 0));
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
