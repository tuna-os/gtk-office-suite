//! The mark of the network a bridged room is on, for the corner of its avatar.

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone};

use super::Avatar;
use crate::{
    Application,
    session::{Room, RoomBridge},
    utils::BoundObject,
};

/// The setting that shows or hides the network marks.
pub(crate) const SETTINGS_KEY_SHOW_NETWORK_BADGES: &str = "show-network-badges";

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::NetworkBadge)]
    pub struct NetworkBadge {
        avatar: OnceCell<Avatar>,
        /// The room whose network is shown.
        #[property(get, set = Self::set_room, explicit_notify, nullable)]
        room: BoundObject<Room>,
        /// The size of the mark, in pixels.
        #[property(get = Self::size, set = Self::set_size, explicit_notify, default = 12)]
        size: Cell<i32>,
        /// The bridge of the room and our handlers on it.
        bridge: BoundObject<RoomBridge>,
        /// The handler for changes of the icon of the bridge.
        icon_handler: RefCell<Option<(crate::components::AvatarData, glib::SignalHandlerId)>>,
        settings_handler: RefCell<Option<(gio::Settings, glib::SignalHandlerId)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NetworkBadge {
        const NAME: &'static str = "NetworkBadge";
        type Type = super::NetworkBadge;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for NetworkBadge {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();

            let avatar = self.avatar();
            avatar.set_size(12);
            avatar.set_accessible_role(gtk::AccessibleRole::Presentation);
            obj.set_child(Some(avatar));
            obj.add_css_class("network-badge");
            obj.set_visible(false);

            // Widget tests have no application; the marks are shown there.
            if let Some(app) = gio::Application::default().and_downcast::<Application>() {
                let settings = app.settings();
                let handler = settings.connect_changed(
                    Some(SETTINGS_KEY_SHOW_NETWORK_BADGES),
                    clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _| imp.update_visibility()
                    ),
                );
                self.settings_handler.replace(Some((settings, handler)));
            }
        }

        fn dispose(&self) {
            if let Some((settings, handler)) = self.settings_handler.take() {
                settings.disconnect(handler);
            }
            self.disconnect_icon();
            self.bridge.disconnect_signals();
            self.room.disconnect_signals();
        }
    }

    impl WidgetImpl for NetworkBadge {}
    impl BinImpl for NetworkBadge {}

    impl NetworkBadge {
        fn avatar(&self) -> &Avatar {
            self.avatar.get_or_init(Avatar::new)
        }

        fn size(&self) -> i32 {
            self.avatar().size()
        }

        fn set_size(&self, size: i32) {
            if self.avatar().size() == size {
                return;
            }
            self.avatar().set_size(size);
            self.size.set(size);
            self.obj().notify_size();
        }

        /// Set the room whose network is shown.
        fn set_room(&self, room: Option<Room>) {
            if self.room.obj() == room {
                return;
            }
            self.room.disconnect_signals();

            if let Some(room) = room {
                // Notified when the bridge of the room comes or goes.
                let handler = room.connect_is_bridged_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| imp.update_bridge()
                ));
                self.room.set(room, vec![handler]);
            }

            self.update_bridge();
            self.obj().notify_room();
        }

        /// Follow the bridge of the room.
        fn update_bridge(&self) {
            self.disconnect_icon();
            self.bridge.disconnect_signals();

            let bridge = self.room.obj().and_then(|room| room.bridge());
            if let Some(bridge) = bridge {
                let data = bridge.network_avatar();
                self.avatar().set_data(Some(data.clone()));

                let icon_handler = data.connect_image_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| imp.update_visibility()
                ));
                self.icon_handler.replace(Some((data, icon_handler)));

                let name_handler = bridge.connect_network_name_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| imp.update_tooltip()
                ));
                self.bridge.set(bridge, vec![name_handler]);
            } else {
                self.avatar()
                    .set_data(None::<crate::components::AvatarData>);
            }

            self.update_tooltip();
            self.update_visibility();
        }

        fn disconnect_icon(&self) {
            if let Some((data, handler)) = self.icon_handler.take() {
                data.disconnect(handler);
            }
        }

        fn update_tooltip(&self) {
            let name = self.bridge.obj().map(|bridge| bridge.network_name());
            self.obj().set_tooltip_text(name.as_deref());
        }

        /// Whether the mark is shown: the user wants marks, and the bridge
        /// gives an icon. A lone letter would look like somebody's picture.
        fn update_visibility(&self) {
            let wanted = self
                .settings_handler
                .borrow()
                .as_ref()
                .is_none_or(|(settings, _)| settings.boolean(SETTINGS_KEY_SHOW_NETWORK_BADGES));
            let has_icon = self
                .bridge
                .obj()
                .is_some_and(|bridge| bridge.network_avatar().image().is_some());
            self.obj().set_visible(wanted && has_icon);
        }
    }
}

glib::wrapper! {
    /// The mark of the network a bridged room is on. It hides itself when
    /// there is nothing to show or the user turned the marks off.
    pub struct NetworkBadge(ObjectSubclass<imp::NetworkBadge>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}
