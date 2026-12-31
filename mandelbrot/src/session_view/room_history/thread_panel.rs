use std::time::Duration;

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gio, glib, glib::clone};
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::{EventId, OwnedEventId, events::room::message::MessageType};
use tracing::{error, warn};

use super::{
    RoomHistory, event_row::EventRow, message_toolbar::MessageToolbar, set_virtual_item_child,
};
use crate::{
    prelude::*,
    session::{Event, Timeline, VirtualItem},
    spawn, toast,
    utils::{BoundObject, LoadingState},
};

/// How long after the end of the loading of a thread its items can arrive.
const LATE_ITEMS_DELAY: Duration = Duration::from_secs(1);

mod imp {
    use std::{
        cell::{Cell, RefCell},
        ops::ControlFlow,
    };

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/thread_panel.ui")]
    #[properties(wrapper_type = super::ThreadPanel)]
    pub struct ThreadPanel {
        #[template_child]
        error_banner: TemplateChild<adw::Banner>,
        #[template_child]
        stack: TemplateChild<gtk::Stack>,
        #[template_child]
        follow_button: TemplateChild<gtk::ToggleButton>,
        /// Whether the follow button is being updated programmatically.
        updating_follow: Cell<bool>,
        #[template_child]
        pub(super) listview: TemplateChild<gtk::ListView>,
        #[template_child]
        scrolled_window: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) message_toolbar: TemplateChild<MessageToolbar>,
        /// The ancestor room history of this panel.
        #[property(get, set = Self::set_room_history, nullable)]
        room_history: glib::WeakRef<RoomHistory>,
        /// The thread timeline currently displayed.
        #[property(get, set = Self::set_timeline, explicit_notify, nullable)]
        timeline: BoundObject<Timeline>,
        /// Whether the panel should stick to the newest message in the thread.
        is_sticky: Cell<bool>,
        /// Whether the current scrolling is automatic.
        is_auto_scrolling: Cell<bool>,
        /// The event to scroll to when it is loaded.
        pub(super) event_to_show: RefCell<Option<OwnedEventId>>,
        items_handler: RefCell<Option<(gio::ListModel, glib::SignalHandlerId)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ThreadPanel {
        const NAME: &'static str = "RoomHistoryThreadPanel";
        type Type = super::ThreadPanel;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);

            klass.set_accessible_role(gtk::AccessibleRole::Group);

