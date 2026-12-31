use std::collections::HashSet;

use gettextrs::gettext;
use gtk::{gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use ruma::{OwnedMxcUri, OwnedRoomId};

use super::space_graph::{UnreadSummary, UnreadTally, contains_room};
use crate::{
    components::{AvatarData, AvatarImage, AvatarUriSource},
    prelude::*,
    session::{HighlightFlags, Room, RoomList, Session},
    utils::ExpressionListModel,
};

mod imp {
    use std::{
        cell::{Cell, RefCell},
        marker::PhantomData,
    };

    use super::*;

    #[derive(Debug, glib::Properties)]
    #[properties(wrapper_type = super::SidebarSpaceItem)]
    pub struct SidebarSpaceItem {
        /// The space of this item, or `None` for the "Home" item or a
        /// bridged network filter.
        #[property(get, construct_only, nullable)]
        space: RefCell<Option<Room>>,
        /// The bridged network name if this item is a network filter.
        #[property(get, construct_only, nullable)]
        network_name: RefCell<Option<String>>,
        /// Whether this is the "Home" item.
        #[property(get = Self::is_home)]
        is_home: PhantomData<bool>,
        /// The display name of this item.
        #[property(get = Self::display_name)]
        display_name: PhantomData<String>,
        /// The avatar data of this item, if it is a space or network filter.
        #[property(get = Self::avatar_data, nullable)]
        avatar_data: PhantomData<Option<AvatarData>>,
        /// The avatar data for a bridged network filter.
        network_avatar: RefCell<Option<AvatarData>>,
        /// The total number of unread notifications in the rooms of this item.
        #[property(get)]
        notification_count: Cell<u64>,
        /// Whether any of the rooms of this item have unread notifications.
        #[property(get)]
        has_notifications: Cell<bool>,
        /// The aggregated highlight state of the rooms of this item.
        #[property(get)]
        highlight: Cell<HighlightFlags>,
        /// Whether all the rooms of this item are read.
        #[property(get)]
        is_read: Cell<bool>,
        /// The IDs of the rooms in this item, or `None` for all the rooms.
        room_ids: RefCell<Option<HashSet<OwnedRoomId>>>,
        /// The filter of the rooms in this item.
        filter: gtk::CustomFilter,
        /// The model watching the unread state of the rooms in this item.
        expr_model: ExpressionListModel,
        /// The running total of the unread state of the rooms in this item.
        unread_tally: RefCell<UnreadTally>,
        /// The handler of the display name of the space.
        display_name_handler: RefCell<Option<glib::SignalHandlerId>>,
    }

    impl Default for SidebarSpaceItem {
        fn default() -> Self {
            Self {
                space: Default::default(),
                network_name: Default::default(),
                is_home: PhantomData,
                display_name: PhantomData,
                avatar_data: PhantomData,
                network_avatar: Default::default(),
                notification_count: Default::default(),
                has_notifications: Default::default(),
                highlight: Default::default(),
                is_read: Cell::new(true),
                room_ids: Default::default(),
                filter: Default::default(),
                expr_model: Default::default(),
                unread_tally: Default::default(),
                display_name_handler: Default::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarSpaceItem {
        const NAME: &'static str = "SidebarSpaceItem";
        type Type = super::SidebarSpaceItem;
    }

    #[glib::derived_properties]
    impl ObjectImpl for SidebarSpaceItem {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();

            if let Some(space) = obj.space() {
                let handler = space.connect_display_name_notify(clone!(
                    #[weak]
                    obj,
                    move |_| {
                        obj.notify_display_name();
                    }
                ));
                self.display_name_handler.replace(Some(handler));
            }

            self.filter.set_filter_func(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                false,
                move |item| {
                    let Some(room) = item.downcast_ref::<Room>() else {
                        return false;
                    };

                    if let Some(network_name) = imp.network_name.borrow().as_deref() {
                        return room
                            .bridge()
                            .is_some_and(|bridge| bridge.network_name() == network_name);
                    }

                    imp.room_ids.borrow().as_ref().is_none_or(|room_ids| {
                        contains_room(
                            room_ids,
                            room.room_id(),
                            room.predecessor_id().map(|id| &**id),
                        )
                    })
                }
            ));

            self.expr_model.set_expressions(vec![
                Room::this_expression("category").upcast(),
                Room::this_expression("notification-count").upcast(),
                Room::this_expression("highlight").upcast(),
                Room::this_expression("is-read").upcast(),
            ]);
            self.expr_model.connect_items_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |model, position, removed, added| {
                    imp.update_unread_state(model, position, removed, added);
                }
            ));
        }

        fn dispose(&self) {
            if let Some(handler) = self.display_name_handler.take()
                && let Some(space) = self.space.borrow().as_ref()
            {
                space.disconnect(handler);
            }

            // Stop watching the rooms.
            self.expr_model.set_model(None::<gio::ListModel>);
        }
    }

    impl SidebarSpaceItem {
        /// Set the list of rooms to watch.
        pub(super) fn set_room_list(&self, room_list: &RoomList) {
            let filter_model =
                gtk::FilterListModel::new(Some(room_list.clone()), Some(self.filter.clone()));
            self.expr_model.set_model(Some(filter_model));
        }

        /// Whether this is the "Home" item.
        fn is_home(&self) -> bool {
            self.space.borrow().is_none() && self.network_name.borrow().is_none()
        }

        /// The display name of this item.
        fn display_name(&self) -> String {
            if let Some(space) = &*self.space.borrow() {
                space.display_name()
            } else if let Some(network_name) = &*self.network_name.borrow() {
                network_name.clone()
            } else {
                // Translators: The item of the space switcher that shows all the rooms.
                gettext("Home")
            }
        }

        /// The avatar data of this item, if it is a space or network filter.
        fn avatar_data(&self) -> Option<AvatarData> {
            if let Some(space) = self.space.borrow().as_ref() {
                Some(space.avatar_data())
            } else {
                self.network_avatar.borrow().clone()
            }
        }

        /// Set or update the avatar for a bridged network filter.
        pub(super) fn set_network_avatar(
            &self,
            session: &Session,
            network_name: &str,
            icon: Option<OwnedMxcUri>,
        ) {
            let icon = icon.filter(|uri| uri.is_valid());
            let mut network_avatar = self.network_avatar.borrow_mut();
            if let Some(existing) = network_avatar.as_ref() {
                let current_icon = existing.image().and_then(|i| i.uri());
                if current_icon != icon {
                    existing.set_image(icon.map(|uri| {
                        AvatarImage::new(session, AvatarUriSource::Room, Some(uri), None)
                    }));
                }
            } else {
                let data = AvatarData::new();
                data.set_display_name(network_name.to_owned());
                data.set_image(
                    icon.map(|uri| {
                        AvatarImage::new(session, AvatarUriSource::Room, Some(uri), None)
                    }),
                );
                *network_avatar = Some(data);
                drop(network_avatar);
                self.obj().notify_avatar_data();
            }
        }

        /// Re-run the filter over the room list.
        pub(super) fn refresh_filter(&self) {
            self.filter.changed(gtk::FilterChange::Different);
        }

        /// Set the IDs of the rooms in this item.
        pub(super) fn set_room_ids(&self, room_ids: Option<HashSet<OwnedRoomId>>) {
            if *self.room_ids.borrow() == room_ids {
                return;
            }

            self.room_ids.replace(room_ids);
            self.filter.changed(gtk::FilterChange::Different);
        }

        /// Update the aggregated unread state of the rooms of this item, after
        /// the given change of the model.
        fn update_unread_state(
            &self,
            model: &ExpressionListModel,
            position: u32,
            removed: u32,
            added: u32,
        ) {
            let contribution = |position| {
                let mut summary = UnreadSummary::default();
                if let Some(room) = model.item(position).and_downcast::<Room>() {
                    summary.add(
                        room.category(),
                        room.notification_count(),
                        room.highlight(),
                        room.is_read(),
                    );
                }
                summary
            };

            let summary = {
                let mut tally = self.unread_tally.borrow_mut();
                tally.splice(
                    position as usize,
                    removed as usize,
                    (position..position + added).map(contribution),
                );
                tally.summary()
            };

            let obj = self.obj();
            let _guard = obj.freeze_notify();

            if self.notification_count.get() != summary.notification_count {
                self.notification_count.set(summary.notification_count);
                obj.notify_notification_count();
            }

            if self.has_notifications.get() != summary.has_notifications() {
                self.has_notifications.set(summary.has_notifications());
                obj.notify_has_notifications();
            }

            if self.highlight.get() != summary.highlight {
                self.highlight.set(summary.highlight);
                obj.notify_highlight();
            }

            if self.is_read.get() != summary.is_read {
                self.is_read.set(summary.is_read);
                obj.notify_is_read();
            }
        }
    }
}

