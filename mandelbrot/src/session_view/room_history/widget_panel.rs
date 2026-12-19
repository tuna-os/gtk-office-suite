use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use tracing::error;
use webkit6::prelude::{PolicyDecisionExt, WebViewExt};

use crate::{
    session::{Room, RoomWidget},
    spawn,
    utils::BoundObject,
};

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/widget_panel.ui")]
    #[properties(wrapper_type = super::WidgetPanel)]
    pub struct WidgetPanel {
        #[template_child]
        window_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        progress_bar: TemplateChild<gtk::ProgressBar>,
        #[template_child]
        stack: TemplateChild<gtk::Stack>,
        #[template_child]
        error_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        webview_container: TemplateChild<adw::Bin>,
        #[template_child]
        reload_button: TemplateChild<gtk::Button>,
        #[template_child]
        open_external_button: TemplateChild<gtk::Button>,
        /// The room owning the displayed widget.
        room: glib::WeakRef<Room>,
        /// The widget currently displayed in this panel.
        #[property(get, nullable)]
        widget: BoundObject<RoomWidget>,
        /// Ephemeral `WebKit` network session shared across widgets opened in
        /// this panel, keeping widget storage isolated from the system browser.
        network_session: OnceCell<webkit6::NetworkSession>,
        /// Active `WebKitWebView`, created on open and destroyed on close.
        web_view: RefCell<Option<webkit6::WebView>>,
        /// The currently resolved URL loaded in `web_view`.
        active_url: RefCell<Option<String>>,
        /// Whether the most recent load failed with an error.
        has_load_error: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WidgetPanel {
        const NAME: &'static str = "RoomHistoryWidgetPanel";
        type Type = super::WidgetPanel;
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
    impl ObjectImpl for WidgetPanel {
        fn dispose(&self) {
            self.clear_inner(false);
        }
    }

    impl WidgetImpl for WidgetPanel {}
    impl BinImpl for WidgetPanel {}

    #[gtk::template_callbacks]
    impl WidgetPanel {
        /// Whether the current widget expects us to wait for full load before
        /// showing its webview.
        fn wait_for_iframe_load(&self) -> bool {
            self.widget
                .obj()
                .is_none_or(|widget| widget.wait_for_iframe_load())
        }

        /// Get or initialize the isolated ephemeral `WebKit` network session.
        fn network_session(&self) -> &webkit6::NetworkSession {
            self.network_session
                .get_or_init(webkit6::NetworkSession::new_ephemeral)
        }

        /// Build a hardened `WebKitGTK` webview wired to this panel's state.
        fn create_web_view(&self) -> webkit6::WebView {
            let settings = webkit6::Settings::new();
            settings.set_enable_javascript(true);
            settings.set_enable_webgl(true);
            settings.set_enable_webaudio(true);
            settings.set_allow_file_access_from_file_urls(false);
            settings.set_allow_universal_access_from_file_urls(false);
            settings.set_allow_top_navigation_to_data_urls(false);
            settings.set_javascript_can_open_windows_automatically(false);
            settings.set_enable_developer_extras(cfg!(debug_assertions));

            let web_view = webkit6::WebView::builder()
                .network_session(self.network_session())
                .settings(&settings)
                .vexpand(true)
                .hexpand(true)
                .build();

            web_view.connect_load_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, event| {
                    imp.handle_load_changed(event);
                }
            ));

            web_view.connect_estimated_load_progress_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |view| {
                    imp.progress_bar
                        .set_fraction(view.estimated_load_progress());
                }
            ));

            web_view.connect_load_failed(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                false,
                move |view, _, failing_uri, error| imp.handle_load_failed(view, failing_uri, error)
            ));

            web_view.connect_decide_policy(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                false,
                move |_, decision, decision_type| imp.handle_decide_policy(decision, decision_type)
            ));

            web_view.connect_create(clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                None,
                move |_, nav_action| {
                    if let Some(uri) = nav_action.request().and_then(|req| req.uri())
                        && is_http_or_https(uri.as_str())
                    {
                        imp.launch_external_uri(uri.as_str());
                    }
                    None
                }
            ));

            web_view.connect_close(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.close();
                }
            ));

            web_view
        }

        /// Handle `WebKit` load lifecycle events, respecting
        /// `waitForIframeLoad`.
        fn handle_load_changed(&self, event: webkit6::LoadEvent) {
            match event {
                webkit6::LoadEvent::Started => {
                    self.has_load_error.set(false);
                    self.progress_bar.set_fraction(0.05);
                    self.progress_bar.set_visible(true);
                    self.stack.set_visible_child_name("loading");
                }
                webkit6::LoadEvent::Committed => {
                    if !self.wait_for_iframe_load() && !self.has_load_error.get() {
                        self.stack.set_visible_child_name("content");
                    }
                }
                webkit6::LoadEvent::Finished => {
                    self.progress_bar.set_visible(false);
                    if !self.has_load_error.get() {
                        self.stack.set_visible_child_name("content");
                    }
                }
                _ => {}
            }
        }

        /// Handle `WebKit` load errors for the main widget resource.
        fn handle_load_failed(
            &self,
            view: &webkit6::WebView,
            failing_uri: &str,
            error: &glib::Error,
        ) -> bool {
            if error.matches(webkit6::NetworkError::Cancelled) {
                return false;
            }

            let matches_main = self.active_url.borrow().as_deref() == Some(failing_uri)
                || view
                    .uri()
                    .is_none_or(|current_uri| current_uri.as_str() == failing_uri);
            if !matches_main {
                return false;
            }

            self.has_load_error.set(true);
            self.progress_bar.set_visible(false);
            self.error_page.set_description(Some(error.message()));
            self.stack.set_visible_child_name("error");
            true
        }

        /// Restrict top-level navigation to HTTP(S) and redirect new-window
        /// links to the user's system browser.
        fn handle_decide_policy(
            &self,
            decision: &webkit6::PolicyDecision,
            decision_type: webkit6::PolicyDecisionType,
        ) -> bool {
            match decision_type {
                webkit6::PolicyDecisionType::NavigationAction => {
                    let allowed = decision
                        .downcast_ref::<webkit6::NavigationPolicyDecision>()
                        .and_then(webkit6::NavigationPolicyDecision::navigation_action)
                        .and_then(|action| action.request())
                        .and_then(|req| req.uri())
                        .is_some_and(|uri| is_allowed_widget_uri(uri.as_str()));

                    if allowed {
                        false
                    } else {
                        decision.ignore();
                        true
                    }
                }
                webkit6::PolicyDecisionType::NewWindowAction => {
                    if let Some(uri) = decision
                        .downcast_ref::<webkit6::NavigationPolicyDecision>()
                        .and_then(webkit6::NavigationPolicyDecision::navigation_action)
                        .and_then(|action| action.request())
                        .and_then(|req| req.uri())
                        && is_http_or_https(uri.as_str())
                    {
                        self.launch_external_uri(uri.as_str());
                    }
                    decision.ignore();
                    true
                }
                _ => false,
            }
        }

        /// Open an HTTP(S) URI in the user's default browser.
        fn launch_external_uri(&self, uri: &str) {
            let uri = uri.to_owned();
            let window = self.obj().root().and_downcast::<gtk::Window>();
            spawn!(async move {
                if let Err(error) = gtk::UriLauncher::new(&uri)
                    .launch_future(window.as_ref())
                    .await
                {
                    error!("Could not open widget URI externally: {error}");
                }
            });
        }

        /// Open the given widget in the context of `room`.
        pub(super) fn set_room_and_widget(&self, room: Option<&Room>, widget: Option<&RoomWidget>) {
            let (Some(room), Some(widget)) = (room, widget) else {
                self.clear();
                return;
            };

            let same_widget = self.widget.obj().as_ref() == Some(widget)
                && self.room.upgrade().as_ref() == Some(room);
            if same_widget {
                return;
            }

            self.clear();

            self.room.set(Some(room));

            let changed_handler = widget.connect_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.handle_widget_updated();
                }
            ));
            let removed_handler = widget.connect_removed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.close();
                }
            ));

            self.widget
                .set(widget.clone(), vec![changed_handler, removed_handler]);
            self.obj().notify_widget();

            let web_view = self.create_web_view();
            self.webview_container.set_child(Some(&web_view));
            self.web_view.replace(Some(web_view));

            self.sync_from_widget(true);
        }

        /// Update panel title and reload the webview if the widget's resolved
        /// URL changed via a state event update.
        fn handle_widget_updated(&self) {
            self.sync_from_widget(false);
        }

        /// Apply current widget metadata and load the resolved URL if needed.
        fn sync_from_widget(&self, force_load: bool) {
            let (Some(room), Some(widget)) = (self.room.upgrade(), self.widget.obj()) else {
                return;
            };

            self.window_title.set_title(&widget.name());
            self.window_title
                .set_subtitle(widget.subtitle().as_deref().unwrap_or_default());

            match widget.resolve_url(&room) {
                Ok(url) => {
                    let url_changed = self.active_url.borrow().as_deref() != Some(url.as_str());
                    if force_load || url_changed {
                        self.active_url.replace(Some(url.clone()));
                        self.reload_button.set_sensitive(true);
                        self.open_external_button.set_sensitive(true);
                        self.has_load_error.set(false);
                        self.stack.set_visible_child_name("loading");
                        if let Some(web_view) = self.web_view.borrow().as_ref() {
                            web_view.load_uri(&url);
                        }
                    }
                }
                Err(error) => {
                    self.active_url.take();
                    self.reload_button.set_sensitive(false);
                    self.open_external_button.set_sensitive(false);
                    self.has_load_error.set(true);
                    self.progress_bar.set_visible(false);
                    self.error_page
                        .set_description(Some(&gettext("Invalid widget URL")));
                    self.stack.set_visible_child_name("error");
                    error!("Could not resolve widget URL: {error}");
                }
            }
        }

        /// Stop and destroy the active webview and reset panel state.
        pub(super) fn clear(&self) {
            self.clear_inner(true);
        }

        /// Reset panel state and optionally emit `notify::widget`.
        fn clear_inner(&self, notify: bool) {
            let had_widget = self.widget.obj().is_some();

            self.widget.disconnect_signals();
            self.room.set(None);
            self.active_url.take();
            self.has_load_error.set(false);
            self.progress_bar.set_visible(false);
            self.reload_button.set_sensitive(false);
            self.open_external_button.set_sensitive(false);
            self.window_title.set_title("");
            self.window_title.set_subtitle("");

            if let Some(web_view) = self.web_view.take() {
                web_view.stop_loading();
                web_view.load_uri("about:blank");
            }
            self.webview_container.set_child(None::<&gtk::Widget>);

            if notify && had_widget {
                self.obj().notify_widget();
            }
        }

        /// Reload the current widget.
        #[template_callback]
        fn reload(&self) {
            let Some(url) = self.active_url.borrow().clone() else {
                self.sync_from_widget(true);
                return;
            };

            self.has_load_error.set(false);
            self.stack.set_visible_child_name("loading");
            if let Some(web_view) = self.web_view.borrow().as_ref() {
                web_view.load_uri(&url);
            }
        }

        /// Open the currently loaded widget URL in the user's browser.
        #[template_callback]
        fn open_external(&self) {
            let Some(url) = self.active_url.borrow().clone() else {
                return;
            };

            self.launch_external_uri(&url);
        }

        /// Request closing the widget panel.
        #[template_callback]
        fn close(&self) {
            if self
                .obj()
                .activate_action("room-history.close-widget", None)
                .is_err()
            {
                error!("Could not activate `room-history.close-widget` action");
            }
        }
    }
}

glib::wrapper! {
    /// A panel rendering an active Matrix room widget inside a `WebKitGTK` webview.
    pub struct WidgetPanel(ObjectSubclass<imp::WidgetPanel>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl WidgetPanel {
    /// Display the given `widget` for `room`, or clear the panel if `None`.
    pub(crate) fn set_room_and_widget(&self, room: Option<&Room>, widget: Option<&RoomWidget>) {
        self.imp().set_room_and_widget(room, widget);
    }

    /// Stop and unload the active widget.
    pub(crate) fn clear(&self) {
        self.imp().clear();
    }
}

/// Return `true` if `uri` uses an `http` or `https` scheme.
fn is_http_or_https(uri: &str) -> bool {
    url::Url::parse(uri).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
}

/// Return `true` if `uri` is permitted as a top-level navigation target inside
/// the widget webview.
fn is_allowed_widget_uri(uri: &str) -> bool {
    uri == "about:blank" || is_http_or_https(uri)
}
