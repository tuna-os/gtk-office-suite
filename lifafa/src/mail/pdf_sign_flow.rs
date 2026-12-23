//! Signing a PDF that goes out with a message (#2537), as the reply flow
//! (`app::reply_with_edit`) and the composer's Sign PDF… (`ui::compose::sign_pdf`)
//! share it: which addresses can sign, the signature with its visible stamp,
//! and the staged file that is attached. The key stays in gpg-agent, which
//! asks for its passphrase itself.
//!
//! Fork-only: upstream Hylki does not sign PDFs.

use std::path::PathBuf;

use super::pdf_sign::{PdfSignError, StampPlace, VisibleStamp};
use super::smime::SignError;
use crate::i18n::{i18n, i18n_f};

/// `pdf` signed by `signer` through the user's gpgsm, with a visible stamp at
/// `place`, or in the usual spot on its last page. A failure is logged and handed back (see
/// [`why_not_signed`]): a file the person asked to sign never goes out
/// unsigned.
pub(crate) fn sign_with_stamp(
    pdf: &[u8],
    signer: &str,
    place: Option<StampPlace>,
) -> Result<Vec<u8>, PdfSignError<SignError>> {
    let gpgsm = crate::mail::smime::Gpgsm::system();
    let stamp = stamp_for(signer, chrono::Local::now().date_naive(), place);
    crate::mail::pdf_sign::sign_pdf_with_gpgsm(&gpgsm, pdf, signer, Some(&stamp))
        .inspect_err(|e| tracing::warn!("could not sign the PDF: {e:?}"))
}

/// What the person reads about a PDF `signer` could not sign: what is wrong
/// with the certificate, or with the PDF.
pub(crate) fn why_not_signed(error: &PdfSignError<SignError>, signer: &str) -> String {
    let args = [("address", signer)];
    match error {
        PdfSignError::Sign(SignError::NoCertificate) => {
            i18n_f("There is no S/MIME certificate for {address}.", &args)
        }
        // These three as sending signed mail words them (`smime_mime`).
        PdfSignError::Sign(SignError::Revoked) => i18n_f(
            "The S/MIME certificate for {address} has been revoked.",
            &args,
        ),
        PdfSignError::Sign(SignError::Expired) => {
            i18n_f("The S/MIME certificate for {address} has expired.", &args)
        }
        PdfSignError::Sign(SignError::NotTrusted) => i18n_f(
            "The S/MIME certificate for {address} is not trusted. Add its root certificate to gpgsm’s trustlist.txt.",
            &args,
        ),
        PdfSignError::Sign(SignError::Other(said)) => said.clone(),
        PdfSignError::Encrypted => {
            i18n("The PDF is encrypted, and an encrypted PDF cannot be signed here.")
        }
        PdfSignError::AcroFormExists => {
            i18n("The PDF has a form that a signature cannot be added to.")
        }
        PdfSignError::XrefStream | PdfSignError::Unparseable(_) => {
            i18n("The PDF is damaged, or is built in a way that cannot be signed here.")
        }
        PdfSignError::NoSuchPlace => {
            i18n("The PDF has no such place for the stamp. Choose another page or spot.")
        }
        PdfSignError::SignatureTooLarge { .. } => {
            i18n("The certificate makes a signature too large for the PDF.")
        }
    }
}

/// The stamp a PDF signed by `signer` on `day` shows, at `place`.
fn stamp_for(signer: &str, day: chrono::NaiveDate, place: Option<StampPlace>) -> VisibleStamp {
    VisibleStamp {
        signer: signer.to_string(),
        signed_at: day.format("%Y-%m-%d").to_string(),
        place,
    }
}

/// Dialog response ids for signing start with this, then the address.
pub(crate) const SIGN_PREFIX: &str = "sign:";

pub(crate) fn sign_response_id(signer: &str) -> String {
    format!("{SIGN_PREFIX}{signer}")
}

/// The address a signing response id names, if it is one.
pub(crate) fn signer_from_response(resp: &str) -> Option<&str> {
    resp.strip_prefix(SIGN_PREFIX)
}

