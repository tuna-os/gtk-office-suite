//! Inline reply from a new-mail notification (#3040), through the
//! `org.freedesktop.portal.Notification` interface, version 2: a button with
//! `purpose` `im.reply-with-text` gets a reply field in the shell, and the
//! text comes back with `ActionInvoked`.
//!
//! What the shell offers is asked in `suite_common::notification_portal`,
//! shared with Mandelbrot (#3264). Where the text is in the signal is in plain
//! functions, tested below. Posting and the listener are D-Bus wiring and are
//! not.

use std::collections::HashMap;

use suite_common::notification_portal::{
    BUS_NAME as DEST, INTERFACE as IFACE, OBJECT_PATH as PATH,
};
pub(crate) use suite_common::notification_portal::{shell_offers_inline_reply, REPLY_PURPOSE};
use zbus::{OwnedVariant as OwnedValue, Variant as Value};

/// The action the inline-reply button names. It has no `app.` prefix, so it
/// is not an exported action: the portal does not activate it on the app but
/// emits `ActionInvoked` for it (see [`reply_text_from_params`]).
pub(crate) const INLINE_REPLY_ACTION: &str = "notify-reply-text";

/// A value, with any variant wrapping peeled off.
fn peel<'a, 'b>(mut v: &'a Value<'b>) -> &'a Value<'b> {
    while let Value::Variant(inner) = v {
        v = inner;
    }
    v
}

/// The payload contract of `ActionInvoked`, from the portal's
/// org.freedesktop.portal.Notification.xml (frontend interface):
///
/// ```text
/// ActionInvoked (s id, s action, av parameter)
/// ```
///
/// "parameter: Optional parameter... If the action is not exported (no `app.`
/// prefix), the signal is emitted with the target (if one was set) and the
/// platform-data `a{sv}` (with `activation-token`), followed by the user
/// response (`s`) for a button with the `im.reply-with-text` purpose."
///
/// So, in order: the button's target (here `(uuu)`), the `a{sv}` platform
/// data, then the typed text. There is no app id in the signal.
///
/// The typed text: the element after the `a{sv}` platform data; failing that
/// (a shell that leaves the platform data out), the last non-blank string.
pub(crate) fn reply_text_from_params(params: &[OwnedValue]) -> Option<String> {
    let text = |p: &OwnedValue| match peel(p) {
        Value::Str(s) if !s.trim().is_empty() => Some(s.to_string()),
        _ => None,
    };
    if let Some(i) = params
        .iter()
        .position(|p| matches!(peel(p), Value::Dict(_)))
    {
        if let Some(t) = params.get(i + 1).and_then(text) {
            return Some(t);
        }
    }
    params.iter().rev().find_map(text)
}

/// Whether an `ActionInvoked` signal is for one of our own notifications:
/// the id is one we posted. (The signal carries no app id.)
pub(crate) fn signal_is_ours(notification_id: &str) -> bool {
    notification_id.starts_with("hylki-mail-")
}

/// Post through the portal only when the shell offers the reply field, the
/// notification has no sender face (the portal carries none) and the
/// notification has a reply button. Otherwise gio posts it, and the Reply
/// button opens the Quick Reply window.
pub(crate) fn use_portal(inline: bool, has_face: bool, has_reply_button: bool) -> bool {
    inline && !has_face && has_reply_button
}

/// The (account, folder, message) target at the front of `parameter`: the
/// button's target, which comes first (see [`reply_text_from_params`]).
pub(crate) fn target_from_params(params: &[OwnedValue]) -> Option<(u32, u32, u32)> {
    params
        .iter()
        .find_map(|p| <(u32, u32, u32)>::try_from(peel(p).try_clone().ok()?).ok())
}

/// A button of a portal notification.
pub(crate) struct Button {
    pub label: String,
    /// An `app.` action name.
    pub action: String,
    pub purpose: Option<&'static str>,
    /// What the action receives; the message's target when none.
    pub target: Option<Value<'static>>,
}

thread_local! {
    static CONN: std::cell::RefCell<Option<zbus::Connection>> = const { std::cell::RefCell::new(None) };
}

