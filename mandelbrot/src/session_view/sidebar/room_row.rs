use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gdk, glib, glib::clone};

use super::SidebarRow;
use crate::{
    Application,
    components::Avatar,
    i18n::{gettext_f, ngettext_f},
    prelude::*,
    session::{HighlightFlags, Room, RoomBridge, RoomCategory},
    system_settings::ClockFormat,
    utils::{BoundObject, TemplateCallbacks},
};

/// The interval at which the time of the latest message is updated, in seconds.
const TIME_UPDATE_INTERVAL: u32 = 5 * 60;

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
        #[template_child]
        notification_count: TemplateChild<gtk::Label>,
        /// The room represented by this row.
        #[property(get, set = Self::set_room, explicit_notify, nullable)]
        room: BoundObject<Room>,
        /// The handler for the 12h/24h time preference.
        clock_format_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// The timeout to update the time of the latest message when the day
        /// changes.
        time_timeout: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarRoomRow {
        const NAME: &'static str = "SidebarRoomRow";
        type Type = super::SidebarRoomRow;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            RoomBridge::ensure_type();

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

            let handler = Application::default()
                .system_settings()
                .connect_clock_format_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_latest_message_time();
                    }
                ));
            self.clock_format_handler.replace(Some(handler));
        }

        fn dispose(&self) {
            if let Some(handler) = self.clock_format_handler.take() {
                Application::default().system_settings().disconnect(handler);
            }
        }
    }

    impl WidgetImpl for SidebarRoomRow {
        fn map(&self) {
            self.parent_map();
            self.update_latest_message_time();
        }

        fn unmap(&self) {
            self.parent_unmap();
            self.remove_time_timeout();
        }
    }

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
                let category_handler = room.connect_category_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_display_name();
                    }
                ));
                let latest_message_handler = room.connect_latest_message_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_latest_message();
                        imp.update_accessibility_label();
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
                        latest_message_handler,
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

        /// Update the latest message of the room.
        fn update_latest_message(&self) {
            let room = self.room.obj();
            let text = room.as_ref().and_then(Room::latest_message_text);

            self.latest_message
                .set_label(text.as_deref().unwrap_or_default());
            self.latest_message.set_visible(text.is_some());

            let has_failed = room.is_some_and(|room| room.has_latest_message_failed());
            if has_failed {
                self.latest_message.add_css_class("error");
                self.latest_message.remove_css_class("dimmed");
            } else {
                self.latest_message.remove_css_class("error");
                self.latest_message.add_css_class("dimmed");
            }

            self.update_latest_message_time();
        }

        /// Update the time of the latest message, and keep it up to date while
        /// it can be seen.
        fn update_latest_message_time(&self) {
            self.remove_time_timeout();

            let date = self.room.obj().and_then(|room| room.latest_message_date());
            let now = glib::DateTime::now_local().ok();
            let time = date.zip(now).map(|(date, now)| {
                let clock_format = Application::default().system_settings().clock_format();
                latest_message_time(&date, &now, clock_format)
            });

            self.latest_message_time
                .set_label(time.as_deref().unwrap_or_default());
            self.latest_message_time.set_visible(time.is_some());

            if time.is_some() && self.obj().is_mapped() {
                // Look again regularly rather than at midnight, because the time during
                // which the system is suspended does not count for timeouts.
                let timeout = glib::timeout_add_seconds_local_once(
                    TIME_UPDATE_INTERVAL,
                    clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move || {
                            imp.time_timeout.take();
                            imp.update_latest_message_time();
                        }
                    ),
                );
                self.time_timeout.replace(Some(timeout));
            }
        }

        /// Remove the timeout to update the time of the latest message.
        fn remove_time_timeout(&self) {
            if let Some(timeout) = self.time_timeout.take() {
                timeout.remove();
            }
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

            let name = match room.latest_message_text() {
                Some(message) => format!("{name}, {message}"),
                None => name,
            };

            if room.notification_count() > 0 {
                let count = ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name. Presented to screen readers when a room has notifications
                    // for unread messages.
                    "1 notification",
                    "{count} notifications",
                    room.notification_count() as u32,
                    &[("count", &room.notification_count().to_string())],
                );
                format!("{name} {count}")
            } else {
                name
            }
        }
    }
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

/// How to show the time of the latest message of a room, given the current
/// time.
///
/// This gets less precise as the message gets older.
fn latest_message_time(
    date: &glib::DateTime,
    now: &glib::DateTime,
    clock_format: ClockFormat,
) -> String {
    let days = days_between(date, now);

    let format = if days <= 0 {
        // The clock of the server can be ahead of ours, so this can be tomorrow.
        match clock_format {
            ClockFormat::TwelveHours => "%-I:%M %p".to_owned(),
            ClockFormat::TwentyFourHours => "%R".to_owned(),
        }
    } else if days == 1 {
        return gettext("Yesterday");
    } else if days < 7 {
        "%a".to_owned()
    } else if date.year() == now.year() {
        // Translators: This is a short date format without the year, in the room list.
        // For example, "May 5".
        // Please use `-` before specifiers that add spaces on single digits. See `man
        // strftime` or the documentation of g_date_time_format for the available
        // specifiers: <https://docs.gtk.org/glib/method.DateTime.format.html>
        gettext("%b %-e")
    } else {
        "%x".to_owned()
    };

    date.format(&format).map(Into::into).unwrap_or_default()
}

/// The number of midnights between the two given dates.
fn days_between(from: &glib::DateTime, to: &glib::DateTime) -> i64 {
    let julian = |date: &glib::DateTime| {
        let (year, month, day) = date.ymd();
        glib::Date::from_dmy(
            u8::try_from(day).unwrap_or(1),
            glib::DateMonth::__Unknown(month),
            u16::try_from(year).unwrap_or(1),
        )
        .map_or(0, |date| i64::from(date.julian()))
    };

    julian(to) - julian(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: i32, day: i32, hour: i32) -> glib::DateTime {
        glib::DateTime::from_utc(year, month, day, hour, 5, 0.0).unwrap()
    }

    #[test]
    fn time_gets_less_precise() {
        let now = date(2026, 3, 2, 14);
        let time = |date| latest_message_time(&date, &now, ClockFormat::TwentyFourHours);

        assert_eq!(time(date(2026, 3, 2, 9)), "09:05");
        // Less than 24 hours ago, but on the day before.
        assert_eq!(time(date(2026, 3, 1, 23)), "Yesterday");
        assert_eq!(time(date(2026, 2, 28, 12)), "Sat");
        assert_eq!(time(date(2026, 2, 24, 12)), "Tue");
        // One week ago would be ambiguous with today.
        assert_eq!(time(date(2026, 2, 23, 12)), "Feb 23");
        // The date format of the locale, whose year has two or four digits
        // depending on the version of GLib.
        let last_year = date(2025, 12, 31, 12);
        assert_eq!(time(last_year.clone()), last_year.format("%x").unwrap());
        // The clock of the server is ahead.
        assert_eq!(time(date(2026, 3, 3, 0)), "00:05");
    }

    #[test]
    fn time_follows_the_clock_format() {
        let now = date(2026, 3, 2, 14);
        assert_eq!(
            latest_message_time(&date(2026, 3, 2, 13), &now, ClockFormat::TwelveHours),
            "1:05 PM"
        );
    }
}
