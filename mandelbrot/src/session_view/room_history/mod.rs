use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gdk, gio, glib, glib::clone, graphene};
use matrix_sdk::ruma::EventId;
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::{
    MilliSecondsSinceUnixEpoch, OwnedEventId,
    api::client::receipt::create_receipt::v3::ReceiptType,
    events::room::{message::MessageType, power_levels::PowerLevelAction},
};
use tracing::{error, warn};

mod call_row;
mod divider_row;
mod event_actions;
mod event_row;
mod event_timestamp;
#[cfg(test)]
mod mark_unread_tests;
mod member_timestamp;
mod message_row;
mod message_toolbar;
mod pinned_panel;
mod read_receipts_list;
mod search_panel;
mod state;
mod thread_panel;
mod title;
mod typing_row;
mod verification_info_bar;

#[cfg(test)]
pub(crate) use self::message_toolbar::{ComposerState, RelationInfo};
use self::{
    call_row::CallRow,
    divider_row::DividerRow,
    event_actions::*,
    event_row::EventRow,
    event_timestamp::EventTimestamp,
    message_row::MessageRow,
    message_toolbar::MessageToolbar,
    pinned_panel::PinnedPanel,
    read_receipts_list::ReadReceiptsList,
    search_panel::SearchPanel,
    state::{StateGroupRow, StateRow},
    thread_panel::ThreadPanel,
    title::RoomHistoryTitle,
    typing_row::TypingRow,
    verification_info_bar::VerificationInfoBar,
};
use super::{
    RoomDetails,
    call::{CallBar, present_call_dialog},
    room_details,
};
use crate::{
    Window,
    components::{DragOverlay, confirm_leave_room_dialog},
    gettext_f, hand_off, lifafa, ngettext_f,
    prelude::*,
    session::{
        CallManager, Event, LiveLocationManager, Member, MemberList, Membership,
        MembershipListKind, ReceiptPosition, Room, SearchHit, TargetRoomCategory, Timeline,
        TimestampToEventError, VirtualItem, VirtualItemKind, format_local_time,
    },
    session_view::CallState,
    spawn, toast,
    utils::{BoundObject, GroupingListGroup, GroupingListModel, LoadingState, TemplateCallbacks},
};

/// The time to wait before considering that scrolling has ended.
const SCROLL_TIMEOUT: Duration = Duration::from_millis(500);
/// The time to wait before considering that messages on a screen where read.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Show in `banner` until when we share our live location, if we do.
///
/// `is_stopping` is whether our location is no longer sent, but the room was
/// not told yet.
fn update_live_location_banner(
    banner: &adw::Banner,
    end_time: Option<SystemTime>,
    is_stopping: bool,
) {
    if let Some(end_time) = end_time {
        let title = if is_stopping {
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            gettext_f(
                "Location not sent, but may still be shown as live until {time}",
                &[("time", &format_local_time(end_time))],
            )
        } else {
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            gettext_f(
                "Sharing live location until {time}",
                &[("time", &format_local_time(end_time))],
            )
        };
        banner.set_title(&title);
    }
    banner.set_revealed(end_time.is_some());
}

/// Convert a calendar date to its local start-of-day timestamp.
fn date_to_timestamp(date: &glib::DateTime) -> Option<MilliSecondsSinceUnixEpoch> {
    let midnight =
        glib::DateTime::from_local(date.year(), date.month(), date.day_of_month(), 0, 0, 0.0)
            .ok()?;
    let seconds = u64::try_from(midnight.to_unix()).ok()?;
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .and_then(MilliSecondsSinceUnixEpoch::from_system_time)
}

mod imp {
    use std::{
        cell::{Cell, OnceCell, RefCell},
        ops::ControlFlow,
    };

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/mod.ui")]
    #[properties(wrapper_type = super::RoomHistory)]
    pub struct RoomHistory {
        #[template_child]
        pub(super) header_bar: TemplateChild<adw::HeaderBar>,
        #[template_child]
        call_button: TemplateChild<gtk::Button>,
        #[template_child]
        call_bar: TemplateChild<CallBar>,
        #[template_child]
        room_title: TemplateChild<RoomHistoryTitle>,
        #[template_child]
        pub(super) room_menu: TemplateChild<gtk::MenuButton>,
        #[template_child]
        live_location_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pending_knocks_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub(super) network_history_banner: TemplateChild<adw::Banner>,
        /// Whether older messages are being fetched from the bridged network.
        network_history_loading: Cell<bool>,
        #[template_child]
        listview: TemplateChild<gtk::ListView>,
        #[template_child]
        content: TemplateChild<gtk::Widget>,
        #[template_child]
        scrolled_window: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        scroll_btn: TemplateChild<gtk::Button>,
        #[template_child]
        scroll_btn_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub(super) message_toolbar: TemplateChild<MessageToolbar>,
        #[template_child]
        loading: TemplateChild<adw::Spinner>,
        #[template_child]
        error: TemplateChild<adw::StatusPage>,
        #[template_child]
        stack: TemplateChild<gtk::Stack>,
        #[template_child]
        drag_overlay: TemplateChild<DragOverlay>,
        #[template_child]
        pub(super) thread_split_view: TemplateChild<adw::OverlaySplitView>,
        #[template_child]
        pub(super) side_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) thread_panel: TemplateChild<ThreadPanel>,
        #[template_child]
        pub(super) pinned_panel: TemplateChild<PinnedPanel>,
        #[template_child]
        pub(super) search_panel: TemplateChild<SearchPanel>,
        /// The event to scroll to when the timeline that contains it is
        /// loaded.
        pub(super) event_to_show: RefCell<Option<(Timeline, OwnedEventId)>>,
        /// The context menu for rows presenting an [`Event`].
        event_context_menu: OnceCell<EventActionsContextMenu>,
        /// The timeline currently displayed.
        #[property(get, set = Self::set_timeline, explicit_notify, nullable)]
        timeline: BoundObject<Timeline>,
        /// The call manager we are subscribed to, with the handler of the
        /// call activity signal.
        call_activity_handler: RefCell<Option<(CallManager, glib::SignalHandlerId)>>,
        /// Whether this is the only view visible, i.e. there is no sidebar.
        #[property(get, set)]
        is_only_view: Cell<bool>,
        /// The members of the current room.
        ///
        /// We hold a strong reference here to keep the list in memory as long
        /// as the room is opened.
        room_members: RefCell<Option<MemberList>>,
        /// Whether the current room history scrolling is automatic.
        is_auto_scrolling: Cell<bool>,
        /// Whether the room history should stick to the newest message in the
        /// timeline.
        #[property(get)]
        is_sticky: Cell<bool>,
        /// The `GroupingListModel` used in the list view.
        grouping_model: OnceCell<GroupingListModel>,
        scroll_timeout: RefCell<Option<glib::SourceId>>,
        read_timeout: RefCell<Option<glib::SourceId>>,
        room_handlers: RefCell<Vec<glib::SignalHandlerId>>,
        /// The signal of the live locations that we share.
        live_location_handlers: RefCell<Option<(LiveLocationManager, [glib::SignalHandlerId; 2])>>,
        permissions_handlers: RefCell<Vec<glib::SignalHandlerId>>,
        membership_handler: RefCell<Option<glib::SignalHandlerId>>,
        join_rule_handler: RefCell<Option<glib::SignalHandlerId>>,
        knock_items_changed_handler: RefCell<Option<glib::SignalHandlerId>>,
        window_active_handler: RefCell<Option<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RoomHistory {
        const NAME: &'static str = "ContentRoomHistory";
        type Type = super::RoomHistory;
        type ParentType = adw::Bin;

        #[allow(clippy::too_many_lines)]
        fn class_init(klass: &mut Self::Class) {
            VerificationInfoBar::ensure_type();

            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
            TemplateCallbacks::bind_template_callbacks(klass);

            klass.set_accessible_role(gtk::AccessibleRole::Group);

            klass.install_action_async("room-history.leave", None, |obj, _, _| async move {
                obj.imp().leave().await;
            });
            klass.install_action_async("room-history.join", None, |obj, _, _| async move {
                obj.imp().join().await;
            });
            klass.install_action_async("room-history.forget", None, |obj, _, _| async move {
                obj.imp().forget().await;
            });

            klass.install_action_async(
                "room-history.schedule-meeting",
                None,
                |obj, _, _| async move {
                    obj.imp().schedule_meeting().await;
                },
            );

            klass.install_action("room-history.call", None, |obj, _, _| {
                obj.imp().open_call();
            });

            klass.install_action("room-history.jump-to-date", None, |obj, _, _| {
                obj.imp().show_date_picker();
            });

            klass.install_action("room-history.details", None, |obj, _, _| {
                obj.imp().open_room_details(room_details::InitialView::None);
            });
            klass.install_action("room-history.invite-members", None, |obj, _, _| {
                obj.imp()
                    .open_room_details(room_details::InitialView::Subpage(
                        room_details::SubpageName::Invite,
                    ));
            });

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

            klass.install_action(
                "room-history.reply",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let Some(event_id) = v
                        .and_then(String::from_variant)
                        .and_then(|s| EventId::parse(s).ok())
                    else {
                        error!("Could not parse event ID to reply to");
                        return;
                    };

                    let Some(event) = obj.timeline().and_then(|timeline| {
                        timeline.event_by_identifier(&TimelineEventItemId::EventId(event_id))
                    }) else {
                        warn!("Could not find event to reply to");
                        return;
                    };

                    obj.imp().reply_to(event);
                },
            );

            klass.install_action(
                "room-history.edit",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let Some(event_id) = v
                        .and_then(String::from_variant)
                        .and_then(|s| EventId::parse(s).ok())
                    else {
                        error!("Could not parse event ID to edit");
                        return;
                    };

                    let Some(event) = obj.timeline().and_then(|timeline| {
                        timeline.event_by_identifier(&TimelineEventItemId::EventId(event_id))
                    }) else {
                        warn!("Could not find event to edit");
                        return;
                    };

                    obj.imp().message_toolbar.set_edit(&event);
                },
            );

