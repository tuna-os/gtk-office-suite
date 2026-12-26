use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gio, glib, glib::clone};
use tracing::warn;

use crate::{
    Application, SETTINGS_KEY_RUN_IN_BACKGROUND,
    components::{CheckLoadingRow, EntryAddRow, RemovableRow, SwitchLoadingRow},
    i18n::gettext_f,
    session::{
        NOTIFICATION_POLICY_KEY, NotificationPolicy, NotificationsGlobalSetting,
        NotificationsSettings, is_shared, shared_settings,
    },
    spawn, toast,
    unified_push::{lifecycle, setup},
    utils::{BoundObjectWeakRef, PlaceholderObject, SingleItemListModel},
};

/// What the row of the shared policy says about the reach of the choice: it
/// promises the other apps only where the setting really is `shared` with them.
fn policy_subtitle(shared: bool) -> String {
    if shared {
        gettext("Shared with the other apps of the suite.")
    } else {
        gettext("For this app only. The other apps of the suite keep their own choice.")
    }
}

/// Set up the row of the suite's shared notification policy, bound both ways to
/// the policy in `settings`. The binding also makes the row insensitive while
/// the key is not writable. Without settings (no schema installed), the row and
/// its group are hidden.
fn set_up_policy_row(
    group: &adw::PreferencesGroup,
    row: &adw::ComboRow,
    settings: Option<&gio::Settings>,
) {
    group.set_visible(settings.is_some());
    row.set_subtitle(&policy_subtitle(settings.is_some_and(is_shared)));

    let labels = NotificationPolicy::ALL.map(|policy| match policy {
        NotificationPolicy::All => gettext("All messages"),
        NotificationPolicy::Mentions => gettext("Only messages addressed to you"),
        NotificationPolicy::None => gettext("None"),
    });
    let labels = labels.each_ref().map(String::as_str);
    row.set_model(Some(&gtk::StringList::new(&labels)));

    let Some(settings) = settings else {
        return;
    };
    settings
        .bind(NOTIFICATION_POLICY_KEY, row, "selected")
        .mapping(|value, _| {
            let policy = NotificationPolicy::from_setting(value.str()?);
            let position = NotificationPolicy::ALL.iter().position(|p| *p == policy)?;
            Some(u32::try_from(position).ok()?.to_value())
        })
        .set_mapping(|value, _| {
            let position = value.get::<u32>().ok()?;
            let policy = NotificationPolicy::ALL.get(usize::try_from(position).ok()?)?;
            Some(policy.as_setting().to_variant())
        })
        .build();
}

mod imp {
    use std::{
        cell::{Cell, RefCell},
        marker::PhantomData,
    };

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/account_settings/notifications_page.ui")]
    #[properties(wrapper_type = super::NotificationsPage)]
    pub struct NotificationsPage {
        #[template_child]
        account_row: TemplateChild<SwitchLoadingRow>,
        #[template_child]
        session_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        background_row: TemplateChild<SwitchLoadingRow>,
        #[template_child]
        push_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        push_distributor_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        push_gateway_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        push_row: TemplateChild<SwitchLoadingRow>,
        #[template_child]
        global: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        policy_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        policy_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        global_all_row: TemplateChild<CheckLoadingRow>,
        #[template_child]
        global_direct_row: TemplateChild<CheckLoadingRow>,
        #[template_child]
        global_mentions_row: TemplateChild<CheckLoadingRow>,
        #[template_child]
        keywords: TemplateChild<gtk::ListBox>,
        #[template_child]
        keywords_add_row: TemplateChild<EntryAddRow>,
        /// The notifications settings of the current session.
        #[property(get, set = Self::set_notifications_settings, explicit_notify)]
        notifications_settings: BoundObjectWeakRef<NotificationsSettings>,
        /// Whether the account section is busy.
        #[property(get)]
        account_loading: Cell<bool>,
        /// Whether the background section is busy.
        #[property(get)]
        background_loading: Cell<bool>,
        /// Whether the push section is busy.
        #[property(get)]
        push_loading: Cell<bool>,
        /// Whether the global section is busy.
        #[property(get)]
        global_loading: Cell<bool>,
        /// The global notifications setting, as a string.
        #[property(get = Self::global_setting, set = Self::set_global_setting)]
        global_setting: PhantomData<String>,
        background_setting_handler: RefCell<Option<glib::SignalHandlerId>>,
        push_distributors: RefCell<Vec<String>>,
        available_push_distributors: RefCell<Vec<String>>,
        push_distributor_found: Cell<bool>,
        push_enabled: Cell<bool>,
        push_load_generation: Cell<u64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NotificationsPage {
        const NAME: &'static str = "NotificationsPage";
        type Type = super::NotificationsPage;
        type ParentType = adw::PreferencesPage;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);

