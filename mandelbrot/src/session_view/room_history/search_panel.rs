use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone, pango};
use tracing::error;

use super::RoomHistory;
use crate::{
    prelude::*,
    session::{
        MessageSearch, Room, SearchHit, SearchStatus, SearchView, format_local_time,
        is_search_query,
    },
    spawn, spawn_tokio,
};

mod imp {
    use std::cell::{Cell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/search_panel.ui")]
    #[properties(wrapper_type = super::SearchPanel)]
    pub struct SearchPanel {
        #[template_child]
        pub(super) entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) more_button: TemplateChild<gtk::Button>,
        /// The ancestor room history of this panel.
        #[property(get, set = Self::set_room_history, nullable)]
        room_history: glib::WeakRef<RoomHistory>,
        /// The room that is searched, `None` while the panel is closed.
        pub(super) room: RefCell<Option<Room>>,
        /// The messages of the rows of the list.
        pub(super) hits: RefCell<Vec<SearchHit>>,
        /// The current search, `None` while a page of it is loading.
        pub(super) search: RefCell<Option<MessageSearch>>,
        /// The number of the current search, to ignore late replies to the
        /// previous ones.
        generation: Cell<u64>,
        pub(super) status: Cell<SearchStatus>,
    }

    impl std::fmt::Debug for SearchPanel {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SearchPanel").finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SearchPanel {
        const NAME: &'static str = "RoomHistorySearchPanel";
        type Type = super::SearchPanel;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);

            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for SearchPanel {}

    impl WidgetImpl for SearchPanel {}
    impl BinImpl for SearchPanel {}

    #[gtk::template_callbacks]
    impl SearchPanel {
        /// Set the ancestor room history of this panel.
        fn set_room_history(&self, room_history: Option<&RoomHistory>) {
            self.room_history.set(room_history);
        }

        /// Set the room that is searched. Changing it clears the search.
        pub(super) fn set_room(&self, room: Option<Room>) {
            if *self.room.borrow() == room {
                return;
            }

            self.room.replace(room);
            self.entry.set_text("");
            self.search();
        }

        #[template_callback]
        fn search_changed(&self) {
            self.search();
        }

        /// Start to search the text of the entry.
        pub(super) fn search(&self) {
            self.generation.set(self.generation.get() + 1);
            self.status.set(SearchStatus::Done);
            self.hits.borrow_mut().clear();
            self.list.remove_all();

            let search = self.room.borrow().as_ref().and_then(|room| {
                MessageSearch::new(room.matrix_room().clone(), &self.entry.text())
            });
            self.search.replace(search);

            self.load_more();
        }

