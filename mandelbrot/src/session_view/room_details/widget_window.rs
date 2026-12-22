//! A window showing a room widget in a `WebKitGTK` web view (#3055).
//!
//! The widget is a third-party website, so the web view gets no more than a
//! page needs: an ephemeral `NetworkSession` (nothing is written to disk),
//! no developer extras, every permission request denied, and no script message
//! handler, so the page has no access to the Matrix session.
//!
//! The window follows the room's widget list: a changed URL on the same origin
//! reloads the page, and a removed widget, an invalid URL or another origin
//! closes the window.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{
    gio,
    glib::{self, clone},
};
use url::Url;
use webkit6::{LoadEvent, NetworkSession, WebView, prelude::*};

use crate::{
    config::APP_ID,
    prelude::*,
    session::{Room, Widget, WidgetContext, WidgetWindowAction, window_action},
    toast,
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

/// Open `widget` at `url` in a new window on top of `parent`.
pub(super) fn open(parent: &gtk::Window, room: &Room, widget: &Widget, url: &Url) {
    let session = NetworkSession::new_ephemeral();
    let web_view = WebView::builder().network_session(&session).build();
    if let Some(settings) = WebViewExt::settings(&web_view) {
        settings.set_enable_developer_extras(false);
    }
    // No camera, microphone, location, notifications, or anything else.
    web_view.connect_permission_request(|_, request| {
        request.deny();
        true
    });

    let name = widget
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&widget.id);
    let title = adw::WindowTitle::new(name, url.host_str().unwrap_or_default());
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&title));

    let spinner = gtk::Spinner::builder()
        .spinning(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(32)
        .height_request(32)
        .build();
    let overlay = gtk::Overlay::new();
    let stack = gtk::Stack::new();
    stack.add_named(&web_view, Some("web"));
    let retry = gtk::Button::builder()
        .label(gettext("Retry"))
        .halign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();
    let error_page = adw::StatusPage::builder()
        .icon_name("dialog-error-symbolic")
        .title(gettext("Could Not Load the Widget"))
        .child(&retry)
        .build();
    stack.add_named(&error_page, Some("error"));
    overlay.set_child(Some(&stack));
    overlay.add_overlay(&spinner);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&overlay));
    let window = adw::Window::builder()
        .title(name)
        .default_width(800)
        .default_height(600)
        .transient_for(parent)
        .content(&toolbar)
        .build();

    let opened = Rc::new(RefCell::new(url.clone()));
    // Nothing is written to disk: a widget page may not download files.
    session.connect_download_started(|_, download| download.cancel());

    // Loading state.
    let wait_for_load = widget.wait_for_iframe_load;
    web_view.connect_load_changed(clone!(
        #[weak]
        spinner,
        #[weak]
        stack,
        move |_, event| match event {
            LoadEvent::Started => {
                stack.set_visible_child_name("web");
                spinner.set_visible(true);
            }
            // The widget asked the client not to wait for the load.
            LoadEvent::Committed if !wait_for_load => spinner.set_visible(false),
            LoadEvent::Finished => spinner.set_visible(false),
            _ => {}
        }
    ));
    web_view.connect_load_failed(clone!(
        #[weak]
        spinner,
        #[weak]
        stack,
        #[upgrade_or]
        false,
        move |_, _, _, error| {
            // A new load cancels the previous one: that is not a failure.
            if error.matches(webkit6::NetworkError::Cancelled) {
                return false;
            }
            spinner.set_visible(false);
            stack.set_visible_child_name("error");
            true
        }
    ));
    retry.connect_clicked(clone!(
        #[weak]
        web_view,
        #[strong]
        opened,
        move |_| web_view.load_uri(opened.borrow().as_str())
    ));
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

    // Live updates.
    let widget_id = widget.id.clone();
    let parent = parent.downgrade();
    let model = room.widgets();
    let room = room.downgrade();
    let handler = model.connect_items_changed(clone!(
        #[weak]
        window,
        #[weak]
        web_view,
        #[strong]
        opened,
        move |_, _, _, _| {
            // The room is gone (e.g. on logout): close the widget.
            let Some(room) = room.upgrade() else {
                window.close();
                return;
            };
            let updated = find_widget(&room, &widget_id);
            let action = with_widget_context(&room, |context| {
                window_action(&opened.borrow(), updated.as_ref(), context)
            })
            .unwrap_or(WidgetWindowAction::Close);
            match action {
                WidgetWindowAction::Keep => {}
                WidgetWindowAction::Reload(url) => {
                    web_view.load_uri(url.as_str());
                    opened.replace(url);
                }
                WidgetWindowAction::Close => {
                    // Room Details may be closed already; then there is no toast.
                    if let Some(parent) = parent.upgrade().filter(|parent| parent.is_visible()) {
                        toast!(parent, gettext("The widget was removed or changed"));
                    }
                    window.close();
                }
            }
        }
    ));
    let handler: Rc<RefCell<Option<(gio::ListStore, glib::SignalHandlerId)>>> =
        Rc::new(RefCell::new(Some((model, handler))));
    window.connect_close_request(move |_| {
        if let Some((model, handler)) = handler.take() {
            model.disconnect(handler);
        }
        glib::Propagation::Proceed
    });

    web_view.load_uri(url.as_str());
    window.present();
}
