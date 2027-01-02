use std::{collections::HashMap, ops::ControlFlow, sync::Arc};

use futures_util::StreamExt;
use gtk::{
    gio, glib,
    glib::{clone, closure_local},
    prelude::*,
    subclass::prelude::*,
};
use matrix_sdk_ui::{
    eyeball_im::VectorDiff,
    timeline::{
        RoomExt, Timeline as SdkTimeline, TimelineEventFocusThreadMode, TimelineEventItemId,
        TimelineFocus, TimelineItem as SdkTimelineItem,
    },
};
use ruma::{
    EventId, OwnedEventId, OwnedUserId, UserId, events::AnySyncTimelineEvent,
    room_version_rules::RoomVersionRules,
};
use tokio::{sync::watch, task::AbortHandle};
use tracing::error;

mod event;
mod filter;
mod timeline_diff_minimizer;
mod timeline_item;
mod virtual_item;

use self::timeline_diff_minimizer::{TimelineDiff, TimelineDiffItemStore};
pub(crate) use self::{
    event::*,
    filter::show_in_timeline,
    timeline_item::{TimelineItem, TimelineItemExt, TimelineItemImpl},
    virtual_item::{VirtualItem, VirtualItemKind},
};
use super::Room;
use crate::{
    prelude::*,
    session::room::lazy_timelines_opt_in,
    spawn, spawn_tokio,
    utils::{LoadingState, SingleItemListModel},
};

/// The number of events to request when loading more history.
const MAX_BATCH_SIZE: u16 = 20;

/// Background preloads of room timelines, one at a time for the whole app.
///
/// Every room the user is likely to open preloads its timeline. With classic
/// sync (Beeper, say, with hundreds of bridged chats), most need a `/messages`
/// request, and sending them all at once gets the account rate-limited and
/// the timelines not loaded. Timelines the user opens don't wait for this.
static PRELOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// The pause between two background preloads.
const PRELOAD_GAP: std::time::Duration = std::time::Duration::from_millis(400);
/// The maximum time between contiguous events before we show their header, in
/// milliseconds.
///
/// This matches 20 minutes.
const MAX_TIME_BETWEEN_HEADERS: u64 = 20 * 60 * 1000;

/// How many events around the focused event a focused timeline loads first.
const FOCUSED_CONTEXT_EVENTS: u16 = 20;

mod imp {
    use std::{
        cell::{Cell, OnceCell, RefCell},
        marker::PhantomData,
        sync::LazyLock,
    };

