// SPDX-License-Identifier: GPL-3.0-or-later
//! Share a file to a chat (INTEGRATION-PLAN A3): hand it to Mandelbrot, which
//! asks for the room and for a confirmation before it sends anything.
//!
//! The two apps are usually in different sandboxes, so a path alone is no
//! use: the file goes through the Documents portal, which shows it read-only
//! to Mandelbrot and to nobody else. Without a portal (outside Flatpak) both
//! see the same files and the path itself is given.

use std::os::fd::AsFd;
use std::path::{Path, PathBuf};

use gtk4::{self as gtk, gio, glib, prelude::*};
use suite_common_core::chat;

const DOCUMENTS: &str = "org.freedesktop.portal.Documents";
const DOCUMENTS_PATH: &str = "/org/freedesktop/portal/documents";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// Test hook: with SUITE_CHAT_SPOOL=<dir> the file is copied there instead of
/// being handed to Mandelbrot, which then counts as installed.
fn spool() -> Option<PathBuf> {
    std::env::var_os("SUITE_CHAT_SPOOL").map(PathBuf::from)
}

/// A "Share to Chat…" menu item for `action`, not shown while the action is
/// disabled (see [`enable_while_available`]).
pub fn menu_item(label: &str, action: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), Some(action));
    item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    item
}

/// Enable `action` while Mandelbrot is installed or running, and disable it
/// otherwise.
pub fn enable_while_available(action: &gio::SimpleAction) {
    let set = {
        let action = action.downgrade();
        move |available| {
            if let Some(action) = action.upgrade() {
                action.set_enabled(available);
            }
        }
    };
    watch_available(set);
}

/// Call `changed` with whether Mandelbrot is installed or running: now, and
/// whenever it starts or stops.
pub fn watch_available(changed: impl Fn(bool) + Clone + 'static) {
    changed(spool().is_some());
    if spool().is_some() {
        return;
    }
    // On a connection that is there: gio-rs cannot take the null one that
    // `bus_watch_name` reports a missing session bus with.
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else { return };
        let (gone, gone_bus) = (changed.clone(), bus.clone());
        let _ = gio::bus_watch_name_on_connection(
            &bus,
            chat::APP_ID,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| changed(true),
            // Not running: the bus may still be able to start it.
            move |_, _| {
                let (gone, bus) = (gone.clone(), gone_bus.clone());
                glib::spawn_future_local(async move {
                    let names = bus
                        .call_future(Some(BUS), BUS_PATH, BUS, "ListActivatableNames", None, None, gio::DBusCallFlags::NONE, 5_000)
                        .await
                        .ok()
                        .and_then(|reply| reply.get::<(Vec<String>,)>())
                        .map(|(names,)| names)
                        .unwrap_or_default();
                    gone(chat::is_available(&names));
                });
            },
        );
    });
}

/// Whether Mandelbrot is installed or running, asked now, for a menu that is
/// built when it opens. Blocking, but only on the bus itself.
pub fn is_available() -> bool {
    if spool().is_some() {
        return true;
    }
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    ["ListNames", "ListActivatableNames"].iter().any(|method| {
        bus.call_sync(Some(BUS), BUS_PATH, BUS, method, None, None, gio::DBusCallFlags::NONE, 1_000, gio::Cancellable::NONE)
            .ok()
            .and_then(|reply| reply.get::<(Vec<String>,)>())
            .is_some_and(|(names,)| chat::is_available(&names))
    })
}

/// Hand `file` to Mandelbrot and call `done` with how that went. `Ok` means
/// that Mandelbrot has the file, not that it was sent: that is decided there.
pub fn share(window: Option<&gtk::Window>, file: &Path, done: impl FnOnce(Result<(), String>) + 'static) {
    if let Some(spool) = spool() {
        done(spool_file(&spool, file));
        return;
    }
    let token = activation_token(window);
    let file = file.to_path_buf();
    glib::spawn_future_local(async move { done(hand_over(&file, token.as_deref()).await) });
}

/// Share the document `written` staged in a temporary file, or say why it
/// could not be.
pub fn share_document(window: &libadwaita::ApplicationWindow, written: Result<PathBuf, String>) {
    let parent = window.clone();
    let fail = move |e: String| crate::show_error_dialog(Some(&parent), &crate::i18n("Could Not Share to Chat"), &e);
    match written {
        Ok(file) => share(Some(window.upcast_ref()), &file, move |result| {
            if let Err(e) = result {
                fail(e);
            }
        }),
        Err(e) => fail(e),
    }
}

/// Call Mandelbrot's `action` with `parameter`, starting it if it is not
/// running, and call `done` with how that went.
pub fn activate(window: Option<&gtk::Window>, action: &'static str, parameter: glib::Variant, done: impl FnOnce(Result<(), String>) + 'static) {
    let token = activation_token(window);
    glib::spawn_future_local(async move {
        let result = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => call_action(&bus, action, &parameter, token.as_deref()).await,
            Err(e) => Err(e.to_string()),
        };
        done(result);
    });
}