            klass.install_action("room-history.edit-latest-message", None, |obj, _, _| {
                // The history around one event doesn't have the latest message.
                let Some(timeline) = obj.imp().message_toolbar.timeline() else {
                    return;
                };

                let own_member = timeline.room().own_member();
                let own_user_id = own_member.user_id();

                // Find the latest editable message that was sent by our user.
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
                    warn!("Could not find latest event to edit");
                    return;
                };

                obj.imp().message_toolbar.set_edit(&event);
            });

            klass.install_action(
                "room-history.show-thread",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let Some(event_id) = v
                        .and_then(String::from_variant)
                        .and_then(|s| EventId::parse(s).ok())
                    else {
                        error!("Could not parse event ID of thread to show");
                        return;
                    };

                    obj.imp().show_thread(&event_id, false);
                },
            );

            klass.install_action(
                "room-history.reply-in-thread",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let Some(event_id) = v
                        .and_then(String::from_variant)
                        .and_then(|s| EventId::parse(s).ok())
                    else {
                        error!("Could not parse event ID to reply to in thread");
                        return;
                    };

                    let Some(event) = obj.timeline().and_then(|timeline| {
                        timeline.event_by_identifier(&TimelineEventItemId::EventId(event_id))
                    }) else {
                        warn!("Could not find event to reply to in thread");
                        return;
                    };

                    obj.imp().reply_in_thread(&event);
                },
            );

            klass.install_action("room-history.close-thread", None, |obj, _, _| {
                obj.imp().close_thread();
            });

            klass.install_action("room-history.toggle-pinned", None, |obj, _, _| {
                obj.imp().toggle_pinned();
            });
            klass.install_action("room-history.close-pinned", None, |obj, _, _| {
                obj.imp().close_pinned();
            });

            klass.install_action("room-history.toggle-search", None, |obj, _, _| {
                obj.imp().toggle_search();
            });
            klass.install_action("room-history.close-search", None, |obj, _, _| {
                obj.imp().close_search();
            });
            klass.add_binding_action(
                gdk::Key::f,
                gdk::ModifierType::CONTROL_MASK,
                "room-history.toggle-search",
            );

            klass.install_action(
                "room-history.show-event",
                Some(&String::static_variant_type()),
                |obj, _, v| {
                    let Some(event_id) = v
                        .and_then(String::from_variant)
                        .and_then(|s| EventId::parse(s).ok())
                    else {
                        error!("Could not parse event ID to show");
                        return;
                    };

                    obj.imp().show_event(event_id);
                },
            );
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for RoomHistory {
        fn constructed(&self) {
            self.parent_constructed();

            self.init_listview();
            self.init_drop_target();

            self.thread_panel.set_room_history(Some(&*self.obj()));
            self.pinned_panel.set_room_history(Some(&*self.obj()));
            self.search_panel.set_room_history(Some(&*self.obj()));

            self.message_toolbar.connect_message_sent(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, sent_to, has_new_message| {
                    if has_new_message
                        && let Some(timeline) = imp.timeline.obj()
                        && must_show_sent_message(&timeline, sent_to)
                    {
                        imp.obj().set_timeline(Some(sent_to.clone()));
                    }
                }
            ));

            self.call_bar.connect_return_requested(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.open_call();
                }
            ));

            self.scroll_btn_revealer
                .connect_child_revealed_notify(|revealer| {
                    // Hide the revealer when we don't want to show the child and the animation is
                    // finished.
                    if !revealer.reveals_child() && !revealer.is_child_revealed() {
                        revealer.set_visible(false);
                    }
                });

            self.obj().connect_root_notify(|obj| {
                let imp = obj.imp();

                let Some(window) = imp.parent_window() else {
                    return;
                };

                let active_handler = window.connect_is_active_notify(clone!(
                    #[weak]
                    imp,
                    move |window| {
                        if !window.is_active() {
                            return;
                        }

                        // When the window becomes active, trigger a read receipt update.
                        imp.trigger_read_receipts_update();
                    }
                ));
                imp.window_active_handler.replace(Some(active_handler));
            });
        }

        fn dispose(&self) {
            self.disconnect_all();

            if let Some(handler) = self.window_active_handler.take()
                && let Some(window) = self.parent_window()
            {
                window.disconnect(handler);
            }
        }
    }

    impl WidgetImpl for RoomHistory {
        fn grab_focus(&self) -> bool {
            if self.message_toolbar.grab_focus() {
                true
            } else {
                self.room_title.grab_focus()
            }
        }

        fn map(&self) {
            self.parent_map();

            // When the room history becomes mapped, trigger a read receipt update.
            self.trigger_read_receipts_update();
        }

        fn unmap(&self) {
            // The user left the room, e.g. for another page of the window.
            if let Some(room) = self.room() {
                room.release_read_markers();
            }

            self.parent_unmap();
        }
    }

    impl BinImpl for RoomHistory {}

    #[gtk::template_callbacks]
    impl RoomHistory {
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

            // Needed to use the natural height of GtkPictures
            self.listview
                .set_vscroll_policy(gtk::ScrollablePolicy::Natural);

            let selection_model = gtk::NoSelection::new(Some(self.grouping_model().clone()));
            self.listview.set_model(Some(&selection_model));

            self.set_sticky(true);
            let adj = self.listview.vadjustment().unwrap();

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

        /// Initialize the drop target.
        fn init_drop_target(&self) {
            let target = gtk::DropTarget::new(
                gio::File::static_type(),
                gdk::DragAction::COPY | gdk::DragAction::MOVE,
            );

            target.connect_drop(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                false,
                move |_, value, _, _| {
                    match value.get::<gio::File>() {
                        Ok(file) => {
                            spawn!(async move {
                                imp.message_toolbar.send_file(file).await;
                            });
                            true
                        }
                        Err(error) => {
                            warn!("Could not get file from drop: {error:?}");
                            toast!(imp.obj(), gettext("Error getting file from drop"));

                            false
                        }
                    }
                }
            ));

            self.drag_overlay.set_drop_target(target);
        }

        /// Disconnect all the signals.
        fn disconnect_all(&self) {
            if let Some((call_manager, handler)) = self.call_activity_handler.take() {
                call_manager.disconnect(handler);
            }

            if let Some((live_location, handlers)) = self.live_location_handlers.take() {
                for handler in handlers {
                    live_location.disconnect(handler);
                }
            }

            if let Some(room) = self.room() {
                for handler in self.room_handlers.take() {
                    room.disconnect(handler);
                }

                let permissions = room.permissions();
                for handler in self.permissions_handlers.take() {
                    permissions.disconnect(handler);
                }

                if let Some(handler) = self.membership_handler.take() {
                    room.own_member().disconnect(handler);
                }
                if let Some(handler) = self.join_rule_handler.take() {
                    room.join_rule().disconnect(handler);
                }
            }

            if let Some(members) = self.room_members.take()
                && let Some(handler) = self.knock_items_changed_handler.take()
            {
                members
                    .membership_list(MembershipListKind::Knock)
                    .disconnect(handler);
            }

            self.timeline.disconnect_signals();
        }

        /// Set the timeline currently displayed.
        #[allow(clippy::too_many_lines)]
        fn set_timeline(&self, timeline: Option<Timeline>) {
            if self.timeline.obj() == timeline {
                return;
            }

            // The event to show is not in the new timeline.
            self.event_to_show
                .borrow_mut()
                .take_if(|(event_timeline, _)| timeline.as_ref() != Some(event_timeline));

            // Leaving a room ends the hold of "mark unread from here".
            if let Some(room) = self.timeline.obj().map(|timeline| timeline.room())
                && timeline.as_ref().map(Timeline::room).as_ref() != Some(&room)
            {
                room.release_read_markers();
            }

            // The thread panel content is only valid for the current room.
            self.close_thread();
            if self
                .pinned_panel
                .timeline()
                .is_some_and(|pinned| timeline.as_ref().map(Timeline::room) != Some(pinned.room()))
            {
                self.close_pinned();
            }
            if self
                .search_panel
                .room()
                .is_some_and(|searched| timeline.as_ref().map(Timeline::room) != Some(searched))
            {
                self.close_search();
            }

            self.disconnect_all();
            if let Some(source_id) = self.scroll_timeout.take() {
                source_id.remove();
            }
            if let Some(source_id) = self.read_timeout.take() {
                source_id.remove();
            }

            if let Some(timeline) = timeline {
                let room = timeline.room();

                // Keep a strong reference to the members list before changing the model, so all
                // events use the same list.
                let room_members = room.get_or_create_members();

                let knock_items_changed_handler = room_members
                    .membership_list(MembershipListKind::Knock)
                    .connect_items_changed(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _, _| {
                            imp.update_pending_knocks();
                        }
                    ));
                self.knock_items_changed_handler
                    .replace(Some(knock_items_changed_handler));

                self.room_members.replace(Some(room_members));

                let membership_handler = room.own_member().connect_membership_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_room_menu();
                    }
                ));
                self.membership_handler.replace(Some(membership_handler));

                let join_rule_handler = room.join_rule().connect_we_can_join_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_room_menu();
                    }
                ));
                self.join_rule_handler.replace(Some(join_rule_handler));

                let can_invite_handler = room.permissions().connect_can_invite_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_invite_action();
                    }
                ));
                let changed_handler = room.permissions().connect_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_pending_knocks();
                        imp.update_call_ui();
                    }
                ));
                self.permissions_handlers
                    .replace(vec![can_invite_handler, changed_handler]);

                let is_direct_handler = room.connect_is_direct_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_invite_action();
                        imp.update_call_ui();
                    }
                ));
                // Whether a call would reach anyone follows the room's bridge.
                let is_bridged_handler = room.connect_is_bridged_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_call_ui();
                    }
                ));
                let direct_member_handler = room.connect_direct_member_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_call_ui();
                    }
                ));

                self.room_handlers.replace(vec![
                    is_direct_handler,
                    is_bridged_handler,
                    direct_member_handler,
                ]);

                if let Some(session) = room.session() {
                    let call_manager = session.call_manager();
                    let handler = call_manager.connect_room_call_active_changed(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, room_id, _| {
                            if imp.room().is_some_and(|room| room.room_id() == room_id) {
                                imp.update_call_ui();
                            }
                        }
                    ));
                    self.call_activity_handler
                        .replace(Some((call_manager, handler)));

                    let live_location = session.live_location();
                    let changed_handler = live_location.connect_changed(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_| {
                            imp.update_live_location();
                        }
                    ));
                    let failed_handler = live_location.connect_failed(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move || {
                            toast!(
                                imp.obj(),
                                gettext("Your live location can no longer be shared")
                            );
                        }
                    ));
                    self.live_location_handlers
                        .replace(Some((live_location, [changed_handler, failed_handler])));
                }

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
                        imp.show_pending_event();

                        // Always test if we need to load more when the timeline is ready.
                        // This is mostly to make sure that we load events if the timeline was not
                        // initialized when the room was opened.
                        if timeline.state() == LoadingState::Ready {
                            imp.load_more_events_if_needed();
                        }
                    }
                ));

                let reached_start_handler = timeline.connect_has_reached_start_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |timeline| {
                        // While showing network history, keep fetching as the
                        // user scrolls back.
                        if timeline.is_focused()
                            && timeline.has_reached_start()
                            && can_have_network_history(&timeline.room())
                        {
                            imp.load_network_history();
                        }
                        imp.update_network_history_banner();
                    }
                ));

                self.timeline.set(
                    timeline.clone(),
                    vec![empty_handler, state_handler, reached_start_handler],
                );

                timeline.remove_empty_typing_row();
                self.grouping_model().set_model(Some(timeline.items()));

                self.trigger_read_receipts_update();
                if self.event_to_show.borrow().is_some() {
                    // Stay where the event is.
                    self.set_is_auto_scrolling(false);
                    self.set_sticky(false);
                    self.show_pending_event();
                } else {
                    self.scroll_down();
                }
            } else {
                self.grouping_model().set_model(None::<gio::ListModel>);
            }

            self.update_view();
            self.load_more_events_if_needed();
            self.update_network_history_banner();
            self.update_room_menu();
            self.update_invite_action();
            self.update_pending_knocks();
            self.update_call_ui();
            self.update_live_location();

            self.message_toolbar.set_timeline(
                self.timeline
                    .obj()
                    .map(|timeline| timeline.composer_timeline()),
            );

            self.obj().notify_timeline();
        }

        /// Open the call view of the current room.
        fn open_call(&self) {
            let Some(room) = self.room() else {
                return;
            };
            let Some(session) = room.session() else {
                return;
            };

            present_call_dialog(&*self.obj(), &session, &room);
        }

        /// Ask for a date and show the first event on or after it.
        fn show_date_picker(&self) {
            if self.obj().root().is_none() {
                return;
            }

            let calendar = gtk::Calendar::new();
            let dialog = adw::AlertDialog::builder()
                .heading(gettext("Jump to Date"))
                .body(gettext("Choose a date to open the room history."))
                .default_response("jump")
                .extra_child(&calendar)
                .build();
            dialog.add_responses(&[("cancel", &gettext("Cancel")), ("jump", &gettext("Jump"))]);

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    if dialog.choose_future(Some(&*imp.obj())).await != "jump" {
                        return;
                    }

                    let Some(timestamp) = date_to_timestamp(&calendar.date()) else {
                        toast!(imp.obj(), gettext("Could not use that date"));
                        return;
                    };

                    imp.jump_to_timestamp(timestamp);
                }
            ));
        }

        /// Find the first event on or after `timestamp` and show it in history.
        pub(super) fn jump_to_timestamp(&self, timestamp: MilliSecondsSinceUnixEpoch) {
            let Some(room) = self.room() else {
                return;
            };

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let result = room.timestamp_to_event(timestamp).await;
                    if imp.room().as_ref() != Some(&room) {
                        return;
                    }

                    match result {
                        Ok(event_id) => imp.show_event(event_id),
                        Err(TimestampToEventError::NotFound) => {
                            toast!(imp.obj(), gettext("No message found on or after this date"));
                        }
                        Err(TimestampToEventError::Unsupported) => {
                            toast!(
                                imp.obj(),
                                gettext("This server does not support jumping to a date")
                            );
                        }
                        Err(TimestampToEventError::Request(error)) => {
                            error!("Could not find room event by timestamp: {error}");
                            toast!(imp.obj(), gettext("Could not jump to that date"));
                        }
                    }
                }
            ));
        }

        /// Update the banner about the live location that we share in the
        /// current room.
        fn update_live_location(&self) {
            let share = self.room().and_then(|room| {
                let live_location = room.session()?.live_location();
                let end_time = live_location.end_time(room.room_id())?;
                Some((end_time, live_location.is_stopping(room.room_id())))
            });
            update_live_location_banner(
                &self.live_location_banner,
                share.map(|(end_time, _)| end_time),
                share.is_some_and(|(_, is_stopping)| is_stopping),
            );
        }

        /// Stop sharing our live location in the current room.
        #[template_callback]
        fn stop_live_location(&self) {
            let Some(room) = self.room() else {
                return;
            };
            let Some(session) = room.session() else {
                return;
            };

            let obj = self.obj().clone();
            spawn!(async move {
                if session.live_location().stop(room.room_id()).await.is_err() {
                    toast!(
                        obj,
                        gettext(
                            "Your location is no longer sent, but the room could not be told that sharing ended"
                        )
                    );
                }
            });
        }

        /// Update the call button and the call bar for the current room.
        pub(super) fn update_call_ui(&self) {
            let room_and_session = self
                .room()
                .and_then(|room| room.session().map(|session| (room, session)));
            let Some((room, session)) = room_and_session else {
                self.call_button.set_visible(false);
                self.call_bar.set_state(None::<CallState>);
                return;
            };

            let call_manager = session.call_manager();
            // Show the call button whenever there is a call to join, or the user
            // is allowed to start one that someone would hear — otherwise there
            // is no way to begin a call.
            let can_call = room.is_call()
                || call_manager.is_call_active(room.room_id())
                || (room.is_joined()
                    && room.permissions().can_start_call()
                    && room.call_reaches_anyone());
            self.call_button.set_visible(can_call);
            self.call_bar
                .set_state(call_manager.get_or_create_call_state(room.room_id()));
        }

        /// The room of the current timeline, if any.
        pub(super) fn room(&self) -> Option<Room> {
            self.timeline.obj().map(|timeline| timeline.room())
        }

        /// The `GroupingListModel` used in the list view.
        pub(super) fn grouping_model(&self) -> &GroupingListModel {
            self.grouping_model.get_or_init(|| {
                GroupingListModel::new(|lhs, rhs| {
                    lhs.downcast_ref::<Event>()
                        .is_some_and(Event::is_state_group_event)
                        && rhs
                            .downcast_ref::<Event>()
                            .is_some_and(Event::is_state_group_event)
                })
            })
        }

        /// Bind the given `GtkListItem` to its item.
        fn bind_list_item_to_item(&self, list_item: &gtk::ListItem) {
            let Some(item) = list_item.item() else {
                error!("List item does not have an item",);
                list_item.set_child(None::<&gtk::Widget>);
                return;
            };

            if let Some(event) = item.downcast_ref::<Event>() {
                let child = list_item.child_or_else::<EventRow>(|| EventRow::new(&self.obj()));
                child.set_event(Some(event.clone()));
            } else if let Some(virtual_item) = item.downcast_ref::<VirtualItem>() {
                set_virtual_item_child(list_item, virtual_item);
            } else if let Some(group) = item.downcast_ref::<GroupingListGroup>() {
                let child = list_item.child_or_default::<StateGroupRow>();
                child.set_group(Some(group.clone()));
            } else {
                error!("Could not build widget for unsupported room history item: {item:?}");
            }
        }

        /// Handle when the scroll value changed.
        fn scroll_value_changed(&self) {
            let is_at_bottom = self.is_at_bottom();

            if self.is_auto_scrolling.get() && !is_at_bottom {
                // Force to scroll to the very bottom.
                self.scrolled_window
                    .emit_scroll_child(gtk::ScrollType::End, false);
            } else {
                self.set_is_auto_scrolling(false);
                self.set_sticky(is_at_bottom);
                self.update_scroll_btn();

                // Remove the typing row if the user scrolls up.
                if !is_at_bottom && let Some(timeline) = self.timeline.obj() {
                    timeline.remove_empty_typing_row();
                }

                self.trigger_read_receipts_update();
                self.load_more_events_if_needed();
            }
        }

        /// Handle when the maximum scroll value changed.
        fn scroll_max_value_changed(&self) {
            if self.is_auto_scrolling.get() {
                // We are handling it.
                return;
            }

            if self.is_sticky.get() {
                self.scroll_down();
            } else {
                self.update_scroll_btn();
            }

            self.load_more_events_if_needed();
        }

        /// Set whether the room history should stick to the newest message in
        /// the timeline.
        pub(super) fn set_sticky(&self, is_sticky: bool) {
            if self.is_sticky.get() == is_sticky {
                return;
            }

            self.is_sticky.set(is_sticky);
            self.obj().notify_is_sticky();
        }

        /// Set whether the current room history scrolling is automatic.
        fn set_is_auto_scrolling(&self, is_auto: bool) {
            if self.is_auto_scrolling.get() == is_auto {
                return;
            }

            self.is_auto_scrolling.set(is_auto);
        }

        /// Scroll to the bottom of the timeline.
        #[template_callback]
        fn scroll_down(&self) {
            if self.is_at_bottom() {
                // Nothing to do.
                return;
            }

            self.set_is_auto_scrolling(true);

            let n_items = self.grouping_model().n_items();

            if n_items > 0 {
                // Wait until the next tick, to make sure that the GtkListView has created the
                // item before focusing it.
                glib::idle_add_local_once(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move || {
                        imp.listview
                            .scroll_to(n_items - 1, gtk::ListScrollFlags::FOCUS, None);
                    }
                ));
            }
        }

        /// Whether the list view is scrolled at the bottom.
        pub(super) fn is_at_bottom(&self) -> bool {
            let adj = self
                .listview
                .vadjustment()
                .expect("GtkListView has a vadjustment");
            (adj.value() + adj.page_size() - adj.upper()).abs() < 0.0001
        }

        /// Update the visibility of the scroll button.
        fn update_scroll_btn(&self) {
            let is_at_bottom = self.is_at_bottom();

            if !is_at_bottom {
                // Show the revealer so we can reveal the button.
                self.scroll_btn_revealer.set_visible(true);
            }

            self.scroll_btn_revealer.set_reveal_child(!is_at_bottom);
        }

        /// Update the room menu for the current state.
        fn update_room_menu(&self) {
            let Some(room) = self.room() else {
                self.room_menu.set_visible(false);
                return;
            };

            let obj = self.obj();
            let membership = room.own_member().membership();
            obj.action_set_enabled("room-history.leave", membership == Membership::Join);
            obj.action_set_enabled(
                "room-history.join",
                membership == Membership::Leave && room.join_rule().we_can_join(),
            );
            obj.action_set_enabled(
                "room-history.forget",
                matches!(membership, Membership::Leave | Membership::Ban),
            );

            let lifafa_installed = lifafa::installed_if_known();
            obj.action_set_enabled(
                "room-history.schedule-meeting",
                membership == Membership::Join && lifafa_installed == Some(true),
            );
            obj.action_set_enabled(
                "room-history.jump-to-date",
                matches!(membership, Membership::Join | Membership::Leave),
            );
            if lifafa_installed.is_none() {
                spawn!(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    async move {
                        lifafa::installed().await;
                        imp.update_room_menu();
                    }
                ));
            }

            self.room_menu.set_visible(true);
        }

        /// Ask whether to include the names of the members, then open
        /// Lifafa's event editor filled in for a meeting of this room.
        async fn schedule_meeting(&self) {
            let Some(room) = self.room() else {
                return;
            };
            let obj = self.obj();
            let members = room.get_or_create_members();

            // Off unless the person turns it on, and offered only once all the
            // members are known, so that no name is silently left out.
            let include_names = gtk::CheckButton::builder()
                .label(gettext("_Include member names"))
                .use_underline(true)
                .sensitive(members.state() == LoadingState::Ready)
                .build();
            let state_handler = members.connect_state_notify(clone!(
                #[weak]
                include_names,
                move |members| {
                    include_names.set_sensitive(members.state() == LoadingState::Ready);
                }
            ));

            let dialog = adw::AlertDialog::builder()
                .heading(gettext("Schedule Meeting"))
                .body(gettext(
                    "The event opens in the mail app with the name and link of the room. Nothing is saved or sent until you do it there.",
                ))
                .extra_child(&include_names)
                .default_response("schedule")
                .close_response("cancel")
                .build();
            dialog.add_responses(&[
                ("cancel", &gettext("Cancel")),
                ("schedule", &gettext("Schedule")),
            ]);
            dialog.set_response_appearance("schedule", adw::ResponseAppearance::Suggested);

            let response = dialog.choose_future(Some(&*obj)).await;
            members.disconnect(state_handler);
            if response != "schedule" {
                return;
            }

            let member_names = if include_names.is_active() {
                members
                    .membership_list(MembershipListKind::Join)
                    .iter::<Member>()
                    .filter_map(Result::ok)
                    .map(|member| member.display_name())
                    .collect()
            } else {
                Vec::new()
            };
            let link = room.matrix_to_uri().await.to_string();
            let uri = hand_off::new_event_uri(&room.display_name(), &link, &member_names);

            if let Err(error) = lifafa::new_event(&uri, &*obj).await {
                error!("Could not open the event editor of the mail app: {error}");
                toast!(obj, gettext("Could not open the mail app"));
            }
        }

        /// Update the view for the current state.
        fn update_view(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            let visible_child_name = if timeline.is_empty() {
                if timeline.state() == LoadingState::Error {
                    "error"
                } else {
                    "loading"
                }
            } else {
                "content"
            };
            self.stack.set_visible_child_name(visible_child_name);
        }

        /// Whether we need to load more events at the start of the timeline.
        fn needs_more_events_at_the_start(&self) -> bool {
            if self.grouping_model().n_items() == 0 {
                // We definitely want events if the history is empty.
                return true;
            }

            // Load more messages when the user gets close to the top of the known room
            // history. Use the page size twice to detect if the user gets close to
            // the top.
            let adj = self
                .listview
                .vadjustment()
                .expect("GtkListView has a vadjustment");
            adj.value() < adj.page_size() * 2.0
        }

        /// Load more events in the history if needed.
        fn load_more_events_if_needed(&self) {
            if self.needs_more_events_at_the_start() {
                self.load_more_events_at_the_start();
            }
        }

        /// Load more events at the beginning of the history.
        fn load_more_events_at_the_start(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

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

        /// Offer older messages the bridged network may still have (#2631).
        ///
        /// When the live timeline of a bridged chat on Beeper reached its
        /// start, the bridge can fetch older messages from the network. They
        /// are inserted before the start the SDK already reached, so they are
        /// shown in a timeline focused on the oldest message, which gets fresh
        /// tokens from the server; the banner then leads back to the latest
        /// messages.
        fn update_network_history_banner(&self) {
            let banner = &self.network_history_banner;
            let Some(timeline) = self.timeline.obj() else {
                banner.set_revealed(false);
                return;
            };
            let room = timeline.room();
            let Some(bridge) = room.bridge() else {
                // The history around one message, e.g. a pinned one.
                let is_focused = timeline.is_focused();
                if is_focused {
                    banner.set_title(&gettext("Showing older messages"));
                    banner.set_button_label(Some(&gettext("Back to Latest")));
                }
                banner.set_revealed(is_focused);
                return;
            };
            let network = bridge.network_name();

            if self.network_history_loading.get() {
                banner.set_title(&gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this
                    // is a variable name.
                    "Loading older messages from {network}…",
                    &[("network", &network)],
                ));
                banner.set_button_label(None);
                banner.set_revealed(true);
            } else if timeline.is_focused() {
                banner.set_title(&gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this
                    // is a variable name.
                    "Showing older messages from {network}",
                    &[("network", &network)],
                ));
                banner.set_button_label(Some(&gettext("Back to Latest")));
                banner.set_revealed(true);
            } else {
                let offer = can_have_network_history(&room)
                    && timeline.has_reached_start()
                    && !room.network_history_done();
                if offer {
                    banner.set_title(&gettext_f(
                        // Translators: Do NOT translate the content between '{' and '}',
                        // this is a variable name.
                        "Older messages may still be on {network}",
                        &[("network", &network)],
                    ));
                    // Translators: As in 'Load older messages'.
                    banner.set_button_label(Some(&gettext("Load")));
                }
                banner.set_revealed(offer);
            }
        }

        /// The network history banner's button: load, or go back to the
        /// latest messages.
        #[template_callback]
        fn network_history_action(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };
            if timeline.is_focused() {
                self.obj()
                    .set_timeline(Some(timeline.room().live_timeline()));
            } else {
                self.load_network_history();
            }
        }

        /// Ask the bridge for older messages, then show them.
        fn load_network_history(&self) {
            if self.network_history_loading.get() {
                return;
            }
            let Some(timeline) = self.timeline.obj() else {
                return;
            };
            let room = timeline.room();
            let Some(session) = room.session() else {
                return;
            };
            if room.network_history_done() {
                return;
            }
            self.network_history_loading.set(true);
            self.update_network_history_banner();

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    use mandelbrot_bridges::provisioning::Backfill;

                    let anchor = timeline.oldest_event_id();
                    let result = session.bridges().backfill_room(&room).await;
                    imp.network_history_loading.set(false);
                    let network = room
                        .bridge()
                        .map(|bridge| bridge.network_name())
                        .unwrap_or_default();
                    match result {
                        Ok(Backfill::Fetched) => {
                            // Show the history before the oldest message we had,
                            // unless the user went to another room meanwhile.
                            if let Some(anchor) = anchor
                                && imp.timeline.obj().as_ref() == Some(&timeline)
                            {
                                let focused = Timeline::focused_on(&room, &anchor);
                                imp.obj().set_timeline(Some(focused));
                            }
                        }
                        Ok(Backfill::NoMoreHistory) => {
                            room.set_network_history_done();
                            toast!(
                                imp.obj(),
                                gettext_f(
                                    // Translators: Do NOT translate the content between '{' and
                                    // '}', this is a variable name.
                                    "There are no older messages on {network}",
                                    &[("network", &network)],
                                )
                            );
                        }
                        Ok(Backfill::Unsupported) => {
                            room.set_network_history_done();
                            toast!(
                                imp.obj(),
                                gettext_f(
                                    // Translators: Do NOT translate the content between '{' and
                                    // '}', this is a variable name.
                                    "Older messages can’t be loaded from {network} for this chat",
                                    &[("network", &network)],
                                )
                            );
                        }
                        Err(message) => toast!(imp.obj(), message),
                    }
                    imp.update_network_history_banner();
                }
            ));
        }

        /// Load more events in the history, regardless of if we need them.
        ///
        /// This should only be used to try to fix timeline loading errors.
        #[template_callback]
        fn load_more_events(&self) {
            self.load_more_events_at_the_start();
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

        /// Show the event with the given ID in the history of the room.
        ///
        /// If the event is not in the history that is already loaded, this
        /// shows the history around it.
        fn show_event(&self, event_id: OwnedEventId) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            if self.thread_split_view.is_collapsed() {
                // The side panel is above the history.
                self.thread_split_view.set_show_sidebar(false);
            }

            let room = timeline.room();
            let live_timeline = room.live_timeline();
            let key = TimelineEventItemId::EventId(event_id.clone());

            let target = if timeline.find_event_position(&key).is_some() {
                timeline.clone()
            } else if live_timeline.find_event_position(&key).is_some() {
                live_timeline
            } else {
                Timeline::focused_on(&room, &event_id)
            };

            self.event_to_show.replace(Some((target.clone(), event_id)));

            if target == timeline {
                self.show_pending_event();
            } else {
                self.obj().set_timeline(Some(target));
            }
        }

        /// Scroll to the event that must be shown, if the current timeline is
        /// loaded.
        fn show_pending_event(&self) {
            let Some((timeline, event_id)) = self.event_to_show.borrow().clone() else {
                return;
            };
            if self.timeline.obj().as_ref() != Some(&timeline) {
                return;
            }

            let key = TimelineEventItemId::EventId(event_id);
            if row_position(self.grouping_model(), &key).is_some() {
                self.event_to_show.take();
                self.set_is_auto_scrolling(false);
                self.set_sticky(false);

                // Wait until the next tick, to make sure that the GtkListView has created the
                // item before focusing it.
                glib::idle_add_local_once(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    #[weak]
                    timeline,
                    move || {
                        if imp.timeline.obj().as_ref() != Some(&timeline) {
                            return;
                        }
                        // Items might have been added in the meantime.
                        if let Some(pos) = row_position(imp.grouping_model(), &key) {
                            imp.listview
                                .scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
                        }
                    }
                ));
            } else if matches!(timeline.state(), LoadingState::Ready | LoadingState::Error) {
                // The event is not available.
                self.event_to_show.take();

                if timeline.is_focused() {
                    self.obj()
                        .set_timeline(Some(timeline.room().live_timeline()));
                }
                toast!(self.obj(), gettext("Could not find message"));
            }
        }

        /// The ancestor window of the room history.
        fn parent_window(&self) -> Option<Window> {
            self.obj().root().and_downcast()
        }

        /// Whether the room history is active.
        ///
        /// It means that the ancestor window is active and the room history is
        /// mapped.
        fn is_active(&self) -> bool {
            self.parent_window()
                .is_some_and(|window| window.is_active())
                && self.obj().is_mapped()
        }

        /// Trigger the process to update read receipts.
        fn trigger_read_receipts_update(&self) {
            let Some(timeline) = self.timeline.obj() else {
                return;
            };

            if timeline.is_focused() {
                // Older history says nothing about what was read in the room, and
                // its end is not the latest message.
                return;
            }

            if !timeline.is_empty() {
                if let Some(source_id) = self.scroll_timeout.take() {
                    source_id.remove();
                }
                if let Some(source_id) = self.read_timeout.take() {
                    source_id.remove();
                }

                if !self.is_active() {
                    return;
                }

                // Only send read receipt when scrolling stopped.
                self.scroll_timeout
                    .replace(Some(glib::timeout_add_local_once(
                        SCROLL_TIMEOUT,
                        clone!(
                            #[weak(rename_to = imp)]
                            self,
                            move || {
                                imp.update_read_receipts();
                            }
                        ),
                    )));
            }
        }

        /// Update the read receipts.
        fn update_read_receipts(&self) {
            self.scroll_timeout.take();

            if let Some(source_id) = self.read_timeout.take() {
                source_id.remove();
            }

            if !self.is_active() {
                return;
            }

            self.read_timeout.replace(Some(glib::timeout_add_local_once(
                READ_TIMEOUT,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move || {
                        imp.update_read_marker();
                    }
                ),
            )));

            let Some(position) = self.receipt_position() else {
                return;
            };

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let Some(room) = imp.room() else { return };
                    room.send_automatic_receipt(ReceiptType::Read, position)
                        .await;
                }
            ));
        }

        /// Update the read marker.
        fn update_read_marker(&self) {
            self.read_timeout.take();

            if !self.is_active() {
                return;
            }

            let Some(position) = self.receipt_position() else {
                return;
            };

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let Some(room) = imp.room() else { return };
                    room.send_automatic_receipt(ReceiptType::FullyRead, position)
                        .await;
                }
            ));
        }

        /// The position where a receipt should point to.
        fn receipt_position(&self) -> Option<ReceiptPosition> {
            let position = if self.is_at_bottom() {
                ReceiptPosition::End
            } else {
                ReceiptPosition::Event(self.last_visible_event_id()?)
            };

            Some(position)
        }

        /// Get the ID of the last visible event in the room history.
        fn last_visible_event_id(&self) -> Option<OwnedEventId> {
            let listview = &*self.listview;
            let mut child = listview.last_child();
            // The visible part of the listview spans between 0 and max.
            let max = listview.height() as f32;

            while let Some(item) = child {
                // Vertical position of the top of the item.
                let top_pos = item
                    .compute_point(listview, &graphene::Point::new(0.0, 0.0))
                    .unwrap()
                    .y();
                // Vertical position of the bottom of the item.
                let bottom_pos = item
                    .compute_point(listview, &graphene::Point::new(0.0, item.height() as f32))
                    .unwrap()
                    .y();

                let top_in_view = top_pos > 0.0 && top_pos <= max;
                let bottom_in_view = bottom_pos > 0.0 && bottom_pos <= max;
                // If a message is too big and takes more space than the current view.
                let content_in_view = top_pos <= max && bottom_pos > 0.0;
                if (top_in_view || bottom_in_view || content_in_view)
                    && let Some(event_id) = item
                        .first_child()
                        .and_downcast::<EventRow>()
                        .and_then(|row| row.event())
                        .and_then(|event| event.event_id())
                {
                    return Some(event_id);
                }

                child = item.prev_sibling();
            }

            None
        }

        /// Leave the room.
        async fn leave(&self) {
            let Some(room) = self.room() else {
                return;
            };

            if confirm_leave_room_dialog(&room, &*self.obj())
                .await
                .is_none()
            {
                return;
            }

            if room
                .change_category(TargetRoomCategory::Left)
                .await
                .is_err()
            {
                toast!(
                    self.obj(),
                    gettext(
                        // Translators: Do NOT translate the content between '{' and '}', this is a variable name.
                        "Could not leave {room}",
                    ),
                    @room,
                );
            }
        }

        /// Join the room.
        async fn join(&self) {
            let Some(room) = self.room() else {
                return;
            };

            if room
                .change_category(TargetRoomCategory::Normal)
                .await
                .is_err()
            {
                toast!(
                    self.obj(),
                    gettext(
                        // Translators: Do NOT translate the content between '{' and '}', this is a
                        // variable name.
                        "Could not join {room}",
                    ),
                    @room,
                );
            }
        }

        /// Forget the room.
        async fn forget(&self) {
            let Some(room) = self.room() else {
                return;
            };

            if room.forget().await.is_err() {
                toast!(
                    self.obj(),
                    // Translators: Do NOT translate the content between '{' and '}', this is a variable name.
                    gettext("Could not forget {room}"),
                    @room,
                );
            }
        }

        // Update the invite action according to the current state.
        fn update_invite_action(&self) {
            let Some(room) = self.room() else {
                return;
            };

            // Enable the invite action when we can invite but it is not a direct room.
            let can_invite = !room.is_direct() && room.permissions().can_invite();

            self.obj()
                .action_set_enabled("room-history.invite-members", can_invite);
        }

        // Update the pending knocks according to the current state.
        fn update_pending_knocks(&self) {
            if self.room().is_none_or(|room| {
                let permissions = room.permissions();
                !permissions.is_allowed_to(PowerLevelAction::Invite)
                    && !permissions.is_allowed_to(PowerLevelAction::Kick)
                    && !permissions.is_allowed_to(PowerLevelAction::Ban)
            }) {
                // Our user cannot act on the knock.
                self.pending_knocks_banner.set_revealed(false);
                return;
            }

            let Some(members) = self.room_members.borrow().clone() else {
                self.pending_knocks_banner.set_revealed(false);
                return;
            };

            let n = members.membership_list(MembershipListKind::Knock).n_items();
            let reveal = n > 0;

            if reveal {
                self.pending_knocks_banner.set_title(&ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}',
                    // this is a variable name.
                    "There is a pending invite request",
                    "There are {n} pending invite requests",
                    n,
                    &[("n", &n.to_string())],
                ));
            }

            self.pending_knocks_banner.set_revealed(reveal);
        }

        /// The context menu for rows presenting an [`Event`].
        pub(super) fn event_context_menu(&self) -> &EventActionsContextMenu {
            self.event_context_menu.get_or_init(Default::default)
        }

        /// Show the thread panel for the thread with the given root event ID.
        ///
        /// If `focus_composer` is `true`, the composer of the thread panel
        /// grabs the focus.
        pub(super) fn show_thread(&self, root_event_id: &EventId, focus_composer: bool) {
            let Some(room) = self.room() else {
                return;
            };

            let needs_new_timeline = self.thread_panel.timeline().is_none_or(|timeline| {
                timeline.room() != room
                    || timeline.thread_root_id().as_deref() != Some(root_event_id)
                    // A failed loading is only tried again when asked for.
                    || timeline.state() == LoadingState::Error
            });

            if needs_new_timeline {
                let timeline = Timeline::with_thread_root(&room, root_event_id);
                self.thread_panel.set_timeline(Some(timeline));
            }

            self.close_pinned();
            self.side_stack.set_visible_child_name("thread");
            self.thread_split_view.set_show_sidebar(true);

            if focus_composer {
                self.thread_panel.focus_composer();
            }
        }

        /// Reply to the given event.
        ///
        /// A reply to an event in a thread is sent in that thread, which the
        /// live history doesn't show, so this opens the thread.
        pub(super) fn reply_to(&self, event: Event) {
            if let Some(root_event_id) = event.thread_root_id() {
                self.show_thread(&root_event_id, false);
                self.thread_panel.message_toolbar().set_reply_to(event);
            } else {
                self.message_toolbar.set_reply_to(event);
            }
        }

        /// Reply to the given event in a thread.
        ///
        /// If the event is already in a thread, this opens that thread,
        /// otherwise this starts a new thread with the event as its root.
        pub(super) fn reply_in_thread(&self, event: &Event) {
            let Some(root_event_id) = event.reply_thread_root_id() else {
                warn!("Cannot reply in thread to event that is not sent yet");
                return;
            };

            self.show_thread(&root_event_id, true);
        }

        /// Close the thread panel.
        pub(super) fn close_thread(&self) {
            if self.thread_panel.timeline().is_none() {
                return;
            }

            self.thread_split_view.set_show_sidebar(false);
            self.thread_panel.set_timeline(None::<Timeline>);
        }

        /// Show the pinned messages of the current room, or hide them if they
        /// are visible.
        fn toggle_pinned(&self) {
            let Some(room) = self.room() else {
                return;
            };

            if self.pinned_panel.timeline().is_some() && self.thread_split_view.shows_sidebar() {
                self.close_pinned();
                return;
            }

            self.close_thread();
            self.pinned_panel
                .set_timeline(Some(Timeline::pinned_events(&room)));
            self.side_stack.set_visible_child_name("pinned");
            self.thread_split_view.set_show_sidebar(true);
        }

        /// Close the panel with the pinned messages.
        pub(super) fn close_pinned(&self) {
            if self.pinned_panel.timeline().is_none() {
                return;
            }

            self.thread_split_view.set_show_sidebar(false);
            self.pinned_panel.set_timeline(None::<Timeline>);
        }

        /// Show the search in the messages of the current room, or hide it if
        /// it is visible.
        fn toggle_search(&self) {
            let Some(room) = self.room() else {
                return;
            };

            if self.is_search_visible() {
                self.close_search();
                return;
            }

            self.close_thread();
            self.close_pinned();
            // A search that was only hidden is kept.
            self.search_panel.set_room(Some(room));
            self.side_stack.set_visible_child_name("search");
            self.thread_split_view.set_show_sidebar(true);
            self.search_panel.focus_entry();
        }

        /// Whether the search panel is visible.
        fn is_search_visible(&self) -> bool {
            self.thread_split_view.shows_sidebar()
                && self.side_stack.visible_child_name().as_deref() == Some("search")
        }

        /// Hide the search panel if it is visible, but keep the search.
        pub(super) fn hide_search(&self) {
            if self.is_search_visible() {
                self.thread_split_view.set_show_sidebar(false);
            }
        }

        /// Close the search panel, and forget the search.
        pub(super) fn close_search(&self) {
            if self.search_panel.room().is_none() {
                return;
            }

            // Another panel might have taken its place.
            self.hide_search();
            self.search_panel.set_room(None);
        }

        /// Show the message that was found, in its thread if the history of the
        /// room does not show it.
        pub(super) fn show_search_result(&self, hit: &SearchHit) {
            if let Some(root_event_id) = &hit.thread_root_id {
                self.show_thread(root_event_id, false);
                self.thread_panel.show_event(hit.event_id.clone());
            } else {
                self.show_event(hit.event_id.clone());
            }
        }

        /// Opens the room details with the given initial view.
        fn open_room_details(&self, initial_view: room_details::InitialView) {
            let Some(room) = self.room() else {
                return;
            };

            let window =
                RoomDetails::new(self.obj().root().and_downcast_ref(), &room, initial_view);

            window.present();
        }

        /// View the list of pending knock requests.
        #[template_callback]
        fn view_pending_knocks(&self) {
            self.open_room_details(room_details::InitialView::Members(
                MembershipListKind::Knock,
            ));
        }
    }
}

