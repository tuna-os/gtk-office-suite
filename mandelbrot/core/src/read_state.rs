/// Whether the room is read when no live timeline is available.
pub fn is_read_from_unread_count(
    current_is_read: bool,
    is_marked_unread: bool,
    unread_count: Option<u64>,
) -> bool {
    unread_count.map_or(current_is_read, |count| !is_marked_unread && count == 0)
}

/// Whether unread state should come from the SDK timeline instead of room
/// info.
pub fn use_timeline_read_state(lazy_timelines: bool, sdk_timeline_initialized: bool) -> bool {
    !lazy_timelines || sdk_timeline_initialized
}

#[cfg(test)]
mod tests {
    use super::{is_read_from_unread_count, use_timeline_read_state};

    #[test]
    fn a_marked_unread_room_is_unread() {
        assert!(!is_read_from_unread_count(true, true, Some(0)));
        assert!(!is_read_from_unread_count(true, true, Some(3)));
    }

    #[test]
    fn unread_count_decides_read_state() {
        assert!(is_read_from_unread_count(false, false, Some(0)));
        assert!(!is_read_from_unread_count(true, false, Some(3)));
    }

    #[test]
    fn missing_room_info_preserves_the_stored_state() {
        assert!(is_read_from_unread_count(true, false, None));
        assert!(is_read_from_unread_count(true, true, None));
        assert!(!is_read_from_unread_count(false, false, None));
    }

    #[test]
    fn lazy_read_state_waits_for_sdk_timeline_initialization() {
        assert!(!use_timeline_read_state(true, false));
        assert!(use_timeline_read_state(true, true));
    }

    #[test]
    fn eager_read_state_keeps_using_the_timeline() {
        assert!(use_timeline_read_state(false, false));
    }
}
