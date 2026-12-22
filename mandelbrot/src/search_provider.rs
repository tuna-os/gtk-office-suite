//! Rooms in GNOME Shell's overview search (INTEGRATION-PLAN B1).
//!
//! The Shell calls `org.gnome.Shell.SearchProvider2` on the app's bus name at
//! the object path `org.tunaos.mandelbrot.search-provider.ini` names. This
//! registers that object on the app's own session-bus connection when it
//! starts. A result is a joined room (favourite, normal or low priority; not
//! invites, left rooms or upgraded ones), matched by its display name; it is
//! offered only once a session has loaded, so a search just after login can be
//! empty. Activating a result shows the room in the session it was found in.
//! Nothing is read from a room but its name, its avatar, when it was last
//! active and whether it is a direct chat.
//!
//! The suite's office apps share `suite_common::shell_search`, which searches
//! a recent-files list. This app does not link the suite's crates and has no
//! such list, so it carries the same few lines of D-Bus glue over its room
//! list.

use std::{cmp::Reverse, collections::HashMap, time::Duration};

use adw::prelude::*;
use futures_util::future::join_all;
use gettextrs::gettext;
use gtk::{gio, glib};
use ruma::{OwnedRoomId, RoomId};
use secular::normalized_lower_lay_string;
use tracing::warn;

use crate::{
    Application,
    intent::SessionIntent,
    prelude::*,
    session::{Room, RoomCategory, Session},
    utils::matrix::{MatrixIdUri, MatrixRoomIdUri},
};

/// The interface the Shell speaks to a search provider.
pub(crate) const INTERFACE: &str = "org.gnome.Shell.SearchProvider2";

/// The object path the `.search-provider.ini` names.
pub(crate) const OBJECT_PATH: &str = "/org/tunaos/mandelbrot/SearchProvider";

/// How many results the provider offers; the Shell shows a handful per app.
const LIMIT: usize = 6;

/// How long a bus-activated provider stays up with no window after a call.
/// Service mode only: on a normal launch the timeout would keep the process
/// alive after the last window closes.
const IDLE_MS: u32 = 20_000;

const XML: &str = r#"
<node>
  <interface name="org.gnome.Shell.SearchProvider2">
    <method name="GetInitialResultSet">
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetSubsearchResultSet">
      <arg type="as" name="previous_results" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetResultMetas">
      <arg type="as" name="identifiers" direction="in"/>
      <arg type="aa{sv}" name="metas" direction="out"/>
    </method>
    <method name="ActivateResult">
      <arg type="s" name="identifier" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
    <method name="LaunchSearch">
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
  </interface>
</node>
"#;

/// How long the avatars can take to load before the results are returned
/// without them.
const AVATARS_TIMEOUT: Duration = Duration::from_millis(500);

/// How well a name matches search terms, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MatchRank {
    /// The name starts with the first term.
    Start,
    /// Every term is at the start of a word of the name.
    Words,
    /// Every term is somewhere in the name.
    Anywhere,
}

/// How well `name` matches `terms`, ignoring case and diacritics, like the
/// search of the sidebar. No terms, or only blank ones, match nothing.
pub(crate) fn match_rank(name: &str, terms: &[String]) -> Option<MatchRank> {
    let name = normalized_lower_lay_string(name);
    let terms: Vec<String> = terms
        .iter()
        .map(|t| normalized_lower_lay_string(t.trim()))
        .filter(|t| !t.is_empty())
        .collect();

    if !terms.iter().all(|t| name.contains(t)) {
        return None;
    }

    let words = || {
        name.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
    };
    if name.starts_with(terms.first()?) {
        Some(MatchRank::Start)
    } else if terms
        .iter()
        .all(|t| words().any(|word| word.starts_with(t)))
    {
        Some(MatchRank::Words)
    } else {
        Some(MatchRank::Anywhere)
    }
}

/// The identifier of the result for a room of a session.
///
/// Several accounts can be in the same room, so the room ID is not enough.
fn result_id(session_id: &str, room_id: &str) -> String {
    format!("{session_id}/{room_id}")
}

/// The session ID and room ID of the result with the given identifier.
fn parse_result_id(id: &str) -> Option<(&str, OwnedRoomId)> {
    let (session_id, room_id) = id.split_once('/')?;
    Some((session_id, RoomId::parse(room_id).ok()?))
}

