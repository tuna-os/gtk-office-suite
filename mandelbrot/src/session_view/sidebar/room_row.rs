use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gdk, glib, glib::clone};

use super::SidebarRow;
use crate::{
    Application,
    components::{Avatar, NetworkBadge},
    i18n::{gettext_f, ngettext_f},
    prelude::*,
    session::{HighlightFlags, Room, RoomCategory},
    system_settings::ClockFormat,
    utils::{BoundObject, TemplateCallbacks},
};

mod imp {
    use std::cell::RefCell;

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/sidebar/room_row.ui")]
    #[properties(wrapper_type = super::SidebarRoomRow)]
    pub struct SidebarRoomRow {
        #[template_child]
        avatar: TemplateChild<Avatar>,
        #[template_child]
        display_name_box: TemplateChild<gtk::Box>,
        #[template_child]
        room_icon: TemplateChild<gtk::Image>,
        #[template_child]
        display_name: TemplateChild<gtk::Label>,
        #[template_child]
        latest_message: TemplateChild<gtk::Label>,
        #[template_child]
        latest_message_time: TemplateChild<gtk::Label>,
        /// Handlers for the system settings that the time depends on.
        settings_handlers: RefCell<Vec<glib::SignalHandlerId>>,
        #[template_child]
        notification_count: TemplateChild<gtk::Label>,
        /// The room represented by this row.
        #[property(get, set = Self::set_room, explicit_notify, nullable)]
        room: BoundObject<Room>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarRoomRow {
        const NAME: &'static str = "SidebarRoomRow";
        type Type = super::SidebarRoomRow;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            NetworkBadge::ensure_type();

            Self::bind_template(klass);
            TemplateCallbacks::bind_template_callbacks(klass);

            klass.set_css_name("room");
            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for SidebarRoomRow {
        fn constructed(&self) {
            self.parent_constructed();

            // Allow to drag rooms
            let drag = gtk::DragSource::builder()
                .actions(gdk::DragAction::MOVE)
                .build();
            drag.connect_prepare(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                None,
                move |drag, x, y| imp.prepare_drag(drag, x, y)
            ));
            drag.connect_drag_begin(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _| {
                    imp.begin_drag();
                }
            ));
            drag.connect_drag_end(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _, _| {
                    imp.end_drag();
                }
            ));
            self.obj().add_controller(drag);

