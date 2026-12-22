//! Signing a PDF that goes out with a message (#2537), as the reply flow
//! (`app::reply_with_edit`) and the composer's Sign PDF… (`ui::compose::sign_pdf`)
//! share it: which addresses can sign, the signature with its visible stamp,
//! and the staged file that is attached. The key stays in gpg-agent, which
//! asks for its passphrase itself.
//!
//! Fork-only: upstream Hylki does not sign PDFs.

use std::path::PathBuf;

use super::pdf_sign::VisibleStamp;

/// `pdf` signed by `signer` through the user's gpgsm, with a visible stamp on
/// its last page. A failure is logged and gives `None`: a file the person
/// asked to sign never goes out unsigned.
pub(crate) fn sign_with_stamp(pdf: &[u8], signer: &str) -> Option<Vec<u8>> {
    let gpgsm = crate::mail::smime::Gpgsm::system();
    let stamp = stamp_for(signer, chrono::Local::now().date_naive());
    match crate::mail::pdf_sign::sign_pdf_with_gpgsm(&gpgsm, pdf, signer, Some(&stamp)) {
        Ok(signed) => Some(signed),
        Err(e) => {
            tracing::warn!("could not sign the PDF: {e:?}");
            None
        }
    }
}

/// The stamp a PDF signed by `signer` on `day` shows.
fn stamp_for(signer: &str, day: chrono::NaiveDate) -> VisibleStamp {
    VisibleStamp {
        signer: signer.to_string(),
        signed_at: day.format("%Y-%m-%d").to_string(),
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
pub(crate) enum SignStageError {
    /// The person asked to sign and signing failed.
    Sign,
    /// The file could not be staged.
    Stage,
}

/// Sign `data` when `signer` is set, then stage it. A signing failure never
/// falls back to staging the unsigned file.
pub(crate) fn sign_and_stage(
    data: Vec<u8>,
    signer: Option<&str>,
    sign: impl FnOnce(&[u8], &str) -> Option<Vec<u8>>,
    stage: impl FnOnce(&[u8]) -> Option<PathBuf>,
) -> Result<PathBuf, SignStageError> {
    let data = match signer {
        Some(signer) => sign(&data, signer).ok_or(SignStageError::Sign)?,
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
            |_, _| None,
            |_| panic!("must not stage"),
        );
        assert_eq!(r, Err(SignStageError::Sign));
        let r = sign_and_stage(b"x".to_vec(), None, |_, _| None, |_| None);
        assert_eq!(r, Err(SignStageError::Stage));
        let r = sign_and_stage(
            b"x".to_vec(),
            Some("a@b"),
            |d, _| Some([d, b"S"].concat()),
            |d| (d == b"xS").then(|| PathBuf::from("/t")),
        );
        assert_eq!(r, Ok(PathBuf::from("/t")));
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
        let stamp = stamp_for("me@x.example", day);
        assert_eq!(stamp.signer, "me@x.example");
        assert_eq!(stamp.signed_at, "2026-01-09");
    }
}
