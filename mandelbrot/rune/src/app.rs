//! The window: what is on screen for each state of the engine.

use std::{cell::Cell, collections::HashMap, path::PathBuf, rc::Rc};

use adw::{prelude::*, rune};
use jiff::tz::TimeZone;
use mandelbrot_core::{
    Body, Command, Delivery, Event as EngineEvent, LoginStep, MediaKind, Message, Notice, Older,
    Recovery, RoomSummary, SessionState, Settings, Trust, VerificationStep,
};

use crate::{
    composer::Composer,
    rooms, signin, timeline,
    trust::{self, Sheet},
};

/// What the draft will become.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Writing {
    #[default]
    New,
    /// A reply to the message with this key.
    Reply(String),
    /// A new text for the message with this key.
    Edit(String),
}

/// Whether the open room has older messages to ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum History {
    /// A page of them is on its way.
    Loading,
    More,
    /// The first message of the room is here.
    Start,
}

pub struct Mandelbrot {
    engine: Rc<dyn Fn(Command)>,
    pub(crate) session: SessionState,
    online: bool,
    pub(crate) error: Option<String>,
    pub(crate) homeserver: String,
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) draft: String,
    pub(crate) rooms: Vec<RoomSummary>,
    pub(crate) open: Option<String>,
    pub(crate) messages: Rc<Vec<Message>>,
    pub(crate) time_zone: TimeZone,
    /// Changes when the open room's messages do.
    pub(crate) revision: u64,
    pub(crate) history: History,
    pub(crate) login_step: Option<LoginStep>,
    /// The root of the thread shown instead of the open room's messages.
    pub(crate) thread: Option<String>,
    pub(crate) settings: Settings,
    pub(crate) qr_code: Option<Picture>,
    pub(crate) check_code: String,
    pub(crate) writing: Writing,
    /// The key of the message to be deleted, while asking.
    pub(crate) deleting: Option<String>,
    /// Avatar files, by the address events give.
    pub(crate) avatars: HashMap<String, PathBuf>,
    /// The open room's pictures by message key; `None` while on the way, or
    /// if there is none to be had.
    pub(crate) pictures: HashMap<String, Option<Picture>>,
    saved: Option<PathBuf>,
    at_bottom: bool,
    /// A read receipt is owed for the open room.
    unread: Rc<Cell<bool>>,
    /// Whether the oldest loaded messages are in sight.
    pub(crate) near_start: bool,
    pub(crate) trust: Trust,
    pub(crate) verification: Option<VerificationStep>,
    pub(crate) recovery_key: Option<String>,
    pub(crate) recovery_input: String,
    pub(crate) sheet: Option<Sheet>,
}

impl Mandelbrot {
    pub fn new(engine: impl Fn(Command) + 'static) -> Self {
        Self {
            engine: Rc::new(engine),
            session: SessionState::Restoring,
            online: true,
            error: None,
            homeserver: String::new(),
            username: String::new(),
            password: String::new(),
            draft: String::new(),
            rooms: Vec::new(),
            open: None,
            messages: Rc::default(),
            time_zone: TimeZone::system(),
            revision: 0,
            history: History::Loading,
            near_start: false,
            login_step: None,
            thread: None,
            settings: Settings::default(),
            qr_code: None,
            check_code: String::new(),
            writing: Writing::New,
            deleting: None,
            avatars: HashMap::new(),
            pictures: HashMap::new(),
            saved: None,
            at_bottom: true,
            unread: Rc::default(),
            trust: Trust::default(),
            verification: None,
            recovery_key: None,
            recovery_input: String::new(),
            sheet: None,
        }
    }