            let settings = Application::default().system_settings();
            let clock_format_handler = settings.connect_clock_format_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.update_latest_message();
                }
            ));
            let today_handler = settings.connect_today_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.update_latest_message();
                }
            ));
            self.settings_handlers
                .replace(vec![clock_format_handler, today_handler]);
        }

        fn dispose(&self) {
            let settings = Application::default().system_settings();
            for handler in self.settings_handlers.take() {
                settings.disconnect(handler);
            }
        }
    }

    impl WidgetImpl for SidebarRoomRow {}
    impl BinImpl for SidebarRoomRow {}

    impl SidebarRoomRow {
        /// Set the room represented by this row.
        fn set_room(&self, room: Option<Room>) {
            if self.room.obj() == room {
                return;
            }

            self.room.disconnect_signals();

            if let Some(room) = room {
                let highlight_handler = room.connect_highlight_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_highlight();
                    }
                ));
                let direct_handler = room.connect_is_direct_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_room_icon();
                        imp.update_accessibility_label();
                    }
                ));
                let name_handler = room.connect_display_name_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_accessibility_label();
                    }
                ));
                let notifications_count_handler = room.connect_notification_count_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_accessibility_label();
                    }
                ));
                let bridge_handler = room.connect_bridge_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_accessibility_label();
                    }
                ));
                let message_handler = room.connect_latest_message_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_latest_message();
                    }
                ));
                let message_time_handler = room.connect_latest_message_timestamp_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_latest_message();
                    }
                ));
                let category_handler = room.connect_category_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_display_name();
                    }
                ));

                self.room.set(
                    room,
                    vec![
                        highlight_handler,
                        direct_handler,
                        name_handler,
                        notifications_count_handler,
                        category_handler,
                        bridge_handler,
                        message_handler,
                        message_time_handler,
                    ],
                );

                self.update_accessibility_label();
            }

            self.update_display_name();
            self.update_latest_message();
            self.update_highlight();
            self.update_room_icon();
            self.obj().notify_room();
        }

        /// Update the display name of the room according to the current state.
        fn update_display_name(&self) {
            let Some(room) = self.room.obj() else {
                return;
            };

            if matches!(room.category(), RoomCategory::Left) {
                self.display_name.add_css_class("dimmed");
            } else {
                self.display_name.remove_css_class("dimmed");
            }
        }

        /// Show the preview of the latest message and its time, if there is
        /// one.
        fn update_latest_message(&self) {
            let has_message = self
                .room
                .obj()
                .is_some_and(|room| !room.latest_message().is_empty());
            self.latest_message.set_visible(has_message);
            let time = self.latest_message_time_text();
            self.latest_message_time.set_label(&time);
            self.latest_message_time.set_visible(!time.is_empty());
            self.update_accessibility_label();
        }

        /// The time to show for the latest message, empty if there is none.
        fn latest_message_time_text(&self) -> String {
            let Some(timestamp) = self
                .room
                .obj()
                .map(|room| room.latest_message_timestamp())
                .filter(|timestamp| *timestamp != 0)
            else {
                return String::new();
            };

            let time = i64::try_from(timestamp)
                .ok()
                .and_then(|timestamp| glib::DateTime::from_unix_local(timestamp).ok());
            let (Some(time), Ok(now)) = (time, glib::DateTime::now_local()) else {
                return String::new();
            };

            let clock_format = Application::default().system_settings().clock_format();
            format_time(&time, &now, clock_format)
        }

        /// Update how this row is highlighted according to the current state.
        fn update_highlight(&self) {
            if let Some(room) = self.room.obj() {
                let flags = room.highlight();

                if flags.contains(HighlightFlags::HIGHLIGHT) {
                    self.notification_count.add_css_class("highlight");
                } else {
                    self.notification_count.remove_css_class("highlight");
                }

                if flags.contains(HighlightFlags::BOLD) {
                    self.display_name.add_css_class("bold");
                } else {
                    self.display_name.remove_css_class("bold");
                }
            } else {
                self.notification_count.remove_css_class("highlight");
                self.display_name.remove_css_class("bold");
            }
        }

        /// The parent `SidebarRow` of this row.
        fn parent_row(&self) -> Option<SidebarRow> {
            self.obj().parent().and_downcast()
        }

        /// Prepare a drag action.
        fn prepare_drag(
            &self,
            drag: &gtk::DragSource,
            x: f64,
            y: f64,
        ) -> Option<gdk::ContentProvider> {
            let room = self.room.obj()?;

            if let Some(parent) = self.parent_row() {
                let paintable = gtk::WidgetPaintable::new(Some(&parent));
                // FIXME: The hotspot coordinates don't work.
                // See https://gitlab.gnome.org/GNOME/gtk/-/issues/2341
                drag.set_icon(Some(&paintable), x as i32, y as i32);
            }

            Some(gdk::ContentProvider::for_value(&room.to_value()))
        }

        /// Begin a drag action.
        fn begin_drag(&self) {
            let Some(room) = self.room.obj() else {
                return;
            };
            let Some(row) = self.parent_row() else {
                return;
            };
            let Some(sidebar) = row.sidebar() else {
                return;
            };
            row.add_css_class("drag");

            sidebar.set_drop_source_category(Some(room.category()));
        }

        /// End a drag action.
        fn end_drag(&self) {
            let Some(row) = self.parent_row() else {
                return;
            };
            let Some(sidebar) = row.sidebar() else {
                return;
            };
            sidebar.set_drop_source_category(None);
            row.remove_css_class("drag");
        }

        /// Update the room icon depending on what type of room it is.
        fn update_room_icon(&self) {
            let is_direct = self.room.obj().is_some_and(|room| room.is_direct());
            let is_call = self.room.obj().is_some_and(|room| room.is_call());

            if is_call {
                self.room_icon.set_icon_name(Some("video-symbolic"));
                // Translators: A "call room" is a room where an audio or video call
                // is always active, that users can join and leave at any time.
                self.room_icon.set_tooltip_text(Some(&gettext("Call room")));
                self.room_icon.set_visible(true);
            } else if is_direct {
                self.room_icon.set_icon_name(Some("person-symbolic"));
                self.room_icon
                    .set_tooltip_text(Some(&gettext("Direct chat")));
                self.room_icon.set_visible(true);
            } else {
                self.room_icon.set_visible(false);
            }
        }

        /// Update the accessibility label of this row.
        fn update_accessibility_label(&self) {
            let Some(parent) = self.obj().parent() else {
                return;
            };
            parent.update_property(&[gtk::accessible::Property::Label(&self.accessible_label())]);
        }

        /// Compute the accessibility label of this row.
        fn accessible_label(&self) -> String {
            let Some(room) = self.room.obj() else {
                return String::new();
            };

            let name = if room.is_call() {
                gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name. Presented to screen readers for "call rooms".
                    // A "call room" is a room where an audio or video call is always active,
                    // that users can join and leave at any time.
                    "{name} (call room)",
                    &[("name", &room.display_name())],
                )
            } else if room.is_direct() {
                gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name. Presented to screen readers when a room is a direct chat with
                    // another user.
                    "Direct chat with {name}",
                    &[("name", &room.display_name())],
                )
            } else {
                room.display_name()
            };

            let name = match room.bridge() {
                Some(bridge) => gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', these are
                    // variable names. Presented to screen readers for a room bridged to another
                    // chat network, e.g. "Alice, on WhatsApp".
                    "{name}, on {network}",
                    &[("name", &name), ("network", &bridge.network_name())],
                ),
                None => name,
            };

            let count = (room.notification_count() > 0).then(|| {
                ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name. Presented to screen readers when a room has notifications
                    // for unread messages.
                    "1 notification",
                    "{count} notifications",
                    room.notification_count() as u32,
                    &[("count", &room.notification_count().to_string())],
                )
            });

            compose_label(
                name,
                count,
                &room.latest_message(),
                &self.latest_message_time_text(),
            )
        }
    }
}

