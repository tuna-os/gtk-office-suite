//! What the other suite apps may ask of Mandelbrot, as a GTK-free contract.
//!
//! Letters, Tables, Decks and Lifafa reach Mandelbrot through `GApplication`
//! actions (so they work over D-Bus and with `gapplication action`). This
//! module says what an action's string parameter means, so that the meaning is
//! unit-tested apart from the GUI. The actions themselves live in
//! `application.rs`.
//!
//! * `open-room(target)` shows a room, user or event.
//! * `start-call(target)` shows the call view of a room, or the room itself
//!   when the account cannot call in it, see [`StartCallView`].
//! * `share-file(path, room)` shows the confirmation for sending a file in a
//!   room, see [`ShareRequest`]. When `room` is empty, a dialog first asks
//!   which room, see [`can_share_in`].
//!
//! `target` is anything a person might paste: a room ID (`!abc:example.org`, or
//! `!` and a 43-character hash without a server name since room version 12), a
//! room alias (`#room:example.org`), a user ID (`@alice:example.org`), a
//! `matrix:` URI or a `https://matrix.to/#/…` link.

use std::{
    cmp::Ordering,
    fmt,
    path::{Path, PathBuf},
};

use gtk::glib;
use matrix_sdk::RoomState;
use ruma::{OwnedUserId, UserId};
use secular::normalized_lower_lay_string;
use suite_common_core::mail::MailDraft;

use crate::{
    session::RoomCategory,
    utils::{LoadingState, matrix::MatrixIdUri},
};

/// Lifafa's application id: its bus name on the session bus.
pub(crate) const LIFAFA: &str = "org.tunaos.lifafa";

/// Whether Lifafa is installed, from the names the session bus lists as
/// running (`ListNames`) or startable (`ListActivatableNames`).
pub(crate) fn lifafa_listed(names: &[String]) -> bool {
    names.iter().any(|name| name == LIFAFA)
}

/// The mail draft for "Send by Mail" on a message: its text as the body, no
/// recipient, no subject and no attachment. The person completes and sends it
/// in the mail app.
pub(crate) fn draft_from_message(text: &str) -> MailDraft {
    MailDraft {
        body: text.to_owned(),
        ..MailDraft::default()
    }
}

/// The `lifafa:new-event` URI that "Schedule Meeting" opens Lifafa's event
/// editor with: the room's name as the title, its link, and the names of the
/// members as the description, one per line, if the person asked for them.
pub(crate) fn new_event_uri(title: &str, link: &str, member_names: &[String]) -> String {
    // Everything but the unreserved characters of RFC 3986 is encoded.
    let encode = |value: &str| glib::Uri::escape_string(value, None, false);
    let mut uri = format!(
        "lifafa:new-event?title={}&link={}",
        encode(title),
        encode(link)
    );
    if !member_names.is_empty() {
        uri.push_str("&description=");
        uri.push_str(&encode(&member_names.join("\n")));
    }
    uri
}

/// Why a `target` could not be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetError {
    /// Nothing but whitespace.
    Empty,
    /// Not a Matrix identifier, `matrix:` URI or matrix.to link.
    NotMatrix(String),
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("no room was given"),
            Self::NotMatrix(target) => write!(f, "`{target}` is not a Matrix room, user or link"),
        }
    }
}

/// The `matrix:` URI (or matrix.to link, which Mandelbrot already parses) for
/// a `target`.
///
/// Links and URIs are returned as they are; a bare identifier becomes the
/// `matrix:` URI that names it. Only the shape is checked here; whether the
/// room exists is for the session to find out.
pub(crate) fn target_to_uri(target: &str) -> Result<String, TargetError> {
    let target = target.trim();
    if target.is_empty() {
        return Err(TargetError::Empty);
    }

    let lower = target.to_ascii_lowercase();
    if lower.starts_with("matrix:") || lower.starts_with("https://matrix.to/") {
        return Ok(target.to_owned());
    }

    let (kind, rest) = if let Some(rest) = target.strip_prefix('!') {
        ("roomid", rest)
    } else if let Some(rest) = target.strip_prefix('#') {
        ("r", rest)
    } else if let Some(rest) = target.strip_prefix('@') {
        ("u", rest)
    } else {
        return Err(TargetError::NotMatrix(target.to_owned()));
    };

    let is_valid = if kind == "roomid" {
        is_room_id(rest)
    } else {
        is_local_and_server(rest)
    };
    if !is_valid {
        return Err(TargetError::NotMatrix(target.to_owned()));
    }

    Ok(format!("matrix:{kind}/{rest}"))
}

