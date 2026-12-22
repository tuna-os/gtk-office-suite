//! Sign PDF… on an attachment (#2537): the composer signs an attached PDF
//! with the certificate gpgsm holds for the sender, and attaches the signed
//! copy in its place.
//!
//! Nothing is signed until the person has chosen who to sign as, and the
//! swap is one step Undo takes back. The file the attachment came from is
//! never written to. This is also how a document from Letters is signed: its
//! Send as PDF by Email… puts the export in a message here.
//!
//! Fork-only: upstream Hylki does not sign PDFs.

use std::path::{Path, PathBuf};

use adw::prelude::*;
use gtk::gio;

use super::messages::ComposeInput;
use super::Compose;
use super::ComposeWidgets;
use crate::i18n::{i18n, i18n_f};
use crate::mail::pdf_sign_flow::{
    sign_and_stage, sign_response_id, sign_with_stamp, signer_from_response,
    signers_with_certificate,
};
use crate::relm::{ComponentSender, Sender};

impl Compose {
    /// Handles [`ComposeInput::SignAttachment`]: look up who can sign, then
    /// ask.
    pub(super) fn on_sign_attachment(
        &self,
        path: PathBuf,
        widgets: &ComposeWidgets,
        sender: &ComponentSender<Self>,
        root: &adw::BreakpointBin,
    ) {
        if !self.attachments.contains(&path) {
            return;
        }
        let candidates = self.signing_addresses(widgets);
        let input = sender.input_sender().clone();
        let root = root.downgrade();
        gtk::glib::spawn_future_local(async move {
            // gpgsm lists its keys once for each address: off the main thread.
            let signers = gio::spawn_blocking(move || {
                let gpgsm = crate::mail::smime::Gpgsm::system();
                signers_with_certificate(&candidates, |a| {
                    crate::mail::smime::has_signing_certificate(&gpgsm, a)
                })
            })
            .await
            .unwrap_or_default();
            // The composer may have closed meanwhile.
            let Some(root) = root.upgrade().filter(|r| r.root().is_some()) else {
                return;
            };
            if signers.is_empty() {
                alert(
                    &root,
                    &i18n("No Signing Certificate"),
                    &i18n(
                        "There is no signing certificate for this address. You can import one in Settings → Accounts, under S/MIME.",
                    ),
                );
            } else {
                ask_signer(path, &signers, input, &root);
            }
        });
    }

    /// The addresses to look for a certificate for: the From the message
    /// goes out with, then the same account's other identities.
    fn signing_addresses(&self, widgets: &ComposeWidgets) -> Vec<String> {
        let account = self.accounts.get(widgets.from_row.selected() as usize);
        let from = match self.chosen_from(widgets) {
            Ok(Some(from)) => crate::worker::parse_recipients(&from)
                .into_iter()
                .next()
                .map(|(_, addr)| addr),
            Ok(None) => account.map(|a| a.email.clone()),
            // A typed From that is no address yet: only the identities.
            Err(_) => None,
        };
        let same_account = self
            .accounts
            .iter()
            .filter(|a| account.is_some_and(|picked| picked.id == a.id))
            .map(|a| a.email.clone());
        from_first(from, same_account)
    }
}

/// `from`, then `identities`, each address once however it is capitalized.
fn from_first(from: Option<String>, identities: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in from.into_iter().chain(identities) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&a)) {
            out.push(a);
        }
    }
    out
}

