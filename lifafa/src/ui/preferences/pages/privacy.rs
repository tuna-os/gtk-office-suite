//! Settings → Privacy.

use adw::prelude::*;

use super::super::{PrefOutput, ViewSender};
use crate::i18n::i18n;

/// The page, and the rows on it that the window reaches later.
#[derive(Debug)]
pub(in crate::ui::preferences) struct PrivacyPage {
    pub(in crate::ui::preferences) page: adw::PreferencesPage,
    pub(in crate::ui::preferences) auto_remote_content_row: adw::SwitchRow,
    pub(in crate::ui::preferences) remote_ahead_row: adw::SwitchRow,
    pub(in crate::ui::preferences) clean_links_row: adw::SwitchRow,
    pub(in crate::ui::preferences) show_remote_banner_row: adw::SwitchRow,
    pub(in crate::ui::preferences) show_spoof_banner_row: adw::SwitchRow,
    pub(in crate::ui::preferences) gravatar_row: adw::SwitchRow,
    pub(in crate::ui::preferences) sender_logos_row: adw::SwitchRow,
    pub(in crate::ui::preferences) receipts_row: adw::ComboRow,
}

impl PrivacyPage {
    pub(in crate::ui::preferences) fn build(sender: &ViewSender) -> Self {
        let page = adw::PreferencesPage::default();
        let preferences_group_1 = adw::PreferencesGroup::default();
        preferences_group_1.set_title(&i18n("Privacy"));
        preferences_group_1.set_description(Some(
            i18n("No telemetry is collected and no analytics are sent.").as_str(),
        ));
        let auto_remote_content_row = adw::SwitchRow::default();
        auto_remote_content_row.set_title(&i18n("Always load remote content"));
        {
            let sender = sender.clone();
            auto_remote_content_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetAutoRemoteContent(row.is_active()));
            });
        }
        preferences_group_1.add(&auto_remote_content_row);
        let remote_ahead_row = adw::SwitchRow::default();
        remote_ahead_row.set_title(&i18n("Pre-load remote content for the next messages"));
        {
            let sender = sender.clone();
            remote_ahead_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetRemoteAhead(row.is_active()));
            });
        }
        preferences_group_1.add(&remote_ahead_row);
        let clean_links_row = adw::SwitchRow::default();
        clean_links_row.set_title(&i18n("Remove trackers from links"));
        {
            let sender = sender.clone();
            clean_links_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetCleanLinks(row.is_active()));
            });
        }
        preferences_group_1.add(&clean_links_row);
        let show_remote_banner_row = adw::SwitchRow::default();
        show_remote_banner_row.set_title(&i18n("Warn when remote content is blocked"));
        show_remote_banner_row
            .set_subtitle(&i18n("Off hides the banner. Remote content stays blocked."));
        {
            let sender = sender.clone();
            show_remote_banner_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetShowRemoteBanner(row.is_active()));
            });
        }
        preferences_group_1.add(&show_remote_banner_row);
        let show_spoof_banner_row = adw::SwitchRow::default();
        show_spoof_banner_row.set_title(&i18n("Warn when the addressing does not match"));
        {
            let sender = sender.clone();
            show_spoof_banner_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetShowSpoofBanner(row.is_active()));
            });
        }
        preferences_group_1.add(&show_spoof_banner_row);
        let gravatar_row = adw::SwitchRow::default();
        gravatar_row.set_title(&i18n("Use Gravatar when a contact has no photo"));
        gravatar_row.set_subtitle(&i18n("Sends a hash of the sender’s address to Gravatar."));
        {
            let sender = sender.clone();
            gravatar_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetGravatar(row.is_active()));
            });
        }
        preferences_group_1.add(&gravatar_row);
        let sender_logos_row = adw::SwitchRow::default();
        sender_logos_row.set_title(&i18n("Show sender logos"));
        {
            let sender = sender.clone();
            sender_logos_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetSenderLogos(row.is_active()));
            });
        }
        preferences_group_1.add(&sender_logos_row);
        let receipts_row = adw::ComboRow::default();
        receipts_row.set_title(&i18n("Send read receipts"));
        receipts_row.set_model(Some(&gtk::StringList::new(&[
            &i18n("Ask each time"),
            &i18n("Always"),
            &i18n("Never"),
        ])));
        {
            let sender = sender.clone();
            receipts_row.connect_selected_notify(move |row| {
                let _ = sender.output(PrefOutput::SetReceipts(
                    crate::ui::preferences::choices::receipts_at(row.selected()),
                ));
            });
        }
        preferences_group_1.add(&receipts_row);
        page.add(&preferences_group_1);
        // Not "On This Computer": that names an account kind.
        let stored_mail_group = adw::PreferencesGroup::default();
        stored_mail_group.set_title(&i18n("Stored Mail"));
        let encrypt_row = adw::SwitchRow::default();
        encrypt_row.set_title(&i18n("Encrypt stored mail"));
        encrypt_row.set_active(crate::config::cache_encrypted());
        encrypt_row.connect_active_notify(|row| {
            if !row.is_active() {
                crate::config::save_cache_encrypted(false);
            } else if !crate::config::cache_encrypted() {
                confirm_encrypted(row);
            }
        });
        stored_mail_group.add(&encrypt_row);
        page.add(&stored_mail_group);
        page.add(&voice_group());
        Self {
            page,
            auto_remote_content_row,
            remote_ahead_row,
            clean_links_row,
            show_remote_banner_row,
            show_spoof_banner_row,
            gravatar_row,
            sender_logos_row,
            receipts_row,
        }
    }
}