/// What `start-call` shows for a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartCallView {
    /// The preview of a room the account does not know, which offers to join
    /// it.
    Preview,
    /// The room's own page: the invitation, the request for one, the room that
    /// was left with its menu to rejoin, or the overview of a space.
    Room,
    /// The room with its call view, where the person can join the call.
    Call,
}

impl StartCallView {
    /// The view for a room, given the account's state in it and whether it is
    /// a space, or `None` if the account does not know the room.
    pub(crate) fn new(room: Option<(RoomState, bool)>) -> Self {
        match room {
            None => Self::Preview,
            Some((RoomState::Joined, false)) => Self::Call,
            Some(_) => Self::Room,
        }
    }
}

/// Where an incoming [`MatrixIdUri`] from an external hand-off (`open-room`)
/// should go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MatrixIdRoute<R> {
    /// Select an existing direct chat with the user.
    SelectRoom(R),
    /// Show the user's profile dialog, whose direct-chat button lets the
    /// person confirm creating a chat.
    ShowProfile(OwnedUserId),
    /// Show a non-user URI through `show_matrix_uri`.
    ShowUri(MatrixIdUri),
}

/// Decide how an incoming [`MatrixIdUri`] from `SessionIntent::ShowMatrixId`
/// should be handled.
///
/// Only `MatrixIdUri::User` consults `direct_chat`; if the account already has
/// a direct chat with that user, it is selected, otherwise their profile
/// dialog is shown so nothing is created without a click. Room and event URIs
/// keep going to `show_matrix_uri` without looking up a direct chat.
pub(crate) fn route_matrix_id<R>(
    uri: MatrixIdUri,
    direct_chat: impl FnOnce(&UserId) -> Option<R>,
) -> MatrixIdRoute<R> {
    match uri {
        MatrixIdUri::User(user_id) => {
            if let Some(room) = direct_chat(&user_id) {
                MatrixIdRoute::SelectRoom(room)
            } else {
                MatrixIdRoute::ShowProfile(user_id)
            }
        }
        other => MatrixIdRoute::ShowUri(other),
    }
}

/// Whether a URI that the application was asked to open is a link to show,
/// rather than a file to share.
///
/// Files are not all `file:` URIs: `GVfs` names those on network shares or
/// phones by their own scheme, like `sftp:` or `smb:`.
pub(crate) fn is_link_uri(uri: &str) -> bool {
    uri.split_once(':').is_some_and(|(scheme, _)| {
        ["matrix", "https", "http"]
            .iter()
            .any(|link| scheme.eq_ignore_ascii_case(link))
    })
}

/// The local paths of the files to share, or `None` if there is no file or one
/// of them has no local path: a part of a selection is never shared silently.
pub(crate) fn shared_paths(
    paths: impl IntoIterator<Item = Option<PathBuf>>,
) -> Option<Vec<PathBuf>> {
    paths
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .filter(|paths| !paths.is_empty())
}

