use adw::{prelude::*, subclass::prelude::*};
use gtk::{glib, glib::clone};

mod group_page;
mod network_page;
mod search_results;
#[cfg(test)]
mod tests;
mod user;
mod user_list;

use self::{network_page::BridgedChatPage, user::DirectChatUser, user_list::DirectChatUserList};
use crate::{
    Window,
    components::{Avatar, PillSource, PillSourceRow, ToastableDialog},
    gettext,
    prelude::*,
    session::{Bridge, BridgeLogin, Room, Session, User},
    toast,
};

/// A page of the [`CreateDirectChatDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreateDirectChatDialogPage {
    /// The page when there is no search term.
    NoSearchTerm,
    /// The loading page.
    Loading,
    /// The page displaying the results.
    Results,
    /// The page when there are no results.
    Empty,
    /// The error page.
    Error,
}

impl CreateDirectChatDialogPage {
    /// Get the name of this page.
    const fn name(self) -> &'static str {
        match self {
            Self::NoSearchTerm => "no-search-term",
            Self::Loading => "loading",
            Self::Results => "results",
            Self::Empty => "empty",
            Self::Error => "error",
        }
    }
}

/// The state of the creation of a direct chat.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ChatCreation {
    /// No chat was requested for the current search term.
    #[default]
    None,
    /// A chat is being created.
    InProgress,
    /// The chat could not be created.
    Failed,
}

mod imp {
    use std::{cell::Cell, sync::LazyLock};

    use glib::subclass::{InitializingObject, Signal};

    use super::*;
    use crate::utils::LoadingState;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/create_direct_chat_dialog/mod.ui"
    )]
    #[properties(wrapper_type = super::CreateDirectChatDialog)]
    pub struct CreateDirectChatDialog {
        #[template_child]
        pub(super) navigation_view: TemplateChild<adw::NavigationView>,
        #[template_child]
        networks_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        networks_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) list_box: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) error_page: TemplateChild<adw::StatusPage>,
        /// The current session.
        #[property(get, set = Self::set_session, explicit_notify, nullable)]
        session: glib::WeakRef<Session>,
        /// The state of the creation of a direct chat.
        ///
        /// While it is not `None`, its page is shown instead of the results.
        chat_creation: Cell<ChatCreation>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CreateDirectChatDialog {
        const NAME: &'static str = "CreateDirectChatDialog";
        type Type = super::CreateDirectChatDialog;
        type ParentType = ToastableDialog;

        fn class_init(klass: &mut Self::Class) {
            PillSourceRow::ensure_type();

            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for CreateDirectChatDialog {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> =
                LazyLock::new(|| vec![Signal::builder("room-opened").build()]);
            SIGNALS.as_ref()
        }
    }

    impl WidgetImpl for CreateDirectChatDialog {}
    impl AdwDialogImpl for CreateDirectChatDialog {}
    impl ToastableDialogImpl for CreateDirectChatDialog {}

    #[gtk::template_callbacks]
    impl CreateDirectChatDialog {
        /// Set the current session.
        fn set_session(&self, session: Option<&Session>) {
            if self.session.upgrade().as_ref() == session {
                return;
            }

            if let Some(session) = session {
                self.bind_user_list(&DirectChatUserList::new(session));
                self.bind_networks(session);
            } else {
                self.list_box.unbind_model();
                self.networks_list.unbind_model();
            }

            self.session.set(session);
            self.obj().notify_session();
        }

        /// Search in the given user list, and present its results.
        pub(super) fn bind_user_list(&self, user_list: &DirectChatUserList) {
            // We don't need to disconnect this signal since the `DirectChatUserList` will
            // be disposed once unbound from the `gtk::ListBox`
            user_list.connect_loading_state_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |model| {
                    imp.update_view(model);
                }
            ));
            user_list.connect_items_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |model, _, _, _| {
                    imp.update_view(model);
                }
            ));

            user_list.connect_search_term_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    // The person moved on from the error. The view is updated when the new
                    // search starts.
                    if imp.chat_creation.get() == ChatCreation::Failed {
                        imp.chat_creation.set(ChatCreation::None);
                    }
                }
            ));

            self.search_entry
                .bind_property("text", user_list, "search-term")
                .sync_create()
                .build();

            self.list_box.bind_model(Some(user_list), |user| {
                let source = user
                    .downcast_ref::<PillSource>()
                    .expect("DirectChatUserList should only contain DirectChatUsers");
                let row = PillSourceRow::new();
                row.set_source(Some(source.clone()));

                row.upcast()
            });

            self.update_view(user_list);
        }

        /// List the accounts on bridged networks to start chats on.
        fn bind_networks(&self, session: &Session) {
            let bridges = session.bridges();
            let logins =
                gtk::FlattenListModel::new(Some(gtk::MapListModel::new(Some(bridges), |item| {
                    item.downcast_ref::<Bridge>()
                        .expect("items are bridges")
                        .logins()
                        .upcast()
                })));
            logins.connect_items_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |model, _, _, _| imp.networks_group.set_visible(model.n_items() > 0)
            ));
            self.networks_group.set_visible(logins.n_items() > 0);

            let obj = self.obj();
            self.networks_list.bind_model(
                Some(&logins),
                clone!(
                    #[weak]
                    obj,
                    #[weak]
                    session,
                    #[upgrade_or_else]
                    || adw::Bin::new().upcast(),
                    move |item| {
                        let login = item
                            .downcast_ref::<BridgeLogin>()
                            .expect("items are bridge logins");
                        network_row(&obj, &session, login).upcast()
                    }
                ),
            );
        }

        /// Set the visible page of the dialog.
        fn set_visible_page(&self, page: CreateDirectChatDialogPage) {
            self.stack.set_visible_child_name(page.name());
        }

        /// Update the view for the current state of the user list.
        fn update_view(&self, user_list: &DirectChatUserList) {
            if self.chat_creation.get() != ChatCreation::None {
                // Contacts can be picked before all the results have arrived. Late results
                // must not allow to pick another user now, nor hide that the chat could not
                // be created.
                return;
            }

            let page = match user_list.loading_state() {
                LoadingState::Initial => CreateDirectChatDialogPage::NoSearchTerm,
                LoadingState::Loading => CreateDirectChatDialogPage::Loading,
                LoadingState::Ready => {
                    if user_list.n_items() > 0 {
                        CreateDirectChatDialogPage::Results
                    } else {
                        CreateDirectChatDialogPage::Empty
                    }
                }
                LoadingState::Error => {
                    self.show_error(&gettext("An error occurred while searching for users"));
                    return;
                }
            };

            self.set_visible_page(page);
        }

        /// Show the given error message.
        fn show_error(&self, message: &str) {
            self.error_page.set_description(Some(message));
            self.set_visible_page(CreateDirectChatDialogPage::Error);
        }

        /// Create a direct chat with the user from the given row.
        #[template_callback]
        async fn create_direct_chat(&self, row: &gtk::ListBoxRow) {
            let Some(user) = row
                .downcast_ref::<PillSourceRow>()
                .and_then(PillSourceRow::source)
                .and_downcast::<User>()
            else {
                return;
            };

            self.chat_creation.set(ChatCreation::InProgress);
            self.set_visible_page(CreateDirectChatDialogPage::Loading);
            self.search_entry.set_sensitive(false);

            if let Ok(room) = user.get_or_create_direct_chat().await {
                self.obj().open_room(room, None);
            } else {
                self.chat_creation.set(ChatCreation::Failed);
                self.show_error(&gettext("Could not create a new Direct Chat"));
                self.search_entry.set_sensitive(true);
            }
        }
    }
}

