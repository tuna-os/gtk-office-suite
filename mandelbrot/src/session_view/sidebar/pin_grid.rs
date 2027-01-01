use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};

use super::{Sidebar, SidebarRow};
use crate::session::{Room, SidebarPins};

mod imp {
    use std::cell::RefCell;

    use super::*;

    #[derive(Debug, Default)]
    pub struct SidebarPinGrid {
        flow_box: gtk::FlowBox,
        pins: RefCell<Option<SidebarPins>>,
        sidebar: glib::WeakRef<Sidebar>,
        selection_handler: RefCell<Option<(gtk::SelectionModel, glib::SignalHandlerId)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SidebarPinGrid {
        const NAME: &'static str = "SidebarPinGrid";
        type Type = super::SidebarPinGrid;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("pin-grid");
        }
    }

    impl ObjectImpl for SidebarPinGrid {
        fn constructed(&self) {
            self.parent_constructed();

            let flow_box = &self.flow_box;
            flow_box.set_homogeneous(true);
            flow_box.set_selection_mode(gtk::SelectionMode::None);
            flow_box.set_activate_on_single_click(true);
            flow_box.set_min_children_per_line(2);
            flow_box.set_max_children_per_line(6);
            flow_box.set_valign(gtk::Align::Start);
            flow_box.update_property(&[gtk::accessible::Property::Label(&gettext("Pinned"))]);

            flow_box.connect_child_activated(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, child| {
                    imp.open(child);
                }
            ));

            // The tiles cannot see the keys for the context menu, because the
            // focus is on the children of the flow box around them.
            let shortcuts = gtk::ShortcutController::new();
            shortcuts.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string("Menu|<Shift>F10"),
                Some(gtk::CallbackAction::new(|flow_box, _| {
                    let row = flow_box
                        .focus_child()
                        .and_downcast::<gtk::FlowBoxChild>()
                        .and_then(|child| child.child());
                    match row {
                        Some(row) if row.activate_action("context-menu.activate", None).is_ok() => {
                            glib::Propagation::Stop
                        }
                        _ => glib::Propagation::Proceed,
                    }
                })),
            ));
            // The flow box only activates the child under its own cursor, which
            // does not follow the focus when it is moved with Tab.
            let activate = gtk::ShortcutController::new();
            activate.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string("Return|KP_Enter|ISO_Enter|space"),
                Some(gtk::CallbackAction::new(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    #[upgrade_or]
                    glib::Propagation::Proceed,
                    move |flow_box, _| {
                        let child = flow_box
                            .downcast_ref::<gtk::FlowBox>()
                            .and_then(gtk::FlowBox::focus_child)
                            .and_downcast::<gtk::FlowBoxChild>();
                        match child {
                            Some(child) => {
                                imp.open(&child);
                                glib::Propagation::Stop
                            }
                            None => glib::Propagation::Proceed,
                        }
                    }
                ))),
            ));
            flow_box.add_controller(shortcuts);
            flow_box.add_controller(activate);

            self.obj().set_child(Some(flow_box));
        }

        fn dispose(&self) {
            self.disconnect_selection();
        }
    }

    impl WidgetImpl for SidebarPinGrid {}
    impl BinImpl for SidebarPinGrid {}

    impl SidebarPinGrid {
        /// Set the pins to show, as part of the given sidebar.
        pub(super) fn set_pins(&self, sidebar: Option<Sidebar>, pins: Option<SidebarPins>) {
            if *self.pins.borrow() == pins && self.sidebar.upgrade() == sidebar {
                self.update_selected();
                return;
            }

            self.disconnect_selection();
            self.sidebar.set(sidebar.as_ref());
            self.pins.replace(pins.clone());

            let (Some(sidebar), Some(pins)) = (sidebar, pins) else {
                self.flow_box
                    .bind_model(None::<&gtk::SortListModel>, |_| unreachable!());
                return;
            };

            self.flow_box.bind_model(
                Some(&pins.rooms()),
                clone!(
                    #[weak]
                    sidebar,
                    #[weak(rename_to = imp)]
                    self,
                    #[upgrade_or_else]
                    || gtk::FlowBoxChild::new().upcast(),
                    move |room| {
                        let child = gtk::FlowBoxChild::new();
                        let row = SidebarRow::new_tile(&sidebar);
                        child.set_child(Some(&row));
                        child.update_property(&[gtk::accessible::Property::HasPopup(true)]);
                        row.set_item(Some(room.clone()));
                        imp.update_child_selected(&child);
                        child.upcast()
                    }
                ),
            );

            if let Some(list_model) = sidebar.list_model() {
                let selection = list_model.selection_model();
                let handler = selection.connect_selected_item_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_selected();
                    }
                ));
                self.selection_handler
                    .replace(Some((selection.upcast(), handler)));
            }
            self.update_selected();
        }

        fn disconnect_selection(&self) {
            if let Some((selection, handler)) = self.selection_handler.take() {
                selection.disconnect(handler);
            }
        }

        /// Open the room of the given tile.
        fn open(&self, child: &gtk::FlowBoxChild) {
            let Some(room) = tile_room(child) else {
                return;
            };
            let Some(list_model) = self.sidebar.upgrade().and_then(|s| s.list_model()) else {
                return;
            };

            list_model.selection_model().set_selected_item(Some(room));
        }

        /// Mark the tile of the room that is open.
        fn update_selected(&self) {
            let mut next = self.flow_box.first_child();
            while let Some(widget) = next {
                next = widget.next_sibling();
                if let Some(child) = widget.downcast_ref::<gtk::FlowBoxChild>() {
                    self.update_child_selected(child);
                }
            }
        }

        fn update_child_selected(&self, child: &gtk::FlowBoxChild) {
            let selected_item = self
                .sidebar
                .upgrade()
                .and_then(|s| s.list_model())
                .and_then(|list_model| list_model.selection_model().selected_item());
            let is_selected = tile_room(child)
                .is_some_and(|room| selected_item.as_ref() == Some(room.upcast_ref()));

            if is_selected {
                child.add_css_class("open");
            } else {
                child.remove_css_class("open");
            }
            child.update_state(&[gtk::accessible::State::Selected(Some(is_selected))]);
        }
    }

    /// The room shown by the given child of the grid.
    fn tile_room(child: &gtk::FlowBoxChild) -> Option<Room> {
        child
            .child()
            .and_downcast::<SidebarRow>()
            .and_then(|row| row.item())
            .and_downcast()
    }
}

glib::wrapper! {
    /// The grid of pinned rooms at the top of the sidebar.
    pub struct SidebarPinGrid(ObjectSubclass<imp::SidebarPinGrid>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SidebarPinGrid {
    /// Set the pins to show, as part of the given sidebar.
    pub(super) fn set_pins(&self, sidebar: Option<Sidebar>, pins: Option<SidebarPins>) {
        self.imp().set_pins(sidebar, pins);
    }
}

impl Default for SidebarPinGrid {
    fn default() -> Self {
        glib::Object::new()
    }
}
