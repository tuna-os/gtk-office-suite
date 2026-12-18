//! Reply with an attachment edited in another app (INTEGRATION-PLAN A2, the
//! reader's half; the composer's is `ui::compose::edit_back`).
//!
//! Opening a received message's attachment in the reader hands the other app
//! an editable copy (`ui::edit_watch`). When that app finishes saving a new
//! version, Lifafa asks whether to reply with it; if so, a snapshot of the
//! edited file goes into a reply to that message, through the same path a
//! file handed in from another app takes ("Reply to a message" in the
//! hand-off: `AppMsg::HandOffReply`, with its size check). The received
//! message is never changed.
//!
//! Fork-only: upstream Hylki has no such hook.

use std::path::PathBuf;

use crate::relm::prelude::*;
use adw::prelude::*;

use crate::i18n::{i18n, i18n_f};
use crate::models::Attachment;

use super::hand_off::FileHandOff;
use super::model::AppModel;
use super::msg::AppMsg;

impl AppModel {
    /// Open a received attachment for editing, watching it so an edit can
    /// become a reply. Falls back to opening it as before when it cannot be
    /// watched.
    pub(super) fn open_for_reply(
        &self,
        account_id: u32,
        id: u32,
        att: &Attachment,
        sender: &ComponentSender<Self>,
    ) {
        let s = sender.clone();
        let watched = crate::ui::edit_watch::open_and_watch(
            &att.name,
            &att.data,
            Some(self.window.upcast_ref::<gtk::Window>()),
            move |staged| {
                s.input(AppMsg::AttachmentEditedForReply { staged, account_id, id });
            },
        );
        if watched.is_none() {
            crate::ui::attachment_io::open_bytes(
                &att.name,
                &att.data,
                Some(self.window.upcast_ref::<gtk::Window>()),
            );
        }
    }

    /// Handles [`AppMsg::AttachmentEditedForReply`]: ask whether to reply
    /// with the changed file.
    pub(super) fn on_attachment_edited_for_reply(
        &mut self,
        msg: AppMsg,
        sender: ComponentSender<Self>,
    ) {
        let AppMsg::AttachmentEditedForReply { staged, account_id, id } = msg else {
            unreachable!("not routed to on_attachment_edited_for_reply");
        };
        // The message may have been deleted or moved since it was opened.
        let Some(message) = self.shown_copy(account_id, id) else {
            crate::ui::edit_watch::answer(&staged, false);
            return;
        };
        let name = staged
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A PDF can be signed first, through gpgsm (#2537); the key stays in
        // gpg-agent, which asks for its passphrase itself.
        // Offered only when gpgsm holds a certificate for the address.
        // Any of the account's addresses will do, its own first, so a
        // certificate issued for a send-as alias is found too.
        let signer = if is_pdf_name(&name) {
            let gpgsm = crate::mail::smime::Gpgsm::system();
            pick_signer(&self.own_identities(account_id), |a| {
                crate::mail::smime::has_signing_certificate(&gpgsm, a)
            })
        } else {
            None
        };
        let dialog = adw::AlertDialog::new(
            Some(&i18n_f("Reply with the changed “{name}”?", &[("name", &name)])),
            Some(&i18n(
                "It was saved in another app. A reply to the message it came with opens with the changed file attached; the message itself is not changed.",
            )),
        );
        dialog.add_response("cancel", &i18n("Not Now"));
        dialog.add_response("reply", &i18n("Reply With Changed File"));
        if signer.is_some() {
            dialog.add_response("sign", &i18n("Sign and Reply"));
        }
        dialog.set_response_appearance("reply", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("reply"));
        dialog.set_close_response("cancel");
        dialog.connect_response(None, move |_, resp| {
            let Some(data) =
                crate::ui::edit_watch::answer(&staged, matches!(resp, "reply" | "sign"))
            else {
                return;
            };
            let signer = signer.clone().filter(|_| resp == "sign");
            let signed_as = signer.clone();
            let (name, message, s) = (name.clone(), message.clone(), sender.clone());
            gtk::glib::spawn_future_local(async move {
                // A snapshot, so the reply holds this version even if the
                // other app saves again.
                let snapshot: Result<PathBuf, PrepareError> = gtk::gio::spawn_blocking(move || {
                    prepare_reply_file(
                        data,
                        signer.as_deref(),
                        sign_for_reply,
                        |d| crate::ui::attachment_io::stage(&name, d),
                    )
                })
                .await
                .unwrap_or(Err(PrepareError::Stage));
                match snapshot {
                    Ok(path) => {
                        if let Some(who) = signed_as.as_deref() {
                            s.input(AppMsg::Notice(signed_notice(who)));
                        }
                        s.input(AppMsg::HandOffReply {
                            hand_off: FileHandOff { files: vec![path], ..Default::default() },
                            message: Some(message),
                        });
                    }
                    Err(PrepareError::Sign) => {
                        s.input(AppMsg::Notice(i18n(
                            "Could not sign the PDF (is a certificate for your address available in gpgsm?); no reply was started.",
                        )));
                    }
                    Err(PrepareError::Stage) => {
                        tracing::warn!("could not take the changed attachment");
                        s.input(AppMsg::Notice(i18n(
                            "Could not prepare the changed file for the reply; no reply was started.",
                        )));
                    }
                }
            });
        });
        dialog.present(Some(&self.window));
    }
}

/// The confirmation shown once the PDF is signed and the reply opens.
fn signed_notice(signer: &str) -> String {
    i18n_f("Signed the PDF as {signer}.", &[("signer", signer)])
}

/// Whether `name` is a PDF by its extension.
fn is_pdf_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".pdf")
}