/// Ask who to sign the PDF at `path` as, and sign it on an answer. Cancel is
/// the default, so nothing is signed without a choice.
fn ask_signer(
    path: PathBuf,
    signers: &[String],
    input: Sender<ComposeInput>,
    root: &adw::BreakpointBin,
) {
    let name = file_name(&path);
    let dialog = adw::AlertDialog::new(
        Some(&i18n_f("Sign “{name}”?", &[("name", &name)])),
        Some(&i18n(
            "A visible stamp with the signer and the date goes on the last page. The message then has the signed copy attached; your own file is not changed.",
        )),
    );
    dialog.add_response("cancel", &i18n("Cancel"));
    for who in signers {
        let label = i18n_f("Sign as {signer}", &[("signer", who)]);
        dialog.add_response(&sign_response_id(who), &label);
    }
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let weak = root.downgrade();
    dialog.connect_response(None, move |_, resp| {
        let Some(signer) = signer_from_response(resp).map(str::to_owned) else {
            return;
        };
        let (from, input, root) = (path.clone(), input.clone(), weak.clone());
        gtk::glib::spawn_future_local(async move {
            let read = from.clone();
            // gpg-agent may ask for the passphrase, for as long as it takes.
            let signed = gio::spawn_blocking(move || {
                signed_copy(std::fs::read(&read), &signer, sign_with_stamp, |d| {
                    crate::ui::attachment_io::stage(&file_name(&read), d)
                })
            })
            .await
            .ok()
            .flatten();
            if let Some(to) = signed {
                // Passed over when the attachment is no longer in the draft.
                let _ = input.send(ComposeInput::ReplaceAttachment { from, to });
            } else if let Some(root) = root.upgrade().filter(|r| r.root().is_some()) {
                alert(
                    &root,
                    &i18n("The PDF Was Not Signed"),
                    &i18n_f(
                        "“{name}” could not be signed. The message still has the version attached before.",
                        &[("name", &file_name(&from))],
                    ),
                );
            }
        });
    });
    dialog.present(Some(root));
}

/// The staged signed copy of a PDF that was `read`. `None`, with nothing
/// staged, when it could not be read or signed: an unsigned file never
/// stands in for a signed one.
fn signed_copy(
    read: std::io::Result<Vec<u8>>,
    signer: &str,
    sign: impl FnOnce(&[u8], &str) -> Option<Vec<u8>>,
    stage: impl FnOnce(&[u8]) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let data = read
        .inspect_err(|e| tracing::warn!("could not read the PDF to sign it: {e}"))
        .ok()?;
    sign_and_stage(data, Some(signer), sign, stage).ok()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn alert(root: &adw::BreakpointBin, heading: &str, body: &str) {
    let parent = root.root().and_downcast::<gtk::Window>();
    crate::ui::dialog::alert(parent.as_ref(), heading, body);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addrs(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn the_from_address_is_offered_first_and_once() {
        let identities = addrs(&["me@x.example", "Alias@x.example", "me@x.example"]);
        let from = Some("alias@x.example".to_string());
        assert_eq!(
            from_first(from, identities.clone().into_iter()),
            addrs(&["alias@x.example", "me@x.example"])
        );
        assert_eq!(
            from_first(None, identities.into_iter()),
            addrs(&["me@x.example", "Alias@x.example"])
        );
    }

    #[test]
    fn a_pdf_that_cannot_be_read_or_signed_is_never_staged() {
        let unread = Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        let r = signed_copy(
            unread,
            "me@x.example",
            |_, _| panic!("must not sign"),
            |_| panic!("must not stage"),
        );
        assert_eq!(r, None);
        let r = signed_copy(
            Ok(b"pdf".to_vec()),
            "me@x.example",
            |_, _| None,
            |_| panic!("must not stage"),
        );
        assert_eq!(r, None);
    }

    #[test]
    fn the_signed_bytes_are_what_is_staged() {
        let sign = |d: &[u8], who: &str| Some([d, b" by ", who.as_bytes()].concat());
        let r = signed_copy(Ok(b"pdf".to_vec()), "me@x.example", sign, |d| {
            (d == b"pdf by me@x.example").then(|| PathBuf::from("/signed.pdf"))
        });
        assert_eq!(r, Some(PathBuf::from("/signed.pdf")));
        assert_eq!(
            signed_copy(Ok(b"pdf".to_vec()), "me@x.example", sign, |_| None),
            None
        );
    }
}
