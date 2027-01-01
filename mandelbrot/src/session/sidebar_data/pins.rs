use gettextrs::gettext;
use gtk::{glib, glib::clone, prelude::*, subclass::prelude::*};

use crate::{
    session::{Room, RoomCategory, RoomList},
    utils::ExpressionListModel,
};

/// How many chats can be pinned from here. Favourites added by other Matrix
/// clients can exceed it, and all of them are shown.
pub const MAX_PINNED: usize = 6;

/// Whether one more chat can be pinned, with `pinned` chats pinned already.
pub fn can_pin_more(pinned: usize) -> bool {
    pinned < MAX_PINNED
}

mod imp {
    use std::{
        cell::{Cell, OnceCell},
        marker::PhantomData,
    };

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::SidebarPins)]
    pub struct SidebarPins {
        /// The name of the grid.
        ///
        /// The search of the sidebar reads this property of every item, so
        /// each of them needs it.
        #[property(get = Self::display_name)]
        display_name: PhantomData<String>,
        /// The pinned rooms, the most recently active first.
        #[property(get)]
        rooms: OnceCell<gtk::SortListModel>,
        /// Whether the sidebar is narrowed down, by a search, a space or a
        /// network. The pinned rooms are rows like any other then.
        is_narrowed: Cell<bool>,
        /// Whether the grid of pinned rooms should be shown.
        #[property(get)]
        is_shown: Cell<bool>,
        /// The filter of the rows of the favorite rooms, which only lets rooms
        /// through while they are not in the grid.
        pub(super) row_filter: gtk::CustomFilter,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarPins {
        const NAME: &'static str = "SidebarPins";
        type Type = super::SidebarPins;
    }

    #[glib::derived_properties]
    impl ObjectImpl for SidebarPins {
        fn constructed(&self) {
            self.parent_constructed();

            self.row_filter.set_filter_func(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                true,
                move |_| imp.is_narrowed.get()
            ));
        }
    }

    impl SidebarPins {
        /// The name of the grid.
        #[allow(clippy::unused_self)]
        fn display_name(&self) -> String {
            gettext("Pinned")
        }

        /// Set the list of rooms, with the filter of the selected space.
        pub(super) fn set_room_list(&self, room_list: &RoomList, space_filter: &gtk::CustomFilter) {
            let category_filter = gtk::CustomFilter::new(|item| {
                item.downcast_ref::<Room>()
                    .is_some_and(|room| room.category() == RoomCategory::Favorite)
            });
            let filters = gtk::EveryFilter::new();
            filters.append(category_filter.clone());
            filters.append(space_filter.clone());

            // The category is watched through an expression, so that the
            // filter is evaluated again when it changes.
            let category_model = ExpressionListModel::new();
            category_model.set_expressions(vec![Room::this_expression("category").upcast()]);
            category_model.set_model(Some(room_list.clone()));
            let filter_model = gtk::FilterListModel::builder()
                .model(&category_model)
                .filter(&filters)
                .watch_items(true)
                .build();
            category_model.connect_items_changed(clone!(
                #[weak]
                category_filter,
                move |_, _, _, _| {
                    category_filter.changed(gtk::FilterChange::Different);
                }
            ));

            let latest_activity = Room::this_expression("latest-activity");
            let sorter = gtk::NumericSorter::builder()
                .expression(&latest_activity)
                .sort_order(gtk::SortType::Descending)
                .build();
            let activity_model = ExpressionListModel::new();
            activity_model.set_expressions(vec![latest_activity.upcast()]);
            activity_model.set_model(Some(filter_model));
            let sort_model = gtk::SortListModel::new(Some(activity_model), Some(sorter));

            sort_model.connect_items_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _, _, _| {
                    imp.update_is_shown();
                }
            ));
            self.rooms
                .set(sort_model)
                .expect("rooms should be uninitialized");
            self.update_is_shown();
        }

        /// Set whether the sidebar is narrowed down.
        pub(super) fn set_is_narrowed(&self, is_narrowed: bool) {
            if self.is_narrowed.replace(is_narrowed) == is_narrowed {
                return;
            }

            self.row_filter.changed(gtk::FilterChange::Different);
            self.update_is_shown();
        }

        /// Update whether the grid should be shown.
        fn update_is_shown(&self) {
            let is_shown = !self.is_narrowed.get()
                && self.rooms.get().is_some_and(|rooms| rooms.n_items() > 0);

            if self.is_shown.replace(is_shown) != is_shown {
                self.obj().notify_is_shown();
            }
        }
    }
}

glib::wrapper! {
    /// The item of the sidebar that holds the grid of pinned rooms.
    ///
    /// A pinned room is a room with the `m.favourite` tag.
    pub struct SidebarPins(ObjectSubclass<imp::SidebarPins>);
}

impl SidebarPins {
    /// Construct the pins of the rooms of the given list that pass the given
    /// filter.
    pub(super) fn new(room_list: &RoomList, space_filter: &gtk::CustomFilter) -> Self {
        let obj = glib::Object::new::<Self>();
        obj.imp().set_room_list(room_list, space_filter);
        obj
    }

    /// The filter of the rows of the favorite rooms.
    pub(super) fn row_filter(&self) -> gtk::CustomFilter {
        self.imp().row_filter.clone()
    }

    /// Set whether the sidebar is narrowed down.
    pub(super) fn set_is_narrowed(&self, is_narrowed: bool) {
        self.imp().set_is_narrowed(is_narrowed);
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_PINNED, can_pin_more};

    #[test]
    fn pins_stop_at_the_limit() {
        assert!(can_pin_more(0));
        assert!(can_pin_more(MAX_PINNED - 1));
        assert!(!can_pin_more(MAX_PINNED));
        assert!(!can_pin_more(MAX_PINNED + 3));
    }
}
