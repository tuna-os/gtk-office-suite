use std::time::Duration;

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::EventId;
use tracing::{error, warn};

use super::{RoomHistory, event_row::EventRow, set_virtual_item_child};
use crate::{
    session::{Event, Timeline, VirtualItem},
    utils::BoundObject,
};

/// How long to wait for the pinned messages before telling the user that they
/// could not be loaded.
///
/// The SDK retries on its own, and doesn't tell us when it gives up.
const LOADING_TIMEOUT: Duration = Duration::from_secs(20);

/// The content that the panel can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinnedPanelView {
    /// The messages are being loaded.
    Loading,
    /// The room has no pinned messages.
    Empty,
    /// None of the pinned messages could be loaded.
    Error,
    /// The pinned messages.
    Content,
}

impl PinnedPanelView {
    /// The view for the given state.
    fn new(has_items: bool, has_pinned_events: bool, timed_out: bool) -> Self {
        if !has_pinned_events {
            Self::Empty
        } else if has_items {
            Self::Content
        } else if timed_out {
            Self::Error
        } else {
            Self::Loading
        }
    }

    /// The name of the page of the stack for this view.
    fn page_name(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Empty => "empty",
            Self::Error => "error",
            Self::Content => "content",
        }
    }
}

mod imp {
    use std::cell::{Cell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/pinned_panel.ui")]
    #[properties(wrapper_type = super::PinnedPanel)]
    pub struct PinnedPanel {
        #[template_child]
        stack: TemplateChild<gtk::Stack>,
        #[template_child]
        listview: TemplateChild<gtk::ListView>,
        /// The ancestor room history of this panel.
        #[property(get, set = Self::set_room_history, nullable)]
        room_history: glib::WeakRef<RoomHistory>,
        /// The timeline with the pinned messages.
        #[property(get, set = Self::set_timeline, explicit_notify, nullable)]
        timeline: BoundObject<Timeline>,
        pinned_events_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// Whether loading the messages takes too long.
        timed_out: Cell<bool>,
        loading_timeout: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PinnedPanel {
        const NAME: &'static str = "RoomHistoryPinnedPanel";
        type Type = super::PinnedPanel;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);

            klass.set_accessible_role(gtk::AccessibleRole::Group);

            // Shadow the room history actions that look for the event in the
            // room's timeline, where a pinned event might not be loaded.
            klass.install_action(
                "room-history.reply",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let imp = obj.imp();
                    if let Some(event) = imp.event_for_action_target(v)
                        && let Some(room_history) = imp.room_history.upgrade()
                    {
                        room_history.imp().reply_to(event);
                    }
                },
            );
            klass.install_action(
                "room-history.reply-in-thread",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let imp = obj.imp();
                    if let Some(event) = imp.event_for_action_target(v)
                        && let Some(room_history) = imp.room_history.upgrade()
                    {
                        room_history.imp().reply_in_thread(&event);
                    }
                },
            );
            klass.install_action(
                "room-history.edit",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let imp = obj.imp();
                    if let Some(event) = imp.event_for_action_target(v)
                        && let Some(room_history) = imp.room_history.upgrade()
                    {
                        room_history.message_toolbar().set_edit(&event);
                    }
                },
            );
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for PinnedPanel {
        fn constructed(&self) {
            self.parent_constructed();

            self.init_listview();
        }

        fn dispose(&self) {
            self.disconnect_all();
        }
    }

    impl WidgetImpl for PinnedPanel {}
    impl BinImpl for PinnedPanel {}

    #[gtk::template_callbacks]
    impl PinnedPanel {
        /// Set the ancestor room history of this panel.
        fn set_room_history(&self, room_history: Option<&RoomHistory>) {
            self.room_history.set(room_history);
        }

        /// Initialize the list view.
        fn init_listview(&self) {
            let factory = gtk::SignalListItemFactory::new();
            factory.connect_bind(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, list_item| {
                    let Some(list_item) = list_item.downcast_ref::<gtk::ListItem>() else {
                        error!("List item factory did not receive a list item: {list_item:?}");
                        return;
                    };

                    imp.bind_list_item_to_item(list_item);
                }
            ));
            self.listview.set_factory(Some(&factory));

            // Needed to use the natural height of GtkPictures.
            self.listview
                .set_vscroll_policy(gtk::ScrollablePolicy::Natural);
        }

        /// Bind the given `GtkListItem` to its item.
        fn bind_list_item_to_item(&self, list_item: &gtk::ListItem) {
            let item = list_item.item();
            list_item.set_selectable(false);
            list_item.set_activatable(item.and_downcast_ref::<Event>().is_some());

            if let Some(event) = item.and_downcast_ref::<Event>() {
                let Some(room_history) = self.room_history.upgrade() else {
                    warn!("Pinned panel does not have an ancestor room history");
                    return;
                };

                let child = list_item
                    .child()
                    .and_downcast::<super::PinnedRow>()
                    .unwrap_or_else(|| {
                        let child = super::PinnedRow::new(&room_history);
                        list_item.set_child(Some(&child));
                        child
                    });
                child.set_event(event);
            } else if let Some(virtual_item) = item.and_downcast_ref::<VirtualItem>() {
                set_virtual_item_child(list_item, virtual_item);
            } else {
                error!("Could not build widget for unsupported pinned panel item: {item:?}");
            }
        }

        /// Disconnect all the signals and remove the timeout.
        fn disconnect_all(&self) {
            if let Some(source) = self.loading_timeout.take() {
                source.remove();
            }
            if let Some(handler) = self.pinned_events_handler.take()
                && let Some(timeline) = self.timeline.obj()
            {
                timeline.room().disconnect(handler);
            }
            self.timeline.disconnect_signals();
        }

        /// Set the timeline with the pinned messages.
        fn set_timeline(&self, timeline: Option<Timeline>) {
            if self.timeline.obj() == timeline {
                return;
            }

            self.disconnect_all();
            self.timed_out.set(false);

            if let Some(timeline) = timeline {
                let empty_handler = timeline.connect_is_empty_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_view();
                    }
                ));
                // The first items don't notify that the timeline is not empty
                // anymore.
                let state_handler = timeline.connect_state_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_view();
                    }
                ));
                let pinned_events_handler = timeline.room().connect_pinned_events_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        // The messages are loaded again.
                        imp.start_loading_timeout();
                        imp.update_view();
                    }
                ));
                self.pinned_events_handler
                    .replace(Some(pinned_events_handler));

                self.listview
                    .set_model(Some(&gtk::NoSelection::new(Some(timeline.items()))));
                self.timeline
                    .set(timeline, vec![empty_handler, state_handler]);
                self.start_loading_timeout();
            } else {
                self.listview.set_model(None::<&gtk::SelectionModel>);
            }

            self.update_view();
            self.obj().notify_timeline();
        }

        /// Start to wait for the messages.
        fn start_loading_timeout(&self) {
            if let Some(source) = self.loading_timeout.take() {
                source.remove();
            }

            self.timed_out.set(false);
            let source = glib::timeout_add_local_once(
                LOADING_TIMEOUT,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move || {
                        imp.loading_timeout.take();
                        imp.timed_out.set(true);
                        imp.update_view();
                    }
                ),
            );
            self.loading_timeout.replace(Some(source));
        }

        /// Update the visible page for the current state.
        fn update_view(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            let view = PinnedPanelView::new(
                !timeline.is_empty(),
                timeline.room().has_pinned_events(),
                self.timed_out.get(),
            );
            self.stack.set_visible_child_name(view.page_name());
        }

        /// Show the message at the given position in the history of the room.
        #[template_callback]
        fn show_message_at(&self, position: u32) {
            let Some(event_id) = self
                .listview
                .model()
                .and_then(|model| model.item(position))
                .and_downcast::<Event>()
                .and_then(|event| event.event_id())
            else {
                return;
            };

            if self
                .obj()
                .activate_action(
                    "room-history.show-event",
                    Some(&event_id.as_str().to_variant()),
                )
                .is_err()
            {
                error!("Could not activate `room-history.show-event` action");
            }
        }

        /// Get the pinned event matching the given action target.
        fn event_for_action_target(&self, v: Option<&glib::Variant>) -> Option<Event> {
            let Some(event_id) = v
                .and_then(String::from_variant)
                .and_then(|s| EventId::parse(s).ok())
            else {
                error!("Could not parse event ID of pinned panel action");
                return None;
            };

            let event = self.timeline.obj().and_then(|timeline| {
                timeline.event_by_identifier(&TimelineEventItemId::EventId(event_id))
            });

            if event.is_none() {
                warn!("Could not find event in pinned messages");
            }

            event
        }
    }

    /// A row of the panel: the message, and a button to go to it.
    ///
    /// The text of a message can be selected and can contain links, so a click
    /// on it doesn't always activate the row.
    #[derive(Debug, Default)]
    pub struct PinnedRow {
        pub(super) event_row: RefCell<Option<EventRow>>,
        pub(super) button: gtk::Button,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PinnedRow {
        const NAME: &'static str = "RoomHistoryPinnedRow";
        type Type = super::PinnedRow;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for PinnedRow {}
    impl WidgetImpl for PinnedRow {}
    impl BinImpl for PinnedRow {}
}

glib::wrapper! {
    /// A panel presenting the pinned messages of a room.
    pub struct PinnedPanel(ObjectSubclass<imp::PinnedPanel>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

glib::wrapper! {
    /// A row presenting a pinned message.
    pub struct PinnedRow(ObjectSubclass<imp::PinnedRow>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PinnedRow {
    fn new(room_history: &RoomHistory) -> Self {
        let obj = glib::Object::new::<Self>();
        let imp = obj.imp();

        let event_row = EventRow::new(room_history);

        // Translators: This is a button that scrolls the conversation to a
        // pinned message.
        imp.button.set_label(&gettext("Show in Conversation"));
        imp.button.set_halign(gtk::Align::End);
        imp.button.add_css_class("flat");
        imp.button.set_action_name(Some("room-history.show-event"));

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&event_row);
        content.append(&imp.button);
        obj.set_child(Some(&content));

        imp.event_row.replace(Some(event_row));
        obj
    }

    /// Set the message presented by this row.
    fn set_event(&self, event: &Event) {
        let imp = self.imp();

        let event_id = event.event_id().map(|id| id.to_string());
        imp.button.set_sensitive(event_id.is_some());
        imp.button
            .set_action_target_value(event_id.map(|id| id.to_variant()).as_ref());

        if let Some(event_row) = &*imp.event_row.borrow() {
            event_row.set_event(Some(event.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_follows_the_pinned_messages() {
        // No pinned messages, also right after the last one was unpinned.
        assert_eq!(
            PinnedPanelView::new(false, false, false),
            PinnedPanelView::Empty
        );
        assert_eq!(
            PinnedPanelView::new(true, false, false),
            PinnedPanelView::Empty
        );
        // Pinned messages that are not here yet.
        assert_eq!(
            PinnedPanelView::new(false, true, false),
            PinnedPanelView::Loading
        );
        assert_eq!(
            PinnedPanelView::new(false, true, true),
            PinnedPanelView::Error
        );
        // Messages that come late are shown anyway.
        assert_eq!(
            PinnedPanelView::new(true, true, true),
            PinnedPanelView::Content
        );
    }
}
