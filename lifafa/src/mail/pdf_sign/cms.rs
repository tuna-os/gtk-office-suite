//! The CMS of a PDF signature (ADR 0019). gpgsm can write neither the
//! signing-certificate-v2 attribute nor a signature without `signing-time`,
//! so the CMS is put together here and gpg-agent signs the digest of its
//! signed attributes. gpgsm still says which certificate signs, and whether
//! it may.
//!
//! What is built is DER (X.690), from RFC 5652's `SignedData`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use der::asn1::{AnyRef, ObjectIdentifier};
use der::{Decode, Encode, Reader, SliceReader, Tag};
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::i18n::{i18n, i18n_f};

use super::super::smime::{output_fed, sign_detached_naming, Gpgsm, SignError};

const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const NULL: u8 = 0x05;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
/// `[0]`, constructed: an explicit tag, or an implicit one on a SET.
const CONTEXT_0: u8 = 0xA0;

const fn oid(s: &str) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(s)
}
const DATA: ObjectIdentifier = oid("1.2.840.113549.1.7.1");
const SIGNED_DATA: ObjectIdentifier = oid("1.2.840.113549.1.7.2");
const CONTENT_TYPE: ObjectIdentifier = oid("1.2.840.113549.1.9.3");
const MESSAGE_DIGEST: ObjectIdentifier = oid("1.2.840.113549.1.9.4");
const SIGNING_CERTIFICATE_V2: ObjectIdentifier = oid("1.2.840.113549.1.9.16.2.47");
const RSA: ObjectIdentifier = oid("1.2.840.113549.1.1.1");
const EC: ObjectIdentifier = oid("1.2.840.10045.2.1");

/// A hash to sign with: its OID, the one of ECDSA with it, and gpg-agent's
/// number for it.
struct Hash {
    oid: &'static str,
    ecdsa: &'static str,
    gcrypt: u8,
    digest: fn(&[u8]) -> Vec<u8>,
}

const SHA256: Hash = Hash {
    oid: "2.16.840.1.101.3.4.2.1",
    ecdsa: "1.2.840.10045.4.3.2",
    gcrypt: 8,
    digest: |d| Sha256::digest(d).to_vec(),
};
const SHA384: Hash = Hash {
    oid: "2.16.840.1.101.3.4.2.2",
    ecdsa: "1.2.840.10045.4.3.3",
    gcrypt: 9,
    digest: |d| Sha384::digest(d).to_vec(),
};
const SHA512: Hash = Hash {
    oid: "2.16.840.1.101.3.4.2.3",
    ecdsa: "1.2.840.10045.4.3.4",
    gcrypt: 10,
    digest: |d| Sha512::digest(d).to_vec(),
};

