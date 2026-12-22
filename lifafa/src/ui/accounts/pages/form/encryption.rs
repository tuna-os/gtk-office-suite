//! The account editor's OpenPGP and S/MIME groups, which the form places
//! after the folders.

use adw::prelude::*;

use crate::i18n::i18n;

pub(super) struct Encryption {
    pub(super) openpgp_group: adw::PreferencesGroup,
    pub(super) pgp_key_row: adw::ComboRow,
    pub(super) sign_default_row: adw::SwitchRow,
    pub(super) encrypt_with_keys_row: adw::SwitchRow,
    pub(super) hide_subject_row: adw::SwitchRow,
    pub(super) autocrypt_row: adw::SwitchRow,
    pub(super) autocrypt_mutual_row: adw::SwitchRow,
    pub(super) smime_group: adw::PreferencesGroup,
    pub(super) smime_sign_row: adw::SwitchRow,
    pub(super) smime_certificate_row: adw::ActionRow,
    pub(super) smime_import_button: gtk::Button,
}

impl Encryption {
    pub(super) fn build() -> Self {
<<<<<<< ours
        // OpenPGP (#133): which of the user's keys this account signs
        // and decrypts with.
        let openpgp_group = adw::PreferencesGroup::default();
        openpgp_group.set_title(&i18n("OpenPGP"));
        openpgp_group.set_description(Some(
            i18n("Keys are managed under OpenPGP in the sidebar.").as_str(),
        ));
        let pgp_key_row = adw::ComboRow::default();
        pgp_key_row.set_title(&i18n("Key"));
        pgp_key_row.set_subtitle(&i18n("Automatic uses the key whose address matches."));
        openpgp_group.add(&pgp_key_row);
        // For an account whose mail is always signed (#267): the
        // composer's toggle starts on, and still turns it off for
        // one message.
        let sign_default_row = adw::SwitchRow::default();
        sign_default_row.set_title(&i18n("Sign messages by default"));
        openpgp_group.add(&sign_default_row);
        // Protected headers (#493): on, an encrypted message says
        // "..." where its subject would be.
        let hide_subject_row = adw::SwitchRow::default();
        hide_subject_row.set_title(&i18n("Hide the subject of encrypted mail"));
        hide_subject_row.set_subtitle(&i18n(
            "Only the recipients see the subject. Others see “…”.",
        ));
        openpgp_group.add(&hide_subject_row);
        // Autocrypt Level 1: the key goes out with the mail, and
        // keys that come in that way are kept apart from the
        // user's keyring.
        let autocrypt_row = adw::SwitchRow::default();
        autocrypt_row.set_title(&i18n("Send your key with your mail"));
        autocrypt_row.set_subtitle(&i18n(
            "Autocrypt. Keys others send this way are kept too.",
        ));
        openpgp_group.add(&autocrypt_row);
        let autocrypt_mutual_row = adw::SwitchRow::default();
        autocrypt_mutual_row.set_title(&i18n("Encrypt by default"));
        autocrypt_mutual_row.set_subtitle(&i18n(
            "Mail to people who ask for the same is encrypted.",
        ));
        openpgp_group.add(&autocrypt_mutual_row);

        // S/MIME (#478): signing only, through gpgsm. On, the Send
        // menu's Sign with S/MIME starts ticked, as OpenPGP's Sign
        // does for an account that signs by default.
        let smime_group = adw::PreferencesGroup::default();
        smime_group.set_title(&i18n("S/MIME"));
        smime_group.set_description(Some(
            i18n("Certificates are managed with gpgsm.").as_str(),
        ));
        let smime_sign_row = adw::SwitchRow::default();
        smime_sign_row.set_title(&i18n("Sign messages by default"));
        smime_sign_row.set_subtitle(&i18n("The Send menu turns it off for one message."));
        smime_group.add(&smime_sign_row);
        let smime_certificate_row = adw::ActionRow::default();
        smime_certificate_row.set_title(&i18n("Signing certificate"));
        smime_certificate_row.set_subtitle(&i18n("Enter an account address to check."));
        smime_group.add(&smime_certificate_row);
        let smime_import_button = gtk::Button::default();
        smime_import_button.set_label(&i18n("Import Certificate…"));
        smime_import_button.set_valign(gtk::Align::Center);
        smime_certificate_row.add_suffix(&smime_import_button);

=======
        relm4::view! {
            // OpenPGP (#133): which of the user's keys this account signs
            // and decrypts with.
            openpgp_group = adw::PreferencesGroup {
                set_title: &i18n("OpenPGP"),
                set_description: Some(
                    i18n("Keys are managed under Encryption in the sidebar.").as_str()
                ),
                #[name = "pgp_key_row"]
                adw::ComboRow {
                    set_title: &i18n("Key"),
                    set_subtitle: &i18n("Automatic uses the key whose address matches."),
                },
                // For an account whose mail is always signed (#267): the
                // composer's toggle starts on, and still turns it off for
                // one message.
                #[name = "sign_default_row"]
                adw::SwitchRow {
                    set_title: &i18n("Sign messages by default"),
                },
                // #759: Encrypt starts on, and goes off again, as the
                // recipients' keys allow; the toggle still overrides it.
                #[name = "encrypt_with_keys_row"]
                adw::SwitchRow {
                    set_title: &i18n("Encrypt when every recipient has a key"),
                },
                // Protected headers (#493): on, an encrypted message says
                // "..." where its subject would be.
                #[name = "hide_subject_row"]
                adw::SwitchRow {
                    set_title: &i18n("Hide the subject of encrypted mail"),
                    set_subtitle: &i18n("Only the recipients see the subject. Others see “…”."),
                },
                // Autocrypt Level 1: the key goes out with the mail, and
                // keys that come in that way are kept apart from the
                // user's keyring.
                #[name = "autocrypt_row"]
                adw::SwitchRow {
                    set_title: &i18n("Send your key with your mail"),
                    set_subtitle: &i18n("Autocrypt. Keys others send this way are kept too."),
                },
                #[name = "autocrypt_mutual_row"]
                adw::SwitchRow {
                    set_title: &i18n("Encrypt by default"),
                    set_subtitle: &i18n("Mail to people who ask for the same is encrypted."),
                },
            },

            // S/MIME (#478): signing only, through gpgsm. On, the Send
            // menu's Sign with S/MIME starts ticked, as OpenPGP's Sign
            // does for an account that signs by default.
            smime_group = adw::PreferencesGroup {
                set_title: &i18n("S/MIME"),
                set_description: Some(
                    i18n("Certificates are listed under Encryption in the sidebar.").as_str()
                ),
                #[name = "smime_sign_row"]
                adw::SwitchRow {
                    set_title: &i18n("Sign messages by default"),
                    set_subtitle: &i18n("The Send menu turns it off for one message."),
                },
            },
        }
>>>>>>> theirs
        // A preference for encryption means nothing without the key going
        // out with the mail.
        autocrypt_row
            .bind_property("active", &autocrypt_mutual_row, "sensitive")
            .sync_create()
            .build();
        Self {
            openpgp_group,
            pgp_key_row,
            sign_default_row,
            encrypt_with_keys_row,
            hide_subject_row,
            autocrypt_row,
            autocrypt_mutual_row,
            smime_group,
            smime_sign_row,
            smime_certificate_row,
            smime_import_button,
        }
    }
}
