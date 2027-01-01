//! What waits while an attached PDF is being signed (#2537).
//!
//! gpg-agent may ask for a passphrase and gpgsm may wait for a revocation
//! list, so a signature can take a while, and the composer stays usable
//! meanwhile. The person asked for a signed PDF, so until there is an answer
//! the message is not sent, saved or closed with the unsigned one, and a
//! signature that comes too late is told to them. `sign_pdf` does the
//! signing and shows what is decided here, which needs no GTK.
//!
//! Fork-only: upstream Hylki does not sign PDFs.

use std::path::{Path, PathBuf};

use super::messages::ComposeInput;

/// How signing an attachment ended.
#[derive(Debug)]
pub(crate) enum SignOutcome {
    /// Nobody was chosen to sign as.
    Cancelled,
    /// The signed copy is here.
    Signed(PathBuf),
    /// It was not signed, for this reason.
    Failed(String),
}

/// What becomes of a message to the composer while a PDF is being signed.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Hold<'a> {
    /// It is dropped, and the person is told this file is still being signed.
    Tell(&'a Path),
    /// It is done once the signing is over. The composer has left the
    /// screen, so there is nobody to try again.
    UntilSigned,
}

/// One attachment being signed.
#[derive(Debug)]
struct Job {
    /// The file Sign PDF… was chosen on, which the signed copy is of.
    asked: PathBuf,
    /// The file in its place in the draft now: another one once a changed
    /// version was taken from another app, or an undo brought one back.
    now: PathBuf,
}

/// The draft's attachments being signed, from Sign PDF… until the outcome.
#[derive(Debug, Default)]
pub(super) struct Signing {
    jobs: Vec<Job>,
    /// The composer was put away meanwhile: save the draft when done.
    save_when_done: bool,
}

impl Signing {
    /// Start signing `path`. False when it is being signed already, which a
    /// second signature would only race.
    pub(super) fn begin(&mut self, path: &Path) -> bool {
        if self.jobs.iter().any(|j| j.asked == path || j.now == path) {
            return false;
        }
        self.jobs.push(Job {
            asked: path.to_path_buf(),
            now: path.to_path_buf(),
        });
        true
    }

    /// Whether the chip of `path` shows that it is being signed.
    pub(super) fn is_signing(&self, path: &Path) -> bool {
        self.jobs.iter().any(|j| j.now == path)
    }

    /// `to` took the place of `from` in the draft.
    pub(super) fn replaced(&mut self, from: &Path, to: &Path) {
        for job in self.jobs.iter_mut().filter(|j| j.now == from) {
            job.now = to.to_path_buf();
        }
    }

    /// The signing of `asked` is over. Whether a signed copy can take its
    /// place: not when the file was changed or removed since, as the copy is
    /// of what it was.
    pub(super) fn finish(&mut self, asked: &Path, attachments: &[PathBuf]) -> bool {
        let Some(at) = self.jobs.iter().position(|j| j.asked == asked) else {
            return false;
        };
        let job = self.jobs.remove(at);
        job.now == job.asked && attachments.contains(&job.asked)
    }

    /// The attachment being signed that the message has to wait for. One
    /// removed from the draft does not hold it up.
    fn waiting_for(&self, attachments: &[PathBuf]) -> Option<&Path> {
        self.jobs
            .iter()
            .map(|j| j.now.as_path())
            .find(|now| attachments.iter().any(|a| a == now))
    }

    /// Whether `message` has to wait: everything that takes the attachments
    /// out of the composer or closes it. Discarding or deleting the draft
    /// goes ahead, as the PDF goes with it; so does the automatic save,
    /// which the next one replaces.
    pub(super) fn holds(
        &self,
        message: &ComposeInput,
        attachments: &[PathBuf],
    ) -> Option<Hold<'_>> {
        let path = self.waiting_for(attachments)?;
        match message {
            ComposeInput::Send
            | ComposeInput::SendBody(_)
            | ComposeInput::MailMerge
            | ComposeInput::MergeBody(_)
            | ComposeInput::SaveDraft
            | ComposeInput::SaveAsTemplate
            | ComposeInput::Cancel => Some(Hold::Tell(path)),
            ComposeInput::SaveDraftIfDirty => Some(Hold::UntilSigned),
            _ => None,
        }
    }

    /// Save the draft once nothing is being signed any more.
    pub(super) fn save_when_done(&mut self) {
        self.save_when_done = true;
    }

    /// Whether the save put off by [`Self::save_when_done`] is due. True once.
    pub(super) fn save_is_due(&mut self, attachments: &[PathBuf]) -> bool {
        self.waiting_for(attachments).is_none() && std::mem::take(&mut self.save_when_done)
    }
}