            klass.install_property_action("notifications.set-global-default", "global-setting");
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for NotificationsPage {
        fn constructed(&self) {
            self.parent_constructed();

            // The shared policy is for the whole app: it does not depend on the
            // notifications settings of the session.
            set_up_policy_row(
                &self.policy_group,
                &self.policy_row,
                shared_settings().as_ref(),
            );

            self.update_background();
            self.update_push_controls();
            let handler = Application::default().settings().connect_changed(
                Some(SETTINGS_KEY_RUN_IN_BACKGROUND),
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _| {
                        imp.update_background();
                    }
                ),
            );
            self.background_setting_handler.replace(Some(handler));
        }

        fn dispose(&self) {
            if let Some((handler, app)) = self
                .background_setting_handler
                .take()
                .zip(gio::Application::default().and_downcast::<Application>())
            {
                app.settings().disconnect(handler);
            }
        }
    }

    impl WidgetImpl for NotificationsPage {}
    impl PreferencesPageImpl for NotificationsPage {}

    #[gtk::template_callbacks]
    impl NotificationsPage {
        /// Set the notifications settings of the current session.
        fn set_notifications_settings(
            &self,
            notifications_settings: Option<&NotificationsSettings>,
        ) {
            if self.notifications_settings.obj().as_ref() == notifications_settings {
                return;
            }

            self.notifications_settings.disconnect_signals();

            if let Some(settings) = notifications_settings {
                let account_enabled_handler = settings.connect_account_enabled_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_account();
                    }
                ));
                let session_enabled_handler = settings.connect_session_enabled_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_session();
                    }
                ));
                let global_setting_handler = settings.connect_global_setting_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_global();
                    }
                ));

                self.notifications_settings.set(
                    settings,
                    vec![
                        account_enabled_handler,
                        session_enabled_handler,
                        global_setting_handler,
                    ],
                );

                let extra_items = SingleItemListModel::new(Some(&PlaceholderObject::new("add")));

                let all_items = gio::ListStore::new::<glib::Object>();
                all_items.append(&settings.keywords_list());
                all_items.append(&extra_items);

                let flattened_list = gtk::FlattenListModel::new(Some(all_items));
                self.keywords.bind_model(
                    Some(&flattened_list),
                    clone!(
                        #[weak(rename_to = imp)]
                        self,
                        #[upgrade_or_else]
                        || { adw::ActionRow::new().upcast() },
                        move |item| imp.create_keyword_row(item)
                    ),
                );
            } else {
                self.keywords.bind_model(
                    None::<&gio::ListModel>,
                    clone!(
                        #[weak(rename_to = imp)]
                        self,
                        #[upgrade_or_else]
                        || { adw::ActionRow::new().upcast() },
                        move |item| imp.create_keyword_row(item)
                    ),
                );
            }

            self.update_account();
            if notifications_settings.is_some() {
                let generation = self.push_load_generation.get().wrapping_add(1);
                self.push_load_generation.set(generation);
                spawn!(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    async move {
                        imp.load_push_settings(generation).await;
                    }
                ));
            } else {
                self.push_load_generation
                    .set(self.push_load_generation.get().wrapping_add(1));
                self.push_enabled.set(false);
                self.push_row.set_is_active(false);
                self.push_gateway_row.set_text("");
                self.push_distributors.replace(Vec::new());
                self.available_push_distributors.replace(Vec::new());
                self.push_distributor_found.set(false);
                self.push_distributor_row
                    .set_model(Some(&gtk::StringList::new(&[] as &[&str])));
                self.set_push_loading(false);
                self.update_push_controls();
            }
            self.obj().notify_notifications_settings();
        }

        /// Update the account row.
        fn update_account(&self) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            let checked = settings.account_enabled();
            self.account_row.set_is_active(checked);
            self.account_row.set_sensitive(!self.account_loading.get());

            // Other sections will be disabled or not.
            self.update_session();
        }

        /// Set the loading state of the account row.
        fn set_account_loading(&self, loading: bool) {
            self.account_loading.set(loading);
            self.obj().notify_account_loading();
        }

        /// Set the account setting.
        #[template_callback]
        async fn set_account_enabled(&self) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            let enabled = self.account_row.is_active();
            if enabled == settings.account_enabled() {
                // Nothing to do.
                return;
            }

            self.account_row.set_sensitive(false);
            self.set_account_loading(true);

            if settings.set_account_enabled(enabled).await.is_err() {
                let msg = if enabled {
                    gettext("Could not enable account notifications")
                } else {
                    gettext("Could not disable account notifications")
                };
                toast!(self.obj(), msg);
            }

            self.set_account_loading(false);
            self.update_account();
        }

        /// Update the session row.
        fn update_session(&self) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            self.session_row.set_active(settings.session_enabled());
            self.session_row.set_sensitive(settings.account_enabled());

            // Other sections will be disabled or not.
            self.update_global();
            self.update_keywords();
        }

        /// Set the session setting.
        #[template_callback]
        fn set_session_enabled(&self) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            settings.set_session_enabled(self.session_row.is_active());
        }

        /// Update the background running row.
        fn update_background(&self) {
            let enabled = Application::default().run_in_background();
            self.background_row.set_is_active(enabled);
            self.background_row
                .set_sensitive(!self.background_loading.get());
        }

        /// Load the saved state and the distributors available on the bus.
        async fn load_push_settings(&self, generation: u64) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };
            let Some(session) = settings.session() else {
                return;
            };
            let session_id = session.session_id();
            let app = Application::default();
            let (preferred_distributor, preferred_gateway) =
                session.settings().unified_push_settings();
            let saved = app
                .push_registrations()
                .borrow()
                .settings_for_session(&session_id);
            self.set_push_loading(true);

            let mut distributors = if let Some(connection) = app.dbus_connection() {
                match setup::distributors(&connection).await {
                    Ok(distributors) => distributors,
                    Err(error) => {
                        warn!("Could not find UnifiedPush distributors: {error}");
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            if generation != self.push_load_generation.get() {
                return;
            }
            self.restore_push_settings(
                distributors,
                preferred_distributor,
                preferred_gateway,
                saved,
            );
            self.set_push_loading(false);
            self.update_push_controls();
        }

        fn restore_push_settings(
            &self,
            mut distributors: Vec<String>,
            preferred_distributor: String,
            preferred_gateway: String,
            saved: Option<crate::unified_push::PushSettings>,
        ) {
            self.push_distributor_found.set(!distributors.is_empty());
            self.available_push_distributors
                .replace(distributors.clone());

            let selected_distributor = saved
                .as_ref()
                .map(|saved| saved.distributor.as_str())
                .or_else(|| {
                    (!preferred_distributor.is_empty()).then_some(preferred_distributor.as_str())
                });
            let saved_distributor = saved
                .as_ref()
                .map(|saved| saved.distributor.as_str())
                .unwrap_or(&preferred_distributor);
            if !saved_distributor.is_empty()
                && !distributors.iter().any(|name| name == saved_distributor)
            {
                distributors.push(saved_distributor.to_owned());
            }

            let labels: Vec<_> = distributors.iter().map(String::as_str).collect();
            self.push_distributor_row
                .set_model(Some(&gtk::StringList::new(&labels)));
            self.push_distributors.replace(distributors);
            let selected = selected_distributor
                .and_then(|name| {
                    self.push_distributors
                        .borrow()
                        .iter()
                        .position(|distributor| distributor == name)
                })
                .and_then(|position| u32::try_from(position).ok())
                .unwrap_or(u32::MAX);
            self.push_distributor_row.set_selected(selected);
            self.push_gateway_row.set_text(
                saved
                    .as_ref()
                    .map_or(preferred_gateway.as_str(), |saved| saved.gateway.as_str()),
            );
            let enabled = saved.as_ref().is_some_and(|saved| saved.enabled);
            self.push_enabled.set(enabled);
            self.push_row.set_is_active(enabled);

            let description = if self.push_distributor_found.get() {
                gettext(
                    "Push is off by default. Choose a distributor and an HTTPS gateway to enable it.",
                )
            } else {
                gettext(
                    "No UnifiedPush distributor was found. Start or install one to enable push notifications.",
                )
            };
            self.push_group.set_description(Some(&description));
        }

        /// Update push control sensitivity after a selection or URL change.
        #[template_callback]
        fn update_push_controls(&self) {
            let enabled = self.push_enabled.get();
            let loading = self.push_loading.get();
            let distributor = self.selected_push_distributor();
            let distributor_available = distributor.as_ref().is_some_and(|distributor| {
                self.available_push_distributors
                    .borrow()
                    .contains(distributor)
            });
            if !loading
                && !enabled
                && let Some(settings) = self.notifications_settings.obj()
                && let Some(session) = settings.session()
            {
                session.settings().set_unified_push_settings(
                    distributor.clone().unwrap_or_default(),
                    self.push_gateway_row.text().to_string(),
                );
            }
            let can_enable = distributor_available
                && setup::can_enable_push(distributor.as_deref(), &self.push_gateway_row.text());
            self.push_distributor_row
                .set_sensitive(!loading && !enabled && self.push_distributor_found.get());
            self.push_gateway_row.set_sensitive(!loading && !enabled);
            self.push_row
                .set_sensitive(!loading && (enabled || can_enable));
        }

        fn selected_push_distributor(&self) -> Option<String> {
            let position = usize::try_from(self.push_distributor_row.selected()).ok()?;
            self.push_distributors.borrow().get(position).cloned()
        }

        fn set_push_loading(&self, loading: bool) {
            self.push_loading.set(loading);
            self.obj().notify_push_loading();
        }

        fn reset_push_after_failure(&self) {
            self.push_enabled.set(false);
            self.push_row.set_is_active(false);
        }

        /// Enable or disable push for the current session.
        #[template_callback]
        async fn set_push_enabled(&self) {
            if self.push_loading.get() {
                return;
            }

            let enabled = self.push_row.is_active();
            if enabled == self.push_enabled.get() {
                return;
            }

            let Some(settings) = self.notifications_settings.obj() else {
                self.push_row.set_is_active(false);
                self.update_push_controls();
                return;
            };
            let Some(session) = settings.session() else {
                self.push_row.set_is_active(false);
                self.update_push_controls();
                return;
            };

            let app = Application::default();
            let session_id = session.session_id();
            let client = session.client();
            let registrations = app.push_registrations();
            self.set_push_loading(true);

            if enabled {
                let distributor = self.selected_push_distributor();
                let gateway = self.push_gateway_row.text();
                let Some(distributor) = distributor.filter(|distributor| {
                    self.available_push_distributors
                        .borrow()
                        .contains(distributor)
                        && setup::can_enable_push(Some(distributor), &gateway)
                }) else {
                    self.push_row.set_is_active(false);
                    self.set_push_loading(false);
                    self.update_push_controls();
                    return;
                };
                let Some(connection) = app.dbus_connection() else {
                    toast!(self.obj(), gettext("Could not enable push notifications"));
                    self.reset_push_after_failure();
                    self.set_push_loading(false);
                    self.update_push_controls();
                    return;
                };

                let data_dir = crate::utils::DataType::Persistent
                    .dir_path()
                    .join(&session_id);
                if lifecycle::enable(
                    &connection,
                    registrations,
                    &client,
                    &session_id,
                    &data_dir,
                    &distributor,
                    &gateway,
                )
                .await
                .is_err()
                {
                    warn!("Could not enable UnifiedPush for this session");
                    toast!(self.obj(), gettext("Could not enable push notifications"));
                    self.reset_push_after_failure();
                } else {
                    self.push_enabled.set(true);
                }
            } else {
                let connection = app.dbus_connection();
                lifecycle::disable(connection.as_ref(), registrations, &client, &session_id).await;
                self.push_enabled.set(false);
            }

            self.set_push_loading(false);
            self.update_push_controls();
        }

        /// Set the loading state of the background row.
        fn set_background_loading(&self, loading: bool) {
            self.background_loading.set(loading);
            self.obj().notify_background_loading();
        }

        /// Toggle running in the background through the Background portal.
        #[template_callback]
        async fn set_run_in_background(&self) {
            let app = Application::default();
            let enabled = self.background_row.is_active();
            if enabled == app.run_in_background() {
                return;
            }

            if !enabled {
                if let Err(error) = app
                    .settings()
                    .set_boolean(SETTINGS_KEY_RUN_IN_BACKGROUND, false)
                {
                    warn!("Could not save background running setting: {error}");
                }
                self.update_background();
                return;
            }

            self.background_row.set_sensitive(false);
            self.set_background_loading(true);

            match Application::request_background(true).await {
                Ok(true) => {
                    if let Err(error) = app
                        .settings()
                        .set_boolean(SETTINGS_KEY_RUN_IN_BACKGROUND, true)
                    {
                        warn!("Could not save background running setting: {error}");
                        toast!(self.obj(), gettext("Could not save background setting"));
                    }
                }
                Ok(false) => {
                    toast!(
                        self.obj(),
                        gettext("Background running permission was denied")
                    );
                }
                Err(error) => {
                    warn!("Could not request background running permission: {error}");
                    toast!(self.obj(), gettext("Could not enable background running"));
                }
            }

            self.set_background_loading(false);
            self.update_background();
        }

        /// The global notifications setting, as a string.
        fn global_setting(&self) -> String {
            let Some(settings) = self.notifications_settings.obj() else {
                return String::new();
            };

            settings.global_setting().as_str().to_owned()
        }

        /// Update the global section.
        fn update_global(&self) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            // Updates the active radio button.
            self.obj().notify_global_setting();

            let sensitive = settings.account_enabled()
                && settings.session_enabled()
                && !self.global_loading.get();
            self.global.set_sensitive(sensitive);
        }

        /// Set the global setting, as a string.
        fn set_global_setting(&self, default: &str) {
            let default = NotificationsGlobalSetting::from_str(default);

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.set_global_setting_inner(default).await;
                }
            ));
        }

        /// Propagate the global setting.
        async fn set_global_setting_inner(&self, setting: NotificationsGlobalSetting) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            if setting == settings.global_setting() {
                // Nothing to do.
                return;
            }

            self.global.set_sensitive(false);
            self.set_global_loading(true, setting);

            if settings.set_global_setting(setting).await.is_err() {
                toast!(
                    self.obj(),
                    gettext("Could not change global notifications setting"),
                );
            }

            self.set_global_loading(false, setting);
            self.update_global();
        }

        /// Set the loading state of the global section.
        fn set_global_loading(&self, loading: bool, setting: NotificationsGlobalSetting) {
            // Only show the spinner on the selected one.
            self.global_all_row
                .set_is_loading(loading && setting == NotificationsGlobalSetting::All);
            self.global_direct_row.set_is_loading(
                loading && setting == NotificationsGlobalSetting::DirectAndMentions,
            );
            self.global_mentions_row
                .set_is_loading(loading && setting == NotificationsGlobalSetting::MentionsOnly);

            self.global_loading.set(loading);
            self.obj().notify_global_loading();
        }

        /// Update the section about keywords.
        #[template_callback]
        fn update_keywords(&self) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            let sensitive = settings.account_enabled() && settings.session_enabled();
            self.keywords.set_sensitive(sensitive);

            if !sensitive {
                // Nothing else to update.
                return;
            }

            self.keywords_add_row
                .set_inhibit_add(!self.can_add_keyword());
        }

        /// Create a row in the keywords list for the given item.
        fn create_keyword_row(&self, item: &glib::Object) -> gtk::Widget {
            let Some(string_obj) = item.downcast_ref::<gtk::StringObject>() else {
                // It can only be the dummy item to add a new keyword.
                return self.keywords_add_row.clone().upcast();
            };

            let keyword = string_obj.string();
            let row = RemovableRow::new();
            row.set_title(&keyword);
            row.set_remove_button_tooltip_text(Some(gettext_f(
                "Remove “{keyword}”",
                &[("keyword", &keyword)],
            )));

            row.connect_remove(clone!(
                #[weak(rename_to = imp)]
                self,
                move |row| {
                    imp.remove_keyword(row);
                }
            ));

            row.upcast()
        }

        /// Remove the keyword from the given row.
        fn remove_keyword(&self, row: &RemovableRow) {
            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            row.set_is_loading(true);

            let obj = self.obj();
            spawn!(clone!(
                #[weak]
                obj,
                #[weak]
                row,
                async move {
                    if settings.remove_keyword(row.title().into()).await.is_err() {
                        toast!(obj, gettext("Could not remove notification keyword"));
                    }

                    row.set_is_loading(false);
                }
            ));
        }

        /// Whether we can add the keyword that is currently in the entry.
        fn can_add_keyword(&self) -> bool {
            // Cannot add a keyword if section is disabled.
            if !self.keywords.is_sensitive() {
                return false;
            }

            // Cannot add a keyword if a keyword is already being added.
            if self.keywords_add_row.is_loading() {
                return false;
            }

            let text = self.keywords_add_row.text().to_lowercase();

            // Cannot add an empty keyword.
            if text.is_empty() {
                return false;
            }

            // Cannot add a keyword without the API.
            let Some(settings) = self.notifications_settings.obj() else {
                return false;
            };

            // Cannot add a keyword that already exists.
            let keywords_list = settings.keywords_list();
            for keyword_obj in keywords_list.iter::<glib::Object>() {
                let Ok(keyword_obj) = keyword_obj else {
                    break;
                };

                if keyword_obj
                    .downcast_ref::<gtk::StringObject>()
                    .map(gtk::StringObject::string)
                    .is_some_and(|keyword| keyword.to_lowercase() == text)
                {
                    return false;
                }
            }

            true
        }

        /// Add the keyword that is currently in the entry.
        #[template_callback]
        async fn add_keyword(&self) {
            if !self.can_add_keyword() {
                return;
            }

            let Some(settings) = self.notifications_settings.obj() else {
                return;
            };

            self.keywords_add_row.set_is_loading(true);

            let keyword = self.keywords_add_row.text().into();

            if settings.add_keyword(keyword).await.is_err() {
                toast!(self.obj(), gettext("Could not add notification keyword"));
            } else {
                // Adding the keyword was successful, reset the entry.
                self.keywords_add_row.set_text("");
            }

            self.keywords_add_row.set_is_loading(false);
            self.update_keywords();
        }
    }
}