fn with_conn<T>(f: impl FnOnce(&zbus::Connection) -> zbus::Result<T>) -> zbus::Result<T> {
    let conn = match CONN.with(|c| c.borrow().clone()) {
        Some(c) => c,
        None => {
            let c = zbus::block_on(zbus::Connection::session())?;
            CONN.with(|slot| *slot.borrow_mut() = Some(c.clone()));
            c
        }
    };
    f(&conn)
}

/// What the portal worker thread is asked to do.
enum Job {
    Post {
        id: String,
        title: String,
        body: String,
        target: (u32, u32, u32),
        open_action: String,
        buttons: Vec<Button>,
        /// Run on the main thread when the post failed.
        failed: u64,
    },
    Remove(String),
}

thread_local! {
    /// Fallbacks waiting for their post's answer, on the main thread.
    static FALLBACKS: std::cell::RefCell<HashMap<u64, Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(HashMap::new());
}

fn worker() -> &'static std::sync::mpsc::Sender<Job> {
    static TX: std::sync::OnceLock<std::sync::mpsc::Sender<Job>> = std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new()
            .name("notify-portal-post".into())
            .spawn(move || {
                for job in rx {
                    match job {
                        Job::Post {
                            id,
                            title,
                            body,
                            target,
                            open_action,
                            buttons,
                            failed,
                        } => {
                            if let Err(e) = post(&id, &title, &body, target, &open_action, &buttons)
                            {
                                tracing::debug!("notification portal: post failed ({e})");
                                gtk::glib::MainContext::default().invoke(move || {
                                    if let Some(f) =
                                        FALLBACKS.with(|m| m.borrow_mut().remove(&failed))
                                    {
                                        f();
                                    }
                                });
                            } else {
                                gtk::glib::MainContext::default().invoke(move || {
                                    FALLBACKS.with(|m| m.borrow_mut().remove(&failed));
                                });
                            }
                        }
                        Job::Remove(id) => remove_now(&id),
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::debug!("notification portal worker not started: {e}");
        }
        tx
    })
}

/// Post a new-mail notification through the portal without blocking the
/// caller: the D-Bus call runs on a worker thread. When it fails,
/// `on_failed` runs later on the main thread (the gio fallback). Call on the
/// main thread.
pub(crate) fn post_async(
    id: &str,
    title: &str,
    body: &str,
    target: (u32, u32, u32),
    open_action: &str,
    buttons: Vec<Button>,
    on_failed: impl FnOnce() + 'static,
) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let failed = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    FALLBACKS.with(|m| m.borrow_mut().insert(failed, Box::new(on_failed)));
    let job = Job::Post {
        id: id.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        target,
        open_action: open_action.to_string(),
        buttons,
        failed,
    };
    if worker().send(job).is_err() {
        if let Some(f) = FALLBACKS.with(|m| m.borrow_mut().remove(&failed)) {
            f();
        }
    }
}

/// Withdraw a portal notification without blocking the caller.
pub(crate) fn remove(id: &str) {
    let _ = worker().send(Job::Remove(id.to_string()));
}

/// `AddNotification`, every button carrying `target` (account, folder,
/// message). Blocks on D-Bus: only the worker thread calls it.
fn post(
    id: &str,
    title: &str,
    body: &str,
    target: (u32, u32, u32),
    open_action: &str,
    buttons: &[Button],
) -> zbus::Result<()> {
    let tv = || Value::new(target);
    let mut n: HashMap<&str, Value> = HashMap::new();
    n.insert("title", Value::from(title));
    if !body.is_empty() {
        n.insert("body", Value::from(body));
    }
    n.insert("priority", Value::from("normal"));
    n.insert("default-action", Value::from(format!("app.{open_action}")));
    n.insert("default-action-target", Value::Variant(Box::new(tv())));
    let bs: Vec<HashMap<&str, Value>> = buttons
        .iter()
        .map(|b| {
            let mut m: HashMap<&str, Value> = HashMap::new();
            m.insert("label", Value::from(b.label.as_str()));
            m.insert("action", Value::from(b.action.clone()));
            let t = b.target.as_ref().and_then(|t| t.try_clone().ok());
            m.insert("target", Value::Variant(Box::new(t.unwrap_or_else(tv))));
            if let Some(p) = b.purpose {
                m.insert("purpose", Value::from(p));
            }
            m
        })
        .collect();
    n.insert("buttons", Value::new(bs));
    with_conn(|conn| {
        zbus::block_on(conn.call_method(Some(DEST), PATH, Some(IFACE), "AddNotification", &(id, n)))
            .map(|_| ())
    })
}

