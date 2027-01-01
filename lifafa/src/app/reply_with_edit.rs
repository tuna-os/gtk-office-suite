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
use crate::mail::pdf_sign_flow::{
    sign_and_stage, sign_response_id, sign_with_stamp, signer_from_response,
    signers_with_certificate, SignStageError, SIGN_PREFIX,
};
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
        let signers = if is_pdf_name(&name) {
            let gpgsm = crate::mail::smime::Gpgsm::system();
            signers_with_certificate(&self.own_identities(account_id), |a| {
                crate::mail::smime::has_signing_certificate(&gpgsm, a)
            })
        } else {
            Vec::new()
        };
        let dialog = adw::AlertDialog::new(
            Some(&i18n_f("Reply with the changed “{name}”?", &[("name", &name)])),
            Some(&i18n(
                "It was saved in another app. A reply to the message it came with opens with the changed file attached; the message itself is not changed.",
            )),
        );
        dialog.add_response("cancel", &i18n("Not Now"));
        dialog.add_response("reply", &i18n("Reply With Changed File"));
        // One certificate: a plain "Sign and Reply". Several: the person
        // picks which address to sign as.
        if let [only] = signers.as_slice() {
            dialog.add_response(&sign_response_id(only), &i18n("Sign and Reply"));
        } else {
            for who in &signers {
                let label = i18n_f("Sign as {signer} and Reply", &[("signer", who)]);
                dialog.add_response(&sign_response_id(who), &label);
            }
        }
        dialog.set_response_appearance("reply", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("reply"));
        dialog.set_close_response("cancel");
        dialog.connect_response(None, move |_, resp| {
            let Some(data) =
                crate::ui::edit_watch::answer(&staged, resp == "reply" || resp.starts_with(SIGN_PREFIX))
            else {
                return;
            };
            let signer = signer_from_response(resp).map(str::to_owned);
            let signed_as = signer.clone();
            let (name, message, s) = (name.clone(), message.clone(), sender.clone());
            gtk::glib::spawn_future_local(async move {
                // A snapshot, so the reply holds this version even if the
                // other app saves again.
                let snapshot: Result<PathBuf, SignStageError<_>> = gtk::gio::spawn_blocking(move || {
                    sign_and_stage(
                        data,
                        signer.as_deref(),
                        |pdf, who| sign_with_stamp(pdf, who, None),
                        |d| crate::ui::attachment_io::stage(&name, d),
                    )
                })
                .await
                .unwrap_or(Err(SignStageError::Stage));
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
                    Err(SignStageError::Sign(_)) => {
                        s.input(AppMsg::Notice(i18n(
                            "Could not sign the PDF (is a certificate for your address available in gpgsm?); no reply was started.",
                        )));
                    }
                    Err(SignStageError::Stage) => {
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

#[cfg(test)]
mod tests {
    use super::{is_pdf_name, signed_notice};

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