#[cfg(test)]
mod tests {
    use super::super::messages::OutgoingFields;
    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    fn signing(path: &str) -> Signing {
        let mut signing = Signing::default();
        assert!(signing.begin(Path::new(path)));
        signing
    }

    #[test]
    fn nothing_leaves_the_composer_while_a_pdf_is_being_signed() {
        let draft = paths(&["/a.txt", "/c.pdf"]);
        let fields = || OutgoingFields {
            html: String::new(),
            text: String::new(),
            to: "ann@example.org".into(),
            cc: String::new(),
            bcc: String::new(),
            reply_to: String::new(),
            subject: String::new(),
            from_account_id: 1,
            from_alias: None,
        };
        let leaving = || {
            [
                ComposeInput::Send,
                ComposeInput::SendBody(fields()),
                ComposeInput::MailMerge,
                ComposeInput::MergeBody(fields()),
                ComposeInput::SaveDraft,
                ComposeInput::SaveAsTemplate,
                ComposeInput::Cancel,
            ]
        };
        let mut signing = signing("/c.pdf");
        for message in leaving() {
            assert_eq!(
                signing.holds(&message, &draft),
                Some(Hold::Tell(Path::new("/c.pdf"))),
                "{message:?}"
            );
        }
        // What does not take the unsigned PDF along goes on.
        for message in [ComposeInput::Discard, ComposeInput::AttachFiles] {
            assert_eq!(signing.holds(&message, &draft), None, "{message:?}");
        }
        // Signed, failed or cancelled: all of it goes again.
        assert!(signing.finish(Path::new("/c.pdf"), &draft));
        for message in leaving() {
            assert_eq!(signing.holds(&message, &draft), None, "{message:?}");
        }
    }

    #[test]
    fn a_composer_put_away_is_saved_once_when_the_signing_is_over() {
        let draft = paths(&["/c.pdf", "/d.pdf"]);
        let mut signing = signing("/c.pdf");
        assert!(signing.begin(Path::new("/d.pdf")));
        assert_eq!(
            signing.holds(&ComposeInput::SaveDraftIfDirty, &draft),
            Some(Hold::UntilSigned)
        );
        signing.save_when_done();
        signing.finish(Path::new("/c.pdf"), &draft);
        assert!(!signing.save_is_due(&draft), "/d.pdf is still out");
        signing.finish(Path::new("/d.pdf"), &draft);
        assert!(signing.save_is_due(&draft));
        assert!(!signing.save_is_due(&draft));
    }

    #[test]
    fn a_pdf_is_signed_once_at_a_time() {
        let draft = paths(&["/c.pdf"]);
        let mut signing = signing("/c.pdf");
        assert!(!signing.begin(Path::new("/c.pdf")));
        assert!(signing.is_signing(Path::new("/c.pdf")));
        signing.finish(Path::new("/c.pdf"), &draft);
        assert!(!signing.is_signing(Path::new("/c.pdf")));
        assert!(signing.begin(Path::new("/c.pdf")));
    }

    #[test]
    fn a_version_swapped_in_meanwhile_is_not_taken_for_the_signed_one() {
        let (old, new) = (Path::new("/c.pdf"), Path::new("/c-1.pdf"));
        let mut swapped = signing("/c.pdf");
        swapped.replaced(old, new);
        // The changed version is not signed either: it waits, too.
        let draft = paths(&["/c-1.pdf"]);
        assert_eq!(
            swapped.holds(&ComposeInput::Send, &draft),
            Some(Hold::Tell(new))
        );
        assert!(swapped.is_signing(new) && !swapped.begin(new));
        assert!(!swapped.finish(old, &draft));

        // Undone before the signature came: it is the file signed after all.
        let mut undone = signing("/c.pdf");
        undone.replaced(old, new);
        undone.replaced(new, old);
        assert!(undone.finish(old, &paths(&["/c.pdf"])));
    }

    #[test]
    fn a_removed_pdf_holds_nothing_up_and_takes_no_signed_copy() {
        let mut signing = signing("/c.pdf");
        assert_eq!(signing.holds(&ComposeInput::Send, &[]), None);
        // Undo puts it back while it is still being signed.
        let draft = paths(&["/c.pdf"]);
        assert!(signing.holds(&ComposeInput::Send, &draft).is_some());
        assert!(!signing.finish(Path::new("/c.pdf"), &[]));
    }
}
