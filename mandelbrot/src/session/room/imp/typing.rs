//! Typing notifications of a [`Room`]: the incoming subscription that fills
//! its typing list, and the outgoing notice for our own user.

use super::*;

impl Room {
    /// Start listening to typing events.
    pub(super) fn set_up_typing(&self) {
        if self.typing_drop_guard.get().is_some() {
            // The event handler is already set up.
            return;
        }

        let matrix_room = self.matrix_room();
        if matrix_room.state() != RoomState::Joined {
            return;
        }

        let (typing_drop_guard, receiver) = matrix_room.subscribe_to_typing_notifications();
        let stream = BroadcastStream::new(receiver);

        let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
        let fut = stream.for_each(move |typing_user_ids| {
            let obj_weak = obj_weak.clone();
            async move {
                let Ok(typing_user_ids) = typing_user_ids else {
                    return;
                };

                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    spawn!(async move {
                        if let Some(obj) = obj_weak.upgrade() {
                            obj.imp().update_typing_list(typing_user_ids);
                        }
                    });
                });
            }
        });
        spawn_tokio!(fut);

        self.typing_drop_guard
            .set(typing_drop_guard)
            .expect("typing drop guard is uninitialized");
    }

    /// Update the typing list with the given user IDs.
    fn update_typing_list(&self, typing_user_ids: Vec<OwnedUserId>) {
        let Some(session) = self.session.upgrade() else {
            return;
        };

        let Some(members) = self.members.upgrade() else {
            // If we don't have a members list, the room is not shown so we don't need to
            // update the typing list.
            self.typing_list.update(vec![]);
            return;
        };

        let own_user_id = session.user_id();

        let members = typing_user_ids
            .into_iter()
            .filter(|user_id| user_id != own_user_id)
            .map(|user_id| members.get_or_create(user_id))
            .collect();

        self.typing_list.update(members);
    }

    /// Send a typing notification for this room, with the given typing state.
    pub(in super::super) fn send_typing_notification(&self, is_typing: bool) {
        let matrix_room = self.matrix_room();
        if matrix_room.state() != RoomState::Joined {
            return;
        }

        let matrix_room = matrix_room.clone();
        let handle = spawn_tokio!(async move { matrix_room.typing_notice(is_typing).await });

        spawn!(glib::Priority::DEFAULT_IDLE, async move {
            match handle.await.expect("task was not aborted") {
                Ok(()) => {}
                Err(error) => error!("Could not send typing notification: {error}"),
            }
        });
    }
}
