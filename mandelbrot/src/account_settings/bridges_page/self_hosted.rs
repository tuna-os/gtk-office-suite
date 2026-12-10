//! The self-hosted bridges registered with a Beeper account (#2596), like
//! `bbctl`'s list and `bbctl delete`. They are listed from Beeper's account
//! API, so a stopped bridge can still be deleted.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib::{self, clone};
use mandelbrot_bridges::{
    beeper::{self, BeeperClient, SelfHostedRegistration, WhoamiBridge},
    provisioning::http_client,
    state::BridgeState,
};
use tracing::warn;

use super::BridgesPage;
use crate::{
    gettext_f, session::bridges::state_text, session_list::SessionInfoExt, spawn, spawn_tokio,
    toast,
};

/// Fill `list` with the account's self-hosted bridges, and show `group` when
/// there are any.
pub(super) fn reload(page: &BridgesPage, group: &adw::PreferencesGroup, list: &gtk::ListBox) {
    let Some(session) = page.session() else {
        group.set_visible(false);
        return;
    };
    let client = session.client();
    let is_beeper = client
        .homeserver()
        .host_str()
        .is_some_and(beeper::is_beeper_server_host);
    let Some(access_token) = client.access_token().filter(|_| is_beeper) else {
        group.set_visible(false);
        return;
    };
    spawn!(clone!(
        #[weak]
        page,
        #[weak]
        group,
        #[weak]
        list,
        async move {
            let handle = spawn_tokio!(async move {
                let api = BeeperClient::new(http_client(), beeper::DEFAULT_DOMAIN)?;
                api.whoami(&access_token).await
            });
            let whoami = match handle.await.expect("task was not aborted") {
                Ok(whoami) => whoami,
                Err(error) => {
                    warn!("Could not list the self-hosted bridges: {error}");
                    return;
                }
            };
            list.remove_all();
            let locked = whoami.user_info.bridge_changes_locked;
            let mut count = 0;
            for (name, bridge) in &whoami.user.bridges {
                if bridge
                    .bridge_state
                    .as_ref()
                    .is_some_and(|state| state.is_self_hosted)
                {
                    list.append(&row(&page, &group, &list, name, bridge, locked));
                    count += 1;
                }
            }
            group.set_visible(count > 0);
        }
    ));
}