        /// Load the next results of the current search.
        #[template_callback]
        pub(super) fn load_more(&self) {
            let Some(mut search) = self.search.take() else {
                self.update_view();
                return;
            };
            if !search.has_more() {
                self.search.replace(Some(search));
                return;
            }

            self.status.set(SearchStatus::Searching);
            self.update_view();

            let generation = self.generation.get();
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let (search, page) = spawn_tokio!(async move {
                        let page = search.next_page().await;
                        (search, page)
                    })
                    .await
                    .expect("task was not aborted");

                    // Another query or room was chosen in the meantime.
                    if imp.generation.get() != generation {
                        return;
                    }

                    match page {
                        Ok(hits) => {
                            imp.status.set(SearchStatus::Done);
                            imp.add_hits(hits);
                        }
                        Err(error) => {
                            error!("Could not search messages: {error}");
                            imp.status.set(SearchStatus::Failed);
                        }
                    }
                    imp.search.replace(Some(search));
                    imp.update_view();
                }
            ));
        }

        /// Add rows for the given messages, newest first.
        ///
        /// The index places an edited message at the time of its edit, but the
        /// row shows the time of the message, so the rows are sorted by that.
        fn add_hits(&self, hits: Vec<SearchHit>) {
            let Some(room) = self.room.borrow().clone() else {
                return;
            };
            let members = room.get_or_create_members();

            for hit in hits {
                let sender = members.get_or_create(hit.sender.clone());
                let row = result_row(&sender.display_name(), &hit);
                let mut hits = self.hits.borrow_mut();
                let position = hits.partition_point(|other| other.timestamp >= hit.timestamp);
                hits.insert(position, hit);
                drop(hits);
                self.list
                    .insert(&row, position.try_into().unwrap_or(i32::MAX));
            }
        }

        /// Update the visible page for the current state.
        fn update_view(&self) {
            let view = SearchView::new(
                self.room.borrow().is_some() && is_search_query(&self.entry.text()),
                self.status.get(),
                !self.hits.borrow().is_empty(),
            );
            self.stack.set_visible_child_name(view.page_name());
            self.more_button
                .set_label(&if self.status.get() == SearchStatus::Failed {
                    gettext("Try Again")
                } else {
                    gettext("Load More")
                });
            self.more_button.set_visible(
                self.search
                    .borrow()
                    .as_ref()
                    .is_some_and(MessageSearch::has_more),
            );
        }

        #[template_callback]
        fn edge_reached(&self, position: gtk::PositionType) {
            // A failed loading changes the layout, which must not start it
            // again.
            if position == gtk::PositionType::Bottom && self.status.get() != SearchStatus::Failed {
                self.load_more();
            }
        }

        /// Show the message of the given row in the history of the room.
        #[template_callback]
        pub(super) fn show_result(&self, row: &gtk::ListBoxRow) {
            let hit = usize::try_from(row.index())
                .ok()
                .and_then(|index| self.hits.borrow().get(index).cloned());

            if let Some(hit) = hit
                && let Some(room_history) = self.room_history.upgrade()
            {
                room_history.imp().show_search_result(&hit);
            }
        }

        #[template_callback]
        fn close(&self) {
            if self
                .obj()
                .activate_action("room-history.close-search", None)
                .is_err()
            {
                error!("Could not activate `room-history.close-search` action");
            }
        }
    }

    /// The row presenting a message that was found.
    fn result_row(sender_name: &str, hit: &SearchHit) -> gtk::ListBoxRow {
        let sender = gtk::Label::builder()
            .label(sender_name)
            .ellipsize(pango::EllipsizeMode::End)
            .hexpand(true)
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let time = gtk::Label::builder()
            .label(format_time(hit))
            .css_classes(["caption", "dim-label"])
            .build();
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.append(&sender);
        header.append(&time);

        let snippet = hit
            .snippet
            .clone()
            // Translators: This replaces the text of a message that has a
            // spoiler.
            .unwrap_or_else(|| gettext("Spoiler"));
        let snippet = gtk::Label::builder()
            .label(snippet)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .lines(3)
            .ellipsize(pango::EllipsizeMode::End)
            .xalign(0.0)
            .build();

        let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
        content.append(&header);
        content.append(&snippet);

        gtk::ListBoxRow::builder().child(&content).build()
    }

    /// The date and time of the given message.
    fn format_time(hit: &SearchHit) -> String {
        let Some(time) = hit.timestamp.to_system_time() else {
            return String::new();
        };
        let date = glib::DateTime::from_unix_local(hit.timestamp.as_secs().into())
            .and_then(|datetime| datetime.format("%x"))
            .map(String::from)
            .unwrap_or_default();

        format!("{date} {}", format_local_time(time))
    }
}

