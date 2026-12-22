use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone};
use ruma::OwnedRoomId;

use crate::{
    components::{PillSource, PillSourceRow},
    gettext_f,
    prelude::*,
    search_provider::match_rank,
    session::{Permissions, Room, RoomCategory, RoomList},
    utils::{ExpressionListModel, OneshotNotifier},
};

/// The maximum number of rooms in the list.
///
/// The other rooms can be found by searching.
const MAX_ROOMS: u32 = 50;

mod imp {
    use std::cell::{OnceCell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/room_picker_dialog.ui")]
    pub struct RoomPickerDialog {
        #[template_child]
        pub(super) file_label: TemplateChild<gtk::Label>,
        #[template_child]
        search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        stack: TemplateChild<gtk::Stack>,
        #[template_child]
        list_box: TemplateChild<gtk::ListBox>,
        /// The rooms that match the search, the most recent first.
        rooms: OnceCell<gio::ListModel>,
        /// The filter for the search.
        search_filter: OnceCell<gtk::CustomFilter>,
        /// The words to search for.
        search_terms: RefCell<Vec<String>>,
        notifier: OnceCell<OneshotNotifier<Option<OwnedRoomId>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RoomPickerDialog {
        const NAME: &'static str = "RoomPickerDialog";
        type Type = super::RoomPickerDialog;
        type ParentType = adw::Dialog;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for RoomPickerDialog {}

    impl WidgetImpl for RoomPickerDialog {}

    impl AdwDialogImpl for RoomPickerDialog {
        fn closed(&self) {
            if let Some(notifier) = self.notifier.get() {
                notifier.notify();
            }
        }
    }

    #[gtk::template_callbacks]
    impl RoomPickerDialog {
        /// The notifier for sending the response.
        pub(super) fn notifier(&self) -> &OneshotNotifier<Option<OwnedRoomId>> {
            self.notifier
                .get_or_init(|| OneshotNotifier::new("RoomPickerDialog"))
        }

        /// Set the list of rooms to choose from.
        pub(super) fn set_room_list(&self, room_list: &RoomList) {
            let category_expr = Room::this_expression("category");
            let can_send_expr = Room::this_expression("permissions")
                .chain_property::<Permissions>("can-send-message");
            let latest_activity_expr = Room::this_expression("latest-activity");

            // The permissions can be loaded after the room, so watch them too.
            let watched_rooms = ExpressionListModel::new();
            watched_rooms.set_expressions(vec![
                category_expr.upcast(),
                can_send_expr.upcast(),
                Room::this_expression("is-tombstoned").upcast(),
                Room::this_expression("display-name").upcast(),
                latest_activity_expr.clone().upcast(),
            ]);
            watched_rooms.set_model(Some(room_list.clone()));

            let can_share_filter = gtk::CustomFilter::new(|item| {
                item.downcast_ref::<Room>().is_some_and(|room| {
                    matches!(
                        room.category(),
                        RoomCategory::Favorite | RoomCategory::Normal | RoomCategory::LowPriority
                    ) && !room.is_tombstoned()
                        && room.permissions().can_send_message()
                })
            });
            let search_filter = gtk::CustomFilter::new(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                false,
                move |item| {
                    let terms = imp.search_terms.borrow();
                    terms.is_empty()
                        || item
                            .downcast_ref::<Room>()
                            .is_some_and(|room| match_rank(&room.display_name(), &terms).is_some())
                }
            ));
            let filter = gtk::EveryFilter::new();
            filter.append(can_share_filter);
            filter.append(search_filter.clone());
            self.search_filter
                .set(search_filter)
                .expect("the list of rooms should only be set once");

            let sorter = gtk::NumericSorter::builder()
                .expression(latest_activity_expr)
                .sort_order(gtk::SortType::Descending)
                .build();
            let filtered_rooms = gtk::FilterListModel::new(Some(watched_rooms), Some(filter));
            let sorted_rooms = gtk::SortListModel::new(Some(filtered_rooms), Some(sorter));
            let rooms = gtk::SliceListModel::new(Some(sorted_rooms), 0, MAX_ROOMS)
                .upcast::<gio::ListModel>();

            rooms.connect_items_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _, _, _| {
                    imp.update_visible_page();
                }
            ));
            self.list_box.bind_model(Some(&rooms), |item| {
                let row = PillSourceRow::new();
                row.set_source(item.downcast_ref::<PillSource>().cloned());
                row.upcast()
            });
            self.rooms
                .set(rooms)
                .expect("the list of rooms should only be set once");

            self.update_visible_page();
        }

        /// Update the visible page for the current list of rooms.
        fn update_visible_page(&self) {
            let is_empty = self.rooms.get().is_none_or(|rooms| rooms.n_items() == 0);
            let page = if !is_empty {
                "rooms"
            } else if self.search_terms.borrow().is_empty() {
                "no-rooms"
            } else {
                "no-results"
            };
            self.stack.set_visible_child_name(page);
        }

        /// Handle when the text of the search changed.
        #[template_callback]
        fn search_changed(&self) {
            let terms = self
                .search_entry
                .text()
                .split_whitespace()
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>();
            if *self.search_terms.borrow() == terms {
                return;
            }
            self.search_terms.replace(terms);

            if let Some(filter) = self.search_filter.get() {
                filter.changed(gtk::FilterChange::Different);
            }
            self.update_visible_page();
        }

        /// Select the room at the given position.
        fn select(&self, position: u32) {
            let Some(room) = self
                .rooms
                .get()
                .and_then(|rooms| rooms.item(position))
                .and_downcast::<Room>()
            else {
                return;
            };

            self.notifier()
                .notify_value(Some(room.room_id().to_owned()));
            self.obj().close();
        }

        /// Select the room of the given row.
        #[template_callback]
        fn select_row(&self, row: &gtk::ListBoxRow) {
            if let Ok(position) = u32::try_from(row.index()) {
                self.select(position);
            }
        }

        /// Select the first room found by the search.
        #[template_callback]
        fn select_first(&self) {
            // The search is delayed while typing.
            self.search_changed();

            if !self.search_terms.borrow().is_empty() {
                self.select(0);
            }
        }

        /// Close the dialog without selecting a room.
        #[template_callback]
        fn cancel(&self) {
            self.obj().close();
        }
    }
}

glib::wrapper! {
    /// A dialog to choose the room where a file is shared.
    ///
    /// Should be used by calling [`Self::choose_room()`].
    pub struct RoomPickerDialog(ObjectSubclass<imp::RoomPickerDialog>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

impl RoomPickerDialog {
    /// Construct a dialog to share the file with the given name in one of the
    /// given rooms.
    pub(crate) fn new(room_list: &RoomList, filename: &str) -> Self {
        let obj = glib::Object::new::<Self>();
        let imp = obj.imp();

        imp.file_label.set_label(&gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "Choose where to share “{filename}”",
            &[("filename", filename)],
        ));
        imp.set_room_list(room_list);

        obj
    }

    /// Open this dialog to choose a room.
    ///
    /// Returns `None` if the dialog was closed without choosing one.
    pub(crate) async fn choose_room(&self, parent: &impl IsA<gtk::Widget>) -> Option<OwnedRoomId> {
        let receiver = self.imp().notifier().listen();

        self.present(Some(parent));

        receiver.await
    }
}