/// The row of one self-hosted bridge.
fn row(
    page: &BridgesPage,
    group: &adw::PreferencesGroup,
    list: &gtk::ListBox,
    name: &str,
    bridge: &WhoamiBridge,
    locked: bool,
) -> adw::ActionRow {
    let state = bridge
        .bridge_state
        .as_ref()
        .and_then(|state| {
            serde_json::from_value::<BridgeState>(
                serde_json::json!({ "state_event": state.state_event }),
            )
            .ok()
        })
        .map(|state| state_text(&state));
    let subtitle = match (
        state,
        bridge
            .version
            .as_deref()
            .map(beeper::short_version)
            .filter(|v| !v.is_empty()),
    ) {
        (Some(state), Some(version)) => format!("{state} · {version}"),
        (Some(state), None) => state,
        (None, Some(version)) => version.to_owned(),
        (None, None) => String::new(),
    };
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(name))
        .subtitle(glib::markup_escape_text(&subtitle))
        .build();
    let show = gtk::Button::builder()
        .icon_name("document-properties-symbolic")
        .tooltip_text(gettext("Show Registration"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let show_name = name.to_owned();
    show.connect_clicked(clone!(
        #[weak]
        page,
        move |_| {
            let name = show_name.clone();
            spawn!(clone!(
                #[weak]
                page,
                async move { show_registration(&page, &name).await }
            ));
        }
    ));
    row.add_suffix(&show);

    let delete = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(gettext("Delete Bridge"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        // Beeper can lock an account's bridges against changes.
        .sensitive(!locked)
        .build();
    let name = name.to_owned();
    delete.connect_clicked(clone!(
        #[weak]
        page,
        #[weak]
        group,
        #[weak]
        list,
        move |_| confirm_delete(&page, &group, &list, &name)
    ));
    row.add_suffix(&delete);
    row
}

/// Fetch the bridge's appservice registration, so it can be copied again
/// even after the bridge was registered.
async fn show_registration(page: &BridgesPage, name: &str) {
    let Some(session) = page.session() else {
        return;
    };
    let client = session.client();
    let Some(access_token) = client.access_token() else {
        return;
    };
    let homeserver = client.homeserver();
    let username = session.user_id().localpart().to_owned();
    let bridge = name.to_owned();
    let handle = spawn_tokio!(async move {
        let api = BeeperClient::new(http_client(), beeper::DEFAULT_DOMAIN)?;
        api.get_self_hosted(&homeserver, &username, &access_token, &bridge)
            .await
    });
    match handle.await.expect("task was not aborted") {
        Ok(registration) => {
            let dialog = registration_dialog(page, name, &registration);
            dialog.present(Some(page));
        }
        Err(error) => {
            warn!("Could not get the bridge registration: {error}");
            toast!(page, crate::session::bridges::user_facing_error(&error));
        }
    }
}

/// The appservice registration and config values of `bridge`.
fn registration_dialog(
    parent: &BridgesPage,
    name: &str,
    registration: &SelfHostedRegistration,
) -> adw::Dialog {
    let dialog = adw::Dialog::builder()
        .title(gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "{name} Registration",
            &[("name", name)],
        ))
        .content_width(440)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    let group = adw::PreferencesGroup::new();
    let mut values = vec![
        (
            gettext("Homeserver URL"),
            registration.homeserver_url.clone(),
        ),
        (
            gettext("Homeserver Domain"),
            registration.homeserver_domain.clone(),
        ),
        (
            gettext("Bridge Bot Username"),
            registration
                .sender_localpart()
                .unwrap_or_default()
                .to_owned(),
        ),
        (
            gettext("AS Token"),
            registration.as_token().unwrap_or_default().to_owned(),
        ),
        (
            gettext("HS Token"),
            registration.hs_token().unwrap_or_default().to_owned(),
        ),
        (
            gettext("Websocket URL"),
            registration.websocket_url().unwrap_or_default(),
        ),
    ];
    if let Some(bot) = registration.bot_user_id() {
        values.push((gettext("Bridge Bot User ID"), bot));
    }
    for (title, value) in values {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(glib::markup_escape_text(&value))
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        let copy = gtk::Button::builder()
            .icon_name("copy-symbolic")
            .tooltip_text(gettext("Copy"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        copy.connect_clicked(clone!(
            #[weak]
            parent,
            move |_| {
                parent.clipboard().set_text(&value);
                toast!(parent, gettext("Copied to clipboard"));
            }
        ));
        row.add_suffix(&copy);
        group.add(&row);
    }
    content.append(&group);

    let clamp = adw::Clamp::builder()
        .maximum_size(400)
        .child(&content)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&clamp)
        .build();
    toolbar.set_content(Some(&scrolled));
    dialog.set_child(Some(&toolbar));
    dialog
}

/// Ask, then delete the bridge from the account.
fn confirm_delete(
    page: &BridgesPage,
    group: &adw::PreferencesGroup,
    list: &gtk::ListBox,
    name: &str,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Delete Bridge?"))
        .body(gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "{name} is removed from your Beeper account, and the bridge you run can no longer \
             connect to it. Its chats stay on the network.",
            &[("name", name)],
        ))
        .default_response("cancel")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("delete", &gettext("_Delete")),
    ]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    let name = name.to_owned();
    dialog.connect_response(
        Some("delete"),
        clone!(
            #[weak]
            page,
            #[weak]
            group,
            #[weak]
            list,
            move |_, _| {
                let name = name.clone();
                spawn!(clone!(
                    #[weak]
                    page,
                    #[weak]
                    group,
                    #[weak]
                    list,
                    async move { delete(&page, &group, &list, name).await }
                ));
            }
        ),
    );
    dialog.present(Some(page));
}

async fn delete(
    page: &BridgesPage,
    group: &adw::PreferencesGroup,
    list: &gtk::ListBox,
    name: String,
) {
    let Some(session) = page.session() else {
        return;
    };
    let client = session.client();
    let Some(access_token) = client.access_token() else {
        return;
    };
    let homeserver = client.homeserver();
    let username = session.user_id().localpart().to_owned();
    let handle = spawn_tokio!(async move {
        let api = BeeperClient::new(http_client(), beeper::DEFAULT_DOMAIN)?;
        api.delete_self_hosted(&homeserver, &username, &access_token, &name)
            .await
    });
    match handle.await.expect("task was not aborted") {
        Ok(()) => {
            toast!(page, gettext("Bridge deleted"));
            reload(page, group, list);
            session.bridges().refresh().await;
        }
        Err(error) => {
            warn!("Could not delete the bridge: {error}");
            toast!(page, crate::session::bridges::user_facing_error(&error));
        }
    }
}
