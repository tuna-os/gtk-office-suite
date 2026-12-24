use adw::{prelude::*, subclass::prelude::*};
use gtk::{glib, glib::clone};

use crate::{
    components::Avatar,
    hand_off::{can_share_in, matches_search, newest_first},
    prelude::*,
    session::{Member, Permissions, Room, RoomAliases, Session},
    utils::ExpressionListModel,
};

mod imp {
    use std::{cell::RefCell, sync::LazyLock};

    use glib::subclass::{InitializingObject, Signal};

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/share_room_dialog.ui")]
    pub struct ShareRoomDialog {
        #[template_child]
        file_name: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) list_view: TemplateChild<gtk::ListView>,
        /// All the rooms, refreshed when what we show, filter or sort by
        /// changes.
        watched_rooms: ExpressionListModel,
        /// The rooms where the file can be shared.
        shareable_rooms: gtk::FilterListModel,
        /// The rooms that match the search, the most recent first.
        pub(super) found_rooms: gtk::FilterListModel,
        search_filter: gtk::CustomFilter,
        search: RefCell<glib::GString>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ShareRoomDialog {
        const NAME: &'static str = "ShareRoomDialog";
        type Type = super::ShareRoomDialog;
        type ParentType = adw::Dialog;

        fn class_init(klass: &mut Self::Class) {
            Avatar::ensure_type();
            Room::ensure_type();

            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ShareRoomDialog {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    Signal::builder("room-chosen")
                        .param_types([Room::static_type()])
                        .build(),
                ]
            });
            SIGNALS.as_ref()
        }

        fn constructed(&self) {
            self.parent_constructed();

            self.watched_rooms.set_expressions(vec![
                Room::this_expression("category").upcast(),
                Room::this_expression("is-tombstoned").upcast(),
                Room::this_expression("own-member")
                    .chain_property::<Member>("membership")
                    .upcast(),
                Room::this_expression("permissions")
                    .chain_property::<Permissions>("can-send-message")
                    .upcast(),
                Room::this_expression("latest-activity").upcast(),
                Room::this_expression("display-name").upcast(),
                Room::this_expression("aliases")
                    .chain_property::<RoomAliases>("alias-string")
                    .upcast(),
            ]);

            self.shareable_rooms
                .set_filter(Some(&gtk::CustomFilter::new(|item| {
                    let room = room(item);
                    can_share_in(
                        room.category(),
                        room.is_joined(),
                        room.is_tombstoned(),
                        room.permissions().can_send_message(),
                    )
                })));
            self.shareable_rooms.set_model(Some(&self.watched_rooms));

            let sorted_rooms = gtk::SortListModel::new(
                Some(self.shareable_rooms.clone()),
                Some(gtk::CustomSorter::new(|a, b| {
                    newest_first(room(a).latest_activity(), room(b).latest_activity()).into()
                })),
            );

            self.search_filter.set_filter_func(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                false,
                move |item| {
                    let room = room(item);
                    matches_search(
                        &room.display_name(),
                        room.aliases().alias_string().as_deref(),
                        &imp.search.borrow(),
                    )
                }
            ));
            self.found_rooms.set_filter(Some(&self.search_filter));
            self.found_rooms.set_model(Some(&sorted_rooms));
            self.found_rooms.connect_items_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _, _, _| {
                    imp.update_visible_page();
                }
            ));
            // No room is selected: it would look like the one that Enter chooses in the
            // search entry, which is always the first.
            self.list_view
                .set_model(Some(&gtk::NoSelection::new(Some(self.found_rooms.clone()))));

            self.update_visible_page();
        }
    }

    impl WidgetImpl for ShareRoomDialog {
        fn unroot(&self) {
            self.parent_unroot();

            // The list of rooms outlives this dialog, and would keep the model alive. This
            // is after the closing animation, which still shows the rooms.
            self.watched_rooms.set_model(None::<gtk::gio::ListModel>);
        }
    }

    impl AdwDialogImpl for ShareRoomDialog {}

    #[gtk::template_callbacks]
    impl ShareRoomDialog {
        /// Set the session and the name of the file to share.
        pub(super) fn init(&self, session: &Session, file_name: &str) {
            self.file_name.set_label(file_name);
            self.file_name.set_tooltip_text(Some(file_name));
            self.watched_rooms.set_model(Some(session.room_list()));
        }

        /// Show the rooms, or why there are none.
        fn update_visible_page(&self) {
            let page = if self.found_rooms.n_items() > 0 {
                "rooms"
            } else if self.shareable_rooms.n_items() > 0 {
                "no-results"
            } else {
                "no-rooms"
            };
            self.stack.set_visible_child_name(page);
        }

        /// Update the rooms for the text in the search entry.
        #[template_callback]
        fn search_changed(&self) {
            self.search.replace(self.search_entry.text());
            self.search_filter.changed(gtk::FilterChange::Different);

            if self.found_rooms.n_items() > 0 {
                // Show the room that Enter chooses.
                self.list_view
                    .scroll_to(0, gtk::ListScrollFlags::NONE, None);
            }
        }

        /// Choose the first room in the list.
        #[template_callback]
        fn choose_first_room(&self) {
            self.choose_room(0);
        }

        /// Choose the room at the given position in the list.
        #[template_callback]
        fn choose_room(&self, position: u32) {
            let Some(room) = self.found_rooms.item(position).and_downcast::<Room>() else {
                return;
            };

            let obj = self.obj();
            obj.close();
            obj.emit_by_name::<()>("room-chosen", &[&room]);
        }

        /// Close this dialog without choosing a room.
        #[template_callback]
        fn cancel(&self) {
            self.obj().close();
        }
    }

    /// The given item of the list of rooms.
    fn room(item: &glib::Object) -> &Room {
        item.downcast_ref().expect("items should be rooms")
    }
}

