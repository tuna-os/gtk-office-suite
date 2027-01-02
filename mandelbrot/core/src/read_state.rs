/// Whether the room is read when no live timeline is available.
pub fn is_read_from_unread_count(
    current_is_read: bool,
    is_marked_unread: bool,
    unread_count: Option<u64>,
) -> bool {
    unread_count.map_or(current_is_read, |count| !is_marked_unread && count == 0)
}

#[cfg(test)]
mod tests {
    use super::is_read_from_unread_count;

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
}
