//! Sign PDF… on an attachment (#2537): the composer signs an attached PDF
//! with the certificate gpgsm holds for the sender, and attaches the signed
//! copy in its place.
//!
//! Nothing is signed until the person has chosen who to sign as and seen
//! where the stamp goes (`place_stamp`), and the swap is one step Undo takes
//! back. The file the attachment came from is never written to. This is also
//! how a document from Letters is signed: its Send as PDF by Email… puts the
//! export in a message here, and Save a Copy… (`save_copy`) keeps the signed
//! file.
//!
//! Fork-only: upstream Hylki does not sign PDFs.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use adw::prelude::*;
use gtk::gio;

use super::messages::ComposeInput;
use super::place_stamp::{ask_place, Answer, Placing};
use super::signing::{Hold, SignOutcome};
use super::Compose;
use super::ComposeWidgets;
use crate::i18n::{i18n, i18n_f};
use crate::mail::pdf_sign::StampPlace;
use crate::mail::pdf_sign_flow::{
    sign_and_stage, sign_response_id, sign_with_stamp, signer_from_response,
    signers_with_certificate, why_not_signed, SignStageError,
};
use crate::relm::{ComponentSender, Sender};
use crate::ui::dialog::alert;

impl Compose {
    /// Handles [`ComposeInput::SignAttachment`]: look up who can sign, then
    /// ask. From here to [`ComposeInput::SigningDone`], which every way out
    /// sends, the message waits (`signing`).
    pub(super) fn on_sign_attachment(
        &mut self,
        path: PathBuf,
        widgets: &ComposeWidgets,
        sender: &ComponentSender<Self>,
        root: &adw::BreakpointBin,
    ) {
        if !self.attachments.contains(&path) || !self.signing.begin(&path) {
            return;
        }
        self.rebuild_attachments(&widgets.attach_box, sender);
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
            // Put away meanwhile, the composer has nowhere to ask.
            let root = root.upgrade().filter(|r| r.root().is_some());
            match root {
                Some(root) if !signers.is_empty() => {
                    ask_signer(path, &signers, input, &root);
                    return;
                }
                Some(root) => alert(
                    root.root().and_downcast::<gtk::Window>().as_ref(),
                    &i18n("No Signing Certificate"),
                    &i18n(
                        "There is no signing certificate for this address. You can import one in Settings → Accounts, under S/MIME.",
                    ),
                ),
                None => {}
            }
            done(&input, path, SignOutcome::Cancelled);
        });
    }

    /// Handles [`ComposeInput::SigningDone`]: put the signed copy in the
    /// place of the attachment at `path`, or say why there is none.
    pub(super) fn on_signing_done(
        &mut self,
        path: PathBuf,
        outcome: SignOutcome,
        widgets: &ComposeWidgets,
        sender: &ComponentSender<Self>,
    ) {
        let in_place = self.signing.finish(&path, &self.attachments);
        let name = file_name(&path);
        if !(in_place && matches!(outcome, SignOutcome::Signed(_))) {
            // The chip stops saying Signing…; a swap below sees to its own.
            self.rebuild_attachments(&widgets.attach_box, sender);
        }
        let problem = match outcome {
            SignOutcome::Cancelled => None,
            // At once, not through a message of its own: a Send in between
            // would take the unsigned PDF.
            SignOutcome::Signed(to) if in_place => {
                self.on_replace_attachment(path, to, widgets, sender);
                None
            }
            SignOutcome::Signed(_) => Some((
                i18n("The Signed Copy Was Not Attached"),
                i18n_f(
                    "“{name}” was changed or removed while it was being signed. The message does not have a signed version of it.",
                    &[("name", &name)],
                ),
            )),
            SignOutcome::Failed(why) => Some((
                i18n("The PDF Was Not Signed"),
                format!(
                    "{}\n\n{why}",
                    i18n_f(
                        "“{name}” could not be signed. The message does not have a signed version of it.",
                        &[("name", &name)],
                    ),
                ),
            )),
        };
        if let Some((heading, body)) = problem {
            // A composer put away has no window; the person still hears it.
            let parent = widgets
                .to_row
                .root()
                .and_downcast::<gtk::Window>()
                .or_else(|| crate::relm::main_application().active_window());
            alert(parent.as_ref(), &heading, &body);
        }
        if self.signing.save_is_due(&self.attachments) {
            sender.input_sender().emit(ComposeInput::SaveDraftIfDirty);
        }
    }

    /// Whether `message` has to wait for a PDF being signed (`signing`), and
    /// so is not handled now. The person is told, unless it is done for them
    /// once the signing is over.
    pub(super) fn held_for_signing(
        &mut self,
        message: &ComposeInput,
        widgets: &ComposeWidgets,
    ) -> bool {
        match self.signing.holds(message, &self.attachments) {
            None => false,
            Some(Hold::UntilSigned) => {
                self.signing.save_when_done();
                true
            }
            Some(Hold::Tell(path)) => {
                let name = file_name(path);
                // The question that asked for this save is answered.
                self.asking_discard = false;
                alert(
                    widgets.to_row.root().and_downcast::<gtk::Window>().as_ref(),
                    &i18n("A PDF Is Being Signed"),
                    &i18n_f(
                        "“{name}” is not signed yet. Wait until it is, or remove it from the message, and then try again. You may be asked for the passphrase of your certificate.",
                        &[("name", &name)],
                    ),
                );
                true
            }
        }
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

/// Ask who to sign the PDF at `path` as, then where the stamp goes, and sign
/// it on an answer to both. Cancel is the default, so nothing is signed
/// without a choice.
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
            "You then choose where a visible stamp with the signer and the date goes. The message then has the signed copy attached; your own file is not changed.",
        )),
    );
    dialog.add_response("cancel", &i18n("Cancel"));
    for who in signers {
        let label = i18n_f("Sign as {signer}", &[("signer", who)]);
        dialog.add_response(&sign_response_id(who), &label);
    }
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let over = root.downgrade();
    dialog.connect_response(None, move |_, resp| {
        let (path, input, over) = (path.clone(), input.clone(), over.clone());
        let Some(signer) = signer_from_response(resp).map(str::to_owned) else {
            done(&input, path, SignOutcome::Cancelled);
            return;
        };
        gtk::glib::spawn_future_local(async move {
            let from = path.clone();
            // Read once: what is signed is what the person was shown.
            let opened = gio::spawn_blocking(move || {
                let pdf = read_pdf(&from)?;
                let placing = Placing::of(&pdf);
                Ok((pdf, placing))
            })
            .await
            .unwrap_or_else(|_| Err(i18n("Signing stopped unexpectedly.")));
            let (pdf, placing) = match opened {
                Ok(opened) => opened,
                Err(why) => return done(&input, path, SignOutcome::Failed(why)),
            };
            // Put away meanwhile, the composer has nowhere to ask.
            let Some(over) = over.upgrade().filter(|r| r.root().is_some()) else {
                return done(&input, path, SignOutcome::Cancelled);
            };
            let shown = pdf.clone();
            ask_place(shown, placing, &over, move |answer| match answer {
                Answer::Cancelled => done(&input, path, SignOutcome::Cancelled),
                Answer::Sign(place) => sign_at(path, pdf, signer, place, input),
            });
        });
    });
    dialog.present(Some(root));
}