glib::wrapper! {
    /// Preferences page to edit global notification settings.
    pub struct NotificationsPage(ObjectSubclass<imp::NotificationsPage>)
        @extends gtk::Widget, adw::PreferencesPage,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl NotificationsPage {
    pub fn new(notifications_settings: &NotificationsSettings) -> Self {
        glib::Object::builder()
            .property("notifications-settings", notifications_settings)
            .build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::memory_settings;

    /// The group and the row of the shared policy, set up with the given
    /// settings.
    fn policy_row(settings: Option<&gio::Settings>) -> (adw::PreferencesGroup, adw::ComboRow) {
        adw::init().expect("libadwaita should initialize");

        let group = adw::PreferencesGroup::new();
        let row = adw::ComboRow::new();
        group.add(&row);
        set_up_policy_row(&group, &row, settings);
        (group, row)
    }

    #[gtk::test]
    fn policy_row_follows_the_setting_and_writes_it() {
        let settings = memory_settings();
        settings
            .set_string(NOTIFICATION_POLICY_KEY, "mentions")
            .unwrap();
        let (group, row) = policy_row(Some(&settings));
        assert!(group.get_visible() && row.is_sensitive());
        assert_eq!(row.selected(), 1);

        // Changed elsewhere: the row follows.
        settings
            .set_string(NOTIFICATION_POLICY_KEY, "none")
            .unwrap();
        while glib::MainContext::default().iteration(false) {}
        assert_eq!(row.selected(), 2);
        assert_eq!(settings.string(NOTIFICATION_POLICY_KEY), "none");

        for (position, value) in [(0, "all"), (1, "mentions"), (2, "none")] {
            row.set_selected(position);
            assert_eq!(settings.string(NOTIFICATION_POLICY_KEY), value);
        }
    }

    #[gtk::test]
    fn policy_row_does_not_promise_sharing_without_dconf() {
        // The in-memory backend is private to the process, as the keyfile of the
        // Flatpak is private to the app.
        let (_group, row) = policy_row(Some(&memory_settings()));
        assert_eq!(row.subtitle().unwrap(), policy_subtitle(false));
        assert!(policy_subtitle(false).starts_with("For this app only."));
        assert!(policy_subtitle(true).starts_with("Shared with the other apps"));
    }

    #[gtk::test]
    fn policy_row_is_hidden_without_the_schema() {
        let (group, _row) = policy_row(None);
        assert!(!group.get_visible());
    }

    #[gtk::test]
    fn failed_push_enable_returns_the_switch_to_off() {
        let settings = glib::Object::builder::<NotificationsSettings>().build();
        let page = NotificationsPage::new(&settings);
        page.imp().set_push_loading(true);
        page.imp().push_enabled.set(true);
        page.imp().push_row.set_is_active(true);

        page.imp().reset_push_after_failure();

        assert!(!page.imp().push_row.is_active());
        assert!(!page.imp().push_enabled.get());
    }

    #[gtk::test]
    fn push_switch_is_insensitive_without_a_distributor() {
        let settings = glib::Object::builder::<NotificationsSettings>().build();
        let page = NotificationsPage::new(&settings);
        page.imp().set_push_loading(true);
        page.imp()
            .restore_push_settings(Vec::new(), String::new(), String::new(), None);
        page.imp().set_push_loading(false);
        page.imp().update_push_controls();

        assert!(!page.imp().push_row.is_sensitive());
        assert_eq!(
            page.imp().push_group.description().unwrap(),
            gettext(
                "No UnifiedPush distributor was found. Start or install one to enable push notifications."
            )
        );
    }

    #[gtk::test]
    fn push_switch_is_insensitive_with_an_invalid_gateway() {
        let settings = glib::Object::builder::<NotificationsSettings>().build();
        let page = NotificationsPage::new(&settings);
        page.imp().set_push_loading(true);
        page.imp().restore_push_settings(
            vec!["org.unifiedpush.Distributor.test".to_owned()],
            "org.unifiedpush.Distributor.test".to_owned(),
            "http://gateway.example.org".to_owned(),
            None,
        );
        page.imp().set_push_loading(false);
        page.imp().update_push_controls();

        assert!(!page.imp().push_row.is_sensitive());
    }

    #[gtk::test]
    fn saved_push_settings_are_shown_when_the_page_opens() {
        let settings = glib::Object::builder::<NotificationsSettings>().build();
        let page = NotificationsPage::new(&settings);
        page.imp().set_push_loading(true);

        page.imp().restore_push_settings(
            vec!["org.unifiedpush.Distributor.test".to_owned()],
            String::new(),
            String::new(),
            Some(crate::unified_push::PushSettings {
                enabled: true,
                distributor: "org.unifiedpush.Distributor.test".to_owned(),
                gateway: "https://gateway.example.org".to_owned(),
            }),
        );
        page.imp().set_push_loading(false);
        page.imp().update_push_controls();

        assert!(page.imp().push_row.is_active());
        assert_eq!(page.imp().push_distributor_row.selected(), 0);
        assert_eq!(
            page.imp().push_gateway_row.text(),
            "https://gateway.example.org"
        );
    }
}