glib::wrapper! {
    /// An item of the space switcher of the sidebar: a space, or "Home".
    ///
    /// It aggregates the unread state of all the rooms it contains, including
    /// the rooms of its subspaces.
    pub struct SidebarSpaceItem(ObjectSubclass<imp::SidebarSpaceItem>);
}

impl SidebarSpaceItem {
    /// Construct a new `SidebarSpaceItem` for the given space, or "Home" if
    /// it is `None`, watching the rooms of the given list.
    pub(crate) fn new(room_list: &RoomList, space: Option<&Room>) -> Self {
        let obj = glib::Object::builder::<Self>()
            .property("space", space)
            .build();
        obj.imp().set_room_list(room_list);
        obj
    }

    /// Construct a new `SidebarSpaceItem` filtering rooms by `network_name`.
    pub(crate) fn new_network(
        room_list: &RoomList,
        session: &Session,
        network_name: &str,
        icon: Option<OwnedMxcUri>,
    ) -> Self {
        let obj = glib::Object::builder::<Self>()
            .property("network-name", network_name)
            .build();
        obj.imp().set_network_avatar(session, network_name, icon);
        obj.imp().set_room_list(room_list);
        obj
    }

    /// Update the icon of a network filter item.
    pub(crate) fn update_network_icon(
        &self,
        session: &Session,
        network_name: &str,
        icon: Option<OwnedMxcUri>,
    ) {
        self.imp().set_network_avatar(session, network_name, icon);
    }

    /// Re-run the filter over the room list, e.g. when room bridge metadata
    /// changes.
    pub(crate) fn refresh_filter(&self) {
        self.imp().refresh_filter();
    }

    /// Set the IDs of the rooms in this item.
    ///
    /// `None` means that it contains all the rooms.
    pub(crate) fn set_room_ids(&self, room_ids: Option<HashSet<OwnedRoomId>>) {
        self.imp().set_room_ids(room_ids);
    }
}