/// The names of the files, to show to the person.
pub(crate) fn file_names(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The files of a `pending` share that a `new` one, which replaces it, does not
/// have.
pub(crate) fn left_out(pending: &[PathBuf], new: &[PathBuf]) -> Vec<PathBuf> {
    pending
        .iter()
        .filter(|path| !new.contains(path))
        .cloned()
        .collect()
}

/// Whether the window can still come to show a session on its own, so that it
/// is worth waiting for one.
///
/// `waits_for_person` is whether the window shows a page that only the person
/// can leave, like the login or an error page.
pub(crate) fn may_show_a_session(
    list_state: LoadingState,
    sessions: u32,
    waits_for_person: bool,
) -> bool {
    !waits_for_person
        && match list_state {
            LoadingState::Initial | LoadingState::Loading => true,
            LoadingState::Ready => sessions > 0,
            LoadingState::Error => false,
        }
}

/// Why a `share-file` request was refused before anything was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShareError {
    /// No file was named.
    NoFile,
    /// The path is not absolute, so what it is relative to is unknown.
    RelativePath(String),
    /// `room` is neither empty nor a room ID or alias.
    NotARoom(String),
}

impl fmt::Display for ShareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFile => f.write_str("no file was given"),
            Self::RelativePath(path) => write!(f, "`{path}` is not an absolute path"),
            Self::NotARoom(room) => write!(f, "`{room}` is not a room ID or alias"),
        }
    }
}

/// A `share-file(path, room)` request, checked. `room` is a room ID
/// (`!id:server`, or `!hash` since room version 12) or an alias
/// (`#alias:server`), or `None` to ask the person which room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShareRequest {
    pub(crate) path: PathBuf,
    pub(crate) room: Option<String>,
}

impl ShareRequest {
    /// Check the two strings of the action's parameter. Whether the file
    /// exists, and whether the room is known, is for the application to find
    /// out: this only checks their shape.
    pub(crate) fn parse(path: &str, room: &str) -> Result<Self, ShareError> {
        let path = path.trim();
        if path.is_empty() {
            return Err(ShareError::NoFile);
        }
        if !Path::new(path).is_absolute() {
            return Err(ShareError::RelativePath(path.to_owned()));
        }

        let room = room.trim();
        let room = if room.is_empty() {
            None
        } else if room.strip_prefix('!').is_some_and(is_room_id)
            || room.strip_prefix('#').is_some_and(is_local_and_server)
        {
            Some(room.to_owned())
        } else {
            return Err(ShareError::NotARoom(room.to_owned()));
        };

        Ok(Self {
            path: path.into(),
            room,
        })
    }
}