/// The joined rooms of every loaded session, with the identifier of their
/// result.
fn joined_rooms(app: &Application) -> Vec<(String, Room)> {
    let mut rooms = Vec::new();
    for session in app.session_list().iter::<glib::Object>().flatten() {
        let Ok(session) = session.downcast::<Session>() else {
            continue;
        };
        for room in session.room_list().iter::<Room>().flatten() {
            if matches!(
                room.category(),
                RoomCategory::Favorite
                    | RoomCategory::Normal
                    | RoomCategory::Bridges
                    | RoomCategory::LowPriority
            ) {
                rooms.push((
                    result_id(session.session_id(), room.room_id().as_str()),
                    room,
                ));
            }
        }
    }
    rooms
}

/// The identifiers of the rooms whose name contains every term, the best match
/// first, then the most recently active.
fn matching(app: &Application, terms: &[String]) -> Vec<String> {
    let mut results: Vec<_> = joined_rooms(app)
        .into_iter()
        .filter_map(|(id, room)| {
            let rank = match_rank(&room.display_name(), terms)?;
            Some((rank, Reverse(room.latest_activity()), id))
        })
        .collect();
    results.sort();
    results.truncate(LIMIT);
    results.into_iter().map(|(.., id)| id).collect()
}

/// The metadata of the results with the given identifiers.
async fn result_metas(
    app: &Application,
    ids: Vec<String>,
    icon: &str,
) -> Vec<HashMap<String, glib::Variant>> {
    let mut rooms: HashMap<String, Room> = joined_rooms(app).into_iter().collect();
    let results: Vec<(String, Room)> = ids
        .into_iter()
        .filter_map(|id| rooms.remove(&id).map(|room| (id, room)))
        .collect();

    // Avatars are drawn with the renderer of the window, there is none when the
    // Shell started the app for this search.
    let avatars = if app.active_window().is_some() {
        let avatars = join_all(results.iter().map(|(_, room)| async move {
            room.avatar_data()
                .as_notification_icon(false)
                .await
                .and_then(|texture| texture.upcast::<gio::Icon>().serialize())
        }));
        glib::future_with_timeout(AVATARS_TIMEOUT, avatars)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut avatars = avatars.into_iter();

    let has_several_accounts = app.session_list().n_items() > 1;

    results
        .into_iter()
        .map(|(id, room)| {
            let mut description = if room.is_direct() {
                gettext("Direct message")
            } else {
                gettext("Room")
            };
            if has_several_accounts && let Some(session) = room.session() {
                description = format!("{description} · {}", session.user_id());
            }

            let mut meta = HashMap::from([
                ("id".to_owned(), id.to_variant()),
                ("name".to_owned(), room.display_name().to_variant()),
                ("description".to_owned(), description.to_variant()),
            ]);
            if let Some(avatar) = avatars.next().flatten() {
                meta.insert("icon".to_owned(), avatar);
            } else {
                // A themed icon name is a valid serialised GIcon.
                meta.insert("gicon".to_owned(), icon.to_variant());
            }
            meta
        })
        .collect()
}

/// Show the room of the result with the given identifier.
fn activate_result(app: &Application, id: &str) {
    let Some((session_id, room_id)) = parse_result_id(id) else {
        warn!("shell search: invalid result {id}");
        return;
    };
    let uri = MatrixIdUri::Room(MatrixRoomIdUri {
        id: room_id.into(),
        via: vec![],
    });
    app.process_session_intent(session_id.to_owned(), SessionIntent::ShowMatrixId(uri));
}

/// Register the provider on `app`'s bus connection. Call once the application
/// has started. A failure is logged and the app carries on: search is an
/// extra, never a reason not to start.
pub(crate) fn export(app: &Application, icon: &'static str) {
    if app.flags().contains(gio::ApplicationFlags::IS_SERVICE) {
        app.set_inactivity_timeout(IDLE_MS);
    }
    let Some(connection) = app.dbus_connection() else {
        warn!("shell search: the application has no D-Bus connection");
        return;
    };
    let node = match gio::DBusNodeInfo::for_xml(XML) {
        Ok(node) => node,
        Err(error) => {
            warn!("shell search: bad interface description: {error}");
            return;
        }
    };
    let Some(interface) = node.lookup_interface(INTERFACE) else {
        warn!("shell search: interface {INTERFACE} missing from its description");
        return;
    };
    let app = app.clone();
    let registered = connection
        .register_object(OBJECT_PATH, &interface)
        .method_call(
            move |_connection, _sender, _path, _interface, method, parameters, invocation| {
                // Keep the application alive until this call is answered.
                let _hold = app.hold();
                let reply =
                    match method {
                        "GetInitialResultSet" => parameters
                            .get::<(Vec<String>,)>()
                            .map(|(terms,)| (matching(&app, &terms),).to_variant()),
                        // The next keystroke narrows the last; matching again with
                        // all the terms gives the same answer.
                        "GetSubsearchResultSet" => parameters
                            .get::<(Vec<String>, Vec<String>)>()
                            .map(|(_previous, terms)| (matching(&app, &terms),).to_variant()),
                        "GetResultMetas" => {
                            if let Some((ids,)) = parameters.get::<(Vec<String>,)>() {
                                // The avatars might need to be loaded, so this is answered
                                // later.
                                let app = app.clone();
                                glib::spawn_future_local(async move {
                                    let _hold = app.hold();
                                    let metas = result_metas(&app, ids, icon).await;
                                    invocation.return_value(Some(&(metas,).to_variant()));
                                });
                                return;
                            }
                            None
                        }
                        "ActivateResult" => parameters.get::<(String, Vec<String>, u32)>().map(
                            |(id, _terms, _time)| {
                                activate_result(&app, &id);
                                ().to_variant()
                            },
                        ),
                        // "Show all results": the same search in the sidebar.
                        "LaunchSearch" => {
                            parameters
                                .get::<(Vec<String>, u32)>()
                                .map(|(terms, _time)| {
                                    app.search_rooms(&terms.join(" "));
                                    ().to_variant()
                                })
                        }
                        other => {
                            invocation.return_gerror(glib::Error::new(
                                gio::DBusError::UnknownMethod,
                                &format!("no method {other}"),
                            ));
                            return;
                        }
                    };
                match reply {
                    Some(value) => invocation.return_value(Some(&value)),
                    None => invocation.return_gerror(glib::Error::new(
                        gio::DBusError::InvalidArgs,
                        "unexpected arguments",
                    )),
                }
            },
        )
        .build();
    if let Err(error) = registered {
        warn!("shell search: could not register {OBJECT_PATH}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(t: &[&str]) -> Vec<String> {
        t.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn every_term_must_be_in_the_name_whatever_its_case() {
        assert!(match_rank("Rust Matrix Room", &terms(&["rust", "ROOM"])).is_some());
        assert_eq!(
            match_rank("Rust Matrix Room", &terms(&["rust", "gnome"])),
            None
        );
    }

    #[test]
    fn diacritics_are_ignored() {
        assert!(match_rank("Café Zoë", &terms(&["cafe", "zoe"])).is_some());
        assert!(match_rank("Cafe", &terms(&["café"])).is_some());
    }

    #[test]
    fn no_terms_or_blank_terms_match_nothing() {
        assert_eq!(match_rank("Anything", &[]), None);
        assert_eq!(match_rank("Anything", &terms(&["  "])), None);
    }

    #[test]
    fn the_start_of_the_name_then_of_words_is_the_best_match() {
        let search = terms(&["mat"]);
        assert_eq!(match_rank("Matrix HQ", &search), Some(MatchRank::Start));
        assert_eq!(match_rank("#rust-matrix", &search), Some(MatchRank::Words));
        assert_eq!(match_rank("Automation", &search), Some(MatchRank::Anywhere));
        assert!(MatchRank::Start < MatchRank::Words);
        assert!(MatchRank::Words < MatchRank::Anywhere);
    }

    #[test]
    fn a_result_names_the_session_and_the_room() {
        let id = result_id("abc123", "!room:example.org");
        let (session_id, room_id) = parse_result_id(&id).expect("ID should be valid");
        assert_eq!(session_id, "abc123");
        assert_eq!(room_id, "!room:example.org");

        // The ID of a room can contain the separator.
        let id = result_id("abc123", "!a/b:example.org");
        let (_, room_id) = parse_result_id(&id).expect("ID should be valid");
        assert_eq!(room_id, "!a/b:example.org");

        assert_eq!(parse_result_id("!room:example.org"), None);
    }

    #[test]
    fn the_interface_description_parses_and_names_the_five_methods() {
        let node = gio::DBusNodeInfo::for_xml(XML).expect("valid XML");
        let interface = node.lookup_interface(INTERFACE).expect("interface");
        for method in [
            "ActivateResult",
            "GetInitialResultSet",
            "GetResultMetas",
            "GetSubsearchResultSet",
            "LaunchSearch",
        ] {
            assert!(interface.lookup_method(method).is_some(), "{method}");
        }
    }
}