/// Sign `pdf`, which was read from `path`, as `signer`, with the stamp at
/// `place`.
fn sign_at(
    path: PathBuf,
    pdf: Arc<[u8]>,
    signer: String,
    place: Option<StampPlace>,
    input: Sender<ComposeInput>,
) {
    gtk::glib::spawn_future_local(async move {
        let name = file_name(&path);
        // gpg-agent may ask for the passphrase, for as long as it takes.
        let signed = gio::spawn_blocking(move || {
            signed_copy(
                pdf.to_vec(),
                &signer,
                |pdf, who| sign_with_stamp(pdf, who, place).map_err(|e| why_not_signed(&e, who)),
                |d| crate::ui::attachment_io::stage_keeping_name(&name, d),
            )
        })
        .await
        .unwrap_or_else(|_| Err(i18n("Signing stopped unexpectedly.")));
        done(
            &input,
            path,
            signed.map_or_else(SignOutcome::Failed, SignOutcome::Signed),
        );
    });
}

/// Signing the attachment at `path` is over.
fn done(input: &Sender<ComposeInput>, path: PathBuf, outcome: SignOutcome) {
    // Fails only once the composer is gone, its message discarded.
    let _ = input.send(ComposeInput::SigningDone { path, outcome });
}

/// The bytes of the PDF at `path`, or the reason there are none.
fn read_pdf(path: &Path) -> Result<Arc<[u8]>, String> {
    std::fs::read(path).map(Arc::from).map_err(|e| {
        tracing::warn!("could not read the PDF to sign it: {e}");
        i18n_f(
            "The file could not be read: {error}",
            &[("error", &e.to_string())],
        )
    })
}

/// The staged signed copy of `pdf`. The reason, with nothing staged, when it
/// could not be signed: an unsigned file never stands in for a signed one.
fn signed_copy(
    pdf: Vec<u8>,
    signer: &str,
    sign: impl FnOnce(&[u8], &str) -> Result<Vec<u8>, String>,
    stage: impl FnOnce(&[u8]) -> Option<PathBuf>,
) -> Result<PathBuf, String> {
    sign_and_stage(pdf, Some(signer), sign, stage).map_err(|e| match e {
        SignStageError::Sign(why) => why,
        SignStageError::Stage => i18n("The signed copy could not be saved."),
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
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
        assert!(read_pdf(Path::new("/nowhere/at-all.pdf")).is_err());
        // The reason comes through, for the person to read.
        let r = signed_copy(
            b"pdf".to_vec(),
            "me@x.example",
            |_, _| Err("expired".to_string()),
            |_| panic!("must not stage"),
        );
        assert_eq!(r, Err("expired".to_string()));
    }

    #[test]
    fn the_signed_bytes_are_what_is_staged() {
        let sign = |d: &[u8], who: &str| Ok([d, b" by ", who.as_bytes()].concat());
        let r = signed_copy(b"pdf".to_vec(), "me@x.example", sign, |d| {
            (d == b"pdf by me@x.example").then(|| PathBuf::from("/signed.pdf"))
        });
        assert_eq!(r, Ok(PathBuf::from("/signed.pdf")));
        assert!(signed_copy(b"pdf".to_vec(), "me@x.example", sign, |_| None).is_err());
    }
}