/// Whether `rest` is what follows the `!` of a room ID.
///
/// Up to room version 11 that is `localpart:server`. In room version 12 and
/// later the ID is a hash without a server name: 43 characters of URL-safe
/// base64.
fn is_room_id(rest: &str) -> bool {
    is_local_and_server(rest)
        || (rest.len() == 43
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
}

/// Whether the dialog that asks which room to share a file in offers a room.
///
/// Those are the rooms where the composer is available, so who else can join or
/// read the room does not matter. A tombstoned room is one that was upgraded,
/// which has no composer even when its successor is not known yet.
pub(crate) fn can_share_in(
    category: RoomCategory,
    is_joined: bool,
    is_tombstoned: bool,
    can_send_message: bool,
) -> bool {
    is_joined
        && !is_tombstoned
        && can_send_message
        && !matches!(category, RoomCategory::Space | RoomCategory::Outdated)
}

/// Whether the room chosen in that dialog may be offered, given the session it
/// belongs to and the one that the window shows now.
///
/// The window can switch to another account, or the account can log out, while
/// the dialog is open.
pub(crate) fn is_of_shown_session<S: PartialEq>(
    room_session: Option<&S>,
    shown_session: Option<&S>,
) -> bool {
    room_session.is_some() && room_session == shown_session
}

/// The order of two rooms in that dialog, given their latest activity: the most
/// recent first.
pub(crate) fn newest_first(a: u64, b: u64) -> Ordering {
    b.cmp(&a)
}

/// Whether a room matches what was typed in the search entry of that dialog, by
/// its name or its alias, whatever the case and the diacritics.
pub(crate) fn matches_search(display_name: &str, alias: Option<&str>, search: &str) -> bool {
    let search = normalized_lower_lay_string(search.trim());

    [Some(display_name), alias]
        .into_iter()
        .flatten()
        .any(|text| normalized_lower_lay_string(text).contains(&search))
}

/// Whether `rest` is `localpart:server`, both present, with nothing that could
/// carry a path or query.
fn is_local_and_server(rest: &str) -> bool {
    rest.split_once(':')
        .is_some_and(|(local, server)| !local.is_empty() && !server.is_empty())
        && !rest.contains(['/', '?', '#', ' '])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_draft_holds_the_text_and_nothing_else() {
        let text = "Tom & Jerry: Zoë \u{1f41f}\nsecond line\n\nthird";
        let draft = draft_from_message(text);
        assert_eq!(
            draft,
            MailDraft {
                body: text.to_owned(),
                ..MailDraft::default()
            }
        );
    }

    #[test]
    fn a_message_draft_survives_the_mailto_fallback() {
        let uri = draft_from_message("a & b\nc").mailto_uri();
        assert_eq!(uri, "mailto:?body=a%20%26%20b%0Ac");
    }

    #[test]
    fn lifafa_is_installed_when_the_bus_lists_it() {
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(lifafa_listed(&names(&[":1.5", "org.tunaos.lifafa"])));
        assert!(!lifafa_listed(&names(&[
            ":1.5",
            "org.tunaos.lifafa.Devel",
            "org.tunaos.letters"
        ])));
        assert!(!lifafa_listed(&[]));
    }

    #[test]
    fn a_new_event_has_the_name_and_link_of_the_room_and_no_members() {
        assert_eq!(
            new_event_uri("Suite", "https://matrix.to/#/#suite:example.org", &[]),
            "lifafa:new-event?title=Suite\
             &link=https%3A%2F%2Fmatrix.to%2F%23%2F%23suite%3Aexample.org"
        );
    }

    #[test]
    fn a_new_event_names_the_members_given_one_per_line() {
        let names = ["Ada".to_owned(), "Grace Hopper".to_owned()];
        assert_eq!(
            new_event_uri("Suite", "matrix:r/a:b.org", &names),
            "lifafa:new-event?title=Suite&link=matrix%3Ar%2Fa%3Ab.org\
             &description=Ada%0AGrace%20Hopper"
        );
    }

    #[test]
    fn a_new_event_cannot_be_changed_by_what_a_name_holds() {
        let names = ["a&link=x".to_owned()];
        assert_eq!(
            new_event_uri("Q&A = ?# +50% Zoë", "l", &names),
            "lifafa:new-event?title=Q%26A%20%3D%20%3F%23%20%2B50%25%20Zo%C3%AB\
             &link=l&description=a%26link%3Dx"
        );
    }

    #[test]
    fn a_room_id_becomes_a_roomid_uri() {
        assert_eq!(
            target_to_uri("!abc:example.org").as_deref(),
            Ok("matrix:roomid/abc:example.org")
        );
    }

    #[test]
    fn an_alias_becomes_a_room_uri() {
        assert_eq!(
            target_to_uri("#suite:example.org").as_deref(),
            Ok("matrix:r/suite:example.org")
        );
    }

    #[test]
    fn a_user_id_becomes_a_user_uri() {
        assert_eq!(
            target_to_uri("@alice:example.org").as_deref(),
            Ok("matrix:u/alice:example.org")
        );
    }

    #[test]
    fn links_and_uris_pass_through() {
        for link in [
            "matrix:r/suite:example.org?via=example.org",
            "MATRIX:u/alice:example.org",
            "https://matrix.to/#/#suite:example.org",
        ] {
            assert_eq!(target_to_uri(link).as_deref(), Ok(link));
        }
    }

    #[test]
    fn surrounding_whitespace_is_ignored() {
        assert_eq!(
            target_to_uri("  !abc:example.org\n").as_deref(),
            Ok("matrix:roomid/abc:example.org")
        );
    }

    #[test]
    fn nothing_given_is_said_to_be_empty() {
        assert_eq!(target_to_uri("   "), Err(TargetError::Empty));
    }

    #[test]
    fn what_is_not_matrix_is_reported_with_the_text() {
        for bad in [
            "suite",
            "https://example.org/",
            "!abc",
            "#:example.org",
            "@a:",
        ] {
            assert_eq!(
                target_to_uri(bad),
                Err(TargetError::NotMatrix(bad.to_owned())),
                "{bad}"
            );
        }
    }

    #[test]
    fn an_identifier_cannot_carry_a_path_or_query() {
        assert!(target_to_uri("!abc:example.org/../x").is_err());
        assert!(target_to_uri("#a:example.org?via=evil").is_err());
    }

    #[test]
    fn a_call_is_offered_only_in_a_joined_room() {
        assert_eq!(StartCallView::new(None), StartCallView::Preview);
        assert_eq!(
            StartCallView::new(Some((RoomState::Joined, false))),
            StartCallView::Call
        );
        for state in [
            RoomState::Invited,
            RoomState::Knocked,
            RoomState::Left,
            RoomState::Banned,
        ] {
            assert_eq!(
                StartCallView::new(Some((state, false))),
                StartCallView::Room,
                "{state:?}"
            );
        }
    }

    #[test]
    fn a_user_uri_with_a_direct_chat_selects_that_room() {
        for raw in [
            "matrix:u/ada:example.org",
            "https://matrix.to/#/@ada:example.org",
        ] {
            let uri = MatrixIdUri::parse(raw).unwrap();
            let mut looked_up = None;
            let route = route_matrix_id(uri, |user_id| {
                looked_up = Some(user_id.to_owned());
                Some("!dm:example.org")
            });
            assert_eq!(
                looked_up.as_deref().map(UserId::as_str),
                Some("@ada:example.org"),
                "{raw}"
            );
            assert_eq!(route, MatrixIdRoute::SelectRoom("!dm:example.org"), "{raw}");
        }
    }

    #[test]
    fn a_user_uri_without_a_direct_chat_shows_the_profile() {
        for raw in [
            "matrix:u/ada:example.org",
            "https://matrix.to/#/@ada:example.org",
        ] {
            let uri = MatrixIdUri::parse(raw).unwrap();
            let mut looked_up = None;
            let route = route_matrix_id(uri, |user_id| {
                looked_up = Some(user_id.to_owned());
                None::<&str>
            });
            assert_eq!(
                looked_up.as_deref().map(UserId::as_str),
                Some("@ada:example.org"),
                "{raw}"
            );
            assert_eq!(
                route,
                MatrixIdRoute::ShowProfile(UserId::parse("@ada:example.org").unwrap()),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_room_or_event_uri_keeps_using_show_uri_without_looking_up_a_direct_chat() {
        for raw in [
            "matrix:r/room:example.org",
            "matrix:roomid/room:example.org",
            "matrix:roomid/room:example.org/e/event:example.org",
            "https://matrix.to/#/!room:example.org/$event:example.org",
        ] {
            let uri = MatrixIdUri::parse(raw).unwrap();
            let expected = uri.clone();
            let mut looked_up = false;
            let route = route_matrix_id(uri, |_| {
                looked_up = true;
                Some("!dm:example.org")
            });
            assert!(!looked_up, "{raw}");
            assert_eq!(route, MatrixIdRoute::ShowUri(expected), "{raw}");
        }
    }

    #[test]
    fn a_space_has_no_call() {
        assert_eq!(
            StartCallView::new(Some((RoomState::Joined, true))),
            StartCallView::Room
        );
    }

    #[test]
    fn opened_files_are_told_apart_from_matrix_links() {
        for link in [
            "matrix:r/suite:example.org",
            "MATRIX:u/alice:example.org",
            "https://matrix.to/#/#suite:example.org",
            "http://matrix.to/#/#suite:example.org",
        ] {
            assert!(is_link_uri(link), "{link}");
        }
        // GVfs gives a file on a network share or a phone its own scheme.
        for file in [
            "file:///home/a/report.pdf",
            "FILE:///run/user/1000/doc/1f/a%20b.png",
            "sftp://host/home/a/report.pdf",
            "smb://server/share/a.pdf",
            "mtp://phone/DCIM/a.jpg",
            "google-drive://a@example.org/id",
        ] {
            assert!(!is_link_uri(file), "{file}");
        }
    }

    #[test]
    fn a_share_is_refused_unless_every_file_has_a_path() {
        let a = Some(PathBuf::from("/a.pdf"));
        assert_eq!(
            shared_paths([a.clone()]),
            Some(vec![PathBuf::from("/a.pdf")])
        );
        assert_eq!(shared_paths([a, None]), None);
        assert_eq!(shared_paths([]), None);
    }

    #[test]
    fn files_are_named_without_their_folders() {
        let paths = ["/x/a.pdf", "/y/b c.png"].map(PathBuf::from);
        assert_eq!(file_names(&paths), "a.pdf, b c.png");
    }

    #[test]
    fn a_new_share_leaves_out_the_files_it_does_not_repeat() {
        let pending = ["/a", "/b"].map(PathBuf::from);
        let new = ["/b", "/c"].map(PathBuf::from);
        assert_eq!(left_out(&pending, &new), [PathBuf::from("/a")]);
        assert_eq!(left_out(&pending, &pending), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_session_is_waited_for_while_it_can_still_be_shown() {
        use LoadingState::{Initial, Loading, Ready};

        for (state, sessions) in [(Initial, 0), (Loading, 0), (Ready, 1), (Ready, 2)] {
            assert!(
                may_show_a_session(state, sessions, false),
                "{state:?} {sessions}"
            );
        }
    }

    #[test]
    fn a_session_is_not_waited_for_when_none_can_be_shown() {
        use LoadingState::{Error, Loading, Ready};

        // Signed out.
        assert!(!may_show_a_session(Ready, 0, false));
        // The list of sessions could not be restored.
        assert!(!may_show_a_session(Error, 0, false));
        // The window shows the login or error page.
        assert!(!may_show_a_session(Ready, 1, true));
        assert!(!may_show_a_session(Loading, 0, true));
    }

    #[test]
    fn a_share_request_needs_an_absolute_path() {
        assert_eq!(ShareRequest::parse("", ""), Err(ShareError::NoFile));
        assert_eq!(ShareRequest::parse("  ", ""), Err(ShareError::NoFile));
        assert_eq!(
            ShareRequest::parse("docs/a.pdf", ""),
            Err(ShareError::RelativePath("docs/a.pdf".into()))
        );
    }

    #[test]
    fn a_share_request_without_a_room_asks_which_room() {
        let request = ShareRequest::parse("/home/a/report.pdf", "").unwrap();
        assert_eq!(
            request,
            ShareRequest {
                path: "/home/a/report.pdf".into(),
                room: None
            }
        );
    }

    #[test]
    fn a_share_request_names_a_room_by_id_or_alias() {
        assert_eq!(
            ShareRequest::parse("/x/a.pdf", " !abc:example.org ")
                .unwrap()
                .room
                .as_deref(),
            Some("!abc:example.org")
        );
        assert_eq!(
            ShareRequest::parse("/x/a.pdf", "#suite:example.org")
                .unwrap()
                .room
                .as_deref(),
            Some("#suite:example.org")
        );
    }

    #[test]
    fn a_share_request_refuses_what_is_not_a_room() {
        for bad in [
            "suite",
            "@alice:example.org",
            "!abc",
            "#:example.org",
            "!a:b/../c",
            "matrix:r/a:b",
        ] {
            assert_eq!(
                ShareRequest::parse("/x/a.pdf", bad),
                Err(ShareError::NotARoom(bad.into())),
                "{bad}"
            );
        }
    }

    /// The part of a room version 12 ID after the `!`: 43 characters.
    const ROOM_HASH: &str = "31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM";

    #[test]
    fn a_room_id_without_a_server_is_accepted() {
        assert_eq!(
            target_to_uri(&format!("!{ROOM_HASH}")),
            Ok(format!("matrix:roomid/{ROOM_HASH}"))
        );

        let room = format!("!{ROOM_HASH}");
        assert_eq!(
            ShareRequest::parse("/x/a.pdf", &room).unwrap().room,
            Some(room)
        );
    }

    #[test]
    fn an_alias_or_user_still_needs_a_server() {
        for bad in [format!("#{ROOM_HASH}"), format!("@{ROOM_HASH}")] {
            assert!(target_to_uri(&bad).is_err(), "{bad}");
            assert!(ShareRequest::parse("/x/a.pdf", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_room_id_without_a_server_must_be_a_whole_hash() {
        let start = &ROOM_HASH[..42];
        for bad in [
            format!("!{start}"),
            format!("!{ROOM_HASH}A"),
            format!("!{start}/"),
            format!("!{start}?"),
            format!("!{start}."),
        ] {
            assert!(target_to_uri(&bad).is_err(), "{bad}");
            assert!(ShareRequest::parse("/x/a.pdf", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_can_be_shared_in_any_joined_room_with_a_composer() {
        // Nothing is asked about who can join: private rooms and direct chats
        // are in these categories too.
        for category in [
            RoomCategory::Favorite,
            RoomCategory::Normal,
            RoomCategory::Bridges,
            RoomCategory::LowPriority,
        ] {
            assert!(can_share_in(category, true, false, true), "{category:?}");
        }
    }

    #[test]
    fn a_file_cannot_be_shared_in_a_space_or_an_upgraded_room() {
        assert!(!can_share_in(RoomCategory::Space, true, false, true));
        assert!(!can_share_in(RoomCategory::Outdated, true, false, true));
        assert!(!can_share_in(RoomCategory::Normal, true, true, true));
    }

    #[test]
    fn a_file_cannot_be_shared_in_a_room_that_is_not_joined() {
        for category in [
            RoomCategory::Invited,
            RoomCategory::Knocked,
            RoomCategory::Left,
            RoomCategory::Ignored,
        ] {
            assert!(!can_share_in(category, false, false, true), "{category:?}");
        }
    }

    #[test]
    fn a_file_cannot_be_shared_without_the_permission_to_send_messages() {
        assert!(!can_share_in(RoomCategory::Normal, true, false, false));
    }

    #[test]
    fn a_chosen_room_is_offered_only_while_its_session_is_shown() {
        let (first, second) = ("first session", "second session");
        assert!(is_of_shown_session(Some(&first), Some(&first)));
        // The window switched to another account.
        assert!(!is_of_shown_session(Some(&first), Some(&second)));
        // No session is shown, or the room's one is gone.
        assert!(!is_of_shown_session(Some(&first), None));
        assert!(!is_of_shown_session(None, Some(&first)));
        assert!(!is_of_shown_session::<&str>(None, None));
    }

    #[test]
    fn the_most_recent_rooms_come_first() {
        let mut activity = [20, 0, 30, 10];
        activity.sort_by(|a, b| newest_first(*a, *b));
        assert_eq!(activity, [30, 20, 10, 0]);
    }

    #[test]
    fn a_room_is_found_by_name_or_alias() {
        let alias = Some("#cafe-team:example.org");
        assert!(matches_search("Équipe du Café", alias, "equipe"));
        assert!(matches_search("Équipe du Café", None, " CAFÉ "));
        assert!(matches_search("Équipe du Café", alias, "#cafe-team"));
        assert!(!matches_search("Équipe du Café", None, "#cafe-team"));
        assert!(!matches_search("Équipe du Café", alias, "budget"));
    }

    #[test]
    fn an_empty_search_finds_every_room() {
        for search in ["", "  "] {
            assert!(matches_search("Suite", None, search), "{search:?}");
        }
    }
}
