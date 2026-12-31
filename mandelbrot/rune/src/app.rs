//! The window: what is on screen for each state of the engine.

use std::rc::Rc;

use adw::{Build, prelude::*, rune};
use jiff::tz::TimeZone;
use mandelbrot_core::{
    Command, Event as EngineEvent, Message, Older, Recovery, RoomSummary, SessionState, Trust,
    VerificationStep,
};

use crate::{
    rooms, timeline,
    trust::{self, Sheet},
};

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
    engine: Box<dyn Fn(Command)>,
    session: SessionState,
    online: bool,
    error: Option<String>,
    homeserver: String,
    username: String,
    password: String,
    draft: String,
    pub(crate) rooms: Vec<RoomSummary>,
    pub(crate) open: Option<String>,
    pub(crate) messages: Rc<Vec<Message>>,
    pub(crate) time_zone: TimeZone,
    /// Changes when the open room's messages do.
    pub(crate) revision: u64,
    pub(crate) history: History,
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
            engine: Box::new(engine),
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
                if !matches!(session, SessionState::LoggedIn { .. }) {
                    self.rooms.clear();
                    self.open = None;
                    self.messages = Rc::default();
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
            EngineEvent::Timeline { room_id, messages } => {
                if self.open.as_ref() == Some(&room_id) {
                    self.messages = Rc::new(messages);
                    self.revision += 1;
                }
            }
            EngineEvent::Online(online) => self.online = online,
            EngineEvent::Paginated { room_id, older } => {
                if self.open.as_ref() != Some(&room_id) {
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

    fn log_in(&mut self) {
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
        if self.open.as_ref() == Some(&room_id) {
            return;
        }
        self.open = Some(room_id.clone());
        self.history = History::Loading;
        self.near_start = false;
        self.messages = Rc::default();
        self.revision += 1;
        self.draft.clear();
        self.error = None;
        (self.engine)(Command::OpenRoom(room_id));
    }

    fn send(&mut self) {
        let Some(room_id) = self.open.clone() else {
            return;
        };
        if self.draft.trim().is_empty() {
            return;
        }
        let body = std::mem::take(&mut self.draft);
        (self.engine)(Command::Send { room_id, body });
    }

    fn login_window(&self) -> Window<Self> {
        let busy = self.session == SessionState::LoggingIn;
        let field = |key: &str, label: &str, text: &str, set: fn(&mut Self, String)| {
            Entry::new(key, label, text)
                .placeholder(label)
                .enabled(!busy)
                .on_change(move |app: &mut Self, text, _| set(app, text))
                .on_activate(|app: &mut Self, _| app.log_in())
        };
        let mut form = vbox(12.0)
            .margin(0.0, 24.0)
            .child(field(
                "homeserver",
                "Homeserver",
                &self.homeserver,
                |a, t| a.homeserver = t,
            ))
            .child(field("username", "Username", &self.username, |a, t| {
                a.username = t
            }))
            .child(
                field("password", "Password", &self.password, |a, t| {
                    a.password = t
                })
                .secret(),
            );
        if let Some(error) = &self.error {
            form = form.child(Paragraph::new(error.clone()));
        }
        let label = if busy { "Logging In…" } else { "Log In" };
        let button = Button::new("log-in", label)
            .style(ButtonStyle::Suggested)
            .pill()
            .enabled(!busy)
            .on_press(|app: &mut Self, _| app.log_in());
        form = form.child(hbox(0.0).centered().child(button));
        Window::new(Page::content("Log In", Clamp::new(form).max_width(360.0)))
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
            .body(rooms::list(self, query))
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
        let page = Page::fill(room.name.clone(), timeline).bottom_bar(Composer {
            draft: self.draft.clone(),
        });
        self.with_banner(page)
    }

    /// The most pressing thing to say across the top of a page.
    fn with_banner(&self, page: Page<Self>) -> Page<Self> {
        if !self.online {
            return page.banner("Reconnecting…", None);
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
            SessionState::LoggedOut | SessionState::LoggingIn => self.login_window(),
            SessionState::LoggedIn { .. } => Window::new(self.room_page())
                .sidebar(self.sidebar(&cx.search))
                .dialog(trust::dialog(self))
                .alert(trust::alert(self)),
        }
    }
}

/// The message field and the send button.
struct Composer {
    draft: String,
}

impl Widget<Mandelbrot> for Composer {
    fn build(self: Box<Self>, b: &mut Build<'_, Mandelbrot>) -> rune::El {
        let entry = Entry::new("composer", "Message", self.draft)
            .placeholder("Send a message…")
            .on_change(|app: &mut Mandelbrot, text, _| app.draft = text)
            .on_activate(|app: &mut Mandelbrot, _| app.send());
        let send = Button::icon("send", "mail-send-symbolic", "Send")
            .style(ButtonStyle::Suggested)
            .on_press(|app: &mut Mandelbrot, _| app.send());
        let entry = Box::new(entry).build(b).grow(1.0).shrink().min_w(0.0);
        let send = Widget::build(Box::new(send), b);
        rune::row()
            .w_full()
            .items_center()
            .gap(6.0)
            .px(12.0)
            .py(8.0)
            .child(entry)
            .child(send)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use adw::testing::Tester;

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
        assert!(t.reads("Bring the big flask"));
        t.type_text("See you there");
        t.press(rune::Key::Enter);
        assert!(matches!(
            &sent.borrow()[1..],
            [Command::Send { room_id, body }]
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
                room_id: demo::ROOM.into(),
                older: Older::More,
            });
        });
        assert_eq!(asked(&sent), 1);
        t.act(|app, _| {
            app.apply(EngineEvent::Paginated {
                room_id: demo::ROOM.into(),
                older: Older::None,
            });
        });
        assert_eq!(asked(&sent), 1);
    }

    #[test]
    fn a_timeline_for_another_room_is_ignored() {
        let (mut t, _) = tester(demo::logged_in());
        t.act(|app, _| app.open_room("!elsewhere:example.org".into()));
        t.act(|app, _| app.apply(demo::timeline()));
        assert!(t.app().messages.is_empty());
    }
}
