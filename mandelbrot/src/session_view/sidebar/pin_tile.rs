use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};

use super::room_row::setup_room_drag;
use crate::{
    components::{Avatar, NetworkBadge},
    i18n::{gettext_f, ngettext_f},
    prelude::*,
    session::{HighlightFlags, Room},
    utils::BoundObject,
};

mod imp {
    use std::cell::RefCell;

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/sidebar/pin_tile.ui")]
    #[properties(wrapper_type = super::SidebarPinTile)]
    pub struct SidebarPinTile {
        #[template_child]
        avatar: TemplateChild<Avatar>,
        #[template_child]
        call_mark: TemplateChild<gtk::Image>,
        #[template_child]
        preview: TemplateChild<gtk::Label>,
        #[template_child]
        badge: TemplateChild<gtk::Label>,
        #[template_child]
        name: TemplateChild<gtk::Label>,
        typing_handler: RefCell<Option<(glib::Object, glib::SignalHandlerId)>>,
        call_handler: RefCell<Option<(glib::Object, glib::SignalHandlerId)>>,
        /// The room represented by this tile.
        #[property(get, set = Self::set_room, explicit_notify, nullable)]
        room: BoundObject<Room>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarPinTile {
        const NAME: &'static str = "SidebarPinTile";
        type Type = super::SidebarPinTile;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            NetworkBadge::ensure_type();

            Self::bind_template(klass);

            klass.set_css_name("pin-tile");
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for SidebarPinTile {
        fn constructed(&self) {
            self.parent_constructed();
            setup_room_drag(self.obj().upcast_ref(), |widget| {
                widget.downcast_ref::<super::SidebarPinTile>()?.room()
            });
        }

        fn dispose(&self) {
            self.disconnect_activity();
        }
    }

    impl WidgetImpl for SidebarPinTile {
        fn root(&self) {
            self.parent_root();
            // The accessible label belongs to the parents, which are only all
            // there once the tile is in the window.
            self.update();
        }
    }

    impl BinImpl for SidebarPinTile {}

    impl SidebarPinTile {
        /// Set the room represented by this tile.
        fn set_room(&self, room: Option<Room>) {
            if self.room.obj() == room {
                return;
            }

            self.room.disconnect_signals();
            self.disconnect_activity();

            if let Some(room) = room {
                let update = clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_: &Room| {
                        imp.update();
                    }
                );
                let handlers = vec![
                    room.connect_highlight_notify(update.clone()),
                    room.connect_is_read_notify(update.clone()),
                    room.connect_notification_count_notify(update.clone()),
                    room.connect_latest_message_notify(update.clone()),
                    room.connect_display_name_notify(update.clone()),
                    room.connect_is_direct_notify(update.clone()),
                    room.connect_bridge_notify(update),
                ];

                let typing_list = room.typing_list();
                let handler = typing_list.connect_is_empty_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update();
                    }
                ));
                self.typing_handler
                    .replace(Some((typing_list.upcast(), handler)));

                if let Some(session) = room.session() {
                    let call_manager = session.call_manager();
                    let handler = call_manager.connect_room_call_active_changed(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, room_id, _| {
                            if imp.room.obj().is_some_and(|room| room.room_id() == room_id) {
                                imp.update();
                            }
                        }
                    ));
                    self.call_handler
                        .replace(Some((call_manager.upcast(), handler)));
                }

                self.room.set(room, handlers);
            }

            self.update();
            self.obj().notify_room();
        }

        fn disconnect_activity(&self) {
            for handler in [&self.typing_handler, &self.call_handler] {
                if let Some((object, handler)) = handler.take() {
                    object.disconnect(handler);
                }
            }
        }

        /// Update the marks of this tile according to the current state.
        fn update(&self) {
            let Some(room) = self.room.obj() else {
                return;
            };

            let count = room.notification_count();
            let is_unread = count > 0 || !room.is_read();
            let flags = room.highlight();
            let typing_list = room.typing_list();
            let is_typing = !typing_list.is_empty() && typing_list.n_items() > 0;
            let has_call = room
                .session()
                .is_some_and(|session| session.call_manager().is_call_active(room.room_id()));
            let message = room.latest_message();

            self.badge.set_visible(is_unread);
            self.badge.set_label(&badge_text(count));
            set_css_class(&*self.badge, "dot", count == 0);
            set_css_class(
                &*self.badge,
                "highlight",
                flags.contains(HighlightFlags::HIGHLIGHT),
            );
            set_css_class(&*self.name, "bold", flags.contains(HighlightFlags::BOLD));

            let preview = if is_typing {
                gettext("Typing…")
            } else if count > 0 {
                message.clone()
            } else {
                String::new()
            };
            self.preview.set_label(&preview);
            self.preview.set_visible(!preview.is_empty());

            self.call_mark.set_visible(has_call);

            // The child of the grid that holds the row that holds this tile is
            // what takes the focus.
            let Some(child) = self.obj().parent().and_then(|row| row.parent()) else {
                return;
            };

            let mut name = room.display_name();
            if let Some(bridge) = room.bridge() {
                name = gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', these are
                    // variable names. Presented to screen readers for a room bridged to another
                    // chat network, e.g. "Alice, on WhatsApp".
                    "{name}, on {network}",
                    &[("name", &name), ("network", &bridge.network_name())],
                );
            }

            let count_text = if count > 0 {
                Some(ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name. Presented to screen readers when a room has notifications
                    // for unread messages.
                    "1 notification",
                    "{count} notifications",
                    count as u32,
                    &[("count", &count.to_string())],
                ))
            } else {
                is_unread.then(|| gettext("Unread messages"))
            };
            let call_text = has_call.then(|| gettext("Call in progress"));

            child.update_property(&[gtk::accessible::Property::Label(&compose_label(
                name,
                [
                    Some(gettext("Pinned")),
                    count_text,
                    call_text,
                    (!preview.is_empty()).then_some(preview),
                ],
            ))]);
        }
    }
}

/// Add or remove a CSS class.
fn set_css_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// The text of the badge for the given count of notifications. It is empty
/// without notifications, for the dot of an unread room.
fn badge_text(count: u64) -> String {
    match count {
        0 => String::new(),
        1..=99 => count.to_string(),
        _ => "99+".to_owned(),
    }
}

/// The accessibility label of a tile, from the name of the room and what there
/// is to say about it.
fn compose_label(name: String, parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts
        .into_iter()
        .flatten()
        .fold(name, |label, part| format!("{label}, {part}"))
}

glib::wrapper! {
    /// A tile of the grid of pinned rooms: a large avatar over the name.
    pub struct SidebarPinTile(ObjectSubclass<imp::SidebarPinTile>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for SidebarPinTile {
    fn default() -> Self {
        glib::Object::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{badge_text, compose_label};

    #[test]
    fn the_badge_counts_up_to_ninety_nine() {
        assert_eq!(badge_text(0), "");
        assert_eq!(badge_text(7), "7");
        assert_eq!(badge_text(99), "99");
        assert_eq!(badge_text(100), "99+");
    }

    #[test]
    fn the_label_skips_what_there_is_nothing_to_say_about() {
        let label = |parts| compose_label("Ann".to_owned(), parts);

        assert_eq!(label([None, None]), "Ann");
        assert_eq!(
            label([Some("Pinned".to_owned()), Some("Typing…".to_owned())]),
            "Ann, Pinned, Typing…"
        );
    }
}