    /// Takes in what the engine says.
    pub fn apply(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::Session(session) => {
                if session != SessionState::LoggingIn {
                    self.login_step = None;
                    self.qr_code = None;
                    self.check_code.clear();
                }
                if !matches!(session, SessionState::LoggedIn { .. }) {
                    self.rooms.clear();
                    self.open = None;
                    self.messages = Rc::default();
                    self.avatars.clear();
                    self.pictures.clear();
                    self.writing = Writing::New;
                    self.revision += 1;
                    self.draft.clear();
                    self.trust = Trust::default();
                    self.verification = None;
                    self.recovery_key = None;
                    self.recovery_input.clear();
                    self.sheet = None;
                }
                if matches!(session, SessionState::LoggingIn) {
                    self.error = None;
                }
                self.session = session;
            }
            EngineEvent::Error(error) => self.error = Some(error),
            EngineEvent::Rooms(rooms) => {
                if self
                    .open
                    .as_ref()
                    .is_some_and(|id| rooms.iter().all(|r| r.id != *id))
                {
                    self.open = None;
                    (self.engine)(Command::CloseRoom);
                }
                self.rooms = rooms;
            }
            // A late answer for a room that was left is dropped.
            EngineEvent::Timeline {
                room_id,
                thread,
                messages,
            } => {
                if self.open.as_ref() == Some(&room_id) && thread == self.thread {
                    // Something new at the bottom, with the bottom in sight.
                    let newest = messages.last().filter(|m| !m.own).map(|m| &m.key);
                    if self.at_bottom
                        && newest.is_some()
                        && newest != self.messages.last().map(|m| &m.key)
                    {
                        self.unread.set(true);
                    }
                    self.messages = Rc::new(messages);
                    self.revision += 1;
                }
            }
            EngineEvent::Online(online) => self.online = online,
            EngineEvent::Avatar { uri, path } => {
                self.avatars.insert(uri, path);
            }
            EngineEvent::Picture { room_id, key, data } => {
                if self.open.as_ref() == Some(&room_id) {
                    let picture = data.and_then(|data| decode(&data));
                    self.pictures.insert(key, picture);
                }
            }
            EngineEvent::Saved(path) => self.saved = Some(path),
            EngineEvent::Login(step) => {
                if let LoginStep::QrCode(data) = &step {
                    self.qr_code = signin::qr_code(data);
                }
                self.login_step = Some(step);
            }
            EngineEvent::Settings(settings) => self.settings = settings,
            // Raised by `main`, which can reach the desktop.
            EngineEvent::Notice(_) => {}
            EngineEvent::Paginated {
                room_id,
                thread,
                older,
            } => {
                if self.open.as_ref() != Some(&room_id) || thread != self.thread {
                    return;
                }
                self.history = match older {
                    Older::None => History::Start,
                    Older::More | Older::Failed => History::More,
                };
                // The list only says where it is when that changes, which a
                // page with nothing to show doesn't do.
                if older == Older::More && self.near_start {
                    self.load_older();
                }
            }
            EngineEvent::Trust(trust) => {
                self.trust = trust;
                if trust.verified == Some(true) && self.sheet == Some(Sheet::Verify) {
                    self.sheet = None;
                    self.recovery_input.clear();
                }
            }
            EngineEvent::Verification(step) => self.verification = Some(step),
            EngineEvent::RecoveryKey(key) => self.recovery_key = Some(key),
        }
    }

    pub(crate) fn load_older(&mut self) {
        if self.history == History::More {
            self.history = History::Loading;
            self.command(Command::LoadOlder);
        }
    }

    pub(crate) fn command(&self, command: Command) {
        (self.engine)(command);
    }

    pub(crate) fn recover(&mut self) {
        if !self.recovery_input.trim().is_empty() {
            // Not kept once handed over.
            let key = std::mem::take(&mut self.recovery_input);
            self.command(Command::Recover(key));
        }
    }

    pub(crate) fn end_verification(&mut self) {
        let over = matches!(
            self.verification.take(),
            Some(VerificationStep::Done | VerificationStep::Cancelled)
        );
        if !over {
            self.command(Command::CancelVerification);
        }
    }

    /// Signs out, after asking if that would lose keys.
    fn log_out(&mut self) {
        if self.trust.recovery == Recovery::Enabled {
            self.command(Command::Logout);
        } else {
            self.sheet = Some(Sheet::ConfirmLogout);
        }
    }

    /// Signs in through the browser, or by showing another device a code.
    pub(crate) fn log_in_elsewhere(&mut self, qr: bool) {
        if self.homeserver.trim().is_empty() {
            self.error = Some("Enter your homeserver first".into());
            return;
        }
        self.error = None;
        self.password.clear();
        let homeserver = self.homeserver.clone();
        self.command(if qr {
            Command::LoginWithQrCode { homeserver }
        } else {
            Command::LoginInBrowser { homeserver }
        });
    }

    pub(crate) fn send_check_code(&mut self) {
        let digits = self.check_code.trim();
        if digits.len() == 2
            && let Ok(code) = digits.parse()
        {
            self.check_code.clear();
            self.command(Command::CheckCode(code));
        }
    }

    /// Whether to raise a notification, given whether the app is looked at.
    pub(crate) fn wants_notice(&self, notice: &Notice, focused: bool) -> bool {
        !(focused
            && self.open.as_deref() == Some(&notice.room_id)
            && self.thread.is_none()
            && self.at_bottom)
    }

    pub(crate) fn log_in(&mut self) {
        let ready = self.session == SessionState::LoggedOut
            && !self.homeserver.trim().is_empty()
            && !self.username.trim().is_empty()
            && !self.password.is_empty();
        if ready {
            // Not left in the field, or in this struct, once handed over.
            let password = std::mem::take(&mut self.password);
            self.session = SessionState::LoggingIn;
            self.error = None;
            (self.engine)(Command::Login {
                homeserver: self.homeserver.clone(),
                username: self.username.clone(),
                password,
            });
        }
    }

    pub(crate) fn open_room(&mut self, room_id: String) {
        if self.open.as_ref() != Some(&room_id) || self.thread.is_some() {
            self.show(room_id, None);
        }
    }

    /// Shows the thread that starts at the event `root` in the open room.
    pub(crate) fn open_thread(&mut self, root: String) {
        if let Some(room_id) = self.open.clone() {
            self.show(room_id, Some(root));
        }
    }

    pub(crate) fn close_thread(&mut self) {
        if let Some(room_id) = self.open.clone()
            && self.thread.is_some()
        {
            self.show(room_id, None);
        }
    }

    /// Starts on an empty timeline and asks for its messages.
    fn show(&mut self, room_id: String, thread: Option<String>) {
        self.open = Some(room_id.clone());
        self.thread.clone_from(&thread);
        self.history = History::Loading;
        self.near_start = false;
        self.writing = Writing::New;
        self.deleting = None;
        self.pictures.clear();
        self.at_bottom = true;
        self.unread.set(false);
        self.messages = Rc::default();
        self.revision += 1;
        self.draft.clear();
        self.error = None;
        (self.engine)(match thread {
            Some(root) => Command::OpenThread { room_id, root },
            None => Command::OpenRoom(room_id),
        });
    }

    pub(crate) fn pin(&mut self, room_id: &str, pinned: bool, ev: &mut Event<'_>) {
        let count = self.rooms.iter().filter(|r| r.is_favourite).count();
        if pinned && count >= rooms::MAX_PINS {
            ev.toast(format!("You can pin up to {} chats", rooms::MAX_PINS));
            return;
        }
        self.command(Command::Pin {
            room_id: room_id.to_owned(),
            pinned,
        });
    }

    pub(crate) fn picture_of(&self, room: &RoomSummary) -> Option<PathBuf> {
        let uri = room.avatar.as_ref()?;
        self.avatars.get(uri).cloned()
    }

    /// The network's mark for a room, unless they are turned off.
    pub(crate) fn mark_of(&self, room: &RoomSummary) -> Option<PathBuf> {
        let icon = room.network.as_ref()?.icon.as_ref()?;
        let shown = self.settings.network_badges;
        self.avatars.get(icon).filter(|_| shown).cloned()
    }

    fn toggle_network_badges(&mut self) {
        self.settings.network_badges = !self.settings.network_badges;
        self.command(Command::SaveSettings(self.settings));
    }

    pub(crate) fn send(&mut self) {
        let Some(room_id) = self.open.clone() else {
            return;
        };
        if self.draft.trim().is_empty() {
            return;
        }
        let body = std::mem::take(&mut self.draft);
        let writing = std::mem::take(&mut self.writing);
        self.command(match writing {
            Writing::New => Command::Send {
                room_id,
                body,
                reply_to: None,
            },
            Writing::Reply(key) => Command::Send {
                room_id,
                body,
                reply_to: Some(key),
            },
            Writing::Edit(key) => Command::Edit { room_id, key, body },
        });
    }

    pub(crate) fn reply_to(&mut self, key: &str) {
        if matches!(self.writing, Writing::Edit(_)) {
            self.draft.clear();
        }
        self.writing = Writing::Reply(key.to_owned());
    }

    pub(crate) fn edit(&mut self, key: &str) {
        if let Some(message) = self.messages.iter().find(|m| m.key == key) {
            self.draft = message.source.clone();
            self.writing = Writing::Edit(key.to_owned());
        }
    }

    pub(crate) fn react(&self, key: &str, reaction: &str) {
        if let Some(room_id) = self.open.clone() {
            self.command(Command::React {
                room_id,
                key: key.to_owned(),
                reaction: reaction.to_owned(),
            });
        }
    }

    /// Asks for the pictures of the image messages in sight, once each.
    pub(crate) fn fetch_pictures(&mut self, rows: std::ops::Range<usize>) {
        let Some(room_id) = self.open.clone() else {
            return;
        };
        let rows = rows.start.min(self.messages.len())..rows.end.min(self.messages.len());
        for message in &self.messages[rows] {
            let image = matches!(&message.body, Body::Media(m) if m.kind == MediaKind::Image);
            // A local echo has no file on the server yet.
            if image
                && message.delivery == Delivery::Sent
                && !self.pictures.contains_key(&message.key)
            {
                self.pictures.insert(message.key.clone(), None);
                (self.engine)(Command::FetchPicture {
                    room_id: room_id.clone(),
                    key: message.key.clone(),
                });
            }
        }
    }

    /// The newest message came into sight, or went out of it.
    pub(crate) fn at_bottom(&mut self, at_bottom: bool) {
        if at_bottom && !self.at_bottom {
            self.unread.set(true);
        }
        self.at_bottom = at_bottom;
    }

    /// What is shown above the composer.
    fn writing_about(&self) -> Option<String> {
        match &self.writing {
            Writing::New => None,
            Writing::Edit(_) => Some("Editing your message".into()),
            Writing::Reply(key) => {
                let message = self.messages.iter().find(|m| m.key == *key)?;
                Some(format!(
                    "Replying to {}: {}",
                    message.sender_name,
                    message.body.summary().replace('\n', " ")
                ))
            }
        }
    }

    fn sidebar(&self, query: &str) -> Sidebar<Self> {
        let mut menu = Menu::new();
        if self.trust.verified == Some(false) {
            menu = menu.item("Verify This Device…", |app: &mut Self, ev| {
                ev.close_popover();
                app.sheet = Some(Sheet::Verify);
            });
        }
        if self.trust.recovery == Recovery::Disabled {
            menu = menu.item("Set Up Recovery…", |app: &mut Self, ev| {
                ev.close_popover();
                app.command(Command::SetUpRecovery);
            });
        }
        let badges = if self.settings.network_badges {
            "Hide Network Badges"
        } else {
            "Show Network Badges"
        };
        let menu = menu.item(badges, |app: &mut Self, ev| {
            ev.close_popover();
            app.toggle_network_badges();
        });
        let menu = menu.item("Log Out", |app: &mut Self, ev| {
            ev.close_popover();
            app.log_out();
        });
        Sidebar::new("Chats")
            .header_end(MenuButton::icon(
                "main-menu",
                "open-menu-symbolic",
                "Main Menu",
                menu,
            ))
            .searchable()
            .search_placeholder("Search chats")
            .body(rooms::body(self, query))
    }

    fn room_page(&self) -> Page<Self> {
        let room = self
            .open
            .as_ref()
            .and_then(|id| self.rooms.iter().find(|r| r.id == *id));
        let Some(room) = room else {
            let status = StatusPage::new("user-available-symbolic", "No Chat Open")
                .description("Choose a chat from the list");
            return self.with_banner(Page::status("", status));
        };
        let timeline = timeline::list(self, &room.id);
        let (engine, room_id) = (self.engine.clone(), room.id.clone());
        let page =
            match &self.thread {
                Some(_) => Page::fill("Thread", timeline)
                    .subtitle(room.name.clone())
                    .header_start(
                        Button::icon("close-thread", "go-previous-symbolic", "Back to the Room")
                            .on_press(|app: &mut Self, _| app.close_thread()),
                    ),
                None => {
                    let (id, pinned) = (room.id.clone(), room.is_favourite);
                    let label = if pinned { "Unpin Chat" } else { "Pin Chat" };
                    let menu = Menu::new().item(label, move |app: &mut Self, ev| {
                        ev.close_popover();
                        app.pin(&id, !pinned, ev);
                    });
                    let page = Page::fill(room.name.clone(), timeline).header_end(
                        MenuButton::icon("room-menu", "view-more-symbolic", "Chat Menu", menu),
                    );
                    // Calls can be seen here, but not joined yet.
                    match &room.network {
                        _ if room.in_call => page.subtitle("A call is going on"),
                        Some(network) => page.subtitle(format!("Bridged to {}", network.name)),
                        None => page,
                    }
                }
            };
        let page = page.bottom_bar(Composer {
            draft: self.draft.clone(),
            context: self.writing_about(),
            unread: self.unread.clone(),
            mark_read: Box::new(move || {
                engine(Command::MarkRead {
                    room_id: room_id.clone(),
                });
            }),
        });
        self.with_banner(page)
    }

    /// The most pressing thing to say across the top of a page.
    fn with_banner(&self, page: Page<Self>) -> Page<Self> {
        if !self.online {
            return page.banner("Reconnecting…", None);
        }
        if let Some(saved) = &self.saved {
            let dismiss = Button::new("dismiss-saved", "Dismiss")
                .on_press(|app: &mut Self, _| app.saved = None);
            return page.banner(format!("Saved to {}", saved.display()), Some(dismiss));
        }
        if let Some(error) = &self.error {
            let dismiss = Button::new("dismiss-error", "Dismiss")
                .on_press(|app: &mut Self, _| app.error = None);
            return page.banner(error.clone(), Some(dismiss));
        }
        if self.trust.verified == Some(false) {
            let verify = Button::new("verify", "Verify")
                .on_press(|app: &mut Self, _| app.sheet = Some(Sheet::Verify));
            return page.banner("This device is not verified", Some(verify));
        }
        page
    }
}