/// `pdf` signed by `signer` through the user's gpgsm. A failure is logged
/// and gives `None`: a reply the person asked to sign never goes out
/// unsigned.
fn sign_for_reply(pdf: &[u8], signer: &str) -> Option<Vec<u8>> {
    let gpgsm = crate::mail::smime::Gpgsm::system();
    match crate::mail::pdf_sign::sign_pdf_with_gpgsm(&gpgsm, pdf, signer) {
        Ok(signed) => Some(signed),
        Err(e) => {
            tracing::warn!("could not sign the PDF: {e:?}");
            None
        }
    }
}

/// The first of `identities` that `has_certificate` accepts.
fn pick_signer(identities: &[String], has_certificate: impl Fn(&str) -> bool) -> Option<String> {
    identities.iter().find(|a| has_certificate(a)).cloned()
}

/// Why the changed attachment could not be made ready for the reply.
#[derive(Debug, PartialEq, Eq)]
enum PrepareError {
    /// The person asked to sign and signing failed.
    Sign,
    /// The file could not be staged.
    Stage,
}

/// Sign `data` when `signer` is set, then stage it. A signing failure never
/// falls back to staging the unsigned file.
fn prepare_reply_file(
    data: Vec<u8>,
    signer: Option<&str>,
    sign: impl FnOnce(&[u8], &str) -> Option<Vec<u8>>,
    stage: impl FnOnce(&[u8]) -> Option<PathBuf>,
) -> Result<PathBuf, PrepareError> {
    let data = match signer {
        Some(signer) => sign(&data, signer).ok_or(PrepareError::Sign)?,
        None => data,
    };
    stage(&data).ok_or(PrepareError::Stage)
}

#[cfg(test)]
mod tests {
    use super::{PrepareError, is_pdf_name, pick_signer, prepare_reply_file, signed_notice};
    use std::path::PathBuf;

    #[test]
    fn failed_signing_is_reported_and_never_staged_unsigned() {
        let r = prepare_reply_file(
            b"pdf".to_vec(),
            Some("a@b"),
            |_, _| None,
            |_| panic!("must not stage"),
        );
        assert_eq!(r, Err(PrepareError::Sign));
        let r = prepare_reply_file(b"x".to_vec(), None, |_, _| None, |_| None);
        assert_eq!(r, Err(PrepareError::Stage));
        let r = prepare_reply_file(
            b"x".to_vec(),
            Some("a@b"),
            |d, _| Some([d, b"S"].concat()),
            |d| (d == b"xS").then(|| PathBuf::from("/t")),
        );
        assert_eq!(r, Ok(PathBuf::from("/t")));
    }

    #[test]
    fn signer_is_the_first_address_with_a_certificate() {
        let ids = ["me@x.example".to_string(), "alias@x.example".to_string()];
        assert_eq!(
            pick_signer(&ids, |a| a == "alias@x.example").as_deref(),
            Some("alias@x.example")
        );
        assert_eq!(pick_signer(&ids, |_| true).as_deref(), Some("me@x.example"));
        assert_eq!(pick_signer(&ids, |_| false), None);
    }

    #[test]
    fn signed_notice_names_the_signer() {
        assert!(signed_notice("a@b.example").contains("a@b.example"));
    }

    #[test]
    fn only_pdf_names_offer_signing() {
        assert!(is_pdf_name("Contract.PDF"));
        assert!(is_pdf_name("a.b.pdf"));
        assert!(!is_pdf_name("a.docx"));
        assert!(!is_pdf_name("pdf"));
    }
}