glib::wrapper! {
    /// A panel to search the messages of a room.
    pub struct SearchPanel(ObjectSubclass<imp::SearchPanel>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SearchPanel {
    /// The room that is searched, `None` while the panel is closed.
    pub(super) fn room(&self) -> Option<Room> {
        self.imp().room.borrow().clone()
    }

    /// Set the room that is searched.
    pub(super) fn set_room(&self, room: Option<Room>) {
        self.imp().set_room(room);
    }

    /// Focus the search field.
    pub(super) fn focus_entry(&self) {
        self.imp().entry.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use gtk::gio;
    use matrix_sdk_ui::timeline::TimelineEventItemId;
    use ruma::{EventId, event_id, room_id};
    use serde_json::json;

    use super::*;
    use crate::{
        config::tests::BUILD_DIR,
        session::{
            Session, Timeline,
            pinned_events_tests::{Server, session_and_room, sync, wait_until},
        },
        session_view::room_history::thread_panel::ThreadPanel,
        utils::LoadingState,
    };

    /// A room history showing a room that received messages, and another room
    /// that received one.
    async fn history_with_messages() -> (Server, Session, RoomHistory) {
        adw::init().unwrap();
        for resources in [
            "data/resources/resources.gresource",
            "src/ui-resources.gresource",
        ] {
            let resources = gio::Resource::load(format!("{BUILD_DIR}/{resources}"))
                .expect("resources should be built");
            gio::resources_register(&resources);
        }

        let server = Server::default();
        let (session, room) = session_and_room(&server).await;
        let client = session.client();

        let text = |body: &str| json!({ "msgtype": "m.text", "body": body });
        server.receive_event("$noon", &text("the xylophonist arrives at noon"));
        server.receive_event("$unrelated", &text("something else"));
        server.receive_event("$first-draft", &text("a tuba"));
        server.receive_event("$greek", &text("ΟΔΟΣ closed"));
        server.receive_event("$turkish", &text("İstanbul trip"));
        server.receive_event("$plural", &text("two meetings"));
        server.receive_event("$operators", &text("not to be, and in or out"));
        server.receive_event(
            "$edit",
            &json!({
                "msgtype": "m.text",
                "body": "* an oboe",
                "m.new_content": text("an oboe"),
                "m.relates_to": { "rel_type": "m.replace", "event_id": "$first-draft" },
            }),
        );
        server.receive_event(
            "$thread-reply",
            &json!({
                "msgtype": "m.text",
                "body": "a bassoon in a thread",
                "m.relates_to": { "rel_type": "m.thread", "event_id": "$thread-root" },
            }),
        );
        let updates = sync(&client).await;
        session.room_list().handle_room_updates(updates);

        server.receive_event_of_type(
            "org.matrix.msc3381.poll.start",
            "$thread-poll",
            &json!({
                "org.matrix.msc3381.poll.start": {
                    "question": { "org.matrix.msc1767.text": "a clarinet or a flute?" },
                    "answers": [{ "id": "1", "org.matrix.msc1767.text": "yes" }],
                },
                "m.relates_to": { "rel_type": "m.thread", "event_id": "$thread-root" },
            }),
        );
        let updates = sync(&client).await;
        session.room_list().handle_room_updates(updates);

        server.set_room_id(room_id!("!other:matrix.example"));
        server.receive_event("$elsewhere", &text("another xylophonist"));
        let updates = sync(&client).await;
        session.room_list().handle_room_updates(updates);

        let history = glib::Object::new::<RoomHistory>();
        history.set_timeline(Some(room.live_timeline()));

        (server, session, history)
    }

    /// The IDs of the messages that are listed.
    fn listed(panel: &SearchPanel) -> Vec<String> {
        let hits = panel.imp().hits.borrow();
        hits.iter().map(|hit| hit.event_id.to_string()).collect()
    }

    fn view(panel: &SearchPanel) -> String {
        let stack = &panel.imp().stack;
        stack.visible_child_name().unwrap_or_default().into()
    }

    /// The name of the side panel that is visible, if any.
    fn side_panel(history: &RoomHistory) -> Option<String> {
        let imp = history.imp();
        imp.thread_split_view
            .shows_sidebar()
            .then(|| imp.side_stack.visible_child_name().unwrap().into())
    }

    /// The text of the labels of the row at the given index.
    fn row_text(panel: &SearchPanel, index: i32) -> String {
        let row = panel.imp().list.row_at_index(index).unwrap();
        let content = row.child().unwrap();
        let snippet = content.last_child().and_downcast::<gtk::Label>().unwrap();
        snippet.label().into()
    }

    /// Open the search of the room history, and search the given text until the
    /// expected message is listed. Messages are indexed in the background.
    async fn search_for(history: &RoomHistory, text: &str, expected: &EventId) -> SearchPanel {
        search_for_all(history, text, &[expected.as_str()]).await
    }

    /// Like [`search_for()`], with all the expected messages in order.
    async fn search_for_all(history: &RoomHistory, text: &str, expected: &[&str]) -> SearchPanel {
        let panel = history.imp().search_panel.get();
        if panel.room().is_none() {
            history
                .activate_action("room-history.toggle-search", None)
                .unwrap();
        }
        panel.imp().entry.set_text(text);

        for _ in 0..250 {
            panel.imp().search();
            wait_until("the search is done", || view(&panel) != "searching").await;
            if listed(&panel) == expected {
                return panel;
            }
            glib::timeout_future(std::time::Duration::from_millis(20)).await;
        }
        panic!("{text} found {:?}", listed(&panel));
    }

    fn activate_first_result(panel: &SearchPanel) {
        let row = panel.imp().list.row_at_index(0).unwrap();
        panel.imp().show_result(&row);
    }

    fn contains(timeline: Option<Timeline>, event_id: &EventId) -> bool {
        let key = TimelineEventItemId::EventId(event_id.to_owned());
        timeline.is_some_and(|timeline| timeline.find_event_position(&key).is_some())
    }

    #[gtk::test]
    async fn finds_the_messages_of_the_open_room_and_shows_them() {
        let (_server, session, history) = history_with_messages().await;

        // The other room also has the word.
        let noon = event_id!("$noon");
        let panel = search_for(&history, "Xylophonist!", noon).await;
        assert_eq!(view(&panel), "results");

        activate_first_result(&panel);
        wait_until("the message is in the history", || {
            contains(history.timeline(), noon)
        })
        .await;

        // An edited message is listed as the message that the history shows.
        let draft = event_id!("$first-draft");
        search_for(&history, "oboe", draft).await;
        activate_first_result(&panel);
        assert!(contains(history.timeline(), draft));

        panel.imp().entry.set_text("trombone");
        panel.imp().search();
        wait_until("nothing is found", || view(&panel) == "empty").await;
        panel.imp().entry.set_text("");
        panel.imp().search();
        assert_eq!(view(&panel), "no-query");

        drop(session);
    }

    #[gtk::test]
    async fn a_reply_in_a_thread_is_shown_in_its_thread() {
        let (_server, _session, history) = history_with_messages().await;

        let reply = event_id!("$thread-reply");
        let panel = search_for(&history, "bassoon", reply).await;
        activate_first_result(&panel);

        let thread_panel = history.imp().thread_panel.get();
        wait_until("the thread has the message", || {
            contains(thread_panel.timeline(), reply)
        })
        .await;
        // The panels share the same place, but the search is kept.
        assert_eq!(side_panel(&history), Some("thread".to_owned()));

        // The thread stays when something closes the hidden search.
        history
            .activate_action("room-history.toggle-search", None)
            .unwrap();
        assert_eq!(side_panel(&history), Some("search".to_owned()));
        assert_eq!(panel.imp().entry.text(), "bassoon");
        assert_eq!(listed(&panel), ["$thread-reply"]);

        activate_first_result(&panel);
        history
            .activate_action("room-history.close-search", None)
            .unwrap();
        assert_eq!(side_panel(&history), Some("thread".to_owned()));
        assert_eq!(panel.room(), None);
    }

    #[gtk::test]
    async fn the_search_is_kept_when_another_panel_takes_its_place() {
        let (_server, _session, history) = history_with_messages().await;
        let panel = search_for(&history, "xylophonist", event_id!("$noon")).await;
        let toggle = |action| history.activate_action(action, None).unwrap();

        history.imp().show_thread(event_id!("$thread-root"), false);
        toggle("room-history.toggle-search");
        assert_eq!(side_panel(&history), Some("search".to_owned()));
        assert_eq!(listed(&panel), ["$noon"]);

        toggle("room-history.toggle-pinned");
        toggle("room-history.toggle-search");
        assert_eq!(side_panel(&history), Some("search".to_owned()));
        assert_eq!(listed(&panel), ["$noon"]);

        // Visible, so this closes it.
        toggle("room-history.toggle-search");
        assert_eq!(side_panel(&history), None);
        assert_eq!(panel.room(), None);
    }

    #[gtk::test]
    async fn an_edited_message_is_listed_at_the_time_that_it_shows() {
        let (server, session, history) = history_with_messages().await;
        let text = |body: &str| json!({ "msgtype": "m.text", "body": body });
        server.set_room_id(room_id!("!room:matrix.example"));
        server.receive_event_at("$old", 1000, &text("a harp"));
        server.receive_event_at("$new", 5_000_000, &text("another harp"));
        server.receive_event_at(
            "$old-edit",
            9_000_000,
            &json!({
                "msgtype": "m.text",
                "body": "* a golden harp",
                "m.new_content": text("a golden harp"),
                "m.relates_to": { "rel_type": "m.replace", "event_id": "$old" },
            }),
        );
        let updates = sync(&session.client()).await;
        session.room_list().handle_room_updates(updates);

        let panel = search_for_all(&history, "harp", &["$new", "$old"]).await;

        // The rows are in the same order.
        activate_first_result(&panel);
        assert_eq!(panel.imp().hits.borrow()[0].event_id, event_id!("$new"));
        assert!(row_text(&panel, 0).contains("another harp"));
        assert!(row_text(&panel, 1).contains("a golden harp"));
    }

    #[gtk::test]
    async fn a_spoiler_in_a_media_caption_is_not_shown() {
        let (server, session, history) = history_with_messages().await;
        let image = |caption: &str, html: &str| {
            json!({
                "msgtype": "m.image",
                "url": "mxc://matrix.example/x",
                "filename": "x.png",
                "body": caption,
                "format": "org.matrix.custom.html",
                "formatted_body": html,
            })
        };
        let hidden = "<span data-mx-spoiler>the butler did it</span>";
        server.set_room_id(room_id!("!room:matrix.example"));
        // Captions are not sanitized, so the case of the attribute is kept.
        let upper = hidden.replace("data-mx-spoiler", "DATA-MX-SPOILER");
        server.receive_event_at("$image", 500, &image("the butler did it", &upper));
        server.receive_event_at("$plain", 1000, &image("a suspect", "a suspect"));
        server.receive_event_at(
            "$image-edit",
            3000,
            &json!({
                "msgtype": "m.image",
                "url": "mxc://matrix.example/x",
                "body": "* the butler again",
                "m.new_content": image("the butler again", hidden),
                "m.relates_to": { "rel_type": "m.replace", "event_id": "$plain" },
            }),
        );
        let updates = sync(&session.client()).await;
        session.room_list().handle_room_updates(updates);

        let panel = search_for_all(&history, "butler", &["$plain", "$image"]).await;

        let snippets = panel.imp().hits.borrow();
        assert!(snippets.iter().all(|hit| hit.snippet.is_none()));
    }

    #[gtk::test]
    async fn words_are_found_as_typed_and_by_how_they_start() {
        let (_server, _session, history) = history_with_messages().await;

        search_for(&history, "ΟΔΟΣ", event_id!("$greek")).await;
        search_for(&history, "İstanbul", event_id!("$turkish")).await;
        search_for(&history, "Meet", event_id!("$plural")).await;
        search_for(&history, "NOT TO AND IN OR", event_id!("$operators")).await;
        // Too long to be completed, so it is searched as a whole word.
        let long = "x".repeat(38);
        let panel = search_for(&history, "meetings", event_id!("$plural")).await;
        for text in [long, format!("meetings {}", "x".repeat(60))] {
            panel.imp().entry.set_text(&text);
            panel.imp().search();
            wait_until("nothing is found", || view(&panel) == "empty").await;
        }
    }

    #[gtk::test]
    async fn a_failed_page_of_results_can_be_loaded_again() {
        let (_server, _session, history) = history_with_messages().await;
        let panel = search_for(&history, "xylophonist", event_id!("$noon")).await;

        panel
            .imp()
            .search
            .borrow_mut()
            .as_mut()
            .unwrap()
            .fail_next_page();
        panel.imp().load_more();
        wait_until("the page failed", || {
            panel.imp().status.get() == SearchStatus::Failed
        })
        .await;

        // The results stay, and there is a button to try again.
        assert_eq!(listed(&panel), ["$noon"]);
        assert!(panel.imp().more_button.is_visible());
        assert_eq!(
            panel.imp().more_button.label().as_deref(),
            Some("Try Again")
        );

        panel.imp().more_button.emit_clicked();
        wait_until("the page is loaded", || {
            panel.imp().status.get() == SearchStatus::Done
        })
        .await;
        assert_eq!(listed(&panel), ["$noon"]);
        assert!(!panel.imp().more_button.is_visible());
    }

    #[gtk::test]
    async fn late_results_are_dropped() {
        let (_server, session, history) = history_with_messages().await;
        let panel = search_for(&history, "xylophonist", event_id!("$noon")).await;

        // The first query is still running when the second one starts.
        panel.imp().search();
        panel.imp().entry.set_text("else");
        panel.imp().search();
        wait_until("the second query is done", || view(&panel) == "results").await;
        glib::timeout_future(std::time::Duration::from_millis(500)).await;
        assert_eq!(listed(&panel), ["$unrelated"]);

        // Another room is opened while a query is running.
        panel.imp().search();
        let other = session
            .room_list()
            .get(room_id!("!other:matrix.example"))
            .unwrap();
        history.set_timeline(Some(other.live_timeline()));
        glib::timeout_future(std::time::Duration::from_millis(500)).await;
        assert_eq!(panel.room(), None);
        assert_eq!(listed(&panel), Vec::<String>::new());
        assert_eq!(panel.imp().entry.text(), "");
    }

    #[gtk::test]
    async fn a_poll_in_a_thread_is_found_in_its_thread() {
        let (_server, _session, history) = history_with_messages().await;

        let panel = search_for(&history, "clarinet", event_id!("$thread-poll")).await;

        let thread_root_id = panel.imp().hits.borrow()[0].thread_root_id.clone();
        assert_eq!(thread_root_id.as_deref(), Some(event_id!("$thread-root")));
    }

    #[gtk::test]
    async fn focusing_the_composer_hides_the_search() {
        let (_server, _session, history) = history_with_messages().await;
        let panel = search_for(&history, "xylophonist", event_id!("$noon")).await;

        history.focus_composer(None);

        // In a narrow window, the panel would cover the composer.
        assert_eq!(side_panel(&history), None);
        history
            .activate_action("room-history.toggle-search", None)
            .unwrap();
        assert_eq!(listed(&panel), ["$noon"]);
    }

    /// Wait long enough for requests that are repeated without a pause to
    /// add up.
    async fn requests_after_a_while(server: &Server) -> u32 {
        // The first one waits for a token of a sync.
        wait_until("the thread is requested", || {
            server.relations_requests() > 0
        })
        .await;
        glib::timeout_future(std::time::Duration::from_secs(2)).await;
        server.relations_requests()
    }

    #[gtk::test]
    async fn a_thread_that_cannot_be_loaded_is_not_requested_forever() {
        let (server, _session, history) = history_with_messages().await;
        server.fail_relations();

        history.imp().show_thread(event_id!("$lost-root"), false);
        let thread_panel = history.imp().thread_panel.get();
        thread_panel.show_event(event_id!("$missing").to_owned());

        let requests = requests_after_a_while(&server).await;
        assert!((1..=3).contains(&requests), "{requests} requests");
        assert_eq!(thread_panel.pending_event(), None);
    }

    #[gtk::test]
    async fn a_change_of_layout_does_not_request_a_failed_thread_again() {
        let (server, _session, history) = history_with_messages().await;
        server.fail_relations();
        let thread_panel = ThreadPanel::new();
        let room = history.timeline().unwrap().room();
        let timeline = Timeline::with_thread_root(&room, event_id!("$lost-root"));
        thread_panel.set_timeline(Some(timeline.clone()));
        wait_until("the loading failed", || {
            timeline.state() == LoadingState::Error
        })
        .await;
        let requests = server.relations_requests();

        for _ in 0..5 {
            // As when the spinner is hidden.
            thread_panel.change_layout();
            glib::timeout_future(std::time::Duration::from_millis(100)).await;
        }

        assert_eq!(server.relations_requests(), requests);
    }

    /// Fail to load the thread of the given root, then make the server work
    /// again and ask to try again.
    async fn retry_failed_thread(root: &EventId, has_messages: bool) {
        let (server, _session, history) = history_with_messages().await;
        server.fail_relations();
        history.imp().show_thread(root, false);
        let thread_panel = history.imp().thread_panel.get();
        // A thread with messages is only loaded further if something is
        // looked for, as the panel of this test has no size.
        thread_panel.show_event(event_id!("$missing").to_owned());
        wait_until("the loading failed", || {
            thread_panel
                .timeline()
                .is_some_and(|timeline| timeline.state() == LoadingState::Error)
        })
        .await;
        assert_eq!(!thread_panel.timeline().unwrap().is_empty(), has_messages);

        server.recover_relations();
        thread_panel
            .activate_action("room-history.retry-thread", None)
            .unwrap();

        wait_until("the thread is loaded", || {
            thread_panel.timeline().is_some_and(|timeline| {
                timeline.state() == LoadingState::Ready && timeline.has_reached_start()
            })
        })
        .await;
    }

    #[gtk::test]
    async fn a_failed_thread_with_messages_can_be_tried_again() {
        retry_failed_thread(event_id!("$thread-root"), true).await;
    }

    #[gtk::test]
    async fn a_failed_thread_without_messages_can_be_tried_again() {
        retry_failed_thread(event_id!("$lost-root"), false).await;
    }

    #[gtk::test]
    async fn opening_a_failed_thread_again_loads_it_again() {
        let (server, _session, history) = history_with_messages().await;
        server.fail_relations();
        let root = event_id!("$lost-root");
        history.imp().show_thread(root, false);
        let thread_panel = history.imp().thread_panel.get();
        wait_until("the loading failed", || {
            thread_panel
                .timeline()
                .is_some_and(|timeline| timeline.state() == LoadingState::Error)
        })
        .await;
        let requests = server.relations_requests();

        history.imp().show_thread(root, false);

        wait_until("the thread is requested again", || {
            server.relations_requests() > requests
        })
        .await;
    }

    #[gtk::test]
    async fn a_message_that_is_not_in_the_thread_is_given_up() {
        let (_server, _session, history) = history_with_messages().await;

        history.imp().show_thread(event_id!("$thread-root"), false);
        let thread_panel = history.imp().thread_panel.get();
        thread_panel.show_event(event_id!("$missing").to_owned());

        wait_until("the search for the message ended", || {
            thread_panel.pending_event().is_none()
        })
        .await;
    }
}
