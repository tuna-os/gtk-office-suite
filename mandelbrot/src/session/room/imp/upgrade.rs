//! Room upgrades of a [`Room`]: its predecessor, its tombstone and its
//! successor.

use super::*;

impl Room {
    /// Update the tombstone for this room.
    pub(super) fn update_tombstone(&self) {
        let matrix_room = self.matrix_room();

        if !matrix_room.is_tombstoned() || self.successor_id.get().is_some() {
            return;
        }
        let obj = self.obj();

        if let Some(successor_id) = matrix_room
            .tombstone_content()
            .and_then(|room_tombstone| room_tombstone.replacement_room)
        {
            self.successor_id
                .set(successor_id)
                .expect("successor ID should be uninitialized");
            obj.notify_successor_id_string();
        }

        // Try to get the successor.
        self.update_successor();

        // If the successor was not found, watch for it in the room list.
        if self.successor.upgrade().is_none()
            && let Some(session) = self.session.upgrade()
        {
            session
                .room_list()
                .add_tombstoned_room(self.room_id().to_owned());
        }

        if !self.is_tombstoned.get() {
            self.is_tombstoned.set(true);
            obj.notify_is_tombstoned();
        }
    }

    /// Update the successor of this room.
    pub(in super::super) fn update_successor(&self) {
        if self.category.get() == RoomCategory::Outdated {
            return;
        }

        let Some(session) = self.session.upgrade() else {
            return;
        };
        let room_list = session.room_list();

        if let Some(successor) = self
            .successor_id
            .get()
            .and_then(|successor_id| room_list.get(successor_id))
        {
            // The Matrix spec says that we should use the "predecessor" field of the
            // m.room.create event of the successor, not the "successor" field of the
            // m.room.tombstone event, so check it just to be sure.
            if successor
                .predecessor_id()
                .is_some_and(|predecessor_id| predecessor_id == self.room_id())
            {
                self.set_successor(&successor);
                return;
            }
        }

        // The tombstone event can be redacted and we lose the successor, so search in
        // the room predecessors of other rooms.
        for room in room_list.iter::<super::super::Room>() {
            let Ok(room) = room else {
                break;
            };

            if room
                .predecessor_id()
                .is_some_and(|predecessor_id| predecessor_id == self.room_id())
            {
                self.set_successor(&room);
                return;
            }
        }
    }

    /// The ID of the room that was upgraded and that this one replaces, as
    /// a string.
    pub(super) fn predecessor_id_string(&self) -> Option<String> {
        self.predecessor_id.get().map(ToString::to_string)
    }

    /// Load the predecessor of this room.
    pub(super) fn load_predecessor(&self) {
        let Some(event) = self.matrix_room().create_content() else {
            return;
        };
        let Some(predecessor) = event.predecessor else {
            return;
        };

        self.predecessor_id
            .set(predecessor.room_id)
            .expect("predecessor ID is uninitialized");
        self.obj().notify_predecessor_id_string();
    }

    /// The ID of the successor of this room, if this room was upgraded.
    pub(super) fn successor_id_string(&self) -> Option<String> {
        self.successor_id.get().map(ToString::to_string)
    }

    /// Set the successor of this room.
    fn set_successor(&self, successor: &super::super::Room) {
        self.successor.set(Some(successor));
        self.obj().notify_successor();

        self.set_category(RoomCategory::Outdated);
    }
}