    use glib::subclass::Signal;

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Timeline)]
    pub struct Timeline {
        /// The room containing this timeline.
        #[property(get, set = Self::set_room, construct_only)]
        room: OnceCell<Room>,
        /// The ID of the thread root event, if this timeline is focused on a
        /// thread, as a string.
        #[property(get = Self::thread_root_id_string, set = Self::set_thread_root_id_string, construct_only, nullable, type = Option<String>)]
        thread_root_id_string: OnceCell<Option<OwnedEventId>>,
        /// The event this timeline is focused on, if it shows older history
        /// around one event instead of the live end of the room, as a string.
        #[property(get = Self::focus_event_id_string, set = Self::set_focus_event_id_string, construct_only, nullable, type = Option<String>)]
        focus_event_id_string: OnceCell<Option<OwnedEventId>>,
        /// Whether this timeline only shows the pinned events of the room.
        #[property(get, set, construct_only)]
        is_pinned_events: Cell<bool>,
        /// The underlying SDK timeline.
        matrix_timeline: OnceCell<Arc<SdkTimeline>>,
        /// Whether the underlying SDK timeline has finished initializing.
        matrix_timeline_ready: OnceCell<watch::Sender<Option<Result<(), ()>>>>,
        /// Items added at the start of the timeline.
        ///
        /// Currently this can only contain one item at a time.
        start_items: OnceCell<SingleItemListModel>,
        /// Items provided by the SDK timeline.
        sdk_items: OnceCell<gio::ListStore>,
        /// Filter for the list of items provided by the SDK timeline.
        filter: gtk::CustomFilter,
        /// Filtered list of items provided by the SDK timeline.
        filtered_sdk_items: gtk::FilterListModel,
        /// Items added at the end of the timeline.
        ///
        /// Currently this can only contain one item at a time.
        end_items: OnceCell<SingleItemListModel>,
        /// The `GListModel` containing all the timeline items.
        #[property(get = Self::items)]
        items: OnceCell<gtk::FlattenListModel>,
        /// A Hashmap linking a `TimelineEventItemId` to the corresponding
        /// `Event`.
        pub(super) event_map: RefCell<HashMap<TimelineEventItemId, Event>>,
        /// The loading state of the timeline.
        #[property(get, builder(LoadingState::default()))]
        state: Cell<LoadingState>,
        /// Whether we are loading events at the start of the timeline.
        #[property(get)]
        is_loading_start: Cell<bool>,
        /// Whether the timeline is empty.
        #[property(get = Self::is_empty)]
        is_empty: PhantomData<bool>,
        /// Whether the timeline should be pre-loaded when it is ready.
        #[property(get, set = Self::set_preload, explicit_notify)]
        preload: Cell<bool>,
        /// Whether we have reached the start of the timeline.
        #[property(get)]
        has_reached_start: Cell<bool>,
        /// Whether we have the `m.room.create` event in the timeline.
        #[property(get)]
        has_room_create: Cell<bool>,
        diff_handle: OnceCell<AbortHandle>,
        back_pagination_status_handle: OnceCell<AbortHandle>,
        read_receipts_changed_handle: OnceCell<AbortHandle>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Timeline {
        const NAME: &'static str = "Timeline";
        type Type = super::Timeline;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Timeline {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> =
                LazyLock::new(|| vec![Signal::builder("read-change-trigger").build()]);
            SIGNALS.as_ref()
        }

        fn constructed(&self) {
            self.parent_constructed();

            if self.thread_root_id().is_none()
                && self.focus_event_id().is_none()
                && !self.is_pinned_events.get()
            {
                self.room().typing_list().connect_is_empty_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |list| {
                        if !list.is_empty() {
                            imp.add_typing_row();
                        }
                    }
                ));
            }

            self.filter.set_filter_func(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                true,
                move |obj| {
                    // Bridges mark events nobody needs to see, like the implicit
                    // name of a new chat, and annotate others with events of
                    // their own, like transcripts, shown on the annotated event.
                    if obj
                        .downcast_ref::<Event>()
                        .is_some_and(Event::is_hidden_in_timeline)
                    {
                        return false;
                    }
                    // Hide the timeline start item if we have the `m.room.create` event too.
                    obj.downcast_ref::<VirtualItem>().is_none_or(|item| {
                        !(imp.has_room_create.get()
                            && item.kind() == VirtualItemKind::TimelineStart)
                    })
                }
            ));
            self.filtered_sdk_items.set_filter(Some(&self.filter));
        }

        fn dispose(&self) {
            if let Some(handle) = self.diff_handle.get() {
                handle.abort();
            }
            if let Some(handle) = self.back_pagination_status_handle.get() {
                handle.abort();
            }
            if let Some(handle) = self.read_receipts_changed_handle.get() {
                handle.abort();
            }
        }
    }

    impl Timeline {
        /// Set the room containing this timeline.
        fn set_room(&self, room: Room) {
            self.room.get_or_init(|| room);
        }

        /// Set the ID of the thread root event of this timeline, as a string.
        fn set_thread_root_id_string(&self, thread_root_id: Option<String>) {
            let thread_root_id = thread_root_id
                .map(|id| EventId::parse(id).expect("thread root ID should be a valid event ID"));
            self.thread_root_id_string
                .set(thread_root_id)
                .expect("thread root ID is uninitialized");
        }

        /// The ID of the thread root event, if this timeline is focused on a
        /// thread, as a string.
        fn thread_root_id_string(&self) -> Option<String> {
            self.thread_root_id().map(ToString::to_string)
        }

        /// The ID of the thread root event, if this timeline is focused on a
        /// thread.
        pub(super) fn thread_root_id(&self) -> Option<&EventId> {
            self.thread_root_id_string.get().and_then(Option::as_deref)
        }

        /// Set the ID of the event this timeline is focused on, as a string.
        fn set_focus_event_id_string(&self, event_id: Option<String>) {
            let event_id = event_id
                .map(|id| EventId::parse(id).expect("focused event ID should be a valid event ID"));
            self.focus_event_id_string
                .set(event_id)
                .expect("focused event ID is uninitialized");
        }

        /// The ID of the event this timeline is focused on, as a string.
        fn focus_event_id_string(&self) -> Option<String> {
            self.focus_event_id().map(ToString::to_string)
        }

        /// The ID of the event this timeline is focused on, if any.
        pub(super) fn focus_event_id(&self) -> Option<&EventId> {
            self.focus_event_id_string.get().and_then(Option::as_deref)
        }

        /// The room containing this timeline.
        fn room(&self) -> &Room {
            self.room.get().expect("room should be initialized")
        }

        /// Initialize the underlying SDK timeline.
        pub(super) async fn init_matrix_timeline(&self) {
            let room = self.room();

            let own_user_id = room.own_member().user_id().to_owned();
            let filter = {
                let own_user_id = own_user_id.clone();
                move |any: &AnySyncTimelineEvent, rules: &RoomVersionRules| -> bool {
                    show_in_timeline(any, rules, &own_user_id)
                }
            };
            let matrix_room = room.matrix_room().clone();
            let utd_hook = crate::utils::matrix::utd::hook_manager(matrix_room.client());
            let focus = match (self.thread_root_id(), self.focus_event_id()) {
                _ if self.is_pinned_events.get() => TimelineFocus::PinnedEvents,
                (Some(root_event_id), _) => TimelineFocus::Thread {
                    thread_id: root_event_id.to_owned(),
                },
                // History around one event. Its pagination starts from the
                // server's tokens for that event, so it sees history inserted
                // before it after the live timeline reached its start, e.g.
                // what a bridge just fetched from the network.
                (None, Some(event_id)) => TimelineFocus::Event {
                    target: event_id.to_owned(),
                    num_context_events: FOCUSED_CONTEXT_EVENTS,
                    thread_mode: TimelineEventFocusThreadMode::Automatic {
                        hide_threaded_events: true,
                    },
                },
                (None, None) => TimelineFocus::Live {
                    // We support opening thread timelines from the thread
                    // roots, so we can hide in-thread replies.
                    hide_threaded_events: true,
                },
            };
            let handle = spawn_tokio!(async move {
                matrix_room
                    .timeline_builder()
                    .with_focus(focus)
                    .event_filter(filter)
                    .with_unable_to_decrypt_hook(utd_hook)
                    // Kept so that media the SDK can't read, but Mandelbrot can,
                    // is shown. The others are hidden
                    // (`Event::is_hidden_in_timeline`).
                    .add_failed_to_parse(true)
                    .build()
                    .await
            });

            let matrix_timeline = match handle.await.expect("task was not aborted") {
                Ok(timeline) => timeline,
                Err(error) => {
                    error!("Could not create timeline: {error}");
                    self.fail_matrix_timeline_initialization();

                    if self.focus_event_id().is_some() {
                        // The event might not exist or we might not have access to it.
                        self.set_state(LoadingState::Error);
                    }

                    return;
                }
            };

            let matrix_timeline = Arc::new(matrix_timeline);
            self.matrix_timeline
                .set(matrix_timeline.clone())
                .expect("matrix timeline is uninitialized");

            // What an event says as a bridge only counts from the room's
            // bridge (`Event::is_from_bridge`), so the bridge must be known
            // before the first items are built: the room loads it at idle
            // priority, which can be after this.
            room.load_bridge_info().await;

            let (values, timeline_stream) = matrix_timeline.subscribe().await;

            if *IS_AT_TRACE_LEVEL {
                tracing::trace!(
                    room = self.room().human_readable_id(),
                    items = ?sdk_items_to_log(&values),
                    "Initial timeline items",
                );
            }

            if !values.is_empty() {
                self.update_with_single_diff(VectorDiff::Append { values });
            }

            let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
            let room_id = room.room_id().to_owned();
            let fut = timeline_stream.for_each(move |diff_list| {
                let obj_weak = obj_weak.clone();
                let room_id = room_id.clone();
                async move {
                    let ctx = glib::MainContext::default();
                    ctx.spawn(async move {
                        spawn!(async move {
                            if let Some(obj) = obj_weak.upgrade() {
                                obj.imp().update_with_diff_list(diff_list);
                            } else {
                                error!(
                                    "Could not send timeline diff for room {room_id}: \
                                     could not upgrade weak reference"
                                );
                            }
                        });
                    });
                }
            });

            let diff_handle = spawn_tokio!(fut);
            self.diff_handle
                .set(diff_handle.abort_handle())
                .expect("handle should be uninitialized");

            self.watch_read_receipts().await;

            if self.preload.get() {
                self.preload().await;
            }

            self.set_state(LoadingState::Ready);
            if self.matrix_timeline_ready.get().is_some() {
                self.obj().emit_read_change_trigger();
            }
            self.notify_matrix_timeline_ready(Ok(()));
        }

        /// Notify a lazy-timeline waiter if one exists.
        fn notify_matrix_timeline_ready(&self, result: Result<(), ()>) {
            if let Some(sender) = self.matrix_timeline_ready.get() {
                sender.send_replace(Some(result));
            }
        }

        pub(super) fn fail_matrix_timeline_initialization(&self) {
            if self.matrix_timeline_ready.get().is_some() {
                self.room()
                    .imp()
                    .clear_live_timeline_if_current(&self.obj());
            }
            self.notify_matrix_timeline_ready(Err(()));
        }

        /// The underlying SDK timeline.
        pub(super) fn matrix_timeline(&self) -> &Arc<SdkTimeline> {
            self.matrix_timeline
                .get()
                .expect("matrix timeline should be initialized")
        }

        /// Items added at the start of the timeline.
        fn start_items(&self) -> &SingleItemListModel {
            self.start_items.get_or_init(|| {
                let model = SingleItemListModel::new(Some(&VirtualItem::spinner(&self.obj())));
                model.set_is_hidden(true);
                model
            })
        }

        /// Items provided by the SDK timeline.
        pub(super) fn sdk_items(&self) -> &gio::ListStore {
            self.sdk_items.get_or_init(|| {
                let sdk_items = gio::ListStore::new::<TimelineItem>();
                self.filtered_sdk_items.set_model(Some(&sdk_items));
                sdk_items
            })
        }

        /// Items added at the end of the timeline.
        fn end_items(&self) -> &SingleItemListModel {
            self.end_items.get_or_init(|| {
                let model = SingleItemListModel::new(Some(&VirtualItem::typing(&self.obj())));
                model.set_is_hidden(true);
                model
            })
        }

        /// The `GListModel` containing all the timeline items.
        fn items(&self) -> gtk::FlattenListModel {
            self.items
                .get_or_init(|| {
                    let model_list = gio::ListStore::new::<gio::ListModel>();
                    model_list.append(self.start_items());
                    model_list.append(&self.filtered_sdk_items);
                    model_list.append(self.end_items());
                    gtk::FlattenListModel::new(Some(model_list))
                })
                .clone()
        }

        /// Whether the timeline is empty.
        fn is_empty(&self) -> bool {
            self.filtered_sdk_items.n_items() == 0
        }

        /// Set the loading state of the timeline.
        fn set_state(&self, state: LoadingState) {
            if self.state.get() == state {
                return;
            }

            self.state.set(state);

            self.obj().notify_state();
        }

        pub(super) fn is_matrix_timeline_initialized(&self) -> bool {
            self.matrix_timeline.get().is_some()
        }

        pub(super) fn set_matrix_timeline_ready(
            &self,
            ready: watch::Sender<Option<Result<(), ()>>>,
        ) {
            self.matrix_timeline_ready
                .set(ready)
                .expect("timeline readiness sender is uninitialized");
        }

        pub(super) fn matrix_timeline_ready(
            &self,
        ) -> Option<&watch::Sender<Option<Result<(), ()>>>> {
            self.matrix_timeline_ready.get()
        }

        #[cfg(test)]
        pub(super) fn set_state_for_tests(&self, state: LoadingState) {
            self.set_state(state);
        }

        /// Update the loading state of the timeline.
        fn update_loading_state(&self) {
            let is_loading = self.is_loading_start.get();

            if is_loading {
                self.set_state(LoadingState::Loading);
            } else if self.state.get() != LoadingState::Error {
                self.set_state(LoadingState::Ready);
            }
        }

        /// Set whether we are loading events at the start of the timeline.
        fn set_loading_start(&self, is_loading_start: bool) {
            if self.is_loading_start.get() == is_loading_start {
                return;
            }

            self.is_loading_start.set(is_loading_start);

            self.update_loading_state();
            self.start_items().set_is_hidden(!is_loading_start);
            self.obj().notify_is_loading_start();
        }

        /// Set whether we have reached the start of the timeline.
        fn set_has_reached_start(&self, has_reached_start: bool) {
            if self.has_reached_start.get() == has_reached_start {
                // Nothing to do.
                return;
            }

            self.has_reached_start.set(has_reached_start);

            self.obj().notify_has_reached_start();
        }

        /// Set whether the timeline has the `m.room.create` event of the room.
        fn set_has_room_create(&self, has_room_create: bool) {
            if self.has_room_create.get() == has_room_create {
                return;
            }

            self.has_room_create.set(has_room_create);

            let change = if has_room_create {
                gtk::FilterChange::MoreStrict
            } else {
                gtk::FilterChange::LessStrict
            };
            self.filter.changed(change);

            self.obj().notify_has_room_create();
        }

        /// Clear the state of the timeline.
        ///
        /// This doesn't handle removing items in `sdk_items` because it can be
        /// optimized by the caller of the function.
        fn clear(&self) {
            self.event_map.borrow_mut().clear();
            self.set_has_reached_start(false);
            self.set_has_room_create(false);
        }

        /// Set whether the timeline should be pre-loaded when it is ready.
        fn set_preload(&self, preload: bool) {
            if self.preload.get() == preload {
                return;
            }

            self.preload.set(preload);
            self.obj().notify_preload();

            if preload && self.can_paginate_backwards() {
                spawn!(
                    glib::Priority::DEFAULT_IDLE,
                    clone!(
                        #[weak(rename_to = imp)]
                        self,
                        async move {
                            imp.preload().await;
                        }
                    )
                );
            }
        }

        /// Preload the timeline, if there are not enough items.
        async fn preload(&self) {
            if self.filtered_sdk_items.n_items() >= u32::from(MAX_BATCH_SIZE) {
                return;
            }
            let Ok(_permit) = PRELOADS.acquire().await else {
                return;
            };
            // The timeline may have loaded while waiting, if the room was opened.
            if self.filtered_sdk_items.n_items() < u32::from(MAX_BATCH_SIZE)
                && self.can_paginate_backwards()
            {
                self.paginate_backwards(|| ControlFlow::Break(())).await;
                glib::timeout_future(PRELOAD_GAP).await;
            }
        }

        /// Update this timeline with the given diff list.
        fn update_with_diff_list(&self, diff_list: Vec<VectorDiff<Arc<SdkTimelineItem>>>) {
            if *IS_AT_TRACE_LEVEL {
                self.log_diff_list(&diff_list);
            }

            let was_empty = self.is_empty();

            if let Some(diff_list) = self.try_minimize_diff_list(diff_list) {
                // The diff could not be minimized, handle it manually.
                for diff in diff_list {
                    self.update_with_single_diff(diff);
                }
            }

            if *IS_AT_TRACE_LEVEL {
                self.log_items();
            }

            let obj = self.obj();
            if self.is_empty() != was_empty {
                obj.notify_is_empty();
            }

            obj.emit_read_change_trigger();
        }

        /// Attempt to minimize the given list of diffs.
        ///
        /// This is necessary because the SDK diffs are not always optimized,
        /// e.g. an item is removed then re-added, which creates jumps in the
        /// room history.
        ///
        /// Returns the list of diffs if it could not be minimized.
        fn try_minimize_diff_list(
            &self,
            diff_list: Vec<VectorDiff<Arc<SdkTimelineItem>>>,
        ) -> Option<Vec<VectorDiff<Arc<SdkTimelineItem>>>> {
            if !self.can_minimize_diff_list(&diff_list) {
                return Some(diff_list);
            }

            self.minimize_diff_list(diff_list);

            None
        }

        /// Update this timeline with the given diff.
        fn update_with_single_diff(&self, diff: VectorDiff<Arc<SdkTimelineItem>>) {
            match diff {
                VectorDiff::Append { values } => {
                    let new_list = values
                        .into_iter()
                        .map(|item| self.create_item(&item))
                        .collect::<Vec<_>>();

                    self.update_items(self.sdk_items().n_items(), 0, &new_list);
                }
                VectorDiff::Clear => {
                    self.sdk_items().remove_all();
                    self.clear();
                }
                VectorDiff::PushFront { value } => {
                    let item = self.create_item(&value);
                    self.update_items(0, 0, &[item]);
                }
                VectorDiff::PushBack { value } => {
                    let item = self.create_item(&value);
                    self.update_items(self.sdk_items().n_items(), 0, &[item]);
                }
                VectorDiff::PopFront => {
                    self.update_items(0, 1, &[]);
                }
                VectorDiff::PopBack => {
                    self.update_items(self.sdk_items().n_items().saturating_sub(1), 1, &[]);
                }
                VectorDiff::Insert { index, value } => {
                    let item = self.create_item(&value);
                    self.update_items(index as u32, 0, &[item]);
                }
                VectorDiff::Set { index, value } => {
                    let pos = index as u32;
                    let item = self
                        .item_at(pos)
                        .expect("there should be an item at the given position");

                    if item.timeline_id() == value.unique_id().0 {
                        // This is the same item, update it.
                        self.update_item(&item, &value);
                        // The header visibility might have changed.
                        self.update_items_headers(pos, 1);
                    } else {
                        let item = self.create_item(&value);
                        self.update_items(pos, 1, &[item]);
                    }
                }
                VectorDiff::Remove { index } => {
                    self.update_items(index as u32, 1, &[]);
                }
                VectorDiff::Truncate { length } => {
                    let length = length as u32;
                    let old_len = self.sdk_items().n_items();
                    self.update_items(length, old_len.saturating_sub(length), &[]);
                }
                VectorDiff::Reset { values } => {
                    // Reset the state.
                    self.clear();

                    let removed = self.sdk_items().n_items();
                    let new_list = values
                        .into_iter()
                        .map(|item| self.create_item(&item))
                        .collect::<Vec<_>>();

                    self.update_items(0, removed, &new_list);
                }
            }
        }

        /// Get the item at the given position.
        fn item_at(&self, pos: u32) -> Option<TimelineItem> {
            self.sdk_items().item(pos).and_downcast()
        }

        /// Update the items at the given position by removing the given number
        /// of items and adding the given items.
        fn update_items(&self, pos: u32, n_removals: u32, additions: &[TimelineItem]) {
            for i in pos..pos + n_removals {
                let Some(item) = self.item_at(i) else {
                    // This should not happen.
                    error!("Timeline item at position {i} not found");
                    break;
                };

                self.remove_item(&item);
            }

            self.sdk_items().splice(pos, n_removals, additions);

            // Update the header visibility of all the new additions, and the first item
            // after this batch.
            self.update_items_headers(pos, additions.len() as u32);
        }

        /// Update the headers of the item at the given position and the given
        /// number of items after it.
        fn update_items_headers(&self, pos: u32, nb: u32) {
            let sdk_items = self.sdk_items();

            // Look back past the events that are hidden from the timeline.
            let (mut previous_sender, mut previous_timestamp) = (0..pos)
                .rev()
                .map(|i| sdk_items.item(i).and_downcast::<Event>())
                .find(|event| event.as_ref().is_none_or(|e| !e.is_hidden_in_timeline()))
                .flatten()
                .filter(Event::can_show_header)
                .map(|event| (header_sender(&event), event.origin_server_ts()))
                .unzip();

            // Update the headers of changed events plus the first event after them.
            for i in pos..=pos + nb {
                let Some(current) = self.item_at(i) else {
                    break;
                };
                let Ok(current) = current.downcast::<Event>() else {
                    previous_sender = None;
                    continue;
                };

                // Hidden events don't separate the events around them.
                if current.is_hidden_in_timeline() {
                    current.set_header_state(EventHeaderState::Hidden);
                    continue;
                }

                let current_sender = header_sender(&current);

                if !current.can_show_header() {
                    current.set_header_state(EventHeaderState::Hidden);
                    previous_sender = None;
                    previous_timestamp = None;
                    continue;
                }

                let header_state = if previous_sender
                    .as_ref()
                    .is_none_or(|previous_sender| current_sender != *previous_sender)
                {
                    // The sender is different, show the full header.
                    EventHeaderState::Full
                } else if previous_timestamp
                    .and_then(|ts| current.origin_server_ts().0.checked_sub(ts.0))
                    .is_some_and(|elapsed| u64::from(elapsed) >= MAX_TIME_BETWEEN_HEADERS)
                {
                    // Too much time has passed, show the timestamp.
                    EventHeaderState::TimestampOnly
                } else {
                    // Do not show header.
                    EventHeaderState::Hidden
                };

                current.set_header_state(header_state);
                previous_sender = Some(current_sender);
                previous_timestamp = Some(current.origin_server_ts());
            }
        }

        /// Remove the given item from this `Timeline`.
        fn remove_item(&self, item: &TimelineItem) {
            if let Some(event) = item.downcast_ref::<Event>() {
                let mut removed_from_map = false;
                let mut event_map = self.event_map.borrow_mut();

                // We need to remove both the transaction ID and the event ID.
                let identifiers = event
                    .transaction_id()
                    .map(TimelineEventItemId::TransactionId)
                    .into_iter()
                    .chain(event.event_id().map(TimelineEventItemId::EventId));

                for id in identifiers {
                    // We check if we are removing the right event, in case we receive a diff that
                    // adds an existing event to another place, making us create a new event, before
                    // another diff that removes it from its old place, making us remove the old
                    // event.
                    let found = event_map.get(&id).is_some_and(|e| e == event);

                    if found {
                        event_map.remove(&id);
                        removed_from_map = true;
                    }
                }

                if removed_from_map && event.is_room_create() {
                    self.set_has_room_create(false);
                }
            }
        }

        /// Whether we can load more events at the start of the timeline with
        /// the current state.
        pub(super) fn can_paginate_backwards(&self) -> bool {
            // We do not want to load twice at the same time, and it's useless to try to
            // load more history before the timeline is ready or if we have
            // reached the start of the timeline.
            self.state.get() != LoadingState::Initial
                && self.matrix_timeline.get().is_some()
                && !self.is_loading_start.get()
                && !self.has_reached_start.get()
        }

        /// Load more events at the start of the timeline until the given
        /// function tells us to stop.
        pub(super) async fn paginate_backwards<F>(&self, continue_fn: F)
        where
            F: Fn() -> ControlFlow<()>,
        {
            self.set_loading_start(true);

            loop {
                if !self.paginate_backwards_inner().await {
                    break;
                }

                if continue_fn().is_break() {
                    break;
                }
            }

            self.set_loading_start(false);
        }

        /// Load more events at the start of the timeline.
        ///
        /// Returns `true` if more events can be loaded.
        async fn paginate_backwards_inner(&self) -> bool {
            let matrix_timeline = self.matrix_timeline().clone();
            let handle =
                spawn_tokio!(
                    async move { matrix_timeline.paginate_backwards(MAX_BATCH_SIZE).await }
                );

            match handle.await.expect("task was not aborted") {
                Ok(reached_start) => {
                    if reached_start {
                        self.set_has_reached_start(true);
                    }

                    !reached_start
                }
                Err(error) => {
                    error!("Could not load timeline: {error}");
                    self.set_state(LoadingState::Error);
                    false
                }
            }
        }

        /// Add the typing row to the timeline, if it isn't present already.
        fn add_typing_row(&self) {
            self.end_items().set_is_hidden(false);
        }

        /// Remove the typing row from the timeline.
        pub(super) fn remove_empty_typing_row(&self) {
            if !self.room().typing_list().is_empty() {
                return;
            }

            self.end_items().set_is_hidden(true);
        }

        /// Listen to read receipts changes.
        async fn watch_read_receipts(&self) {
            let room_id = self.room().room_id().to_owned();
            let matrix_timeline = self.matrix_timeline();

            let stream = matrix_timeline
                .subscribe_own_user_read_receipts_changed()
                .await;

            let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
            let fut = stream.for_each(move |()| {
                let obj_weak = obj_weak.clone();
                let room_id = room_id.clone();
                async move {
                    let ctx = glib::MainContext::default();
                    ctx.spawn(async move {
                        spawn!(async move {
                            if let Some(obj) = obj_weak.upgrade() {
                                obj.emit_read_change_trigger();
                            } else {
                                error!(
                                    "Could not emit read change trigger for room {room_id}: \
                                     could not upgrade weak reference"
                                );
                            }
                        });
                    });
                }
            });

            let handle = spawn_tokio!(fut);
            self.read_receipts_changed_handle
                .set(handle.abort_handle())
                .expect("handle is uninitialized");
        }
    }

    impl TimelineDiffItemStore for Timeline {
        type Item = TimelineItem;
        type Data = Arc<SdkTimelineItem>;

        fn items(&self) -> Vec<TimelineItem> {
            self.sdk_items()
                .snapshot()
                .into_iter()
                .map(|obj| {
                    obj.downcast::<TimelineItem>()
                        .expect("SDK items are TimelineItems")
                })
                .collect()
        }

        fn create_item(&self, data: &Arc<SdkTimelineItem>) -> TimelineItem {
            let item = TimelineItem::new(data, &self.obj());

            if let Some(event) = item.downcast_ref::<Event>() {
                self.event_map
                    .borrow_mut()
                    .insert(event.identifier(), event.clone());

                // Keep track of the activity of the sender.
                if event.counts_as_unread()
                    && let Some(members) = self.room().members()
                {
                    let member = members.get_or_create(event.sender_id());
                    member.set_latest_activity(u64::from(event.origin_server_ts().get()));
                }

                if event.is_room_create() {
                    self.set_has_room_create(true);
                }

                // A bridge's transcript or view-once update: show it on the
                // event it is about.
                if let Some(annotation) = event.bridge_annotation() {
                    let target = TimelineEventItemId::EventId(annotation.event_id().to_owned());
                    self.room().add_bridge_annotation(annotation);
                    let target = self.event_map.borrow().get(&target).cloned();
                    if let Some(target) = target {
                        target.emit_bridge_content_changed();
                    }
                }
            }

            item
        }

        fn update_item(&self, item: &TimelineItem, data: &Arc<SdkTimelineItem>) {
            item.update_with(data);

            if let Some(event) = item.downcast_ref::<Event>() {
                // Update the identifier in the event map, in case we switched from a
                // transaction ID to an event ID.
                self.event_map
                    .borrow_mut()
                    .insert(event.identifier(), event.clone());
            }
        }

        fn apply_item_diff_list(&self, item_diff_list: Vec<TimelineDiff<TimelineItem>>) {
            for item_diff in item_diff_list {
                match item_diff {
                    TimelineDiff::Splice(splice) => {
                        self.update_items(splice.pos, splice.n_removals, &splice.additions);
                    }
                    TimelineDiff::Update(update) => {
                        self.update_items_headers(update.pos, update.n_items);
                    }
                }
            }
        }
    }

    /// The default log filter initialized with the `RUST_LOG` environment
    /// variable.
    ///
    /// Used to know if we are likely to need to log the diff.
    static IS_AT_TRACE_LEVEL: LazyLock<bool> = LazyLock::new(|| {
        tracing_subscriber::EnvFilter::try_from_default_env()
            // If the env variable is not set, we know that we are not at trace level.
            .ok()
            .and_then(|filter| filter.max_level_hint())
            .is_some_and(|max| max == tracing::level_filters::LevelFilter::TRACE)
    });

    /// Temporary methods to debug items in the timeline.
    impl Timeline {
        /// Log the given diff list.
        fn log_diff_list(&self, diff_list: &[VectorDiff<Arc<SdkTimelineItem>>]) {
            let mut log_list = Vec::with_capacity(diff_list.len());

            for diff in diff_list {
                let log = match diff {
                    VectorDiff::Append { values } => {
                        format!("append: {:?}", sdk_items_to_log(values))
                    }
                    VectorDiff::Clear => "clear".to_owned(),
                    VectorDiff::PushFront { value } => {
                        format!("push_front: {}", sdk_item_to_log(value))
                    }
                    VectorDiff::PushBack { value } => {
                        format!("push_back: {}", sdk_item_to_log(value))
                    }
                    VectorDiff::PopFront => "pop_front".to_owned(),
                    VectorDiff::PopBack => "pop_back".to_owned(),
                    VectorDiff::Insert { index, value } => {
                        format!("insert at {index}: {}", sdk_item_to_log(value))
                    }
                    VectorDiff::Set { index, value } => {
                        format!("set at {index}: {}", sdk_item_to_log(value))
                    }
                    VectorDiff::Remove { index } => format!("remove at {index}"),
                    VectorDiff::Truncate { length } => format!("truncate at {length}"),
                    VectorDiff::Reset { values } => {
                        format!("reset: {:?}", sdk_items_to_log(values))
                    }
                };

                log_list.push(log);
            }

            tracing::trace!(
                room = self.room().human_readable_id(),
                "Diff list: {log_list:#?}"
            );
        }

        /// Log the items in this timeline.
        fn log_items(&self) {
            let items = self
                .sdk_items()
                .iter::<TimelineItem>()
                .filter_map(|item| item.as_ref().map(item_to_log).ok())
                .collect::<Vec<_>>();

            tracing::trace!(
                room = self.room().human_readable_id(),
                "Timeline: {items:#?}"
            );
        }
    }

    // Helper methods for logging items.
    fn sdk_items_to_log(
        items: &matrix_sdk_ui::eyeball_im::Vector<Arc<SdkTimelineItem>>,
    ) -> Vec<String> {
        items.iter().map(|item| sdk_item_to_log(item)).collect()
    }

    fn sdk_item_to_log(item: &SdkTimelineItem) -> String {
        match item.kind() {
            matrix_sdk_ui::timeline::TimelineItemKind::Event(event) => {
                format!("event::{:?}", event.identifier())
            }
            matrix_sdk_ui::timeline::TimelineItemKind::Virtual(virtual_item) => {
                format!("virtual::{virtual_item:?}")
            }
        }
    }

    fn item_to_log(item: &TimelineItem) -> String {
        if let Some(virtual_item) = item.downcast_ref::<VirtualItem>() {
            format!("virtual::{:?}", virtual_item.kind())
        } else if let Some(event) = item.downcast_ref::<Event>() {
            format!("event::{:?}", event.identifier())
        } else {
            "Unknown item".to_owned()
        }
    }
}

