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
                s.input(AppMsg::AttachmentEditedForReply {
                    staged,
                    account_id,
                    id,
                });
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
        let AppMsg::AttachmentEditedForReply {
            staged,
            account_id,
            id,
        } = msg
        else {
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
        let signer = self.email_of(account_id).filter(|_| is_pdf_name(&name));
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
            let (name, message, s) = (name.clone(), message.clone(), sender.clone());
            gtk::glib::spawn_future_local(async move {
                // A snapshot, so the reply holds this version even if the
                // other app saves again.
                let snapshot: Option<PathBuf> = gtk::gio::spawn_blocking(move || {
                    let data = match signer {
                        Some(signer) => sign_for_reply(&data, &signer)?,
                        None => data,
                    };
                    crate::ui::attachment_io::stage(&name, &data)
                })
                .await
                .ok()
                .flatten();
                match snapshot {
                    Some(path) => s.input(AppMsg::HandOffReply {
                        hand_off: FileHandOff {
                            files: vec![path],
                            ..Default::default()
                        },
                        message: Some(message),
                    }),
                    None => {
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

#[cfg(test)]
mod tests {
    use super::is_pdf_name;

    #[test]
    fn only_pdf_names_offer_signing() {
        assert!(is_pdf_name("Contract.PDF"));
        assert!(is_pdf_name("a.b.pdf"));
        assert!(!is_pdf_name("a.docx"));
        assert!(!is_pdf_name("pdf"));
    }
}