/// Settings → Privacy → Voice Reply (#3040): off until asked for. Saved
/// straight to the privacy file; the app keeps these three from disk.
fn voice_group() -> adw::PreferencesGroup {
    let saved = crate::config::load_privacy();
    let group = adw::PreferencesGroup::default();
    group.set_title(&i18n("Voice Reply"));
    group.set_description(Some(
        i18n("Dictate a quick reply. The recording is sent to a transcription server, and the text is shown for editing before anything is sent.").as_str(),
    ));
    let on_row = adw::SwitchRow::default();
    on_row.set_title(&i18n("Dictate quick replies"));
    on_row.set_subtitle(&i18n("The microphone button is not shown when the Dictation (Tuna) input source is enabled, because the text field already takes dictation."));
    on_row.set_active(saved.voice_reply);
    let endpoint_row = adw::EntryRow::default();
    endpoint_row.set_title(&i18n("Transcription API base URL"));
    endpoint_row.set_text(&saved.voice_endpoint);
    let remote_row = adw::SwitchRow::default();
    remote_row.set_title(&i18n("Allow a remote server"));
    remote_row.set_subtitle(&i18n("Off keeps the endpoint on this computer."));
    remote_row.set_active(saved.voice_allow_remote);
    let save = {
        let (on_row, endpoint_row, remote_row) =
            (on_row.clone(), endpoint_row.clone(), remote_row.clone());
        move || {
            crate::config::save_privacy(crate::app::quick_reply::with_voice_settings(
                crate::config::load_privacy(),
                on_row.is_active(),
                &endpoint_row.text(),
                remote_row.is_active(),
            ));
        }
    };
    let s = save.clone();
    on_row.connect_active_notify(move |_| s());
    let s = save.clone();
    endpoint_row.connect_changed(move |_| s());
    remote_row.connect_active_notify(move |_| save());
    group.add(&on_row);
    group.add(&endpoint_row);
    group.add(&remote_row);
    group
}

/// Settings → Privacy → Encrypt stored mail, switched on. Asked about
/// first: the first start after it converts the whole cache, and an earlier
/// version, one a beta tester goes back to included, cannot open what it
/// leaves. The cache itself is converted at the next start, when nothing
/// has it open.
fn confirm_encrypted(row: &adw::SwitchRow) {
    let dialog = adw::AlertDialog::new(
        Some(&i18n("Encrypt Stored Mail?")),
        Some(&i18n("Mail on this computer is encrypted at the next start, which can take a few minutes. Earlier versions cannot open it: turn this off and restart before going back to one.")),
    );
    dialog.add_response("cancel", &i18n("Cancel"));
    dialog.add_response("encrypt", &i18n("Encrypt"));
    dialog.set_response_appearance("encrypt", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let switch = row.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "encrypt" {
            crate::config::save_cache_encrypted(true);
        } else {
            switch.set_active(false);
        }
    });
    dialog.present(Some(row));
}
