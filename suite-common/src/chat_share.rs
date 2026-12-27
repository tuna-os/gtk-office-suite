// SPDX-License-Identifier: GPL-3.0-or-later
//! Share to Chat (INTEGRATION-PLAN A3): offer a file to a room in Mandelbrot,
//! the suite's chat app, by calling its `app.share-file` action over
//! `org.freedesktop.Application.ActivateAction`. Mandelbrot shows the file in
//! the room's composer; nothing is sent before the person confirms there.
//!
//! Neither app can see the other's files inside Flatpak, so the file goes
//! through the Documents portal, which grants Mandelbrot, and no other app,
//! reading that one file until the session ends.
//!
//! An app offers this only while Mandelbrot is running. Inside Flatpak that
//! needs `--talk-name=org.tunaos.mandelbrot`; without it the name is never
//! seen and the action stays off.

use gtk4::{gio, glib, prelude::*};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use suite_common_core::chat_share::{self, ShareRequest};

/// Mandelbrot's application id: its bus name, and its object path below.
pub const MANDELBROT: &str = "org.tunaos.mandelbrot";
const MANDELBROT_PATH: &str = "/org/tunaos/mandelbrot";
const SHARE_FILE: &str = "share-file";
/// How long a copy is kept: Mandelbrot reads it when the person confirms,
/// which may be long after the app that wrote it has gone.
const KEEP_COPIES: Duration = Duration::from_secs(24 * 60 * 60);

/// Keep `action` enabled while Mandelbrot is on the session bus, and disabled
/// otherwise. The watch lasts as long as the application.
pub fn enable_while_running(action: &gio::SimpleAction) {
    action.set_enabled(false);
    // It watches on the session bus once that is had: `gio::bus_watch_name`
    // hands its "vanished" callback the connection GLib passes, which is NULL
    // when there is no session bus, and gio-rs unwraps it inside a callback
    // that cannot unwind, so Decks aborted wherever no bus could be reached.
    // Render lab Tier B runs with none: every real deck aborted there, most
    // after their capture, and the two slowest (ccrm-dgpod,
    // supporting-every-young-person) before it, which made them red. With no
    // bus there is no Mandelbrot to call: the action stays off.
    let (on, off) = (action.downgrade(), action.downgrade());
    gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |bus| {
        let Ok(bus) = bus else { return };
        let _ = gio::bus_watch_name_on_connection(
            &bus,
            MANDELBROT,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| {
                if let Some(a) = on.upgrade() {
                    a.set_enabled(true);
                }
            },
            move |_, _| {
                if let Some(a) = off.upgrade() {
                    a.set_enabled(false);
                }
            },
        );
    });
}

/// Add `app.share-to-chat`, which calls `share` and is offered only while
/// Mandelbrot is running.
pub fn install(app: &impl IsA<gio::ActionMap>, share: impl Fn() + 'static) {
    let action = gio::SimpleAction::new("share-to-chat", None);
    action.connect_activate(move |_, _| share());
    enable_while_running(&action);
    app.add_action(&action);
    crate::actions::register_labels(&[("app.share-to-chat", &crate::i18n("Share to Chat…"))]);
}

/// The main menu's "Share to Chat…", for `app.share-to-chat`: not shown while
/// the action is disabled.
pub fn menu_item() -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(&crate::i18n("Share to _Chat…")), Some("app.share-to-chat"));
    item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    item
}

/// Share to Chat for an open document: `write` it as `name` into a private
/// directory and offer that copy to the room the person chooses in
/// Mandelbrot. A failure is shown over `window`.
pub fn share_document(window: &libadwaita::ApplicationWindow, name: &str, write: impl FnOnce(&Path) -> Result<(), String>) {
    let parent = window.clone();
    let failed = move |e: String| crate::show_error_dialog(Some(&parent), &crate::i18n("Could Not Share to Chat"), &e);
    let written = staging_dir().map_err(|e| e.to_string()).and_then(|dir| {
        let path = dir.join(name);
        write(&path).map(|()| path)
    });
    match written {
        Ok(path) => share_file(path, None, move |result| {
            if let Err(e) = result {
                failed(e);
            }
        }),
        Err(e) => failed(e),
    }
}