/// A detached CMS over `data`, with signing-certificate-v2 and no signing time, by the certificate gpgsm signs with
/// for `signer` (an address or fingerprint).
pub(super) fn sign(gpgsm: &Gpgsm, data: &[u8], signer: &str) -> Result<Vec<u8>, SignError> {
    // gpgsm signs something first: that is its judgement of the certificate
    // (usage, expiry, trust, revocation). The signature only lends the
    // intermediate certificates to ours.
    let (picked, _, fingerprint) = sign_detached_naming(gpgsm, b"Lifafa", signer)?;
    let certificate = stdout_of(gpgsm, &["--export", &fingerprint])?;
    let listing = stdout_of(
        gpgsm,
        &["--with-colons", "--with-keygrip", "-K", &fingerprint],
    )?;
    let keygrip = String::from_utf8_lossy(&listing)
        .lines()
        .find(|l| l.starts_with("grp:"))
        .and_then(|l| l.split(':').nth(9).map(str::to_string))
        .ok_or_else(|| failed(&i18n("gpgsm listed no keygrip for the certificate")))?;
    let (issuer, serial, key) = read_certificate(&certificate)
        .ok_or_else(|| failed(&i18n("the certificate cannot be read")))?;
    let mut certificates = certificates_in(&picked)
        .ok_or_else(|| failed(&i18n("gpgsm's signature cannot be read")))?;
    certificates.push(&certificate);
    certificates.sort_unstable();
    certificates.dedup();
    // gpg-agent refuses an ECDSA key a hash shorter than its curve.
    let hash = match key {
        Key::Ecdsa { point: ..=65 } | Key::Rsa { .. } => SHA256,
        Key::Ecdsa { point: ..=97 } => SHA384,
        Key::Ecdsa { .. } => SHA512,
    };

    let mut attributes = [
        attribute(CONTENT_TYPE, &der(&DATA)),
        attribute(MESSAGE_DIGEST, &tlv(OCTET_STRING, &[&(hash.digest)(data)])),
        // SigningCertificateV2 { certs { ESSCertIDv2 { certHash } } }, the
        // hash of the certificate being SHA-256, the default.
        attribute(
            SIGNING_CERTIFICATE_V2,
            &tlv(
                SEQUENCE,
                &[&tlv(
                    SEQUENCE,
                    &[&tlv(
                        SEQUENCE,
                        &[&tlv(OCTET_STRING, &[&Sha256::digest(&certificate)])],
                    )],
                )],
            ),
        ),
    ];
    attributes.sort_unstable();
    let attributes = attributes.concat();

    // The signature covers the attributes as a SET, not under their [0].
    let digest = (hash.digest)(&tlv(SET, &[&attributes]));
    let scratch = Scratch::new().map_err(|e| failed(&e.to_string()))?;
    let reply = agent_sign(gpgsm, &scratch.0, &keygrip, hash.gcrypt, &digest)?;
    let unexpected = || failed(&i18n("gpg-agent's signature cannot be read"));
    let (algorithm, signature) = match key {
        Key::Rsa { len } => {
            let s = atom_after(&reply, b"s").ok_or_else(unexpected)?;
            let s = rsa_value(s, len).ok_or_else(unexpected)?;
            let null = tlv(NULL, &[]);
            (tlv(SEQUENCE, &[&der(&RSA), &null]), s)
        }
        Key::Ecdsa { .. } => {
            let r = atom_after(&reply, b"r").ok_or_else(unexpected)?;
            let s = atom_after(&reply, b"s").ok_or_else(unexpected)?;
            (
                tlv(SEQUENCE, &[&der(&oid(hash.ecdsa))]),
                tlv(SEQUENCE, &[&integer(r), &integer(s)]),
            )
        }
    };

    let version = integer(&[1]);
    let digest_algorithm = tlv(SEQUENCE, &[&der(&oid(hash.oid))]);
    let signer_info = tlv(
        SEQUENCE,
        &[
            &version,
            &tlv(SEQUENCE, &[issuer, serial]),
            &digest_algorithm,
            &tlv(CONTEXT_0, &[&attributes]),
            &algorithm,
            &tlv(OCTET_STRING, &[&signature]),
        ],
    );
    let signed_data = tlv(
        SEQUENCE,
        &[
            &version,
            &tlv(SET, &[&digest_algorithm]),
            &tlv(SEQUENCE, &[&der(&DATA)]),
            &tlv(CONTEXT_0, &[&certificates.concat()]),
            &tlv(SET, &[&signer_info]),
        ],
    );
    let cms = tlv(
        SEQUENCE,
        &[&der(&SIGNED_DATA), &tlv(CONTEXT_0, &[&signed_data])],
    );
    check(gpgsm, &scratch.0, &cms, data, &fingerprint)?;
    Ok(cms)
}

fn failed(what: &str) -> SignError {
    SignError::Other(what.to_string())
}

/// One value: its tag, its length and `parts` one after the other. Encoding
/// fails only past 4 GiB, which no signature reaches.
fn tlv(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let tag = Tag::from_der(&[tag]).expect("a tag");
    der(&AnyRef::new(tag, &body).expect("a short value"))
}

fn der(value: &impl Encode) -> Vec<u8> {
    value.to_der().expect("a short value")
}

