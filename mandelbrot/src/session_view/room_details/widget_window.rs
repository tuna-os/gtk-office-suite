//! A window showing a room widget in a `WebKitGTK` web view (#3055).
//!
//! The widget is a third-party website, so the web view gets no more than a
//! page needs: an ephemeral `NetworkSession` (nothing is written to disk),
//! no developer extras, every permission request denied, and no script message
//! handler, so the page has no access to the Matrix session.
//!
//! The window follows the room's widget list: a changed URL on the same origin
//! reloads the page, and a removed widget, an invalid URL or another origin
//! closes the window. It also closes when the session is logged out or the room
//! is gone.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{
    gio,
    glib::{self, clone},
};
use url::Url;
use webkit6::{
    LoadEvent, MediaError, NetworkError, NetworkSession, PolicyError, WebView, prelude::*,
};

use crate::{
    config::APP_ID,
    prelude::*,
    session::{OpenedWidget, Room, Session, Widget, WidgetContext, WidgetWindowAction},
    toast,
    utils::{BoundObject, BoundObjectWeakRef},
};

/// Find the widget with the given ID in the room's widget model.
pub(super) fn find_widget(room: &Room, id: &str) -> Option<Widget> {
    let model = room.widgets();
    (0..model.n_items())
        .filter_map(|position| model.item(position).and_downcast::<glib::BoxedAnyObject>())
        .map(|item| item.borrow::<Widget>().clone())
        .find(|widget| widget.id == id)
}

/// Run `f` with the template values of the current user in `room`.
pub(super) fn with_widget_context<R>(
    room: &Room,
    f: impl FnOnce(&WidgetContext<'_>) -> R,
) -> Option<R> {
    let session = room.session()?;
    let member = room.own_member();
    let avatar_url = member
        .avatar_data()
        .image()
        .and_then(|image| image.uri())
        .map(|uri| uri.to_string())
        .unwrap_or_default();
    let display_name = member.display_name();
    let room_id = room.room_id_string();
    let context = WidgetContext {
        user_id: session.user_id().as_str(),
        room_id: &room_id,
        display_name: &display_name,
        avatar_url: &avatar_url,
        device_id: session.device_id().as_str(),
        client_id: APP_ID,
    };
    Some(f(&context))
}

/// What decides how the load events of the page are shown.
#[derive(Debug, Default)]
struct LoadState {
    /// Whether to show the spinner until the page is fully loaded.
    wait_for_load: Cell<bool>,
    /// Whether a page is shown since we last loaded the URL of the widget.
    committed: Cell<bool>,
}

impl LoadState {
    /// Load the given URL of the widget.
    fn load(&self, web_view: &WebView, url: &Url) {
        self.committed.set(false);
        web_view.load_uri(url.as_str());
    }
}

/// Whether a `load-failed` error means that there is no page to show.
///
/// `committed` is whether the web view already shows a page of the widget.
fn is_load_failure(error: &glib::Error, committed: bool) -> bool {
    // A new load cancels the previous one, and a media file is played by the
    // web view instead of being loaded as a page.
    if error.matches(NetworkError::Cancelled) || error.matches(MediaError::Load) {
        return false;
    }
    // The page started a download, which we cancel, or followed a link that is
    // not for a web view, like `mailto:`. The page itself is still there.
    !(committed && error.is::<PolicyError>())
}

/// Open the given widget in a new window on top of `parent`.
pub(super) fn open(parent: &gtk::Window, session: &Session, room: &Room, opened: OpenedWidget) {
    let network_session = NetworkSession::new_ephemeral();
    // Nothing is written to disk: a widget page may not download files.
    network_session.connect_download_started(|_, download| download.cancel());
    let web_view = WebView::builder().network_session(&network_session).build();
    if let Some(settings) = WebViewExt::settings(&web_view) {
        settings.set_enable_developer_extras(false);
    }
    // No camera, microphone, location, notifications, or anything else.
    web_view.connect_permission_request(|_, request| {
        request.deny();
        true
    });

    let title = adw::WindowTitle::new(
        opened.widget.label(),
        opened.url.host_str().unwrap_or_default(),
    );
    web_view.connect_uri_notify(clone!(
        #[weak]
        title,
        move |view| {
            let host = view
                .uri()
                .and_then(|uri| Url::parse(&uri).ok())
                .and_then(|uri| uri.host_str().map(str::to_owned))
                .unwrap_or_default();
            title.set_subtitle(&host);
        }
    ));
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&title));

    let retry = gtk::Button::builder()
        .label(gettext("Retry"))
        .halign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();
    let load_state = Rc::new(LoadState::default());
    load_state
        .wait_for_load
        .set(opened.widget.wait_for_iframe_load);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&page_view(&web_view, &retry, &load_state)));
    let window = adw::Window::builder()
        .title(opened.widget.label())
        .default_width(800)
        .default_height(600)
        .transient_for(parent)
        .content(&toolbar)
        .build();

    load_state.load(&web_view, &opened.url);
    let widget_id = opened.widget.id.clone();
    let opened = Rc::new(RefCell::new(opened));
    retry.connect_clicked(clone!(
        #[weak]
        web_view,
        #[strong]
        load_state,
        #[strong]
        opened,
        move |_| load_state.load(&web_view, &opened.borrow().url)
    ));

    let update = clone!(
        #[weak]
        window,
        #[weak]
        web_view,
        #[weak]
        title,
        #[weak]
        room,
        #[upgrade_or]
        WidgetWindowAction::Close,
        move || {
            let updated = find_widget(&room, &widget_id);
            let mut opened = opened.borrow_mut();
            let action = with_widget_context(&room, |context| opened.update(updated, context))
                .unwrap_or(WidgetWindowAction::Close);

            title.set_title(opened.widget.label());
            window.set_title(Some(opened.widget.label()));
            load_state
                .wait_for_load
                .set(opened.widget.wait_for_iframe_load);
            if let WidgetWindowAction::Reload(url) = &action {
                load_state.load(&web_view, url);
            }
            action
        }
    );
    follow_widget(
        window.upcast_ref(),
        parent,
        session,
        room,
        room.widgets(),
        update,
    );

    window.present();
}