/// The ActivateAction call's arguments: the action, its parameter if it has
/// one, no platform data (`(sava{sv})`).
fn activate_args(action: &str, parameter: Option<glib::Variant>) -> glib::Variant {
    glib::Variant::tuple_from_iter([
        action.to_variant(),
        glib::Variant::array_from_iter_with_type(glib::VariantTy::VARIANT, parameter.map(|p| p.to_variant())),
        glib::VariantDict::new(None).end(),
    ])
}

/// Activate Mandelbrot's `app.<action>`.
pub async fn activate(action: &str, parameter: Option<glib::Variant>) -> Result<(), String> {
    let bus = gio::bus_get_future(gio::BusType::Session).await.map_err(|e| e.to_string())?;
    bus.call_future(
        Some(MANDELBROT),
        MANDELBROT_PATH,
        "org.freedesktop.Application",
        "ActivateAction",
        Some(&activate_args(action, parameter)),
        None,
        gio::DBusCallFlags::NONE,
        5000,
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// A new private directory to write the copy to share into. It is in the
/// user's cache, not the temp directory: a Flatpak's `/tmp` is its own, and
/// the Documents portal can only pass on a file the host can see.
pub fn staging_dir() -> std::io::Result<PathBuf> {
    chat_share::staging_dir(&glib::user_cache_dir(), KEEP_COPIES)
}

/// Offer the file at `path` to `room`, or to the one the person chooses in
/// Mandelbrot when it is `None`, and call `done` with how the hand-over went.
pub fn share_file(path: PathBuf, room: Option<String>, done: impl FnOnce(Result<(), String>) + 'static) {
    glib::spawn_future_local(async move { done(hand_over(&path, room.as_deref()).await) });
}

async fn hand_over(path: &Path, room: Option<&str>) -> Result<(), String> {
    let readable = match grant(path).await {
        Ok(granted) => granted,
        // With no portal, two apps outside a sandbox still see the same files.
        Err(_) if !Path::new("/.flatpak-info").exists() => path.to_path_buf(),
        Err(e) => return Err(e),
    };
    let request = ShareRequest::new(&readable, room)?;
    activate(SHARE_FILE, Some(request.parameter().to_variant())).await
}

/// Let Mandelbrot read `path` through the Documents portal: the path it can
/// read it at.
async fn grant(path: &Path) -> Result<PathBuf, String> {
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("the file has no name")?;
    // The portal asks for a handle that names the file without opening it.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)
        .map_err(|e| e.to_string())?;
    let fds = gio::UnixFDList::new();
    let index = fds.append(&file).map_err(|e| e.to_string())?;
    let bus = gio::bus_get_future(gio::BusType::Session).await.map_err(|e| e.to_string())?;
    let (reply, _) = bus
        .call_with_unix_fd_list_future(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            "org.freedesktop.portal.Documents",
            "AddFull",
            Some(&grant_args(index)),
            None,
            gio::DBusCallFlags::NONE,
            30_000,
            Some(&fds),
        )
        .await
        .map_err(|e| format!("portal: {e}"))?;
    granted_path(&reply, name).ok_or_else(|| "portal: no document was returned".to_string())
}

/// `AddFull`'s arguments: the file, no flags (a new document, forgotten when
/// the session ends), and Mandelbrot reading it (`(ahusas)`).
fn grant_args(index: i32) -> glib::Variant {
    (vec![glib::variant::Handle(index)], 0u32, MANDELBROT, vec!["read"]).to_variant()
}

/// The path in `AddFull`'s reply: document ids and a dictionary that holds
/// the portal's mountpoint (`(asa{sv})`).
fn granted_path(reply: &glib::Variant, name: &str) -> Option<PathBuf> {
    let (ids, extra) = reply.get::<(Vec<String>, glib::VariantDict)>()?;
    let mountpoint = extra.lookup_value("mountpoint", None)?.get::<Vec<u8>>()?;
    chat_share::portal_path(&mountpoint, ids.first()?, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use libadwaita as adw;

    #[test]
    fn the_menu_item_is_hidden_while_the_action_is_disabled() {
        let menu = gio::Menu::new();
        menu.append_item(&menu_item());
        let text = |name: &str| {
            menu.item_attribute_value(0, name, Some(glib::VariantTy::STRING)).and_then(|v| v.get::<String>())
        };
        assert_eq!(text("action").as_deref(), Some("app.share-to-chat"));
        assert_eq!(text("hidden-when").as_deref(), Some("action-disabled"));
    }

    #[test]
    fn a_call_without_a_parameter_has_none_and_no_platform_data() {
        let args = activate_args("share-screen", None);
        assert_eq!(args.type_().as_str(), "(sava{sv})");
        assert_eq!(args.child_value(0).str(), Some("share-screen"));
        assert_eq!(args.child_value(1).n_children(), 0);
        assert_eq!(args.child_value(2).n_children(), 0);
    }

    #[test]
    fn share_file_is_called_with_a_path_and_a_room() {
        let request = ShareRequest::new(Path::new("/run/user/1000/doc/ab12/a.pptx"), None).unwrap();
        let args = activate_args(SHARE_FILE, Some(request.parameter().to_variant()));
        assert_eq!(args.type_().as_str(), "(sava{sv})");
        let parameter = args.child_value(1).child_value(0).as_variant().expect("one boxed parameter");
        assert_eq!(
            parameter.get::<(String, String)>(),
            Some(("/run/user/1000/doc/ab12/a.pptx".to_string(), String::new()))
        );
    }

    #[test]
    fn the_portal_is_asked_to_let_only_mandelbrot_read() {
        let args = grant_args(0);
        assert_eq!(args.type_().as_str(), "(ahusas)");
        assert_eq!(args.child_value(2).str(), Some(MANDELBROT));
        assert_eq!(args.child_value(3).get::<Vec<String>>(), Some(vec!["read".to_string()]));
    }

    #[test]
    fn the_granted_path_is_read_from_the_portals_reply() {
        let extra = glib::VariantDict::new(None);
        extra.insert_value("mountpoint", &b"/run/user/1000/doc\0".to_vec().to_variant());
        let reply = glib::Variant::tuple_from_iter([vec!["ab12"].to_variant(), extra.end()]);
        assert_eq!(reply.type_().as_str(), "(asa{sv})");
        assert_eq!(granted_path(&reply, "a.pptx"), Some(PathBuf::from("/run/user/1000/doc/ab12/a.pptx")));
    }

    /// A disabled action (Share to Chat without Mandelbrot) is not offered.
    #[test]
    fn the_palette_lists_only_enabled_actions() {
        crate::gtk_test::run(|| {
            let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
            app.register(gio::Cancellable::NONE).expect("register");
            let action = gio::SimpleAction::new("share-to-chat", None);
            app.add_action(&action);
            let names = || crate::collect_palette_entries(&app).into_iter().map(|e| e.name).collect::<Vec<_>>();
            action.set_enabled(false);
            assert!(!names().contains(&"app.share-to-chat".to_string()));
            action.set_enabled(true);
            assert!(names().contains(&"app.share-to-chat".to_string()));
        });
    }

    /// The palette names Share to Chat in every app that installs it.
    #[test]
    fn share_to_chat_is_named_in_the_palette() {
        crate::gtk_test::run(|| {
            let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
            app.register(gio::Cancellable::NONE).expect("register");
            install(&app, || {});
            let action = app.lookup_action("share-to-chat").and_downcast::<gio::SimpleAction>().expect("installed");
            action.set_enabled(true);
            let labels: Vec<String> = crate::collect_palette_entries(&app).into_iter().map(|e| e.label).collect();
            assert_eq!(labels, ["Share to Chat…"]);
        });
    }
}
