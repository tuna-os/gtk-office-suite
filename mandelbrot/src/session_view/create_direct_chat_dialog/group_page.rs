//! Create a group on a bridged network (#2628), with the fields the
//! network's group type supports.

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use mandelbrot_bridges::provisioning::{
    Contact, CreateGroup, DisappearingTimer, GroupFieldCapability, GroupTypeCapabilities,
    NameContent, TopicContent,
};
use tracing::warn;

use super::{
    CreateDirectChatDialog,
    network_page::{BridgedChatPage, contact_row, participant_id},
};
use crate::{
    components::LoadingButton,
    gettext_f, ngettext_f,
    session::{
        Bridge, BridgeLogin, Session,
        bridges::{join_bridged_room, user_facing_error},
    },
    session_view::room_details::disappearing_label,
    spawn, spawn_tokio, toast,
};

/// Timers offered when the network allows any.
const DEFAULT_TIMERS: [u64; 3] = [3_600_000, 86_400_000, 604_800_000];

mod imp {
    use std::cell::{OnceCell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/create_direct_chat_dialog/group_page.ui"
    )]
    pub struct NewGroupPage {
        #[template_child]
        details_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        name_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        username_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        topic_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        disappearing_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        members_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        members_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        unsupported_label: TemplateChild<gtk::Label>,
        #[template_child]
        create_button: TemplateChild<LoadingButton>,
        pub(super) session: glib::WeakRef<Session>,
        pub(super) bridge: OnceCell<Bridge>,
        pub(super) login: OnceCell<BridgeLogin>,
        pub(super) type_id: OnceCell<String>,
        pub(super) caps: OnceCell<GroupTypeCapabilities>,
        /// The disappearing timers offered, in milliseconds (0 is off).
        disappearing_choices: RefCell<Vec<u64>>,
        members: RefCell<Vec<Contact>>,
        member_rows: RefCell<Vec<adw::ActionRow>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NewGroupPage {
        const NAME: &'static str = "NewGroupPage";
        type Type = super::NewGroupPage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            LoadingButton::ensure_type();

            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for NewGroupPage {}
    impl WidgetImpl for NewGroupPage {}
    impl NavigationPageImpl for NewGroupPage {}

    #[gtk::template_callbacks]
    impl NewGroupPage {
        fn caps(&self) -> &GroupTypeCapabilities {
            self.caps
                .get()
                .expect("capabilities are set at construction")
        }

        /// Show only the fields the group type supports.
        pub(super) fn setup(&self) {
            let caps = self.caps();
            self.name_row.set_visible(caps.name.allowed);
            self.username_row.set_visible(caps.username.allowed);
            self.topic_row.set_visible(caps.topic.allowed);

            // Disappearing messages, when the network says which kinds.
            let settings = caps
                .disappear
                .disappear_settings
                .as_ref()
                .filter(|s| caps.disappear.allowed && !s.types.is_empty());
            self.disappearing_row.set_visible(settings.is_some());
            if let Some(settings) = settings {
                let mut choices = Vec::new();
                if !caps.disappear.required {
                    choices.push(0);
                }
                if settings.timers.is_empty() {
                    choices.extend(DEFAULT_TIMERS);
                } else {
                    choices.extend(&settings.timers);
                }
                let labels: Vec<String> =
                    choices.iter().map(|ms| disappearing_label(*ms)).collect();
                let model =
                    gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
                self.disappearing_row.set_model(Some(&model));
                self.disappearing_row.set_selected(0);
                self.disappearing_choices.replace(choices);
            }
            self.details_group.set_visible(
                caps.name.allowed
                    || caps.username.allowed
                    || caps.topic.allowed
                    || settings.is_some(),
            );

            // Members.
            let participants = &caps.participants;
            self.members_group.set_visible(participants.allowed);
            let min = participants
                .min_length
                .max(usize::from(participants.required));
            let description = if min > 0 {
                Some(ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name.
                    "Add at least 1 member",
                    "Add at least {n} members",
                    u32::try_from(min).unwrap_or(u32::MAX),
                    &[("n", &min.to_string())],
                ))
            } else if participants.max_length > 0 {
                Some(ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name.
                    "Up to 1 member",
                    "Up to {n} members",
                    u32::try_from(participants.max_length).unwrap_or(u32::MAX),
                    &[("n", &participants.max_length.to_string())],
                ))
            } else {
                None
            };
            self.members_group.set_description(description.as_deref());

            self.unsupported_label.set_visible(!self.is_supported());
            self.update_create_button();
        }

        /// Whether the form can fill in everything the group type requires.
        fn is_supported(&self) -> bool {
            let caps = self.caps();
            // Avatars and parents aren't offered yet.
            !caps.avatar.required && !caps.parent.required
        }

        /// Whether the form is filled in well enough to create the group.
        fn is_valid(&self) -> bool {
            let caps = self.caps();
            let members = self.members.borrow().len();
            let participants = &caps.participants;
            let members_ok = !participants.allowed
                || (members
                    >= participants
                        .min_length
                        .max(usize::from(participants.required))
                    && (participants.max_length == 0 || members <= participants.max_length));
            self.is_supported()
                && members_ok
                && text_ok(&caps.name, &self.name_row.text())
                && text_ok(&caps.username, &self.username_row.text())
                && text_ok(&caps.topic, &self.topic_row.text())
        }

        #[template_callback]
        fn update_create_button(&self) {
            self.create_button.set_sensitive(self.is_valid());
        }

        /// Pick a member to add.
        #[template_callback]
        fn add_member(&self) {
            let (Some(session), Some(bridge), Some(login)) =
                (self.session.upgrade(), self.bridge.get(), self.login.get())
            else {
                return;
            };
            let Some(nav) = self
                .obj()
                .ancestor(adw::NavigationView::static_type())
                .and_downcast::<adw::NavigationView>()
            else {
                return;
            };
            let excluded = self.members.borrow().iter().map(|c| c.id.clone()).collect();
            let obj = self.obj();
            let page = BridgedChatPage::new_selection(
                &session,
                bridge,
                login,
                excluded,
                clone!(
                    #[weak]
                    obj,
                    move |contact| {
                        obj.imp().members.borrow_mut().push(contact.clone());
                        obj.imp().update_members();
                    }
                ),
            );
            nav.push(&page);
        }

        /// Show the picked members.
        fn update_members(&self) {
            for row in self.member_rows.take() {
                self.members_list.remove(&row);
            }
            let session = self.session.upgrade();
            let obj = self.obj();
            let mut rows = Vec::new();
            for (position, contact) in self.members.borrow().iter().enumerate() {
                let row = contact_row(session.as_ref(), contact);
                let remove = gtk::Button::builder()
                    .icon_name("remove-symbolic")
                    .tooltip_text(gettext("Remove"))
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let id = contact.id.clone();
                remove.connect_clicked(clone!(
                    #[weak]
                    obj,
                    move |_| {
                        obj.imp().members.borrow_mut().retain(|c| c.id != id);
                        obj.imp().update_members();
                    }
                ));
                row.add_suffix(&remove);
                self.members_list
                    .insert(&row, i32::try_from(position).unwrap_or(i32::MAX));
                rows.push(row);
            }
            self.member_rows.replace(rows);
            self.update_create_button();
        }

        /// Create the group and open it.
        #[template_callback]
        fn create(&self) {
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.create_group().await;
                }
            ));
        }

        async fn create_group(&self) {
            let (Some(session), Some(bridge), Some(login), Some(type_id)) = (
                self.session.upgrade(),
                self.bridge.get(),
                self.login.get(),
                self.type_id.get(),
            ) else {
                return;
            };
            if !self.is_valid() || self.create_button.is_loading() {
                return;
            }
            let caps = self.caps();
            let text = |allowed: bool, row: &adw::EntryRow| {
                let text = row.text().trim().to_owned();
                (allowed && !text.is_empty()).then_some(text)
            };
            let disappear = self
                .disappearing_choices
                .borrow()
                .get(self.disappearing_row.selected() as usize)
                .copied()
                .filter(|ms| *ms > 0 && self.disappearing_row.is_visible())
                .and_then(|timer| {
                    let kind = caps.disappear.disappear_settings.as_ref()?.types.first()?;
                    Some(DisappearingTimer {
                        kind: kind.clone(),
                        timer,
                    })
                });
            let params = CreateGroup {
                participants: self.members.borrow().iter().map(participant_id).collect(),
                name: text(caps.name.allowed, &self.name_row).map(|name| NameContent { name }),
                topic: text(caps.topic.allowed, &self.topic_row)
                    .map(|topic| TopicContent { topic }),
                username: text(caps.username.allowed, &self.username_row),
                avatar: None,
                disappear,
            };

            let Some(client) = session.bridges().provisioning_client(bridge).await else {
                toast!(self.obj(), bridge.status_text());
                return;
            };
            self.create_button.set_is_loading(true);
            let type_id = type_id.clone();
            let login_id = login.login_id();
            let handle = spawn_tokio!(async move {
                client
                    .create_group(&type_id, &params, Some(&login_id))
                    .await
            });
            let result = match handle.await.expect("task was not aborted") {
                Ok(created) => match created.mxid {
                    Some(room_id) => join_bridged_room(&session, &room_id)
                        .await
                        .map(|room| (room, created.failed_participants.len())),
                    None => Err(gettext("The bridge did not create the group")),
                },
                Err(error) => {
                    warn!("Could not create the bridged group: {error}");
                    Err(user_facing_error(&error))
                }
            };
            self.create_button.set_is_loading(false);

            match result {
                Ok((room, failed)) => {
                    let notice = (failed > 0).then(|| {
                        ngettext_f(
                            // Translators: Do NOT translate the content between '{' and '}',
                            // this is a variable name.
                            "1 member could not be added",
                            "{n} members could not be added",
                            u32::try_from(failed).unwrap_or(u32::MAX),
                            &[("n", &failed.to_string())],
                        )
                    });
                    if let Some(dialog) = self
                        .obj()
                        .ancestor(CreateDirectChatDialog::static_type())
                        .and_downcast::<CreateDirectChatDialog>()
                    {
                        dialog.open_room(room, notice);
                    }
                }
                Err(message) => toast!(self.obj(), message),
            }
        }
    }
}

