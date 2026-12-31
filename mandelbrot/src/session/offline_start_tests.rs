//! Tests of when a restored session is shown without a first sync.

use std::time::Duration;

use gtk::glib;
use matrix_sdk::sync::SyncResponse;

use super::{
    presence_sharing_tests::{Requests, SLIDING_SYNC_PATH, client},
    *,
};

/// A session whose store is loaded, with or without rooms in it.
async fn loaded_session(has_cached_rooms: bool) -> (Session, Requests) {
    let (client, requests) = client().await;
    let session = Session::with_client_for_tests(client);
    session.imp().has_cached_rooms.set(has_cached_rooms);
    session.imp().sync_mode.set(SyncMode::SlidingSync);
    (session, requests)
}

async fn wait_until(condition: impl Fn() -> bool) {
    for _ in 0..500 {
        if condition() {
            return;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    panic!("timed out");
}

#[gtk::test]
async fn cached_rooms_are_shown_offline_and_sync_resumes_on_reconnection() {
    let (session, requests) = loaded_session(true).await;

    session.imp().start_initial_sync();

    assert_eq!(session.state(), SessionState::Ready);
    assert!(session.is_offline());
    assert!(requests.with_path(SLIDING_SYNC_PATH).is_empty());

    session.imp().set_is_homeserver_reachable(true);

    wait_until(|| !session.is_offline() && !requests.with_path(SLIDING_SYNC_PATH).is_empty()).await;
    assert_eq!(session.state(), SessionState::Ready);
}

#[gtk::test]
async fn a_first_login_offline_is_not_shown() {
    let (session, _requests) = loaded_session(false).await;

    session.imp().start_initial_sync();

    assert_eq!(session.state(), SessionState::InitialSync);
    assert!(!session.is_offline());

    // Nor when the connection is then reported as lost.
    session.imp().set_offline(true);
    assert_eq!(session.state(), SessionState::InitialSync);
}

#[gtk::test]
async fn cached_rooms_are_shown_when_the_connection_drops_before_the_first_sync() {
    let (session, _requests) = loaded_session(true).await;
    session.imp().is_homeserver_reachable.set(true);

    session.imp().start_initial_sync();
    assert_eq!(session.state(), SessionState::InitialSync);

    session.imp().set_is_homeserver_reachable(false);
    assert_eq!(session.state(), SessionState::Ready);
    assert!(session.is_offline());
}

#[gtk::test]
async fn cached_rooms_are_not_shown_before_the_store_is_loaded() {
    let (session, _requests) = loaded_session(true).await;

    session.imp().set_offline(true);

    assert_eq!(session.state(), SessionState::Init);
}

#[gtk::test]
async fn cached_rooms_are_shown_when_classic_sync_keeps_failing() {
    let (session, _requests) = loaded_session(true).await;
    session.imp().sync_mode.set(SyncMode::Classic);
    session.imp().set_state(SessionState::InitialSync);

    let fail = || {
        let error = matrix_sdk::Error::Io(std::io::Error::other("server down"));
        session.imp().handle_sync_response(Err(error));
    };

    // A short interruption does not count as being offline.
    for _ in 0..MISSED_SYNC_OFFLINE_COUNT {
        fail();
        assert_eq!(session.state(), SessionState::InitialSync);
    }

    fail();
    assert_eq!(session.state(), SessionState::Ready);
    assert!(session.is_offline());
    assert!(!session.imp().has_synced.get());

    session
        .imp()
        .handle_sync_response(Ok(SyncResponse::default()));
    assert!(!session.is_offline());
    assert!(session.imp().has_synced.get());
}