glib::wrapper! {
    /// All loaded items in a room.
    ///
    /// There is no strict message ordering enforced by the Timeline; items
    /// will be appended/prepended to existing items in the order they are
    /// received by the server.
    pub struct Timeline(ObjectSubclass<imp::Timeline>);
}

impl Timeline {
    /// Start initializing this timeline's SDK timeline.
    fn start_matrix_timeline(&self, wait_until_ready: bool) {
        let imp = self.imp();
        if wait_until_ready {
            let (ready, _) = watch::channel(None);
            imp.set_matrix_timeline_ready(ready);
        }

        spawn!(clone!(
            #[weak]
            imp,
            async move {
                imp.init_matrix_timeline().await;
            }
        ));
    }

    /// Construct a new `Timeline` for the given room.
    pub(crate) fn new(room: &Room, wait_until_ready: bool) -> Self {
        let obj = glib::Object::builder::<Self>()
            .property("room", room)
            .build();

        obj.start_matrix_timeline(wait_until_ready);

        obj
    }

    /// Construct a `Timeline` showing the history of `room` around
    /// `event_id`, instead of its live end.
    pub(crate) fn focused_on(room: &Room, event_id: &EventId) -> Self {
        let obj = glib::Object::builder::<Self>()
            .property("room", room)
            .property("focus-event-id-string", event_id.as_str())
            .build();

        obj.start_matrix_timeline(lazy_timelines_opt_in());

        obj
    }