glib::wrapper! {
    /// A form to create a group on a bridged network.
    pub struct NewGroupPage(ObjectSubclass<imp::NewGroupPage>)
        @extends gtk::Widget, adw::NavigationPage,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl NewGroupPage {
    /// A form for a group of `type_id` with `caps`.
    pub(super) fn new(
        session: &Session,
        bridge: &Bridge,
        login: &BridgeLogin,
        type_id: &str,
        caps: GroupTypeCapabilities,
    ) -> Self {
        let title = if caps.type_description.is_empty() {
            gettext("New Group")
        } else {
            gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is a
                // variable name. The type is the network's name for it, like "Group" or
                // "Channel".
                "New {type}",
                &[("type", &caps.type_description)],
            )
        };
        let obj: Self = glib::Object::builder().property("title", title).build();
        let imp = obj.imp();
        imp.session.set(Some(session));
        imp.bridge.set(bridge.clone()).expect("bridge is set once");
        imp.login.set(login.clone()).expect("login is set once");
        imp.type_id
            .set(type_id.to_owned())
            .expect("type is set once");
        imp.caps.set(caps).expect("capabilities are set once");
        imp.setup();
        obj
    }
}

/// Whether `text` fits a text field's limits.
fn text_ok(field: &GroupFieldCapability, text: &str) -> bool {
    if !field.allowed {
        return true;
    }
    let len = text.trim().chars().count();
    if len == 0 {
        return !field.required;
    }
    len >= field.min_length && (field.max_length == 0 || len <= field.max_length)
}