/// The RSA signature `s` as long as the modulus, `len` bytes, as PKCS #1
/// has it: GnuPG 2.2's gpg-agent puts a zero ahead of a smartcard's when its
/// top bit is set. `None` if its value does not fit.
fn rsa_value(s: &[u8], len: usize) -> Option<Vec<u8>> {
    let zeros = s.iter().take_while(|b| **b == 0).count();
    let digits = &s[zeros..];
    let mut padded = vec![0; len.checked_sub(digits.len())?];
    padded.extend_from_slice(digits);
    Some(padded)
}

/// The INTEGER with the unsigned big-endian value `magnitude`.
fn integer(magnitude: &[u8]) -> Vec<u8> {
    let zeros = magnitude.iter().take_while(|b| **b == 0).count();
    let digits = &magnitude[zeros..];
    let sign: &[u8] = match digits.first() {
        Some(b) if *b < 0x80 => &[],
        _ => &[0],
    };
    tlv(INTEGER, &[sign, digits])
}

fn attribute(kind: ObjectIdentifier, value: &[u8]) -> Vec<u8> {
    tlv(SEQUENCE, &[&der(&kind), &tlv(SET, &[value])])
}

/// The values inside the constructed value `whole`, each with its tag.
fn inside(whole: &[u8]) -> Option<Vec<&[u8]>> {
    let outer = AnyRef::from_der(whole).ok()?;
    let mut reader = SliceReader::new(outer.value()).ok()?;
    let mut values = Vec::new();
    while !reader.is_finished() {
        values.push(reader.tlv_bytes().ok()?);
    }
    Some(values)
}

/// The certificates of a CMS `SignedData`, as they are in it.
fn certificates_in(cms: &[u8]) -> Option<Vec<&[u8]>> {
    let explicit = inside(cms)?.get(1).copied()?;
    let signed_data = inside(explicit)?.first().copied()?;
    // version, digestAlgorithms, encapContentInfo, then [0] certificates.
    match inside(signed_data)?.get(3) {
        Some(set) if set.first() == Some(&CONTEXT_0) => inside(set),
        _ => Some(Vec::new()),
    }
}

enum Key {
    /// `len`: the modulus, in bytes.
    Rsa { len: usize },
    /// `point`: the public point, in bytes.
    Ecdsa { point: usize },
}

/// The issuer and serial number of a certificate, encoded as they are in it,
/// and what kind of key it has.
fn read_certificate(certificate: &[u8]) -> Option<(&[u8], &[u8], Key)> {
    let tbs = inside(certificate)?.first().copied()?;
    let fields = inside(tbs)?;
    // [version], serial, signature, issuer, validity, subject, key.
    let skip = usize::from(fields.first()?.first() == Some(&CONTEXT_0));
    let [serial, _, issuer, _, _, spki] = *fields.get(skip..skip + 6)? else {
        return None;
    };
    let [algorithm, bits] = *inside(spki)? else {
        return None;
    };
    let kind = ObjectIdentifier::from_der(inside(algorithm)?.first()?).ok()?;
    // A BIT STRING with no unused bits.
    let public = AnyRef::from_der(bits).ok()?.value().get(1..)?;
    let key = if kind == EC {
        Key::Ecdsa {
            point: public.len(),
        }
    } else if kind == RSA {
        // { modulus, exponent }.
        let modulus = AnyRef::from_der(inside(public)?.first()?).ok()?.value();
        let len = modulus.iter().skip_while(|b| **b == 0).count();
        Key::Rsa { len }
    } else {
        return None;
    };
    Some((issuer, serial, key))
}

fn stdout_of(gpgsm: &Gpgsm, args: &[&str]) -> Result<Vec<u8>, SignError> {
    let out = gpgsm
        .command()
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| failed(&format!("gpgsm: {e}")))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(failed(&i18n("gpgsm could not read the certificate")));
    }
    Ok(out.stdout)
}