    /// Construct a `Timeline` showing only the pinned events of `room`.
    ///
    /// It follows the changes of the pinned events, and it cannot be
    /// paginated.
    pub(crate) fn pinned_events(room: &Room) -> Self {
        let obj = glib::Object::builder::<Self>()
            .property("room", room)
            .property("is-pinned-events", true)
            .build();

        obj.start_matrix_timeline(lazy_timelines_opt_in());

        obj
    }

    /// Whether this timeline shows the history around one event instead of
    /// the live end of the room.
    pub(crate) fn is_focused(&self) -> bool {
        self.imp().focus_event_id().is_some()
    }

    /// The timeline used to send the messages that are composed while this one
    /// is displayed.
    ///
    /// The history around one event never shows new messages, can't send
    /// anything until the homeserver answered, and would send everything in a
    /// thread if the event is in one. So it uses the live timeline instead.
    pub(crate) fn composer_timeline(&self) -> Self {
        if self.is_focused() {
            self.room().live_timeline_or_init()
        } else {
            self.clone()
        }
    }

    /// The ID of the oldest event loaded in this timeline, if any.
    pub(crate) fn oldest_event_id(&self) -> Option<OwnedEventId> {
        let items = self.items();
        (0..items.n_items())
            .filter_map(|i| items.item(i).and_downcast::<Event>())
            .find_map(|event| event.event_id())
    }

