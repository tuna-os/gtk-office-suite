//! The window: what is on screen for each state of the engine.

use std::rc::Rc;

use adw::{Build, prelude::*, rune};
use jiff::{Timestamp, tz::TimeZone};
use mandelbrot_core::{
    Body, Command, Delivery, Event as EngineEvent, Message, Recovery, RoomSummary, SessionState,
    Trust, VerificationStep, filter_rooms,
};

use crate::{
    list::LongList,
    trust::{self, Sheet},
};

/// Messages from one person closer together than this share one heading.
const GROUP_MILLISECONDS: u64 = 5 * 60 * 1000;

pub struct Mandelbrot {
    engine: Box<dyn Fn(Command)>,
    session: SessionState,
    online: bool,
    error: Option<String>,
    homeserver: String,
    username: String,
    password: String,
    draft: String,
    rooms: Vec<RoomSummary>,
    open: Option<String>,
    messages: Rc<Vec<Message>>,
    time_zone: TimeZone,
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
                }
            }
            EngineEvent::Online(online) => self.online = online,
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
        self.messages = Rc::default();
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
        let item = |room: &RoomSummary| {
            SidebarItem::new(room.id.clone(), room.name.clone())
                .avatar()
                .badge(room.unread.max(room.mentions), room.mentions > 0)
        };
        let shown: Vec<_> = filter_rooms(&self.rooms, query).collect();
        let pinned = shown.iter().filter(|r| r.is_favourite).map(|r| item(r));
        let others = shown.iter().filter(|r| !r.is_favourite).map(|r| item(r));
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
        let sidebar = Sidebar::new("Chats")
            .header_end(MenuButton::icon(
                "main-menu",
                "open-menu-symbolic",
                "Main Menu",
                menu,
            ))
            .searchable()
            .search_placeholder("Search chats")
            .row_height(48.0)
            .section(pinned)
            .section(others)
            .on_select(|app: &mut Self, id, ev| {
                app.open_room(id);
                // Ready to type, as in the GTK app.
                ev.tx.focus("composer-entry", true);
            });
        match &self.open {
            Some(id) => sidebar.selected(id.clone()),
            None => sidebar,
        }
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
        let messages = self.messages.clone();
        let time_zone = self.time_zone.clone();
        let list = LongList::new(messages.len() + 1, move |i, b| match i.checked_sub(1) {
            None => load_older(b),
            Some(i) => message_row(b, &messages, i, &time_zone),
        });
        let page = Page::content(room.name.clone(), list)
            .follow_end()
            .bottom_bar(Composer {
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

fn load_older(b: &mut Build<'_, Mandelbrot>) -> rune::El {
    let button = Button::new("load-older", "Load Older Messages")
        .on_press(|app: &mut Mandelbrot, _| (app.engine)(Command::LoadOlder));
    rune::row()
        .w_full()
        .justify_center()
        .py(12.0)
        .child(Widget::build(Box::new(button), b))
}

fn message_row(
    b: &mut Build<'_, Mandelbrot>,
    messages: &[Message],
    i: usize,
    time_zone: &TimeZone,
) -> rune::El {
    let s = b.style;
    let message = &messages[i];
    let date = |m: &Message| zoned(m.timestamp, time_zone).date();
    let previous = i.checked_sub(1).map(|i| &messages[i]);
    let new_day = previous.is_none_or(|p| date(p) != date(message));
    let heading = new_day
        || previous.is_none_or(|p| {
            p.sender != message.sender
                || message.timestamp.saturating_sub(p.timestamp) > GROUP_MILLISECONDS
        });

    let mut body = rune::col().grow(1.0).shrink().min_w(0.0);
    let when = zoned(message.timestamp, time_zone);
    if heading {
        let name = rune::text(message.sender_name.clone())
            .font(s.heading())
            .truncate();
        let time = rune::text(when.strftime("%H:%M").to_string())
            .font(s.smaller())
            .color(s.dimmed());
        body = body.child(rune::row().gap(8.0).items_center().child(name).child(time));
    }
    let (text, dimmed) = match &message.body {
        Body::Text(text) => (text.clone(), false),
        Body::Placeholder(what) => (what.clone(), true),
        Body::Redacted => ("This message was removed".to_owned(), true),
        Body::UnableToDecrypt => ("Unable to decrypt this message".to_owned(), true),
    };
    let text = rune::text(text).font(s.body()).wrap();
    body = body.child(if dimmed { text.color(s.dimmed()) } else { text });
    let note = match message.delivery {
        Delivery::Failed => Some(("Not sent", s.destructive)),
        Delivery::Sending => Some(("Sending…", s.dimmed())),
        Delivery::Sent => message.edited.then(|| ("Edited", s.dimmed())),
    };
    if let Some((note, color)) = note {
        body = body.child(rune::text(note).font(s.smaller()).color(color));
    }

    let mut row = rune::row().w_full().items_start().gap(10.0);
    row = if heading {
        let avatar = Box::new(Avatar::new(36.0, message.sender_name.clone()));
        row.child(Widget::<Mandelbrot>::build(avatar, b))
    } else {
        row.child(rune::el().w(36.0))
    };
    let row = row.child(body).px(12.0).role("listitem");
    let row = if heading { row.pt(10.0) } else { row.pt(2.0) };

    let mut entry = rune::col().key(format!("message-{}", message.key)).w_full();
    if new_day {
        let day = rune::text(when.strftime("%A %-d %B").to_string())
            .font(s.smaller())
            .color(s.dimmed());
        entry = entry.child(rune::row().w_full().justify_center().pt(12.0).child(day));
    }
    entry.child(row)
}

fn zoned(milliseconds: u64, time_zone: &TimeZone) -> jiff::Zoned {
    i64::try_from(milliseconds)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or_default()
        .to_zoned(time_zone.clone())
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
        t.click(&format!("nav-{}", demo::ROOM));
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
    fn a_timeline_for_another_room_is_ignored() {
        let (mut t, _) = tester(demo::logged_in());
        t.act(|app, _| app.open_room("!elsewhere:example.org".into()));
        t.act(|app, _| app.apply(demo::timeline()));
        assert!(t.app().messages.is_empty());
    }
}