            // Shadow the room history actions so that events in the thread
            // panel interact with the thread timeline and composer.
            klass.install_action(
                "room-history.reply",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let Some(event) = obj.imp().event_for_action_target(v) else {
                        return;
                    };

                    obj.imp().message_toolbar.set_reply_to(event);
                },
            );

            klass.install_action(
                "room-history.edit",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let Some(event) = obj.imp().event_for_action_target(v) else {
                        return;
                    };

                    obj.imp().message_toolbar.set_edit(&event);
                },
            );

            klass.install_action(
                "room-history.scroll-to-event",
                Some(&TimelineEventItemId::static_variant_type()),
                |obj, _, v| {
                    let Some(event_key) = v.and_then(TimelineEventItemId::from_variant) else {
                        error!("Could not parse event identifier to scroll to");
                        return;
                    };

                    obj.imp().scroll_to_event(&event_key);
                },
            );

            klass.install_action("room-history.retry-thread", None, |obj, _, _| {
                obj.imp().retry();
            });

            klass.install_action("room-history.edit-latest-message", None, |obj, _, _| {
                obj.imp().edit_latest_message();
            });
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for ThreadPanel {
        fn constructed(&self) {
            self.parent_constructed();

            self.init_listview();

            self.message_toolbar.connect_message_sent(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _, _| {
                    imp.refresh_root_thread_indicator();
                }
            ));
        }
    }

    impl WidgetImpl for ThreadPanel {
        fn grab_focus(&self) -> bool {
            self.message_toolbar.grab_focus()
        }
    }

    impl BinImpl for ThreadPanel {}

    #[gtk::template_callbacks]
    impl ThreadPanel {
        /// Set the ancestor room history of this panel.
        fn set_room_history(&self, room_history: Option<&RoomHistory>) {
            self.room_history.set(room_history);
        }

        /// Initialize the list view.
        fn init_listview(&self) {
            let factory = gtk::SignalListItemFactory::new();
            factory.connect_setup(move |_, list_item| {
                let Some(list_item) = list_item.downcast_ref::<gtk::ListItem>() else {
                    error!("List item factory did not receive a list item: {list_item:?}");
                    return;
                };

                list_item.set_activatable(false);
                list_item.set_selectable(false);
            });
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

            self.is_sticky.set(true);
            let adj = self
                .listview
                .vadjustment()
                .expect("GtkListView has a vadjustment");

            adj.connect_value_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.scroll_value_changed();
                }
            ));
            adj.connect_upper_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.scroll_max_value_changed();
                }
            ));
            adj.connect_page_size_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.scroll_max_value_changed();
                }
            ));
        }

        /// Bind the given `GtkListItem` to its item.
        fn bind_list_item_to_item(&self, list_item: &gtk::ListItem) {
            let Some(item) = list_item.item() else {
                error!("List item does not have an item");
                list_item.set_child(None::<&gtk::Widget>);
                return;
            };

            if let Some(event) = item.downcast_ref::<Event>() {
                let Some(room_history) = self.room_history.upgrade() else {
                    warn!("Thread panel does not have an ancestor room history");
                    return;
                };

                let child = list_item.child_or_else::<EventRow>(|| EventRow::new(&room_history));
                child.set_event(Some(event.clone()));
            } else if let Some(virtual_item) = item.downcast_ref::<VirtualItem>() {
                set_virtual_item_child(list_item, virtual_item);
            } else {
                error!("Could not build widget for unsupported thread panel item: {item:?}");
            }
        }

        /// Set the thread timeline currently displayed.
        fn set_timeline(&self, timeline: Option<Timeline>) {
            if self.timeline.obj() == timeline {
                return;
            }

            self.timeline.disconnect_signals();
            if let Some((items, handler)) = self.items_handler.take() {
                items.disconnect(handler);
            }
            self.event_to_show.take();

            if let Some(timeline) = timeline {
                let empty_handler = timeline.connect_is_empty_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_view();
                    }
                ));
                let state_handler = timeline.connect_state_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |timeline| {
                        imp.update_view();

                        match timeline.state() {
                            LoadingState::Ready => {
                                imp.load_more_events_if_needed();
                                imp.load_until_pending_event();
                            }
                            LoadingState::Error => imp.give_up_pending_event_later(),
                            _ => {}
                        }
                    }
                ));

                self.timeline
                    .set(timeline.clone(), vec![empty_handler, state_handler]);

                // The items can arrive after the end of the pagination.
                let items = timeline.items().upcast::<gio::ListModel>();
                let items_handler = items.connect_items_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _, _| {
                        // This must not start to load, as the loading itself
                        // changes the items.
                        imp.scroll_to_pending_event();
                    }
                ));
                self.items_handler.replace(Some((items, items_handler)));

                let selection_model = gtk::NoSelection::new(Some(timeline.items()));
                self.listview.set_model(Some(&selection_model));

                self.is_sticky.set(true);
                self.scroll_down();
            } else {
                self.listview.set_model(None::<&gtk::SelectionModel>);
            }

            self.update_view();
            self.load_more_events_if_needed();
            self.update_follow_button();

            self.obj().notify_timeline();
        }

        /// Update the visible page for the current state.
        fn update_view(&self) {
            let Some(timeline) = self.timeline.obj() else {
                self.error_banner.set_revealed(false);
                self.stack.set_visible_child_name("loading");
                return;
            };

            let has_failed = timeline.state() == LoadingState::Error;
            self.error_banner.set_revealed(has_failed);

            let visible_child_name = match (timeline.is_empty(), has_failed) {
                (false, _) => "content",
                (true, false) => "loading",
                (true, true) => "error",
            };
            self.stack.set_visible_child_name(visible_child_name);
        }

        /// Handle when the scroll value changed.
        fn scroll_value_changed(&self) {
            if self.is_auto_scrolling.get() {
                if self.is_at_bottom() {
                    self.is_auto_scrolling.set(false);
                }

                return;
            }

            self.is_sticky.set(self.is_at_bottom());
            self.load_more_events_if_needed();
            self.send_thread_receipt();
        }

        /// Handle when the maximum scroll value changed.
        fn scroll_max_value_changed(&self) {
            if self.is_sticky.get() {
                self.scroll_down();
            }

            self.load_more_events_if_needed();
        }

        /// Whether the list view is scrolled at the bottom.
        fn is_at_bottom(&self) -> bool {
            let adj = self
                .listview
                .vadjustment()
                .expect("GtkListView has a vadjustment");
            (adj.value() + adj.page_size() - adj.upper()).abs() < 0.0001
        }

        /// Scroll to the bottom of the thread.
        fn scroll_down(&self) {
            if self.is_at_bottom() {
                return;
            }

            self.is_auto_scrolling.set(true);

            self.scrolled_window
                .emit_scroll_child(gtk::ScrollType::End, false);
        }

        /// Whether we need to load more events at the start of the thread.
        fn needs_more_events_at_the_start(&self) -> bool {
            let Some(timeline) = self.timeline.obj() else {
                return false;
            };

            if timeline.is_empty() {
                return true;
            }

            let adj = self
                .listview
                .vadjustment()
                .expect("GtkListView has a vadjustment");
            adj.value() < adj.page_size() * 2.0
        }

        /// Load more events at the start of the thread, if needed.
        fn load_more_events_if_needed(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            // A failed loading changes the layout, which must not start it
            // again, or it would be repeated without end.
            if timeline.state() == LoadingState::Error || !self.needs_more_events_at_the_start() {
                return;
            }

            self.load_more_events(timeline);
        }

        /// Try again to load the thread, after a failure.
        fn retry(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };
            if timeline.state() != LoadingState::Error {
                return;
            }

            // Without events, the timeline itself might have failed to load.
            if timeline.is_empty()
                && let Some(root_id) = timeline.thread_root_id()
            {
                let event_to_show = self.event_to_show.take();
                self.set_timeline(Some(Timeline::with_thread_root(&timeline.room(), &root_id)));
                self.event_to_show.replace(event_to_show);
            } else {
                self.load_more_events(timeline);
            }
        }

        /// Load events at the start of the given timeline, as long as more are
        /// needed.
        fn load_more_events(&self, timeline: Timeline) {
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    timeline
                        .paginate_backwards(clone!(
                            #[weak]
                            imp,
                            #[upgrade_or]
                            ControlFlow::Break(()),
                            move || {
                                if imp.needs_more_events_at_the_start() {
                                    ControlFlow::Continue(())
                                } else {
                                    ControlFlow::Break(())
                                }
                            }
                        ))
                        .await;
                }
            ));
        }

        /// Scroll to the event with the given identifier.
        fn scroll_to_event(&self, key: &TimelineEventItemId) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            if let Some(pos) = timeline.find_event_position(key) {
                let pos = pos as u32;
                self.listview
                    .scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
            }
        }

        /// Show the event with the given ID of this thread.
        pub(super) fn show_event(&self, event_id: OwnedEventId) {
            self.event_to_show.replace(Some(event_id));
            self.load_until_pending_event();
        }

        /// Scroll to the event that must be shown, if it is loaded.
        ///
        /// Returns the identifier of the event if it is still to be shown.
        fn scroll_to_pending_event(&self) -> Option<TimelineEventItemId> {
            let timeline = self.timeline.obj()?;
            let event_id = self.event_to_show.borrow().clone()?;
            let key = TimelineEventItemId::EventId(event_id);

            if timeline.find_event_position(&key).is_none() {
                return Some(key);
            }

            self.event_to_show.take();
            self.is_auto_scrolling.set(false);
            self.is_sticky.set(false);

            // Wait until the next tick, to make sure that the GtkListView has
            // created the item before focusing it.
            glib::idle_add_local_once(clone!(
                #[weak(rename_to = imp)]
                self,
                move || {
                    imp.scroll_to_event(&key);
                }
            ));
            None
        }

        /// Scroll to the event that must be shown, loading the history of the
        /// thread until it is there.
        fn load_until_pending_event(&self) {
            let Some(key) = self.scroll_to_pending_event() else {
                return;
            };
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            if timeline.has_reached_start() {
                self.give_up_pending_event_later();
                return;
            }

            // This does nothing if the timeline is not ready or is already
            // loading, then this is called again when its state changes.
            spawn!(async move {
                timeline
                    .paginate_backwards(|| {
                        if timeline.find_event_position(&key).is_some() {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    })
                    .await;
            });
        }

        /// Tell the person that the event to show cannot be found, unless it
        /// arrives soon.
        fn give_up_pending_event_later(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };
            let Some(event_id) = self.event_to_show.borrow().clone() else {
                return;
            };

            glib::timeout_add_local_once(
                LATE_ITEMS_DELAY,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    #[weak]
                    timeline,
                    move || {
                        // Another event or thread might be wanted now, or
                        // another attempt might be running.
                        if imp.timeline.obj().as_ref() != Some(&timeline)
                            || imp.event_to_show.borrow().as_ref() != Some(&event_id)
                            || timeline.is_loading_start()
                        {
                            return;
                        }

                        if imp.scroll_to_pending_event().is_some() {
                            imp.event_to_show.take();
                            toast!(imp.obj(), gettext("Could not find message"));
                        }
                    }
                ),
            );
        }

        /// Get the event of the current timeline matching the given action
        /// target.
        fn event_for_action_target(&self, v: Option<&glib::Variant>) -> Option<Event> {
            let Some(event_id) = v
                .and_then(String::from_variant)
                .and_then(|s| EventId::parse(s).ok())
            else {
                error!("Could not parse event ID of thread panel action");
                return None;
            };

            let event = self.timeline.obj().and_then(|timeline| {
                timeline.event_by_identifier(&TimelineEventItemId::EventId(event_id))
            });

            if event.is_none() {
                warn!("Could not find event in thread timeline");
            }

            event
        }

        /// Edit the latest editable message sent by our own user in this
        /// thread.
        fn edit_latest_message(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            let own_member = timeline.room().own_member();
            let own_user_id = own_member.user_id();

            let Some(event) = timeline
                .items()
                .iter::<glib::Object>()
                .rev()
                .find_map(|item| {
                    item.ok().and_downcast::<Event>().filter(|event| {
                        event.sender_id() == *own_user_id
                            && event.event_id().is_some()
                            && event.message().is_some_and(|message| {
                                matches!(
                                    message.msgtype(),
                                    MessageType::Text(_) | MessageType::Emote(_)
                                )
                            })
                    })
                })
            else {
                warn!("Could not find latest event to edit in thread");
                return;
            };

            self.message_toolbar.set_edit(&event);
        }

        /// Send a threaded read receipt for the last event of the thread, if
        /// the user is looking at the bottom of it.
        ///
        /// Only this thread is marked as read, not the main timeline.
        fn send_thread_receipt(&self) {
            if !self.is_at_bottom() || !self.obj().is_mapped() {
                return;
            }

            let Some(timeline) = self.timeline.obj() else {
                return;
            };
            let Some(room) = self.timeline.obj().map(|t| t.room()) else {
                return;
            };
            let Some(event_id) = timeline.last_event_id() else {
                return;
            };

            spawn!(async move {
                room.send_thread_receipt(&timeline, event_id).await;
            });
        }

        /// Update the follow button for the current thread.
        ///
        /// The button stays hidden if the homeserver does not support thread
        /// subscriptions.
        fn update_follow_button(&self) {
            self.follow_button.set_visible(false);

            let Some(root_id) = self.timeline.obj().and_then(|t| t.thread_root_id()) else {
                return;
            };
            let Some(room) = self.timeline.obj().map(|t| t.room()) else {
                return;
            };

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let Some(followed) = room.is_thread_followed(root_id.clone()).await else {
                        return;
                    };

                    // The thread may have changed in the meantime.
                    if imp.timeline.obj().and_then(|t| t.thread_root_id()) != Some(root_id) {
                        return;
                    }

                    imp.set_followed(followed);
                    imp.follow_button.set_visible(true);
                }
            ));
        }

        /// Show the given follow state without sending a request.
        fn set_followed(&self, followed: bool) {
            self.updating_follow.set(true);
            self.follow_button.set_active(followed);
            self.follow_button.set_tooltip_text(Some(&if followed {
                gettext("Unfollow Thread")
            } else {
                gettext("Follow Thread")
            }));
            self.updating_follow.set(false);
        }

        /// Handle the user toggling the follow button.
        #[template_callback]
        fn follow_toggled(&self) {
            if self.updating_follow.get() {
                return;
            }

            let follow = self.follow_button.is_active();
            let Some(root_id) = self.timeline.obj().and_then(|t| t.thread_root_id()) else {
                return;
            };
            let Some(room) = self.timeline.obj().map(|t| t.room()) else {
                return;
            };

            self.set_followed(follow);

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    if room.set_thread_followed(root_id, follow).await.is_err() {
                        // Revert to the previous state.
                        imp.set_followed(!follow);
                    }
                }
            ));
        }

        /// Close the thread panel.
        #[template_callback]
        fn close(&self) {
            if self
                .obj()
                .activate_action("room-history.close-thread", None)
                .is_err()
            {
                error!("Could not activate `room-history.close-thread` action");
            }
        }

        /// Refresh the thread indicator on the root event in the main
        /// timeline after a message was sent in this thread.
        fn refresh_root_thread_indicator(&self) {
            let Some(root_event_id) = self
                .timeline
                .obj()
                .and_then(|timeline| timeline.thread_root_id())
            else {
                return;
            };

            let Some(room_history) = self.room_history.upgrade() else {
                return;
            };

            let Some(main_timeline) = room_history.timeline() else {
                return;
            };

            let root_event =
                main_timeline.event_by_identifier(&TimelineEventItemId::EventId(root_event_id));

            if let Some(root_event) = root_event {
                spawn!(async move {
                    if let Err(error) = root_event.fetch_missing_details().await {
                        error!("Could not fetch details for root event: {error}");
                    }
                });
            }
        }
    }
}

glib::wrapper! {
    /// A panel presenting a thread: its timeline and a composer to post in the
    /// thread.
    pub struct ThreadPanel(ObjectSubclass<imp::ThreadPanel>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ThreadPanel {
    /// The event that is still to be shown.
    #[cfg(test)]
    pub(super) fn pending_event(&self) -> Option<OwnedEventId> {
        self.imp().event_to_show.borrow().clone()
    }

    /// Signal that the height of the list changed.
    #[cfg(test)]
    pub(super) fn change_layout(&self) {
        let adj = self.imp().listview.vadjustment();
        adj.expect("GtkListView has a vadjustment").notify("upper");
    }

    /// Show the event with the given ID of the thread.
    pub(super) fn show_event(&self, event_id: OwnedEventId) {
        self.imp().show_event(event_id);
    }

    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Focus the composer of the thread.
    pub(super) fn focus_composer(&self) {
        self.imp().message_toolbar.focus_composer();
    }

    /// The message toolbar of the thread panel.
    pub(super) fn message_toolbar(&self) -> &MessageToolbar {
        &self.imp().message_toolbar
    }
}

impl Default for ThreadPanel {
    fn default() -> Self {
        Self::new()
    }
}