    /// Construct a new `Timeline` for the given room, focused on the thread
    /// with the given root event ID.
    pub(crate) fn with_thread_root(room: &Room, thread_root_id: &EventId) -> Self {
        let obj = glib::Object::builder::<Self>()
            .property("room", room)
            .property("thread-root-id-string", thread_root_id.as_str())
            .build();

        obj.start_matrix_timeline(lazy_timelines_opt_in());

        obj
    }

    /// The ID of the thread root event, if this timeline is focused on a
    /// thread.
    pub(crate) fn thread_root_id(&self) -> Option<OwnedEventId> {
        self.imp().thread_root_id().map(ToOwned::to_owned)
    }

    /// Whether this timeline is focused on a thread.
    pub(crate) fn is_thread(&self) -> bool {
        self.imp().thread_root_id().is_some()
    }

    /// The underlying SDK timeline.
    pub(crate) fn matrix_timeline(&self) -> Arc<SdkTimeline> {
        self.imp().matrix_timeline().clone()
    }

    /// Wait until the SDK timeline has finished initializing.
    pub(crate) async fn wait_until_matrix_timeline_ready(&self) -> Result<(), ()> {
        let Some(sender) = self.imp().matrix_timeline_ready() else {
            return Err(());
        };
        let mut ready = sender.subscribe();

        loop {
            if let Some(result) = *ready.borrow_and_update() {
                return result;
            }
            if ready.changed().await.is_err() {
                return Err(());
            }
        }
    }

