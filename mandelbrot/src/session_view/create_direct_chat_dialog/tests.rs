//! Tests of the list and the pages of New Direct Chat, with contacts that do
//! not come from D-Bus and a minimal homeserver (#3286).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures_channel::oneshot;
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    store::RoomLoadSettings,
};
use ruma::{owned_device_id, owned_user_id};
use serde_json::{Value as JsonValue, json};
use suite_common::contacts::MatrixContact;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};

use super::*;
use crate::{config::tests::BUILD_DIR, spawn_tokio, utils::LoadingState};

/// How long to wait for something that should happen.
///
/// Shorter than the 30 seconds after which the SDK gives up on a request, which
/// must not pass for an answer of the homeserver.
const TIMEOUT: Duration = Duration::from_secs(20);

const ADA: &str = "@ada:matrix.example";
const ADAM: &str = "@adam:matrix.example";
const GRACE: &str = "@grace:matrix.example";

/// The users in the directory of the homeserver, with their names.
const DIRECTORY: [(&str, &str); 3] = [
    (ADA, "Countess"),
    (ADAM, "Adam Smith"),
    (GRACE, "Grace Hopper"),
];

/// The address book: only Ada.
static CONTACTS: LazyLock<Vec<MatrixContact>> = LazyLock::new(|| {
    vec![MatrixContact {
        name: "Ada Lovelace".to_owned(),
        user_ids: vec![ADA.to_owned()],
    }]
});

/// What releases the response to the creation of a room.
const CREATE_ROOM: &str = "createRoom";

/// A homeserver that holds back its responses to searches and to the creation
/// of rooms.
#[derive(Debug)]
struct Homeserver {
    /// The path and the body of the requests received so far.
    requests: Mutex<Vec<String>>,
    /// The search terms whose results can be sent, and [`CREATE_ROOM`].
    released: watch::Sender<Vec<String>>,
    /// Whether searches fail.
    search_fails: AtomicBool,
}

impl Homeserver {
    /// Let go of the response to the search for the given term, or to
    /// [`CREATE_ROOM`].
    fn release(&self, what: &str) {
        self.released
            .send_modify(|released| released.push(what.to_owned()));
    }

    /// Whether a request that contains the given text was received.
    fn has_request(&self, text: &str) -> bool {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.contains(text))
    }

    /// The status and the body of the response to the given request.
    async fn respond(&self, path: &str, body: &str) -> (&'static str, JsonValue) {
        let forbidden = (
            "403 Forbidden",
            json!({ "errcode": "M_FORBIDDEN", "error": "Forbidden" }),
        );

        if path == "/_matrix/client/versions" {
            ("200 OK", json!({ "versions": ["v1.11"] }))
        } else if path.ends_with("/user_directory/search") {
            let body = serde_json::from_str::<JsonValue>(body).unwrap();
            let search_term = body["search_term"].as_str().unwrap();
            self.wait_for_release(search_term).await;

            if self.search_fails.load(Ordering::Relaxed) {
                return forbidden;
            }

            let results: Vec<_> = DIRECTORY
                .into_iter()
                .filter(|(user_id, _)| user_id.contains(search_term))
                .map(|(user_id, name)| json!({ "user_id": user_id, "display_name": name }))
                .collect();
            ("200 OK", json!({ "limited": false, "results": results }))
        } else if path.ends_with("/createRoom") {
            self.wait_for_release(CREATE_ROOM).await;
            forbidden
        } else {
            (
                "404 Not Found",
                json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }),
            )
        }
    }

    async fn wait_for_release(&self, what: &str) {
        self.released
            .subscribe()
            .wait_for(|released| released.iter().any(|r| r == what))
            .await
            .unwrap();
    }

    /// Start to serve, and return the URL of the homeserver.
    async fn serve(self: Arc<Self>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let homeserver = self.clone();
                tokio::spawn(async move {
                    let Some((path, body)) = read_request(&mut stream).await else {
                        return;
                    };
                    homeserver
                        .requests
                        .lock()
                        .unwrap()
                        .push(format!("{path} {body}"));

                    let (status, body) = homeserver.respond(&path, &body).await;
                    let body = body.to_string();
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        url
    }
}

/// Read an HTTP request, and return its decoded path without the query, and
/// its body.
async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut request = Vec::new();
    loop {
        let mut buf = [0; 4096];
        let n = stream.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        request.extend_from_slice(&buf[..n]);

        let Some(head_len) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&request[..head_len]);
        let body_len = head
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map_or(0, |len| len.trim().parse::<usize>().unwrap());
        let body = &request[head_len + 4..];
        if body.len() < body_len {
            continue;
        }

        let path = head.split_whitespace().nth(1)?.split('?').next()?;
        return Some((
            path.replace("%40", "@").replace("%3A", ":"),
            String::from_utf8_lossy(body).into_owned(),
        ));
    }
}