/// gpg-agent's signature over `digest` (of libgcrypt's hash `algorithm`) with the key `keygrip`, as
/// the S-expression it answers with. `gpg-connect-agent` hands the agent the
/// session's display and terminal, so that pinentry can ask.
fn agent_sign(
    gpgsm: &Gpgsm,
    scratch: &Path,
    keygrip: &str,
    algorithm: u8,
    digest: &[u8],
) -> Result<Vec<u8>, SignError> {
    let reply = scratch.join("reply");
    let hex: String = digest.iter().map(|b| format!("{b:02X}")).collect();
    // /datafile: on stdout, gpg-connect-agent garbles binary data.
    let out = gpgsm
        .tool("gpg-connect-agent")
        .arg(format!("SIGKEY {keygrip}"))
        .arg(format!("SETHASH {algorithm} {hex}"))
        .arg(format!("/datafile {}", reply.display()))
        .args(["PKSIGN", "/bye"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| failed(&format!("gpg-connect-agent: {e}")))?;
    let said = String::from_utf8_lossy(&out.stdout);
    if let Some(error) = said.lines().find_map(|l| l.strip_prefix("ERR ")) {
        return Err(failed(&i18n_f(
            "gpg-agent did not sign: {error}",
            &[("error", error)],
        )));
    }
    match std::fs::read(&reply) {
        Ok(signature) if !signature.is_empty() => Ok(signature),
        _ => Err(failed(&i18n("gpg-agent did not sign"))),
    }
}

/// The atom that follows the atom `name` in a canonical S-expression.
fn atom_after<'a>(sexp: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let mut rest = sexp;
    let mut found = false;
    while let Some((&first, tail)) = rest.split_first() {
        if matches!(first, b'(' | b')') {
            rest = tail;
            continue;
        }
        let colon = rest.iter().position(|b| *b == b':')?;
        let len: usize = std::str::from_utf8(&rest[..colon]).ok()?.parse().ok()?;
        let end = colon.checked_add(1)?.checked_add(len)?;
        let atom = rest.get(colon + 1..end)?;
        if found {
            return Some(atom);
        }
        found = atom == name;
        rest = &rest[end..];
    }
    None
}

/// Has gpgsm verify what was built. Only the status lines count: this checks
/// the CMS, not the certificate, which gpgsm judged before, so neither the
/// exit status nor the trust lines say anything here.
fn check(
    gpgsm: &Gpgsm,
    scratch: &Path,
    cms: &[u8],
    data: &[u8],
    fingerprint: &str,
) -> Result<(), SignError> {
    let signature = scratch.join("signature");
    std::fs::write(&signature, cms).map_err(|e| failed(&e.to_string()))?;
    let mut command = gpgsm.command();
    command
        .args(["--disable-crl-checks", "--verify"])
        .arg(&signature)
        .arg("-");
    let out = output_fed(command, data).map_err(|e| failed(&format!("gpgsm: {e}")))?;
    let status = String::from_utf8_lossy(&out.stderr);
    let says = |word: &str| {
        status.lines().any(|l| {
            l.strip_prefix("[GNUPG:] ")
                .and_then(|l| l.strip_prefix(word))
                .and_then(|l| l.split_whitespace().next())
                .is_some_and(|id| word == "GOODSIG " || id == fingerprint)
        })
    };
    if says("GOODSIG ") && says("VALIDSIG ") {
        Ok(())
    } else {
        Err(failed(&i18n(
            "gpgsm does not accept the signature made for the PDF",
        )))
    }
}

/// A directory only this user can read, gone when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Scratch> {
        suite_common_core::mail::staging_dir().map(Scratch)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::rsa_value;

    // Strict verifiers refuse a value longer or shorter than the modulus.
    #[test]
    fn rsa_signature_is_as_long_as_the_modulus() {
        assert_eq!(rsa_value(&[0, 0x80, 2, 3], 3), Some(vec![0x80, 2, 3]));
        assert_eq!(rsa_value(&[0, 0, 2, 3], 3), Some(vec![0, 2, 3]));
        assert_eq!(rsa_value(&[0x80, 2, 3], 3), Some(vec![0x80, 2, 3]));
        assert_eq!(rsa_value(&[2], 3), Some(vec![0, 0, 2]));
        assert_eq!(rsa_value(&[1, 2, 3, 4], 3), None);
    }
}