    /// Wait for this timeline to be usable when lazy timelines are enabled.
    pub(crate) async fn wait_until_ready_for_use(&self) -> Result<(), ()> {
        if self.imp().matrix_timeline_ready().is_some() {
            self.wait_until_matrix_timeline_ready().await
        } else {
            Ok(())
        }
    }

    /// Whether this timeline has finished initializing its SDK timeline.
    pub(crate) fn is_matrix_timeline_ready(&self) -> bool {
        self.imp().is_matrix_timeline_initialized()
    }

    #[cfg(test)]
    pub(crate) fn set_state_for_tests(&self, state: LoadingState) {
        self.imp().set_state_for_tests(state);
    }

    #[cfg(test)]
    pub(crate) fn fail_matrix_timeline_initialization_for_tests(&self) {
        self.imp().fail_matrix_timeline_initialization();
    }

    /// Load more events at the start of the timeline until the given function
    /// tells us to stop.
    pub(crate) async fn paginate_backwards<F>(&self, continue_fn: F)
    where
        F: Fn() -> ControlFlow<()>,
    {
        let imp = self.imp();

        if !imp.can_paginate_backwards() {
            return;
        }

        imp.paginate_backwards(continue_fn).await;
    }

    /// Get the event with the given identifier from this `Timeline`.
    ///
    /// Use this method if you are sure the event has already been received.
    /// Otherwise use `fetch_event_by_id`.
    pub(crate) fn event_by_identifier(&self, identifier: &TimelineEventItemId) -> Option<Event> {
        self.imp().event_map.borrow().get(identifier).cloned()
    }