/// Build the view of the page, with its loading and error states.
fn page_view(web_view: &WebView, retry: &gtk::Button, load_state: &Rc<LoadState>) -> gtk::Overlay {
    let error_page = adw::StatusPage::builder()
        .icon_name("dialog-error-symbolic")
        .title(gettext("Could Not Load the Widget"))
        .child(retry)
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(web_view, Some("web"));
    stack.add_named(&error_page, Some("error"));
    let spinner = gtk::Spinner::builder()
        .spinning(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(32)
        .height_request(32)
        .build();
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    overlay.add_overlay(&spinner);

    web_view.connect_load_changed(clone!(
        #[weak]
        spinner,
        #[weak]
        stack,
        #[strong]
        load_state,
        move |_, event| match event {
            LoadEvent::Started => {
                stack.set_visible_child_name("web");
                spinner.set_visible(true);
            }
            LoadEvent::Committed => {
                load_state.committed.set(true);
                // The widget may ask the client not to wait for the load.
                if !load_state.wait_for_load.get() {
                    spinner.set_visible(false);
                }
            }
            LoadEvent::Finished => spinner.set_visible(false),
            _ => {}
        }
    ));
    web_view.connect_load_failed(clone!(
        #[weak]
        spinner,
        #[weak]
        stack,
        #[strong]
        load_state,
        #[upgrade_or]
        true,
        move |_, _, _, error| {
            if is_load_failure(error, load_state.committed.get()) {
                spinner.set_visible(false);
                stack.set_visible_child_name("error");
            }
            // Never let WebKit replace the page with its own error page.
            true
        }
    ));
    web_view.connect_web_process_terminated(clone!(
        #[weak]
        spinner,
        #[weak]
        stack,
        move |_, _| {
            spinner.set_visible(false);
            stack.set_visible_child_name("error");
        }
    ));

    overlay
}

/// Keep `window` in step with its widget until it closes.
///
/// `update` is called when `widgets` changes, and the window closes if it
/// returns [`WidgetWindowAction::Close`]. The window also closes when `session`
/// is logged out, and when `room` is dropped. `parent` may be closed before
/// `window`.
fn follow_widget(
    window: &gtk::Window,
    parent: &gtk::Window,
    session: &Session,
    room: &impl IsA<glib::Object>,
    widgets: gio::ListStore,
    update: impl Fn() -> WidgetWindowAction + 'static,
) {
    let parent = parent.downgrade();
    let widgets_handler = widgets.connect_items_changed(clone!(
        #[weak]
        window,
        move |_, _, _, _| {
            if update() != WidgetWindowAction::Close {
                return;
            }
            // Room Details may be closed already; then there is no toast.
            if let Some(parent) = parent.upgrade().filter(WidgetExt::is_visible) {
                toast!(parent, gettext("The widget was removed or changed"));
            }
            window.close();
        }
    ));
    let bound_widgets = BoundObject::new();
    bound_widgets.set(widgets, vec![widgets_handler]);

    let logged_out_handler = session.connect_logged_out(clone!(
        #[weak]
        window,
        move |_| window.close()
    ));
    let bound_session = BoundObjectWeakRef::new();
    bound_session.set(session, vec![logged_out_handler]);

    let room_notify = Cell::new(Some(room.add_weak_ref_notify_local(clone!(
        #[weak]
        window,
        move || window.close()
    ))));

    window.connect_close_request(move |_| {
        bound_widgets.disconnect_signals();
        bound_session.disconnect_signals();
        if let Some(room_notify) = room_notify.take() {
            room_notify.disconnect();
        }
        glib::Propagation::Proceed
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The objects that a widget window follows, and the window.
    struct Followed {
        parent: adw::PreferencesWindow,
        session: Session,
        /// Stands in for the `Room`, which needs a Matrix client.
        room: glib::Object,
        widgets: gio::ListStore,
        /// What the window should do at the next change of the widgets.
        action: Rc<RefCell<WidgetWindowAction>>,
        /// The number of changes that the window followed.
        updates: Rc<Cell<u32>>,
        window: gtk::Window,
    }

    impl Followed {
        fn new() -> Self {
            adw::init().expect("libadwaita should initialize");

            let parent = adw::PreferencesWindow::new();
            let window = gtk::Window::builder().transient_for(&parent).build();
            let session = Session::new_for_tests();
            let room = gio::SimpleActionGroup::new().upcast::<glib::Object>();
            let widgets = gio::ListStore::new::<glib::BoxedAnyObject>();
            let action = Rc::new(RefCell::new(WidgetWindowAction::Keep));
            let updates = Rc::new(Cell::new(0));
            follow_widget(
                &window,
                parent.upcast_ref(),
                &session,
                &room,
                widgets.clone(),
                clone!(
                    #[strong]
                    action,
                    #[strong]
                    updates,
                    move || {
                        updates.set(updates.get() + 1);
                        action.borrow().clone()
                    }
                ),
            );
            parent.present();
            window.present();
            assert!(window.is_visible());

            Self {
                parent,
                session,
                room,
                widgets,
                action,
                updates,
                window,
            }
        }

        /// Change the widgets of the room, and make the window do `action`.
        fn change_widgets(&self, action: WidgetWindowAction) {
            self.action.replace(action);
            self.widgets.append(&glib::BoxedAnyObject::new(()));
        }
    }

    #[gtk::test]
    fn window_closes_when_widget_is_removed() {
        let followed = Followed::new();

        followed.change_widgets(WidgetWindowAction::Keep);
        let url = Url::parse("https://w.example/").expect("URL is valid");
        followed.change_widgets(WidgetWindowAction::Reload(url));
        assert!(followed.window.is_visible());

        followed.change_widgets(WidgetWindowAction::Close);
        assert!(!followed.window.is_visible());
        assert!(followed.parent.is_visible());
        assert_eq!(followed.updates.get(), 3);

        // A closed window does not follow the room anymore.
        followed.change_widgets(WidgetWindowAction::Close);
        assert_eq!(followed.updates.get(), 3);
        followed.parent.close();
    }

    #[gtk::test]
    fn window_closes_when_widget_is_removed_after_parent_closed() {
        let Followed {
            parent,
            session: _session,
            room: _room,
            widgets,
            action,
            window,
            ..
        } = Followed::new();

        let weak_parent = parent.downgrade();
        parent.close();
        drop(parent);
        assert!(weak_parent.upgrade().is_none());
        assert!(window.is_visible());

        action.replace(WidgetWindowAction::Close);
        widgets.append(&glib::BoxedAnyObject::new(()));
        assert!(!window.is_visible());
    }

    #[gtk::test]
    fn window_closes_on_logout() {
        let followed = Followed::new();

        followed.session.set_logged_out_for_tests();
        assert!(!followed.window.is_visible());
        assert_eq!(followed.updates.get(), 0);
        followed.parent.close();
    }

    #[gtk::test]
    fn window_closes_when_room_is_dropped() {
        let Followed {
            parent,
            session: _session,
            room,
            window,
            ..
        } = Followed::new();

        drop(room);
        assert!(!window.is_visible());
        parent.close();
    }

    #[gtk::test]
    fn load_failures() {
        let error = |committed, error: glib::Error| is_load_failure(&error, committed);

        for committed in [false, true] {
            // The page is not available.
            assert!(error(committed, glib::Error::new(NetworkError::Failed, "")));
            // Another load started.
            assert!(!error(
                committed,
                glib::Error::new(NetworkError::Cancelled, "")
            ));
            // The web view plays a media file.
            assert!(!error(committed, glib::Error::new(MediaError::Load, "")));
        }

        // A download and a `mailto:` link leave the current page in place, but
        // there is nothing to show if that is the URL of the widget.
        for policy_error in [
            PolicyError::FrameLoadInterruptedByPolicyChange,
            PolicyError::CannotShowUri,
        ] {
            assert!(!error(true, glib::Error::new(policy_error, "")));
            assert!(error(false, glib::Error::new(policy_error, "")));
        }
    }
}