/// A session on a homeserver without rooms.
async fn session() -> (Session, Arc<Homeserver>) {
    // The app does this at startup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let homeserver = Arc::new(Homeserver {
        requests: Mutex::default(),
        released: watch::Sender::default(),
        search_fails: AtomicBool::default(),
    });

    let homeserver_clone = homeserver.clone();
    let client = spawn_tokio!(async move {
        let client = Client::builder()
            .homeserver_url(homeserver_clone.serve().await)
            .build()
            .await
            .unwrap();
        client
            .matrix_auth()
            .restore_session(
                MatrixSession {
                    meta: SessionMeta {
                        user_id: owned_user_id!("@user:matrix.example"),
                        device_id: owned_device_id!("DEVICE"),
                    },
                    tokens: SessionTokens {
                        access_token: "token".to_owned(),
                        refresh_token: None,
                    },
                },
                RoomLoadSettings::default(),
            )
            .await
            .unwrap();
        client
    })
    .await
    .unwrap();

    (Session::with_client_for_tests(client), homeserver)
}

async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < TIMEOUT, "timed out: {what}");
        glib::timeout_future(Duration::from_millis(10)).await;
    }
}

/// A list whose contacts are loaded once they are sent.
fn list_with_late_contacts(
    session: &Session,
) -> (
    DirectChatUserList,
    oneshot::Sender<&'static [MatrixContact]>,
) {
    let (sender, receiver) = oneshot::channel();
    let list =
        DirectChatUserList::with_contacts(session, async { receiver.await.unwrap_or_default() });
    (list, sender)
}