/// `RemoveNotification` for an id posted with [`post`]. Worker thread only.
fn remove_now(id: &str) {
    if let Err(e) = with_conn(|conn| {
        zbus::block_on(conn.call_method(
            Some(DEST),
            PATH,
            Some(IFACE),
            "RemoveNotification",
            &(id,),
        ))
        .map(|_| ())
    }) {
        tracing::debug!("notification portal: remove failed ({e})");
    }
}

/// Listen for the reply text: on its own thread, for the life of the app.
/// `send` is called with (account, folder, message, text).
pub(crate) fn listen(send: impl Fn(u32, u32, u32, String) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("notify-portal".into())
        .spawn(move || {
            if let Err(e) = listen_loop(&send) {
                tracing::debug!("notification portal listener stopped: {e}");
            }
        });
    if let Err(e) = spawned {
        tracing::debug!("notification portal listener not started: {e}");
    }
}

fn listen_loop(send: &dyn Fn(u32, u32, u32, String)) -> zbus::Result<()> {
    use futures::StreamExt;
    zbus::block_on(async {
        let conn = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(&conn, DEST, PATH, IFACE).await?;
        let mut signals = proxy.receive_signal("ActionInvoked").await?;
        while let Some(msg) = signals.next().await {
            let Ok((id, action, params)) = msg
                .body()
                .deserialize::<(String, String, Vec<OwnedValue>)>()
            else {
                continue;
            };
            if !signal_is_ours(&id) {
                continue;
            }
            if action.strip_prefix("app.").unwrap_or(&action) != INLINE_REPLY_ACTION {
                continue;
            }
            if let (Some((a, f, m)), Some(text)) =
                (target_from_params(&params), reply_text_from_params(&params))
            {
                send(a, f, m, text);
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ov(v: Value) -> OwnedValue {
        OwnedValue::try_from(v).unwrap()
    }

    #[test]
    fn reply_text_follows_the_target() {
        let params = vec![
            ov(Value::new((1u32, 2u32, 3u32))),
            ov(Value::from("Thanks, see you then")),
        ];
        assert_eq!(
            reply_text_from_params(&params).as_deref(),
            Some("Thanks, see you then")
        );
        assert_eq!(target_from_params(&params), Some((1, 2, 3)));
    }

    #[test]
    fn only_our_notifications_are_answered() {
        assert!(signal_is_ours("hylki-mail-3"));
        assert!(!signal_is_ours("other-3"));
    }

    #[test]
    fn spec_layout_target_platform_data_then_response() {
        let mut platform: HashMap<String, Value> = HashMap::new();
        platform.insert("activation-token".into(), Value::from("tok-123"));
        let params = vec![
            ov(Value::new((1u32, 2u32, 3u32))),
            ov(Value::new(platform)),
            ov(Value::from("On my way")),
        ];
        assert_eq!(target_from_params(&params), Some((1, 2, 3)));
        assert_eq!(
            reply_text_from_params(&params).as_deref(),
            Some("On my way")
        );
    }

    #[test]
    fn text_after_platform_data_wins_over_other_strings() {
        let platform: HashMap<String, Value> = HashMap::new();
        let params = vec![
            ov(Value::from("a string target")),
            ov(Value::new(platform)),
            ov(Value::from("the reply")),
            ov(Value::from("trailing")),
        ];
        assert_eq!(
            reply_text_from_params(&params).as_deref(),
            Some("the reply")
        );
    }

    #[test]
    fn portal_is_used_only_with_the_field_and_the_button_else_the_window() {
        assert!(use_portal(true, false, true));
        assert!(!use_portal(false, false, true));
        assert!(!use_portal(true, true, true));
        assert!(!use_portal(true, false, false));
    }

    #[test]
    fn blank_or_missing_text_is_none() {
        let target = ov(Value::new((1u32, 2u32, 3u32)));
        assert_eq!(reply_text_from_params(&[]), None);
        assert_eq!(reply_text_from_params(&[target]), None);
        let blank = vec![ov(Value::new((1u32, 2u32, 3u32))), ov(Value::from("  \n"))];
        assert_eq!(reply_text_from_params(&blank), None);
    }
}