glib::wrapper! {
    /// Dialog to create a new direct chat.
    pub struct CreateDirectChatDialog(ObjectSubclass<imp::CreateDirectChatDialog>)
        @extends gtk::Widget, adw::Dialog, ToastableDialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

impl CreateDirectChatDialog {
    pub fn new(session: &Session) -> Self {
        glib::Object::builder().property("session", session).build()
    }

    /// Go straight to starting a chat on the network of `bridge`, as
    /// `login`.
    pub(crate) fn show_network(&self, bridge: &Bridge, login: &BridgeLogin) {
        let Some(session) = self.session() else {
            return;
        };
        let page = BridgedChatPage::new(&session, bridge, login);
        self.imp().navigation_view.push(&page);
    }

    /// Show `room` in the window and close the dialog, with an optional
    /// toast in the window.
    pub(crate) fn open_room(&self, room: Room, notice: Option<String>) {
        let Some(window) = self
            .parent()
            .and_then(|widget| widget.root())
            .and_downcast::<Window>()
        else {
            return;
        };

        window.session_view().select_room(room);
        self.close();
        if let Some(notice) = notice {
            toast!(window, notice);
        }
        self.emit_by_name::<()>("room-opened", &[]);
    }

    /// Connect to the signal emitted when a room was opened from this dialog.
    pub(crate) fn connect_room_opened<F: Fn(&Self) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "room-opened",
            true,
            glib::closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }
}

/// The row of one account on a bridged network.
fn network_row(
    dialog: &CreateDirectChatDialog,
    session: &Session,
    login: &BridgeLogin,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .activatable(true)
        .use_markup(false)
        .build();
    login
        .bind_property("name", &row, "subtitle")
        .sync_create()
        .build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let Some(bridge) = login.bridge() else {
        return row;
    };
    bridge
        .bind_property("network-name", &row, "title")
        .sync_create()
        .build();
    let avatar = Avatar::new();
    avatar.set_size(32);
    avatar.set_data(Some(bridge.network_avatar()));
    avatar.set_valign(gtk::Align::Center);
    row.add_prefix(&avatar);

    row.connect_activated(clone!(
        #[weak]
        dialog,
        #[weak]
        session,
        #[weak]
        login,
        move |_| {
            let Some(bridge) = login.bridge() else {
                return;
            };
            let page = BridgedChatPage::new(&session, &bridge, &login);
            dialog.imp().navigation_view.push(&page);
        }
    ));
    row
}