    /// Get the position of the event with the given identifier in this
    /// `Timeline`.
    pub(crate) fn find_event_position(&self, identifier: &TimelineEventItemId) -> Option<usize> {
        self.items()
            .iter::<glib::Object>()
            .enumerate()
            .find_map(|(index, item)| {
                item.ok()
                    .and_downcast::<Event>()
                    .is_some_and(|event| event.matches_identifier(identifier))
                    .then_some(index)
            })
    }

    /// Remove the typing row from the timeline.
    pub(crate) fn remove_empty_typing_row(&self) {
        self.imp().remove_empty_typing_row();
    }

    /// Whether this timeline has unread messages.
    ///
    /// Returns `None` if it is not possible to know, for example if there are
    /// no events in the Timeline.
    pub(crate) async fn has_unread_messages(&self) -> Option<bool> {
        let session = self.room().session()?;
        let own_user_id = session.user_id().clone();
        let matrix_timeline = self.matrix_timeline();

        let user_receipt_item = spawn_tokio!(async move {
            matrix_timeline
                .latest_user_read_receipt_timeline_event_id(&own_user_id)
                .await
        })
        .await
        .expect("task was not aborted");

        let sdk_items = self.imp().sdk_items();
        let count = sdk_items.n_items();

        for pos in (0..count).rev() {
            let Some(event) = sdk_items.item(pos).and_downcast::<Event>() else {
                continue;
            };

            if user_receipt_item.is_some() && event.event_id() == user_receipt_item {
                // The event is the oldest one, we have read it all.
                return Some(false);
            }
            if event.counts_as_unread() {
                // There is at least one unread event.
                return Some(true);
            }
        }

        // This should only happen if we do not have a read receipt item in the
        // timeline, and there are not enough events in the timeline to know if there
        // are unread messages.
        None
    }