/// Wait until the homeserver has the request to search for the given term.
///
/// A new search term aborts the previous search, whose request might then never
/// be received.
async fn wait_for_search_request(homeserver: &Homeserver, search_term: &str) {
    wait_until("the search is requested", || {
        homeserver.has_request(&format!(r#""search_term":"{search_term}""#))
    })
    .await;
}

/// Search for the given term, until the homeserver has the request.
async fn search(list: &DirectChatUserList, homeserver: &Homeserver, search_term: &str) {
    list.set_search_term(Some(search_term.to_owned()));
    wait_for_search_request(homeserver, search_term).await;
}

fn user(list: &DirectChatUserList, position: u32) -> DirectChatUser {
    list.item(position).and_downcast().unwrap()
}

/// The IDs and the names of the users in the list.
fn users(list: &DirectChatUserList) -> Vec<(String, String)> {
    (0..list.n_items())
        .map(|position| {
            let user = user(list, position);
            (user.user_id().to_string(), user.display_name())
        })
        .collect()
}

/// What [`users`] returns for the given IDs and names.
fn expected<const N: usize>(users: [(&str, &str); N]) -> Vec<(String, String)> {
    users
        .into_iter()
        .map(|(user_id, name)| (user_id.to_owned(), name.to_owned()))
        .collect()
}

#[gtk::test]
async fn a_user_has_the_name_they_were_found_with() {
    let (session, _homeserver) = session().await;
    let user_id = || owned_user_id!("@ada:matrix.example");

    let user = DirectChatUser::new(&session, user_id(), Some("Ada Lovelace"), None);
    assert_eq!(user.display_name(), "Ada Lovelace");
    assert!(user.has_display_name());

    let user = DirectChatUser::new(&session, user_id(), None, None);
    assert_eq!(user.display_name(), "ada");
    assert!(!user.has_display_name());
}

#[gtk::test]
async fn contacts_do_not_depend_on_the_server() {
    let (session, homeserver) = session().await;
    homeserver.search_fails.store(true, Ordering::Relaxed);
    let (list, contacts) = list_with_late_contacts(&session);
    let ada = expected([(ADA, "Ada Lovelace")]);

    // The contacts are not there when the search starts.
    search(&list, &homeserver, "ada").await;
    assert_eq!(list.loading_state(), LoadingState::Loading);
    assert_eq!(list.n_items(), 0);

    contacts.send(&CONTACTS).unwrap();
    wait_until("the contact is listed", || list.n_items() > 0).await;
    assert_eq!(list.loading_state(), LoadingState::Ready);
    assert_eq!(users(&list), ada);

    // The state is always notified when the server has answered.
    let answered = Rc::new(Cell::new(false));
    list.connect_loading_state_notify(clone!(
        #[strong]
        answered,
        move |_| answered.set(true)
    ));
    homeserver.release("ada");
    wait_until("the server answered", || answered.get()).await;
    assert_eq!(list.loading_state(), LoadingState::Ready);
    assert_eq!(users(&list), ada);
}

#[gtk::test]
async fn without_a_matching_contact_only_the_server_counts() {
    let (session, homeserver) = session().await;
    let list = DirectChatUserList::with_contacts(&session, async { CONTACTS.as_slice() });
    assert_eq!(list.loading_state(), LoadingState::Initial);

    search(&list, &homeserver, "grace").await;
    assert_eq!(list.loading_state(), LoadingState::Loading);
    homeserver.release("grace");
    wait_until("the server answered", || {
        list.loading_state() != LoadingState::Loading
    })
    .await;
    assert_eq!(list.loading_state(), LoadingState::Ready);
    assert_eq!(users(&list), expected([(GRACE, "Grace Hopper")]));

    // The results for the previous term are not kept for the new one.
    homeserver.search_fails.store(true, Ordering::Relaxed);
    search(&list, &homeserver, "grac").await;
    assert_eq!(list.loading_state(), LoadingState::Loading);
    assert_eq!(list.n_items(), 0);

    homeserver.release("grac");
    wait_until("the server answered", || {
        list.loading_state() != LoadingState::Loading
    })
    .await;
    assert_eq!(list.loading_state(), LoadingState::Error);
    assert_eq!(list.n_items(), 0);
}

#[gtk::test]
async fn the_server_does_not_replace_the_contacts() {
    let (session, homeserver) = session().await;
    let list = DirectChatUserList::with_contacts(&session, async { CONTACTS.as_slice() });
    let changes = Rc::new(RefCell::new(Vec::new()));
    list.connect_items_changed(clone!(
        #[strong]
        changes,
        move |_, position, removed, added| changes.borrow_mut().push((position, removed, added))
    ));

    search(&list, &homeserver, "ada").await;
    assert_eq!(changes.take(), [(0, 0, 1)]);
    let contact = user(&list, 0);

    homeserver.release("ada");
    wait_until("the server answered", || list.n_items() > 1).await;
    assert_eq!(changes.take(), [(1, 0, 1)]);
    assert_eq!(user(&list, 0), contact);
    assert_eq!(
        users(&list),
        expected([(ADA, "Ada Lovelace"), (ADAM, "Adam Smith")])
    );

    // The server's results go, the contact stays.
    search(&list, &homeserver, "ad").await;
    assert_eq!(changes.take(), [(1, 1, 0)]);
    assert_eq!(user(&list, 0), contact);
}

/// A dialog that presents the given list.
fn dialog(list: &DirectChatUserList) -> CreateDirectChatDialog {
    adw::init().unwrap();
    for resources in [
        "data/resources/resources.gresource",
        "src/ui-resources.gresource",
    ] {
        let resources = gtk::gio::Resource::load(format!("{BUILD_DIR}/{resources}"))
            .expect("resources should be built");
        gtk::gio::resources_register(&resources);
    }

    let dialog = glib::Object::new::<CreateDirectChatDialog>();
    dialog.imp().bind_user_list(list);
    dialog
}

/// The visible page of the dialog.
fn page(dialog: &CreateDirectChatDialog) -> String {
    dialog.imp().stack.visible_child_name().unwrap().into()
}

/// Whether the dialog says that the chat could not be created.
fn shows_creation_error(dialog: &CreateDirectChatDialog) -> bool {
    page(dialog) == "error"
        && dialog.imp().error_page.description().as_deref()
            == Some("Could not create a new Direct Chat")
}

/// Pick the first user, until the homeserver is asked to create the chat.
async fn pick_first_user(dialog: &CreateDirectChatDialog, homeserver: &Homeserver) {
    let list_box = &dialog.imp().list_box;
    let row = list_box.row_at_index(0).unwrap();
    list_box.emit_by_name::<()>("row-activated", &[&row]);
    wait_until("the chat is being created", || {
        homeserver.has_request("/createRoom")
    })
    .await;
}

#[gtk::test]
async fn nothing_is_requested_for_a_contact_before_they_are_picked() {
    let (session, homeserver) = session().await;
    let list = DirectChatUserList::with_contacts(&session, async { CONTACTS.as_slice() });
    let dialog = dialog(&list);
    let search_entry = &dialog.imp().search_entry;

    search_entry.set_text("lovelace");
    wait_until("the contact is presented", || page(&dialog) == "results").await;
    // The contact is presented without waiting for this request.
    wait_for_search_request(&homeserver, "lovelace").await;
    homeserver.release("lovelace");

    // The profile of the user whose ID is typed is requested, after anything that
    // was requested for the contact.
    let typed = "@someone:matrix.example";
    search_entry.set_text(typed);
    homeserver.release(typed);
    wait_until("the profile of the typed ID is requested", || {
        homeserver.has_request(&format!("/profile/{typed}"))
    })
    .await;
    assert!(!homeserver.has_request(ADA));

    search_entry.set_text("lovelace");
    wait_until("the contact is listed", || {
        users(&list) == expected([(ADA, "Ada Lovelace")])
    })
    .await;
    pick_first_user(&dialog, &homeserver).await;
    assert!(homeserver.has_request(ADA));
}

#[gtk::test]
async fn late_results_do_not_hide_the_creation_of_a_chat() {
    let (session, homeserver) = session().await;
    let list = DirectChatUserList::with_contacts(&session, async { CONTACTS.as_slice() });
    let dialog = dialog(&list);
    let search_entry = &dialog.imp().search_entry;
    assert_eq!(page(&dialog), "no-search-term");

    search_entry.set_text("ada");
    wait_until("the contact is presented", || page(&dialog) == "results").await;
    pick_first_user(&dialog, &homeserver).await;
    assert_eq!(page(&dialog), "loading");

    homeserver.release("ada");
    wait_until("the server answered", || list.n_items() > 1).await;
    assert_eq!(page(&dialog), "loading");

    homeserver.release(CREATE_ROOM);
    wait_until("the creation failed", || page(&dialog) != "loading").await;
    assert!(shows_creation_error(&dialog));
    assert!(search_entry.is_sensitive());

    // Same contact as before, for a new search term.
    search_entry.set_text("ad");
    wait_until("the new search is presented", || page(&dialog) == "results").await;
}

#[gtk::test]
async fn late_results_do_not_hide_that_the_creation_failed() {
    // The server's results are late.
    let (session, homeserver) = session().await;
    homeserver.release(CREATE_ROOM);
    let list = DirectChatUserList::with_contacts(&session, async { CONTACTS.as_slice() });
    let dialog_1 = dialog(&list);

    dialog_1.imp().search_entry.set_text("ada");
    wait_until("the contact is presented", || page(&dialog_1) == "results").await;
    pick_first_user(&dialog_1, &homeserver).await;
    wait_until("the creation failed", || shows_creation_error(&dialog_1)).await;

    homeserver.release("ada");
    wait_until("the server answered", || list.n_items() > 1).await;
    assert!(shows_creation_error(&dialog_1));

    // The contacts are late.
    let (list, contacts) = list_with_late_contacts(&session);
    let dialog_2 = dialog(&list);

    dialog_2.imp().search_entry.set_text("ada");
    wait_until("the results are presented", || page(&dialog_2) == "results").await;
    pick_first_user(&dialog_2, &homeserver).await;
    wait_until("the creation failed", || shows_creation_error(&dialog_2)).await;

    contacts.send(&CONTACTS).unwrap();
    wait_until("the contact is listed", || {
        user(&list, 0).display_name() == "Ada Lovelace"
    })
    .await;
    assert!(shows_creation_error(&dialog_2));

    // Without a search term, the error goes too.
    dialog_2.imp().search_entry.set_text("");
    wait_until("the search is left", || page(&dialog_2) == "no-search-term").await;
}
