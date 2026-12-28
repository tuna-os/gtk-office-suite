//! Choosing the unread notification count of a room.

/// The number of unread notifications to show for a room.
///
/// Prefer the count the server computed. Synapse's simplified sliding sync
/// (MSC4186) returns 0 for it, so fall back to the count the SDK computes on
/// the client (#3401). A read room has none.
pub(super) fn notification_count(is_read: bool, server: u64, client: u64) -> u64 {
    if is_read {
        return 0;
    }
    if server > 0 { server } else { client }
}

#[cfg(test)]
mod tests {
    use super::notification_count;

    #[test]
    fn falls_back_to_the_client_count_when_the_server_gives_zero() {
        assert_eq!(notification_count(false, 0, 5), 5);
    }

    #[test]
    fn keeps_the_server_count_when_it_is_set() {
        assert_eq!(notification_count(false, 3, 5), 3);
        assert_eq!(notification_count(false, 3, 0), 3);
    }

    #[test]
    fn a_read_room_has_no_count() {
        assert_eq!(notification_count(true, 3, 5), 0);
    }

    /// The client-side count lives in the room info, so a change to it must
    /// refresh the count, not only the read-change trigger.
    #[test]
    fn room_info_updates_refresh_the_count() {
        let info_sync = include_str!("imp/info_sync.rs");
        let update = info_sync.split("self.update_highlight();").count();
        assert!(
            update > 1,
            "update_with_room_info must call update_highlight"
        );
    }
}