    /// The events of this timeline that our own user has read: the one of our
    /// read receipt and all the older ones.
    pub(crate) async fn read_event_ids(&self) -> std::collections::HashSet<OwnedEventId> {
        let Some(session) = self.room().session() else {
            return Default::default();
        };
        let own_user_id = session.user_id().clone();
        let matrix_timeline = self.matrix_timeline();

        let receipt = spawn_tokio!(async move {
            matrix_timeline
                .latest_user_read_receipt_timeline_event_id(&own_user_id)
                .await
        })
        .await
        .expect("task was not aborted");
        let Some(receipt) = receipt else {
            return Default::default();
        };

        let sdk_items = self.imp().sdk_items();
        let newest_first = (0..sdk_items.n_items())
            .rev()
            .filter_map(|pos| sdk_items.item(pos).and_downcast::<Event>())
            .filter_map(|event| event.event_id());

        crate::session::read_up_to(newest_first, &receipt)
    }

    /// The ID of the most recent remote event in this timeline, if any.
    pub(crate) fn last_event_id(&self) -> Option<OwnedEventId> {
        let sdk_items = self.imp().sdk_items();

        (0..sdk_items.n_items())
            .rev()
            .filter_map(|pos| sdk_items.item(pos).and_downcast::<Event>())
            .find_map(|event| event.event_id())
    }

    /// The IDs of redactable events sent by the given user in this timeline.
    pub(crate) fn redactable_events_for(&self, user_id: &UserId) -> Vec<OwnedEventId> {
        let mut events = vec![];

        for item in self.imp().sdk_items().iter::<glib::Object>() {
            let Ok(item) = item else {
                // The iterator is broken.
                break;
            };
            let Ok(event) = item.downcast::<Event>() else {
                continue;
            };

            if event.sender_id() != user_id {
                continue;
            }

            if event.can_be_redacted()
                && let Some(event_id) = event.event_id()
            {
                events.push(event_id);
            }
        }

        events
    }

    /// Emit the trigger that a read change might have occurred.
    fn emit_read_change_trigger(&self) {
        self.emit_by_name::<()>("read-change-trigger", &[]);
    }

    /// Connect to the trigger emitted when a read change might have occurred.
    pub(crate) fn connect_read_change_trigger<F: Fn(&Self) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "read-change-trigger",
            true,
            closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }
}

/// Who a message's header is about: its sender, and the per-message name a
/// bridge relayed it under, if any. Messages a bridge relays for different
/// people, from one bridge user, each get their own header.
fn header_sender(event: &Event) -> (OwnedUserId, Option<String>) {
    (event.sender_id(), event.per_message_name())
}
