//! The self-hosted bridges registered with a Beeper account (#2596), like
//! `bbctl`'s list and `bbctl delete`. They are listed from Beeper's account
//! API, so a stopped bridge can still be deleted.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib::{self, clone};
use mandelbrot_bridges::{
    beeper::{self, BeeperClient, WhoamiBridge},
    provisioning::http_client,
    state::BridgeState,
};
use tracing::warn;

use super::BridgesPage;
use crate::{gettext_f, session::bridges::state_text, spawn, spawn_tokio, toast};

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
    let Some(access_token) = session.client().access_token() else {
        return;
    };
    let handle = spawn_tokio!(async move {
        let api = BeeperClient::new(http_client(), beeper::DEFAULT_DOMAIN)?;
        api.delete_bridge(&access_token, &name).await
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