glib::wrapper! {
    /// A view that displays the timeline of a room and ways to send new messages.
    pub struct RoomHistory(ObjectSubclass<imp::RoomHistory>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RoomHistory {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// The header bar of the room history.
    pub(crate) fn header_bar(&self) -> &adw::HeaderBar {
        &self.imp().header_bar
    }

    /// The message toolbar of the room history.
    pub(super) fn message_toolbar(&self) -> &MessageToolbar {
        &self.imp().message_toolbar
    }

    /// Enable or disable the mode allowing the room history to stick to the
    /// bottom based on scrollbar position.
    pub(crate) fn enable_sticky_mode(&self, enable: bool) {
        let imp = self.imp();
        if enable {
            imp.set_sticky(imp.is_at_bottom());
        } else {
            imp.set_sticky(false);
        }
    }

    /// Handle a paste action.
    pub(crate) fn handle_paste_action(&self) {
        self.imp().message_toolbar.handle_paste_action();
    }

    /// Send the given file in this room, after the person confirms it in the
    /// composer's preview.
    ///
    /// Returns `false` if the composer cannot take the file.
    pub(crate) async fn send_file(&self, file: gio::File) -> bool {
        self.imp().message_toolbar.send_file(file).await
    }

    /// Focus the composer of the room, or of the thread with the given root.
    pub(crate) fn focus_composer(&self, thread_root_id: Option<&EventId>) {
        let imp = self.imp();

        if let Some(thread_root_id) = thread_root_id {
            imp.show_thread(thread_root_id, true);
        } else {
            // On a narrow window, the side panel would cover the composer.
            imp.close_thread();
            imp.close_pinned();
            imp.hide_search();
            imp.message_toolbar.focus_composer();
        }
    }

    /// The context menu for rows presenting an [`Event`].
    fn event_context_menu(&self) -> &EventActionsContextMenu {
        self.imp().event_context_menu()
    }
}

/// Whether to go from the displayed timeline to the one where a new message was
/// just sent, because the displayed one will not show it.
///
/// The user might have opened another room while the message was being sent.
fn must_show_sent_message(displayed: &Timeline, sent_to: &Timeline) -> bool {
    displayed != sent_to && displayed.composer_timeline() == *sent_to
}

/// Whether older messages of the given room might be on a bridged network, and
/// can be fetched from it.
///
/// Only homeservers that can insert history support this, which in practice is
/// Beeper's.
fn can_have_network_history(room: &Room) -> bool {
    room.bridge().is_some()
        && room.session().is_some_and(|session| {
            session
                .client()
                .homeserver()
                .host_str()
                .is_some_and(mandelbrot_bridges::beeper::is_beeper_server_host)
        })
}

/// The position in the given model of the row presenting the event with the
/// given identifier.
///
/// It can be different from the position in the timeline, because a group of
/// state events is a single row.
fn row_position(model: &GroupingListModel, key: &TimelineEventItemId) -> Option<u32> {
    let is_event = |item: &glib::Object| {
        item.downcast_ref::<Event>()
            .is_some_and(|event| event.matches_identifier(key))
    };

    (0..model.n_items()).find(|pos| {
        model.item(*pos).is_some_and(|item| {
            item.downcast_ref::<GroupingListGroup>().map_or_else(
                || is_event(&item),
                |group| group.iter::<glib::Object>().flatten().any(|i| is_event(&i)),
            )
        })
    })
}

/// Set the proper child of the given `GtkListItem` for the given
/// [`VirtualItem`].
///
/// Constructs or reuses the child widget as necessary.
fn set_virtual_item_child(list_item: &gtk::ListItem, virtual_item: &VirtualItem) {
    let kind = &virtual_item.kind();

    match kind {
        VirtualItemKind::Spinner => {
            if !list_item
                .child()
                .is_some_and(|widget| widget.is::<adw::Spinner>())
            {
                let spinner = adw::Spinner::builder()
                    .margin_top(12)
                    .margin_bottom(12)
                    .height_request(24)
                    .width_request(24)
                    .build();
                spinner.add_css_class("room-history-row");
                spinner.set_accessible_role(gtk::AccessibleRole::ListItem);
                list_item.set_child(Some(&spinner));
            }
        }
        VirtualItemKind::Typing => {
            let child = list_item.child_or_default::<TypingRow>();
            let typing_list = virtual_item.room().typing_list();
            child.set_list(Some(typing_list));
        }
        VirtualItemKind::TimelineStart
        | VirtualItemKind::DayDivider(_)
        | VirtualItemKind::NewMessages => {
            let divider = list_item.child_or_default::<DividerRow>();
            divider.set_virtual_item(Some(virtual_item));
        }
    }
}

#[cfg(test)]
mod tests {
    use gtk::gio;
    use ruma::event_id;

    use super::*;
    use crate::{
        config::tests::BUILD_DIR,
        session::pinned_events_tests::{Server, event_ids, session_and_room, wait_until},
    };

    #[gtk::test]
    async fn history_around_a_pinned_message() {
        let server = Server::default();
        server.set_pinned(&["$rules", "$gone"]);
        let (_session, room) = session_and_room(&server).await;

        // The messages are not loaded in the live timeline.
        let rules = event_id!("$rules");
        let key = TimelineEventItemId::EventId(rules.to_owned());
        assert_eq!(room.live_timeline().find_event_position(&key), None);

        let timeline = Timeline::focused_on(&room, rules);
        wait_until("the history is loaded", || {
            timeline.state() == LoadingState::Ready
        })
        .await;
        assert_eq!(event_ids(&timeline), ["$before", "$rules", "$after"]);

        // Group everything before the message in a single row, like state events.
        let model = GroupingListModel::new(|lhs, rhs| {
            let is_after = |item: &glib::Object| {
                item.downcast_ref::<Event>()
                    .is_some_and(|event| event.event_id().is_some_and(|id| id != "$before"))
            };
            !is_after(lhs) && !is_after(rhs)
        });
        model.set_model(Some(timeline.items()));
        let timeline_position = timeline.find_event_position(&key).unwrap();
        let position = row_position(&model, &key).unwrap();
        assert!((position as usize) < timeline_position);
        let event = model.item(position).and_downcast::<Event>().unwrap();
        assert_eq!(event.event_id().as_deref(), Some(rules));

        // A message that is not available anymore is an error, rather than
        // loading forever.
        let timeline = Timeline::focused_on(&room, event_id!("$gone"));
        wait_until("the history failed to load", || {
            timeline.state() == LoadingState::Error
        })
        .await;
    }

    /// The history is in the content of the window even while another page is
    /// shown, so its minimum width is part of the minimum width of the window.
    /// With more than that, the window controls end up outside of the window.
    #[gtk::test]
    fn the_history_fits_a_narrow_window_with_all_window_controls() {
        adw::init().expect("libadwaita should initialize");
        for file in [
            "data/resources/resources.gresource",
            "src/ui-resources.gresource",
        ] {
            let resource = gio::Resource::load(format!("{BUILD_DIR}/{file}"))
                .expect("gresource file should load");
            gio::resources_register(&resource);
        }

        let settings = gtk::Settings::default().expect("there should be a display");
        let layout = settings.gtk_decoration_layout();
        settings.set_gtk_decoration_layout(Some(":minimize,maximize,close"));
        let history = super::RoomHistory::new();
        let window = adw::Window::builder().content(&history).build();

        let (min_width, ..) = history.measure(gtk::Orientation::Horizontal, -1);
        window.destroy();
        settings.set_gtk_decoration_layout(layout.as_deref());

        // The `width-request` of the main window.
        assert!(min_width <= 360, "minimum width is {min_width}px");
    }
}