/// Every one of `identities` that `has_certificate` accepts, in order and
/// without repeats.
pub(crate) fn signers_with_certificate(
    identities: &[String],
    has_certificate: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in identities {
        if !out.contains(a) && has_certificate(a) {
            out.push(a.clone());
        }
    }
    out
}

/// Why no file could be made ready.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SignStageError<E> {
    /// The person asked to sign and signing failed.
    Sign(E),
    /// The file could not be staged.
    Stage,
}

/// Sign `data` when `signer` is set, then stage it. A signing failure never
/// falls back to staging the unsigned file.
pub(crate) fn sign_and_stage<E>(
    data: Vec<u8>,
    signer: Option<&str>,
    sign: impl FnOnce(&[u8], &str) -> Result<Vec<u8>, E>,
    stage: impl FnOnce(&[u8]) -> Option<PathBuf>,
) -> Result<PathBuf, SignStageError<E>> {
    let data = match signer {
        Some(signer) => sign(&data, signer).map_err(SignStageError::Sign)?,
        None => data,
    };
    stage(&data).ok_or(SignStageError::Stage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_signing_is_reported_and_never_staged_unsigned() {
        let r = sign_and_stage(
            b"pdf".to_vec(),
            Some("a@b"),
            |_, _| Err("expired"),
            |_| panic!("must not stage"),
        );
        assert_eq!(r, Err(SignStageError::Sign("expired")));
        let r = sign_and_stage(b"x".to_vec(), None, |_, _| Err("unasked"), |_| None);
        assert_eq!(r, Err(SignStageError::Stage));
        let r = sign_and_stage(
            b"x".to_vec(),
            Some("a@b"),
            |d, _| Ok::<_, &str>([d, b"S"].concat()),
            |d| (d == b"xS").then(|| PathBuf::from("/t")),
        );
        assert_eq!(r, Ok(PathBuf::from("/t")));
    }

    #[test]
    fn the_reason_names_the_certificate_or_the_pdf() {
        let why = |e| why_not_signed(&e, "me@x.example");
        for error in [
            SignError::NoCertificate,
            SignError::Revoked,
            SignError::Expired,
            SignError::NotTrusted,
        ] {
            assert!(why(PdfSignError::Sign(error)).contains("me@x.example"));
        }
        assert!(why(PdfSignError::Sign(SignError::NotTrusted)).contains("trustlist.txt"));
        assert_eq!(
            why(PdfSignError::Sign(SignError::Other("cancelled".into()))),
            "cancelled"
        );
        assert!(why(PdfSignError::Encrypted).contains("encrypted"));
    }

    #[test]
    fn every_address_with_a_certificate_is_offered_once() {
        let ids = [
            "me@x.example".to_string(),
            "alias@x.example".to_string(),
            "me@x.example".to_string(),
        ];
        assert_eq!(
            signers_with_certificate(&ids, |a| a == "alias@x.example"),
            vec!["alias@x.example".to_string()]
        );
        assert_eq!(
            signers_with_certificate(&ids, |_| true),
            vec!["me@x.example".to_string(), "alias@x.example".to_string()]
        );
        assert!(signers_with_certificate(&ids, |_| false).is_empty());
    }

    #[test]
    fn a_signing_response_names_its_signer() {
        let id = sign_response_id("me@x.example");
        assert_eq!(signer_from_response(&id), Some("me@x.example"));
        assert_eq!(signer_from_response("reply"), None);
        assert_eq!(signer_from_response("cancel"), None);
    }

    #[test]
    fn the_stamp_shows_the_signer_and_the_day() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 9).unwrap();
        let place = StampPlace { page: 1, x: 0.5, y: 0.25 };
        let stamp = stamp_for("me@x.example", day, Some(place));
        assert_eq!(stamp.place, Some(place));
        assert_eq!(stamp.signer, "me@x.example");
        assert_eq!(stamp.signed_at, "2026-01-09");
    }
}
