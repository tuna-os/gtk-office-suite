//! The number of unread notifications on the app's icon in the dock.
//!
//! There is no portal for this. The de facto interface is Unity's
//! `com.canonical.Unity.LauncherEntry`: a broadcast `Update` signal naming the
//! desktop file, which `tuna-desktop`, Dash to Dock, Ubuntu Dock and KDE
//! Plasma read. Plain GNOME Shell ignores it. A broadcast needs no permission
//! in the Flatpak sandbox; noticing that a dock came back does (see
//! [`LauncherBadge::watch_dock`]).

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use gtk::{gio, glib, glib::clone, prelude::*};
use tracing::debug;

use crate::{
    prelude::*,
    session::{Session, SidebarSpaceItem},
    session_list::SessionList,
};

/// The interface of the signal.
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";

/// The path of the object that sends the signal.
const OBJECT_PATH: &str = "/org/tunaos/mandelbrot/LauncherEntry";

/// The bus name that docks own for as long as they keep badges.
const DOCK_BUS_NAME: &str = "com.canonical.Unity";

/// Keeps the badge of the app's icon up to date with the unread notifications
/// of all the sessions.
#[derive(Debug)]
pub(crate) struct LauncherBadge {
    connection: gio::DBusConnection,
    app_id: &'static str,
    /// The unread state of each session, by session ID.
    ///
    /// This is the "Home" item of the space switcher, so the badge counts the
    /// same rooms as the sidebar.
    unread: RefCell<HashMap<String, SidebarSpaceItem>>,
    /// The count that was last sent.
    last_count: Cell<Option<u64>>,
}

impl LauncherBadge {
    /// Start showing the unread notifications of the given sessions.
    ///
    /// The badge lives as long as the session list.
    pub(crate) fn start(
        connection: gio::DBusConnection,
        app_id: &'static str,
        session_list: &SessionList,
    ) {
        let badge = Rc::new(Self {
            connection,
            app_id,
            unread: Default::default(),
            last_count: Default::default(),
        });

        badge.watch_dock();
        badge.watch_sessions(session_list);
        session_list.connect_items_changed(move |session_list, _, _, _| {
            badge.watch_sessions(session_list);
        });
    }

    /// Send the count again when a dock starts.
    ///
    /// Docks start without badges and do not ask for them: Dash to Dock is
    /// disabled while the screen is locked, for example.
    fn watch_dock(self: &Rc<Self>) {
        let badge = Rc::downgrade(self);
        // The name is watched for the life of the process, dropping the ID does not
        // stop it.
        let _ = gio::bus_watch_name_on_connection(
            &self.connection,
            DOCK_BUS_NAME,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| {
                if let Some(badge) = badge.upgrade() {
                    badge.last_count.take();
                    badge.update();
                }
            },
            |_, _| {},
        );
    }

    /// Watch the unread state of the sessions that are in the given list.
    fn watch_sessions(self: &Rc<Self>, session_list: &SessionList) {
        let mut previous = self.unread.take();
        let mut unread = HashMap::new();

        for session in session_list.iter::<glib::Object>().flatten() {
            // Sessions that are not loaded or that failed have no rooms.
            let Ok(session) = session.downcast::<Session>() else {
                continue;
            };

            let session_id = session.session_id().to_owned();
            let item = previous.remove(&session_id).unwrap_or_else(|| {
                let item = SidebarSpaceItem::new(&session.room_list(), None);
                item.connect_notification_count_notify(clone!(
                    #[weak(rename_to = badge)]
                    self,
                    move |_| badge.update()
                ));
                item
            });
            unread.insert(session_id, item);
        }

        self.unread.replace(unread);
        self.update();
    }

    /// Send the current count if it changed.
    fn update(&self) {
        let count = self
            .unread
            .borrow()
            .values()
            .map(SidebarSpaceItem::notification_count)
            .fold(0, u64::saturating_add);

        if self.last_count.replace(Some(count)) == Some(count) {
            return;
        }

        if let Err(error) = self.connection.emit_signal(
            None,
            OBJECT_PATH,
            INTERFACE,
            "Update",
            Some(&update_parameters(self.app_id, count)),
        ) {
            debug!("Could not update launcher badge: {error}");
        }
    }
}

/// The parameters of the `Update` signal to show the given count for the app
/// with the given ID.
///
/// The badge is hidden when the count is 0.
fn update_parameters(app_id: &str, count: u64) -> glib::Variant {
    let properties = glib::VariantDict::new(None);
    properties.insert("count", i64::try_from(count).unwrap_or(i64::MAX));
    properties.insert("count-visible", count > 0);

    glib::Variant::tuple_from_iter([
        format!("application://{app_id}.desktop").to_variant(),
        properties.end(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(count: u64) -> (String, i64, bool) {
        let parameters = update_parameters("org.example.App", count);
        assert_eq!(parameters.type_().as_str(), "(sa{sv})");

        let (uri, properties) = parameters
            .get::<(String, HashMap<String, glib::Variant>)>()
            .expect("parameters should match the signature");

        (
            uri,
            properties["count"].get().expect("count should be an i64"),
            properties["count-visible"]
                .get()
                .expect("count-visible should be a boolean"),
        )
    }

    #[test]
    fn unread_notifications_show_a_badge() {
        assert_eq!(
            parse(3),
            ("application://org.example.App.desktop".to_owned(), 3, true)
        );
    }

    #[test]
    fn no_unread_notifications_hide_the_badge() {
        assert_eq!(
            parse(0),
            ("application://org.example.App.desktop".to_owned(), 0, false)
        );
    }

    #[test]
    fn a_huge_count_does_not_wrap() {
        assert_eq!(parse(u64::MAX).1, i64::MAX);
    }
}