/// A decoded picture and its size in pixels.
#[derive(Clone)]
pub(crate) struct Picture {
    pub(crate) pixels: rune::Pixels,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// Decodes a picture to no more pixels than it is shown with.
fn decode(data: &[u8]) -> Option<Picture> {
    let (width, height, rgba) =
        rune::raster_rgba_contain(data, 720, 560, Default::default()).ok()?;
    Some(Picture {
        pixels: rune::Pixels::from_rgba(width, height, rgba),
        width,
        height,
    })
}

/// The question before a message is removed for everyone.
fn delete_alert(app: &Mandelbrot) -> Option<AlertDialog<Mandelbrot>> {
    app.deleting.as_ref()?;
    let alert = AlertDialog::new(
        "Delete This Message?",
        "It is removed for everyone in the room, and can’t be brought back.",
    )
    .response("cancel", "Cancel", ResponseStyle::Default)
    .response("delete", "Delete", ResponseStyle::Destructive)
    .on_response(|app: &mut Mandelbrot, response, _| {
        let key = app.deleting.take();
        if response == "delete"
            && let (Some(key), Some(room_id)) = (key, app.open.clone())
        {
            app.command(Command::Delete { room_id, key });
        }
    });
    Some(alert)
}

impl App for Mandelbrot {
    fn view(&self, cx: &ViewCx) -> Window<Self> {
        match &self.session {
            SessionState::Restoring => Window::new(Page::content(
                "Mandelbrot",
                vbox(0.0)
                    .margin(0.0, 48.0)
                    .centered()
                    .child(Spinner::new(32.0)),
            )),
            SessionState::Unavailable => {
                let mut status = StatusPage::new("dialog-warning-symbolic", "Can’t Start");
                if let Some(error) = &self.error {
                    status = status.description(error.clone());
                }
                Window::new(Page::status("Mandelbrot", status))
            }
            SessionState::LoggedOut | SessionState::LoggingIn => signin::window(self),
            SessionState::LoggedIn { .. } => Window::new(self.room_page())
                .sidebar(self.sidebar(&cx.search))
                .dialog(trust::dialog(self))
                .alert(delete_alert(self).or_else(|| trust::alert(self))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use adw::testing::Tester;
    use mandelbrot_core::Network;

    use super::*;
    use crate::demo;

    type Sent = Rc<RefCell<Vec<Command>>>;

    fn tester(events: Vec<EngineEvent>) -> (Tester<Mandelbrot>, Sent) {
        let sent = Sent::default();
        let log = sent.clone();
        let mut app = Mandelbrot::new(move |command| log.borrow_mut().push(command));
        for event in events {
            app.apply(event);
        }
        (Tester::new(app, (900.0, 600.0)), sent)
    }

    #[test]
    fn logging_in_needs_every_field_and_forgets_the_password() {
        let (mut t, sent) = tester(vec![EngineEvent::Session(SessionState::LoggedOut)]);
        t.click("log-in");
        assert!(sent.borrow().is_empty());
        t.act(|app, _| {
            app.homeserver = "example.org".into();
            app.username = "wren".into();
            app.password = "invented".into();
        });
        t.click("log-in");
        assert!(matches!(
            &sent.borrow()[..],
            [Command::Login { username, password, .. }]
                if username == "wren" && password == "invented"
        ));
        assert!(t.app().password.is_empty());
    }

    #[test]
    fn a_room_is_opened_read_and_written_to() {
        let (mut t, sent) = tester(demo::logged_in());
        t.click(demo::ROOM);
        assert!(matches!(&sent.borrow()[..], [Command::OpenRoom(id)] if id == demo::ROOM));
        t.act(|app, _| app.apply(demo::timeline()));
        assert!(t.reads("the big flask"));
        t.type_text("See you there");
        t.press(rune::Key::Enter);
        assert!(matches!(
            &sent.borrow()[1..],
            [Command::Send { room_id, body, .. }]
                if room_id == demo::ROOM && body == "See you there"
        ));
        assert!(t.app().draft.is_empty());
    }

    #[test]
    fn an_unverified_device_is_offered_verification() {
        let (mut t, sent) = tester(demo::logged_in());
        t.act(|app, _| {
            app.apply(EngineEvent::Trust(Trust {
                verified: Some(false),
                recovery: Recovery::Incomplete,
            }));
        });
        t.click("verify");
        t.click("recovery-input-entry");
        t.type_text("invented key");
        t.press(rune::Key::Enter);
        assert!(matches!(&sent.borrow()[..], [Command::Recover(key)] if key == "invented key"));
        assert!(t.app().recovery_input.is_empty());
        t.act(|app, _| app.apply(EngineEvent::Verification(VerificationStep::Requested)));
        t.click("accept-verification");
        t.click("decline-verification");
        assert!(matches!(
            &sent.borrow()[1..],
            [Command::AcceptVerification, Command::CancelVerification]
        ));
    }

    #[test]
    fn logging_out_without_recovery_asks_first() {
        let (mut t, sent) = tester(demo::logged_in());
        t.act(|app, _| app.log_out());
        assert!(sent.borrow().is_empty());
        t.click("response-logout");
        assert!(matches!(&sent.borrow()[..], [Command::Logout]));
    }

    #[test]
    fn older_messages_are_asked_for_once_at_a_time() {
        let (mut t, sent) = tester(demo::logged_in());
        t.click(demo::ROOM);
        t.act(|app, _| app.apply(demo::timeline()));
        let asked = |sent: &Sent| {
            let sent = sent.borrow();
            sent.iter()
                .filter(|c| matches!(c, Command::LoadOlder))
                .count()
        };
        // The page that opening the room asked for is still on its way.
        assert_eq!(asked(&sent), 0);
        t.act(|app, _| {
            app.apply(EngineEvent::Paginated {
                thread: None,
                room_id: demo::ROOM.into(),
                older: Older::More,
            });
        });
        assert_eq!(asked(&sent), 1);
        t.act(|app, _| {
            app.apply(EngineEvent::Paginated {
                thread: None,
                room_id: demo::ROOM.into(),
                older: Older::None,
            });
        });
        assert_eq!(asked(&sent), 1);
    }

    #[test]
    fn a_message_is_replied_to_edited_reacted_to_and_deleted() {
        let (mut t, sent) = tester(demo::logged_in());
        t.click(demo::ROOM);
        t.act(|app, _| app.apply(demo::timeline()));
        // The last command, apart from read receipts.
        let last = |sent: &Sent| {
            let mut sent = sent.borrow_mut();
            sent.retain(|c| !matches!(c, Command::MarkRead { .. }));
            sent.pop()
        };

        t.act(|app, ev| {
            app.reply_to("2");
            ev.tx.focus("composer-entry", true);
        });
        assert!(t.reads("Replying to Juniper Vale"));
        t.type_text("Yes");
        t.press(rune::Key::Enter);
        assert!(matches!(
            last(&sent),
            Some(Command::Send { reply_to: Some(key), .. }) if key == "2"
        ));

        t.act(|app, ev| {
            app.edit("3");
            ev.tx.focus("composer-entry", true);
        });
        assert_eq!(t.app().draft, "Yes. I'll bring the shears.");
        t.press(rune::Key::Enter);
        assert!(matches!(
            last(&sent),
            Some(Command::Edit { key, .. }) if key == "3"
        ));
        assert_eq!(t.app().writing, Writing::New);

        t.click("reaction-2-🎉");
        assert!(matches!(
            last(&sent),
            Some(Command::React { key, reaction, .. }) if key == "2" && reaction == "🎉"
        ));

        t.act(|app, _| app.deleting = Some("3".into()));
        t.click("response-delete");
        assert!(matches!(
            last(&sent),
            Some(Command::Delete { key, .. }) if key == "3"
        ));
    }

    #[test]
    fn a_room_in_sight_is_marked_as_read() {
        let (mut t, sent) = tester(demo::logged_in());
        t.click(demo::ROOM);
        t.act(|app, _| app.apply(demo::timeline()));
        let read = || {
            let sent = sent.borrow();
            sent.iter()
                .filter(|c| matches!(c, Command::MarkRead { room_id } if room_id == demo::ROOM))
                .count()
        };
        // Not while the window is in the background.
        assert_eq!(read(), 0);
        t.runtime().window_focus(true);
        t.settle();
        assert_eq!(read(), 1);
    }

    #[test]
    fn signing_in_elsewhere_needs_only_the_homeserver_and_can_be_cancelled() {
        let (mut t, sent) = tester(vec![EngineEvent::Session(SessionState::LoggedOut)]);
        t.click("log-in-browser");
        assert!(sent.borrow().is_empty());
        t.act(|app, _| app.homeserver = "example.org".into());
        t.click("log-in-qr");
        t.act(|app, _| {
            app.apply(EngineEvent::Session(SessionState::LoggingIn));
            app.apply(EngineEvent::Login(LoginStep::QrCode(b"invented".to_vec())));
        });
        assert!(t.app().qr_code.is_some());
        t.act(|app, _| app.apply(EngineEvent::Login(LoginStep::CheckCode)));
        t.click("check-code-entry");
        t.type_text("07");
        t.press(rune::Key::Enter);
        t.click("cancel-login");
        assert!(matches!(
            &sent.borrow()[..],
            [
                Command::LoginWithQrCode { .. },
                Command::CheckCode(7),
                Command::CancelLogin
            ]
        ));
        t.act(|app, _| app.apply(EngineEvent::Session(SessionState::LoggedOut)));
        assert!(t.has("log-in-browser"));
    }

    #[test]
    fn the_room_being_read_is_not_announced() {
        let (mut t, _) = tester(demo::logged_in());
        t.click(demo::ROOM);
        let notice = |room: &str| Notice {
            room_id: room.into(),
            room_name: "Allotment Committee".into(),
            sender_name: "Juniper Vale".into(),
            body: "Saturday?".into(),
            noisy: false,
        };
        let app = t.app();
        assert!(!app.wants_notice(&notice(demo::ROOM), true));
        assert!(app.wants_notice(&notice(demo::ROOM), false));
        assert!(app.wants_notice(&notice("!tide:example.org"), true));
    }

    #[test]
    fn pinned_chats_are_a_grid_until_searching() {
        let (mut t, _) = tester(demo::logged_in());
        assert!(t.has("pin-!juniper:example.org"));
        t.click("pin-!juniper:example.org");
        assert_eq!(t.app().open.as_deref(), Some("!juniper:example.org"));
    }

    #[test]
    fn a_thread_replaces_the_room_until_left() {
        let (mut t, sent) = tester(demo::logged_in());
        t.click(demo::ROOM);
        t.act(|app, _| app.apply(demo::timeline()));
        t.click("thread-2");
        assert_eq!(t.app().thread.as_deref(), Some("$party"));
        assert!(t.app().messages.is_empty());
        // The room's messages still on the way don't belong here.
        t.act(|app, _| app.apply(demo::timeline()));
        assert!(t.app().messages.is_empty());
        t.click("close-thread");
        assert!(t.app().thread.is_none());
        assert!(matches!(
            &sent.borrow()[..],
            [.., Command::OpenThread { .. }, Command::OpenRoom(_)]
        ));
    }

    #[test]
    fn network_badges_can_be_turned_off() {
        let (mut t, sent) = tester(demo::logged_in());
        let mut room = t.app().rooms[0].clone();
        room.network = Some(Network {
            name: "Ferry Post".into(),
            icon: Some("mxc://example.org/ferry".into()),
        });
        t.act(|app, _| {
            app.avatars
                .insert("mxc://example.org/ferry".into(), "ferry.png".into());
        });
        assert!(t.app().mark_of(&room).is_some());
        t.act(|app, _| app.toggle_network_badges());
        assert!(t.app().mark_of(&room).is_none());
        assert!(matches!(
            sent.borrow().last(),
            Some(Command::SaveSettings(Settings {
                network_badges: false
            }))
        ));
    }

    #[test]
    fn a_timeline_for_another_room_is_ignored() {
        let (mut t, _) = tester(demo::logged_in());
        t.act(|app, _| app.open_room("!elsewhere:example.org".into()));
        t.act(|app, _| app.apply(demo::timeline()));
        assert!(t.app().messages.is_empty());
    }
}
