use futures_util::StreamExt;
use gtk::{
    glib::{self, SendWeakRef},
    subclass::prelude::*,
};
use matrix_sdk::RoomInfo;

use super::Room;
use crate::{session::room::lazy_timelines_opt_in, spawn, spawn_tokio};

impl Room {
    /// Watch the SDK's room info for changes to the room state.
    pub(super) fn watch_room_info(&self) {
        let matrix_room = self.matrix_room();
        let subscriber = matrix_room.subscribe_info();

        let obj_weak = SendWeakRef::from(self.obj().downgrade());
        let fut = subscriber.for_each(move |room_info| {
            let obj_weak = obj_weak.clone();
            async move {
                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    spawn!(async move {
                        if let Some(obj) = obj_weak.upgrade() {
                            obj.imp()
                                .update_with_room_info(room_info, lazy_timelines_opt_in())
                                .await;
                        }
                    });
                });
            }
        });
        spawn_tokio!(fut);
    }

    /// Update this room with the given SDK room info.
    pub(super) async fn update_with_room_info(&self, room_info: RoomInfo, lazy_timelines: bool) {
        self.aliases.update();
        self.update_name();
        self.update_display_name().await;
        self.update_avatar();
        self.update_topic();
        self.update_category().await;
        self.update_is_direct().await;
        self.update_is_marked_unread().await;
        // The client-side unread counts live in the room info (#3401).
        self.update_highlight();
        self.update_tombstone();
        self.set_joined_members_count(room_info.joined_members_count());
        self.update_is_encrypted().await;
        self.join_rule.update(room_info.join_rule());
        self.update_guests_allowed();
        self.update_history_visibility();
        self.set_pinned_event_ids(room_info.pinned_event_ids().unwrap_or_default());

        self.update_room_info_read_state(lazy_timelines).await;
    }

    /// Apply SDK unread state for a room-info update when lazy timelines are
    /// enabled and the live timeline cannot provide it yet.
    async fn update_room_info_read_state(&self, lazy_timelines: bool) {
        if lazy_timelines
            && self
                .live_timeline
                .borrow()
                .as_ref()
                .is_none_or(|timeline| !timeline.is_matrix_timeline_ready())
        {
            self.handle_read_change_trigger_with_lazy(lazy_timelines)
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::pinned_events_tests::{Server, session_and_room};

    #[gtk::test]
    async fn room_info_updates_unread_state_without_a_live_timeline() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;

        room.imp().remove_live_timeline_for_tests();
        room.imp().is_read.set(false);
        room.imp()
            .update_with_room_info(room.matrix_room().clone_info(), true)
            .await;

        assert!(room.is_read());
    }
}