/// The short time of a message: the time of day for today, otherwise the date,
/// with the year if it is not the current one.
fn format_time(time: &glib::DateTime, now: &glib::DateTime, clock_format: ClockFormat) -> String {
    let format = if time.ymd() == now.ymd() {
        match clock_format {
            ClockFormat::TwelveHours => "%I:%M %p".to_owned(),
            ClockFormat::TwentyFourHours => "%R".to_owned(),
        }
    } else if time.year() == now.year() {
        // Translators: This is a date in the list of rooms, without the year.
        // For example, "3 May". Please use `-` before specifiers that add
        // spaces on single digits. See
        // <https://docs.gtk.org/glib/method.DateTime.format.html>.
        gettext("%-e %b")
    } else {
        // Translators: This is a date in the list of rooms, with the year. For
        // example, "3 May 2023". Please use `-` before specifiers that add spaces
        // on single digits. See
        // <https://docs.gtk.org/glib/method.DateTime.format.html>.
        gettext("%-e %b %Y")
    };

    time.format(&format)
        .map_or_else(|_| String::new(), String::from)
}

/// The accessibility label of a row, from the name of the room, its count of
/// notifications, the preview of its latest message and the time of that
/// message.
fn compose_label(name: String, count: Option<String>, message: &str, time: &str) -> String {
    let mut label = name;

    if let Some(count) = count {
        label = format!("{label} {count}");
    }
    if !message.is_empty() {
        label = format!("{label}, {message}");
    }
    if !time.is_empty() {
        label = format!("{label}, {time}");
    }

    label
}

glib::wrapper! {
    /// A sidebar row representing a room.
    pub struct SidebarRoomRow(ObjectSubclass<imp::SidebarRoomRow>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SidebarRoomRow {
    pub fn new() -> Self {
        glib::Object::new()
    }
}

impl Default for SidebarRoomRow {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use gtk::glib;

    use super::{compose_label, format_time};
    use crate::system_settings::ClockFormat;

    #[test]
    fn times_are_short_and_dated_before_today() {
        let at = |year, month, day, hour| {
            glib::DateTime::from_utc(year, month, day, hour, 5, 0.0).expect("valid date")
        };
        let now = at(2026, 3, 10, 18);
        let format = |time| format_time(&time, &now, ClockFormat::TwentyFourHours);

        assert_eq!(format(at(2026, 3, 10, 0)), "00:05");
        assert_eq!(format(at(2026, 3, 10, 14)), "14:05");
        assert_eq!(format(at(2026, 3, 9, 23)), "9 Mar");
        assert_eq!(format(at(2026, 1, 1, 0)), "1 Jan");
        assert_eq!(format(at(2025, 3, 10, 14)), "10 Mar 2025");
        assert_eq!(
            format_time(&at(2026, 3, 10, 14), &now, ClockFormat::TwelveHours),
            "02:05 PM"
        );
    }

    #[test]
    fn the_label_reads_the_latest_message_with_the_room() {
        let count = || Some("2 notifications".to_owned());
        let label = |count, message| compose_label("General".to_owned(), count, message, "");

        assert_eq!(label(None, ""), "General");
        assert_eq!(label(None, "Ann: wow"), "General, Ann: wow");
        assert_eq!(label(count(), ""), "General 2 notifications");
        assert_eq!(
            label(count(), "Ann: wow"),
            "General 2 notifications, Ann: wow"
        );
        assert_eq!(
            compose_label("General".to_owned(), None, "Ann: wow", "14:05"),
            "General, Ann: wow, 14:05"
        );
    }
}