glib::wrapper! {
    /// Dialog to choose the room where a file is shared.
    ///
    /// It sends nothing: it only says which room was chosen.
    pub struct ShareRoomDialog(ObjectSubclass<imp::ShareRoomDialog>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

impl ShareRoomDialog {
    /// Construct a dialog to choose one of the rooms of the given session for
    /// the file with the given name.
    pub(crate) fn new(session: &Session, file_name: &str) -> Self {
        let obj = glib::Object::new::<Self>();
        obj.imp().init(session, file_name);
        obj
    }

    /// Connect to the signal emitted when a room was chosen, after the dialog
    /// was closed.
    pub(crate) fn connect_room_chosen<F: Fn(&Self, &Room) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "room-chosen",
            true,
            glib::closure_local!(|obj: Self, room: Room| {
                f(&obj, &room);
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use gtk::gio;
    use matrix_sdk::{
        Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
        config::SyncSettings, store::RoomLoadSettings,
    };
    use ruma::{owned_device_id, owned_user_id};
    use serde_json::{Value as JsonValue, json};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;
    use crate::{config::tests::BUILD_DIR, spawn_tokio};

    const OWN_USER: &str = "@user:matrix.example";
    const ALICE: &str = "@alice:matrix.example";

    /// The state of a joined room, private unless `extra` says otherwise.
    fn joined_room(name: &str, room_type: Option<&str>, extra: &[(&str, JsonValue)]) -> JsonValue {
        let mut state = vec![
            (
                "m.room.create",
                "",
                json!({ "room_version": "10", "type": room_type }),
            ),
            ("m.room.member", OWN_USER, json!({ "membership": "join" })),
            ("m.room.member", ALICE, json!({ "membership": "join" })),
            ("m.room.name", "", json!({ "name": name })),
            ("m.room.join_rules", "", json!({ "join_rule": "invite" })),
        ];
        state.extend(
            extra
                .iter()
                .map(|(kind, content)| (*kind, "", content.clone())),
        );

        let events = state
            .into_iter()
            .enumerate()
            .map(|(i, (kind, state_key, content))| {
                json!({
                    "event_id": format!("$state{i}"),
                    "origin_server_ts": 1,
                    "sender": ALICE,
                    "type": kind,
                    "state_key": state_key,
                    "content": content,
                })
            })
            .collect::<Vec<_>>();
        json!({ "state": { "events": events }, "timeline": { "events": [] } })
    }

    fn sync_response() -> JsonValue {
        json!({
            "next_batch": "1",
            "rooms": { "join": {
                "!older:matrix.example": joined_room("Older", None, &[]),
                "!newer:matrix.example": joined_room("Newer", None, &[(
                    "m.room.canonical_alias",
                    json!({ "alias": "#budget:matrix.example" }),
                )]),
                "!space:matrix.example": joined_room("Space", Some("m.space"), &[]),
                "!upgraded:matrix.example": joined_room("Upgraded", None, &[(
                    "m.room.tombstone",
                    json!({ "body": "", "replacement_room": "!next:matrix.example" }),
                )]),
                "!muted:matrix.example": joined_room("Muted", None, &[(
                    "m.room.power_levels",
                    json!({ "events_default": 50 }),
                )]),
            }},
        })
    }

    /// Serve a homeserver that only knows the rooms above, and return its URL.
    async fn serve() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                        if stream.read_buf(&mut request).await.unwrap_or_default() == 0 {
                            return;
                        }
                    }

                    let request = String::from_utf8_lossy(&request);
                    let (status, body) = if request.contains("/client/versions") {
                        (200, json!({ "versions": ["v1.11"] }))
                    } else if request.contains("/v3/sync") {
                        (200, sync_response())
                    } else {
                        (404, json!({ "errcode": "M_NOT_FOUND", "error": "" }))
                    };
                    let body = body.to_string();
                    let response = format!(
                        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });

        url
    }

    /// A session with the rooms above.
    async fn load_session() -> Session {
        // The app does this at startup.
        let _ = rustls::crypto::ring::default_provider().install_default();
        adw::init().unwrap();
        for resources in [
            "data/resources/resources.gresource",
            "src/ui-resources.gresource",
        ] {
            let resources = gio::Resource::load(format!("{BUILD_DIR}/{resources}"))
                .expect("resources should be built");
            gio::resources_register(&resources);
        }

        let (client, rooms) = spawn_tokio!(async move {
            let client = Client::builder()
                .homeserver_url(serve().await)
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
            let response = client.sync_once(SyncSettings::default()).await.unwrap();
            (client, response.rooms)
        })
        .await
        .unwrap();

        let session = Session::with_client_for_tests(client);
        session.room_list().handle_room_updates(rooms);
        for (activity, id) in [(1, "!older:matrix.example"), (2, "!newer:matrix.example")] {
            let room = session.room_list().get(id.try_into().unwrap()).unwrap();
            room.set_latest_activity_for_tests(activity);
        }
        session
    }

    async fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "timed out: {what}"
            );
            glib::timeout_future(Duration::from_millis(10)).await;
        }
    }

    /// The names of the rooms that the dialog lists.
    fn listed(dialog: &ShareRoomDialog) -> Vec<String> {
        dialog
            .imp()
            .found_rooms
            .iter::<glib::Object>()
            .map(|item| item.unwrap().downcast::<Room>().unwrap().display_name())
            .collect()
    }

    fn visible_page(dialog: &ShareRoomDialog) -> Option<glib::GString> {
        dialog.imp().stack.visible_child_name()
    }

    /// Open the dialog, and return it with the rooms that were chosen in it.
    async fn open(
        session: &Session,
        parent: &adw::Window,
    ) -> (ShareRoomDialog, Rc<RefCell<Vec<String>>>) {
        let dialog = ShareRoomDialog::new(session, "report.pdf");
        let chosen = Rc::new(RefCell::new(Vec::new()));
        dialog.connect_room_chosen(clone!(
            #[strong]
            chosen,
            move |_, room| chosen.borrow_mut().push(room.display_name())
        ));
        dialog.present(Some(parent));

        wait_until("the rooms are listed", || {
            listed(&dialog) == ["Newer", "Older"]
        })
        .await;
        // The dialog moves the focus once it is mapped.
        wait_until("the search entry has the focus", || {
            dialog
                .focus()
                .is_some_and(|focus| focus.is_ancestor(&*dialog.imp().search_entry))
        })
        .await;
        (dialog, chosen)
    }

    #[gtk::test]
    async fn a_room_is_searched_and_chosen() {
        let session = load_session().await;
        let parent = adw::Window::new();
        parent.present();

        let (dialog, chosen) = open(&session, &parent).await;
        assert_eq!(visible_page(&dialog).as_deref(), Some("rooms"));
        let search_entry = dialog.imp().search_entry.get();
        // No room looks chosen before one is.
        let list_model = dialog.imp().list_view.model().unwrap();
        assert!(list_model.selection().is_empty());

        // Enter with no match does nothing.
        search_entry.set_text("nothing like this");
        assert_eq!(visible_page(&dialog).as_deref(), Some("no-results"));
        search_entry.emit_activate();
        assert!(chosen.borrow().is_empty());

        search_entry.set_text("#BUDGET");
        assert_eq!(listed(&dialog), ["Newer"]);

        // Enter takes the first result, without waiting for the list to settle.
        search_entry.set_text("old");
        search_entry.emit_activate();
        assert_eq!(*chosen.borrow(), ["Older"]);

        // Escape chooses nothing.
        let (dialog, chosen) = open(&session, &parent).await;
        let closed = Rc::new(RefCell::new(false));
        dialog.connect_closed(clone!(
            #[strong]
            closed,
            move |_| {
                closed.replace(true);
            }
        ));
        dialog.imp().search_entry.emit_stop_search();
        assert!(*closed.borrow());
        assert!(chosen.borrow().is_empty());

        // The list of rooms does not keep a closed dialog alive.
        let weak_dialog = dialog.downgrade();
        drop(dialog);
        wait_until("the dialog is dropped", || weak_dialog.upgrade().is_none()).await;
        parent.close();
    }

    #[gtk::test]
    fn an_account_without_rooms_says_so() {
        adw::init().unwrap();
        let session = Session::new_for_tests();
        let resources = gio::Resource::load(format!("{BUILD_DIR}/src/ui-resources.gresource"))
            .expect("resources should be built");
        gio::resources_register(&resources);

        let dialog = ShareRoomDialog::new(&session, "report.pdf");
        assert_eq!(visible_page(&dialog).as_deref(), Some("no-rooms"));
    }
}