/// What lets Mandelbrot's window take the focus from `window`.
fn activation_token(window: Option<&gtk::Window>) -> Option<String> {
    let context = WidgetExt::display(window?).app_launch_context();
    context.startup_notify_id(None::<&gio::AppInfo>, &[]).map(|t| t.to_string())
}

async fn hand_over(file: &Path, token: Option<&str>) -> Result<(), String> {
    let bus = gio::bus_get_future(gio::BusType::Session).await.map_err(|e| e.to_string())?;
    let path = match portal_path(&bus, file).await {
        Ok(path) => path,
        // Mandelbrot would not find a sandbox's own path.
        Err(e) if std::env::var_os("FLATPAK_ID").is_some() => return Err(e),
        Err(_) => file.to_path_buf(),
    };
    let path = path.to_str().ok_or("the file name is not valid text")?;
    call_action(&bus, chat::SHARE_FILE, &(path, chat::ASK_FOR_ROOM).to_variant(), token).await
}

async fn call_action(bus: &gio::DBusConnection, action: &str, parameter: &glib::Variant, token: Option<&str>) -> Result<(), String> {
    bus.call_future(
        Some(chat::APP_ID),
        chat::OBJECT_PATH,
        "org.freedesktop.Application",
        "ActivateAction",
        Some(&activate_args(action, parameter, token)),
        None,
        gio::DBusCallFlags::NONE,
        // Starting it can take a while.
        30_000,
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The arguments of `ActivateAction` (`(sava{sv})`).
fn activate_args(action: &str, parameter: &glib::Variant, token: Option<&str>) -> glib::Variant {
    let platform_data = glib::VariantDict::new(None);
    if let Some(token) = token {
        platform_data.insert("activation-token", token);
        platform_data.insert("desktop-startup-id", token);
    }
    glib::Variant::tuple_from_iter([
        action.to_variant(),
        glib::Variant::array_from_iter::<glib::Variant>([parameter.to_variant()]),
        platform_data.end(),
    ])
}

/// Let Mandelbrot read `file` through the Documents portal, until the end of
/// the session, and return the path it has there.
async fn portal_path(bus: &gio::DBusConnection, file: &Path) -> Result<PathBuf, String> {
    let name = file.file_name().ok_or("not a file")?;
    let opened = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let fds = gio::UnixFDList::new();
    let index = fds.append(opened.as_fd()).map_err(|e| e.to_string())?;
    // No flags: a new document of its own, which is not kept for good.
    let args = glib::Variant::tuple_from_iter([
        vec![glib::variant::Handle(index)].to_variant(),
        0u32.to_variant(),
        chat::APP_ID.to_variant(),
        vec!["read"].to_variant(),
    ]);
    let (reply, _) = bus
        .call_with_unix_fd_list_future(
            Some(DOCUMENTS),
            DOCUMENTS_PATH,
            DOCUMENTS,
            "AddFull",
            Some(&args),
            Some(glib::VariantTy::new("(asa{sv})").expect("a valid type")),
            gio::DBusCallFlags::NONE,
            30_000,
            Some(&fds),
        )
        .await
        .map_err(|e| format!("portal: {e}"))?;
    let ids: Vec<String> = reply.child_value(0).get().unwrap_or_default();
    let id = ids.first().ok_or("portal: no document")?;
    chat::document_path(&glib::user_runtime_dir().join("doc"), id, name).ok_or_else(|| "portal: not a document".into())
}

/// Copy `file` into `dir`, as the test hook has it.
fn spool_file(dir: &Path, file: &Path) -> Result<(), String> {
    let name = file.file_name().ok_or("not a file")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::copy(file, dir.join(name)).map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_call_names_the_action_the_file_and_no_room() {
        let parameter = ("/run/user/1000/doc/a/b.docx", chat::ASK_FOR_ROOM).to_variant();
        let args = activate_args(chat::SHARE_FILE, &parameter, Some("token"));
        assert_eq!(args.type_().as_str(), "(sava{sv})");
        assert_eq!(args.child_value(0).str(), Some("share-file"));
        let parameters = args.child_value(1);
        assert_eq!(parameters.n_children(), 1);
        let pair = parameters.child_value(0).as_variant().and_then(|v| v.get::<(String, String)>());
        assert_eq!(pair, Some(("/run/user/1000/doc/a/b.docx".into(), String::new())));
        assert_eq!(args.child_value(2).n_children(), 2);
        assert_eq!(activate_args(chat::SHARE_FILE, &parameter, None).child_value(2).n_children(), 0);
    }

    #[test]
    fn the_item_hides_while_mandelbrot_is_missing() {
        let menu = gio::Menu::new();
        menu.append_item(&menu_item("Share to C_hat…", "app.share-to-chat"));
        let value = |name| menu.item_attribute_value(0, name, None).and_then(|v| v.str().map(str::to_owned));
        assert_eq!(value("action").as_deref(), Some("app.share-to-chat"));
        assert_eq!(value("hidden-when").as_deref(), Some("action-disabled"));
    }

    #[test]
    fn spooling_copies_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("Report.docx");
        std::fs::write(&file, b"PK").unwrap();
        let out = tmp.path().join("out");
        spool_file(&out, &file).unwrap();
        assert_eq!(std::fs::read(out.join("Report.docx")).unwrap(), b"PK");
    }
}
