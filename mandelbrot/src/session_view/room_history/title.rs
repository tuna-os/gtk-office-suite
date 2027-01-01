use std::time::Duration;

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use ruma::api::client::presence::get_presence;

use crate::{
    i18n::{gettext_f, ngettext_f},
    prelude::*,
    session::{LastActive, Presence, Room},
    spawn, spawn_tokio,
    utils::{BoundObjectWeakRef, poll::poll_while_alive},
};

/// How often the presence of the other member of a direct chat is asked for.
const PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

mod imp {
    use std::cell::{Cell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/title.ui")]
    #[properties(wrapper_type = super::RoomHistoryTitle)]
    pub struct RoomHistoryTitle {
        #[template_child]
        button: TemplateChild<gtk::Button>,
        #[template_child]
        subtitle_label: TemplateChild<gtk::Label>,
        // The room to present the title of.
        #[property(get, set = Self::set_room, explicit_notify, nullable)]
        room: BoundObjectWeakRef<Room>,
        // The title of the room that can be presented on a single line.
        #[property(get)]
        title: RefCell<String>,
        // The subtitle of the room that can be presented on a single line.
        #[property(get)]
        subtitle: RefCell<Option<String>>,
        /// The presence of the other member, in a direct chat.
        presence: Cell<Option<Presence>>,
        /// The task keeping `presence` up to date.
        presence_task: RefCell<Option<glib::JoinHandle<()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RoomHistoryTitle {
        const NAME: &'static str = "RoomHistoryTitle";
        type Type = super::RoomHistoryTitle;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);

            klass.set_css_name("room-title");
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for RoomHistoryTitle {
        fn dispose(&self) {
            self.stop_presence_task();
        }
    }

    impl WidgetImpl for RoomHistoryTitle {
        fn grab_focus(&self) -> bool {
            self.button.grab_focus()
        }
    }

    impl BinImpl for RoomHistoryTitle {}

    impl RoomHistoryTitle {
        /// Set the room to present the title of.
        fn set_room(&self, room: Option<Room>) {
            if self.room.obj() == room {
                return;
            }

            self.room.disconnect_signals();

            if let Some(room) = room {
                let display_name_handler = room.connect_display_name_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_title();
                    }
                ));
                let topic_handler = room.connect_topic_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_subtitle();
                    }
                ));

                let direct_member_handler = room.connect_direct_member_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.watch_presence();
                    }
                ));

                self.room.set(
                    &room,
                    vec![display_name_handler, topic_handler, direct_member_handler],
                );
            }

            self.obj().notify_room();
            self.update_title();
            self.watch_presence();
        }

        /// Stop asking for the presence of the other member.
        fn stop_presence_task(&self) {
            if let Some(task) = self.presence_task.take() {
                task.abort();
            }
        }

        /// Keep the presence of the other member up to date, if the room is a
        /// direct chat.
        fn watch_presence(&self) {
            self.stop_presence_task();
            self.presence.set(None);
            self.update_subtitle();

            let Some(room) = self.room.obj() else {
                return;
            };
            let Some(user_id) = room.direct_member().map(|member| member.user_id().clone()) else {
                return;
            };
            let Some(session) = room.session() else {
                return;
            };
            let client = session.client();

            let request = async move || {
                let client = client.clone();
                let request = get_presence::v3::Request::new(user_id.clone());
                let handle = spawn_tokio!(async move { client.send(request).await });

                // An error means that the server does not tell, so nothing is
                // shown.
                handle
                    .await
                    .expect("task was not aborted")
                    .ok()
                    .and_then(|response| {
                        Presence::new(&response.presence, response.last_active_ago)
                    })
            };
            let task = spawn!(poll_while_alive(
                self.obj().downgrade(),
                PRESENCE_REFRESH_INTERVAL,
                request,
                |obj: &super::RoomHistoryTitle, presence| {
                    let imp = obj.imp();
                    imp.presence.set(presence);
                    imp.update_subtitle();
                },
            ));
            self.presence_task.replace(Some(task));
        }

        /// Update the title of the room.
        fn update_title(&self) {
            let Some(room) = self.room.obj() else {
                return;
            };

            // Remove newlines.
            let mut title = room.display_name().replace('\n', "");
            // Remove trailing spaces.
            title.truncate_end_whitespaces();

            if *self.title.borrow() == title {
                return;
            }

            self.title.replace(title);
            self.obj().notify_title();
        }

        /// Update the subtitle of the room.
        fn update_subtitle(&self) {
            let Some(room) = self.room.obj() else {
                return;
            };

            let topic = room
                .topic()
                .map(|s| {
                    // Remove newlines and empty lines and trailing whitespaces.
                    s.collapse_whitespaces(false, true)
                })
                .filter(|s| !s.is_empty());

            let subtitle = match (self.presence.get().map(presence_label), topic) {
                (Some(presence), Some(topic)) => Some(format!("{presence} · {topic}")),
                (presence, topic) => presence.or(topic),
            };

            if *self.subtitle.borrow() == subtitle {
                return;
            }

            let has_subtitle = subtitle.is_some();

            self.subtitle.replace(subtitle);

            let obj = self.obj();
            obj.notify_subtitle();

            let button_valign = if has_subtitle {
                obj.add_css_class("with-subtitle");
                gtk::Align::Fill
            } else {
                obj.remove_css_class("with-subtitle");
                gtk::Align::Center
            };

            self.button.set_valign(button_valign);
            self.subtitle_label.set_visible(has_subtitle);
        }
    }
}

/// The text to show for the given presence.
fn presence_label(presence: Presence) -> String {
    match presence {
        Presence::Online => gettext("Online"),
        Presence::Away(None) => gettext("Away"),
        Presence::Away(Some(last_active)) => gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name. {time} is a phrase like "5 minutes ago".
            "Away · active {time}",
            &[("time", &last_active_label(last_active))],
        ),
        Presence::Offline(last_active) => gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name. {time} is a phrase like "5 minutes ago".
            "Offline · active {time}",
            &[("time", &last_active_label(last_active))],
        ),
    }
}

/// The text to show for the time since a user was last active.
fn last_active_label(last_active: LastActive) -> String {
    match last_active {
        LastActive::JustNow => gettext("just now"),
        LastActive::Minutes(n) => ngettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this
            // is a variable name.
            "{n} minute ago",
            "{n} minutes ago",
            n,
            &[("n", &n.to_string())],
        ),
        LastActive::Hours(n) => ngettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this
            // is a variable name.
            "{n} hour ago",
            "{n} hours ago",
            n,
            &[("n", &n.to_string())],
        ),
        LastActive::Days(n) => ngettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this
            // is a variable name.
            "{n} day ago",
            "{n} days ago",
            n,
            &[("n", &n.to_string())],
        ),
    }
}

glib::wrapper! {
    /// A widget to show a room's title and topic in a header bar.
    pub struct RoomHistoryTitle(ObjectSubclass<imp::RoomHistoryTitle>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RoomHistoryTitle {
    /// Construct a new empty `RoomHistoryTitle`.
    pub fn new() -> Self {
        glib::Object::new()
    }
}

impl Default for RoomHistoryTitle {
    fn default() -> Self {
        Self::new()
    }
}
