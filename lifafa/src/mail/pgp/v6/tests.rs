//! Keys gpg cannot hold, end to end (#759): a correspondent with a v6 key,
//! played by Sequoia, and the user, played by a throwaway gpg keyring.

use std::io::{Read, Write};
use std::path::PathBuf;

use sequoia_openpgp as openpgp;

use openpgp::armor;
use openpgp::cert::prelude::*;
use openpgp::crypto::{KeyPair, SessionKey};
use openpgp::packet::{PKESK, SKESK};
use openpgp::parse::stream::{
    DecryptionHelper, DecryptorBuilder, MessageStructure, VerificationHelper,
};
use openpgp::parse::Parse;
use openpgp::policy::StandardPolicy;
use openpgp::serialize::stream::{Armorer, Encryptor, LiteralWriter, Message, Signer};
use openpgp::serialize::SerializeInto;
use openpgp::types::SymmetricAlgorithm;
use openpgp::Profile;

use crate::mail::pgp::{
    available, delete_key, discovery, drop_test_keyring, encrypt, encrypted_to, export_public,
    generate_key, import_keys, key_display, list_keys, run, trust_key, unwrap_message, Gpg,
    Recipient,
};
use crate::models::{PgpSignature, PgpTrust};

/// Keyrings under one private staging directory, their agents stopped and
/// all of it removed when the test is over. Its path is short, as gpg-agent's
/// socket path has to be.
pub(super) struct Root(pub(super) PathBuf);

impl Root {
    pub(super) fn new(_tag: &str) -> Root {
        Root(suite_common_core::mail::staging_dir().unwrap())
    }

    pub(super) fn keyring(&self, name: &str) -> Gpg {
        Gpg::at(self.0.join(name))
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        if let Ok(entries) = std::fs::read_dir(&self.0) {
            for e in entries.flatten() {
                drop_test_keyring(&e.path());
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The user's own secret key, to put the same one in another keyring.
fn export_secret_of(gpg: &Gpg, fpr: &str) -> Vec<u8> {
    let out = run(gpg, &["--armor", "--export-secret-keys", fpr], b"", None);
    assert!(!out.stdout.is_empty(), "{:?}", out.status_lines);
    out.stdout
}

/// A correspondent's key in the RFC 9580 profile: a v6 key.
pub(super) fn v6_cert(uids: &[&str]) -> Cert {
    let (cert, _) = CertBuilder::general_purpose(uids.iter().copied())
        .set_profile(Profile::RFC9580)
        .unwrap()
        .generate()
        .unwrap();
    assert_eq!(cert.primary_key().key().version(), 6);
    cert
}

/// A key in the RFC 4880 profile, which gpg holds.
pub(super) fn v4_cert(uid: &str) -> Cert {
    let (cert, _) = CertBuilder::general_purpose(Some(uid)).generate().unwrap();
    assert_eq!(cert.primary_key().key().version(), 4);
    cert
}

pub(super) fn public(cert: &Cert) -> Vec<u8> {
    cert.armored().to_vec().unwrap()
}

pub(super) fn fpr(cert: &Cert) -> String {
    super::hex(&cert.fingerprint())
}

fn signing_pair(cert: &Cert) -> KeyPair {
    let p = StandardPolicy::new();
    cert.keys()
        .unencrypted_secret()
        .with_policy(&p, None)
        .alive()
        .revoked(false)
        .for_signing()
        .next()
        .unwrap()
        .key()
        .clone()
        .into_keypair()
        .unwrap()
}

/// An armoured detached signature over `data`.
pub(super) fn detached(cert: &Cert, data: &[u8]) -> Vec<u8> {
    let mut sink = Vec::new();
    let m = Message::new(&mut sink);
    let m = Armorer::new(m)
        .kind(armor::Kind::Signature)
        .build()
        .unwrap();
    let mut s = Signer::new(m, signing_pair(cert))
        .unwrap()
        .detached()
        .build()
        .unwrap();
    s.write_all(data).unwrap();
    s.finalize().unwrap();
    sink
}

/// A clear-signed block over `text`.
fn clear_signed(cert: &Cert, text: &[u8]) -> Vec<u8> {
    let mut sink = Vec::new();
    let m = Message::new(&mut sink);
    let mut s = Signer::new(m, signing_pair(cert))
        .unwrap()
        .cleartext()
        .build()
        .unwrap();
    s.write_all(text).unwrap();
    s.finalize().unwrap();
    sink
}

/// `data` signed by `signer` and encrypted to `to`, armoured, as a
/// Sequoia-based client sends it.
pub(super) fn sign_and_encrypt(signer: &Cert, to: &Cert, data: &[u8]) -> Vec<u8> {
    let p = StandardPolicy::new();
    let recipients = to
        .keys()
        .with_policy(&p, None)
        .supported()
        .alive()
        .revoked(false)
        .for_transport_encryption();
    let mut sink = Vec::new();
    let m = Message::new(&mut sink);
    let m = Armorer::new(m).build().unwrap();
    let m = Encryptor::for_recipients(m, recipients).build().unwrap();
    let m = Signer::new(m, signing_pair(signer))
        .unwrap()
        .build()
        .unwrap();
    let mut lit = LiteralWriter::new(m).build().unwrap();
    lit.write_all(data).unwrap();
    lit.finalize().unwrap();
    sink
}

/// What a holder of `cert`'s secret key reads in `message`.
pub(super) fn sequoia_decrypts(cert: &Cert, message: &[u8]) -> Vec<u8> {
    struct Keys(Vec<KeyPair>);
    impl VerificationHelper for Keys {
        fn get_certs(&mut self, _: &[openpgp::KeyHandle]) -> openpgp::Result<Vec<Cert>> {
            Ok(Vec::new())
        }
        fn check(&mut self, _: MessageStructure) -> openpgp::Result<()> {
            Ok(())
        }
    }
    impl DecryptionHelper for Keys {
        fn decrypt(
            &mut self,
            pkesks: &[PKESK],
            _: &[SKESK],
            sym_algo: Option<SymmetricAlgorithm>,
            decrypt: &mut dyn FnMut(Option<SymmetricAlgorithm>, &SessionKey) -> bool,
        ) -> openpgp::Result<Option<Cert>> {
            for pkesk in pkesks {
                for pair in self.0.iter_mut() {
                    if let Some((algo, key)) = pkesk.decrypt(pair, sym_algo) {
                        if decrypt(algo, &key) {
                            return Ok(None);
                        }
                    }
                }
            }
            Ok(None)
        }
    }
    let p = StandardPolicy::new();
    let keys = cert
        .keys()
        .unencrypted_secret()
        .with_policy(&p, None)
        .for_transport_encryption()
        .map(|k| k.key().clone().into_keypair().unwrap())
        .collect();
    let mut d = DecryptorBuilder::from_bytes(message)
        .unwrap()
        .with_policy(&p, None, Keys(keys))
        .unwrap();
    let mut out = Vec::new();
    d.read_to_end(&mut out).unwrap();
    out
}

const PART: &str = "Content-Type: text/plain\r\n\r\nsigned by six";

/// A multipart/signed message from `from` over [`PART`], with `signature`.
pub(super) fn signed_mail(from: &str, part: &str, signature: &[u8]) -> Vec<u8> {
    format!(
        "From: {from}\r\nSubject: x\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/signed; protocol=\"application/pgp-signature\"; \
         micalg=pgp-sha512; boundary=\"b\"\r\n\r\n--b\r\n{part}\r\n--b\r\n\
         Content-Type: application/pgp-signature\r\n\r\n{}\r\n--b--\r\n",
        String::from_utf8_lossy(signature)
    )
    .into_bytes()
}

pub(super) fn encrypted_mail(from: &str, armored: &[u8]) -> Vec<u8> {
    format!(
        "From: {from}\r\nSubject: ...\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; \
         boundary=\"b\"\r\n\r\n--b\r\nContent-Type: application/pgp-encrypted\r\n\r\n\
         Version: 1\r\n--b\r\nContent-Type: application/octet-stream\r\n\r\n{}\r\n--b--\r\n",
        String::from_utf8_lossy(armored)
    )
    .into_bytes()
}

pub(super) const SIX: &str = "Vee Six <six@hylki.invalid>";
pub(super) const SIX_ADDR: &str = "six@hylki.invalid";

#[test]
fn only_keys_gpg_cannot_hold_go_past_it() {
    let old = v4_cert("Four <four@hylki.invalid>");
    let new = v6_cert(&[SIX]);
    assert!(!super::gpg_cannot_hold(&old));
    assert!(super::gpg_cannot_hold(&new));

    // Nothing for Sequoia: gpg gets the bytes exactly as they came.
    let alone = public(&old);
    let split = super::split(&alone);
    assert_eq!(split.gpg.as_deref(), Some(alone.as_slice()));
    assert!(split.sequoia.is_empty());

    let mut both = old.to_vec().unwrap();
    both.extend(new.to_vec().unwrap());
    let split = super::split(&both);
    assert_eq!(split.sequoia.len(), 1);
    assert_eq!(split.sequoia[0].fingerprint(), new.fingerprint());
    let rest = Cert::from_bytes(split.gpg.as_deref().unwrap()).unwrap();
    assert_eq!(rest.fingerprint(), old.fingerprint());

    assert!(super::split(b"not a key").gpg.is_some());
}

#[test]
fn a_v6_key_id_is_the_front_of_its_fingerprint() {
    let new = v6_cert(&[SIX]);
    let f = fpr(&new);
    assert_eq!(f.len(), 64);
    assert_eq!(key_display(&f), key_display(&new.keyid().to_hex()));
    assert_eq!(key_display(&f).replace(' ', ""), f[..16]);

    assert_eq!(
        super::carries_id(&public(&new), &new.keyid().to_hex()),
        Some(true)
    );
    assert_eq!(
        super::carries_id(&public(&new), "0123456789ABCDEF"),
        Some(false)
    );
    assert_eq!(
        super::carries_id(&public(&v4_cert("x <x@hylki.invalid>")), "AB"),
        None
    );
}

#[test]
fn a_v6_key_is_kept_beside_gpg_and_checked_by_hylki() {
    let root = Root::new("keep");
    let me = root.keyring("me");
    let six = v6_cert(&[SIX]);
    let f = fpr(&six);

    let s = import_keys(&me, &public(&six)).expect("imported");
    assert_eq!((s.imported, s.fingerprints.clone()), (1, vec![f.clone()]));
    assert_eq!(import_keys(&me, &public(&six)).unwrap().unchanged, 1);

    let listed = |gpg: &Gpg| {
        list_keys(gpg, false)
            .into_iter()
            .find(|k| k.fingerprint == f)
    };
    let key = listed(&me).expect("listed");
    assert_eq!(key.uids, vec![SIX.to_string()]);
    assert!(key.can_encrypt && key.can_sign && key.usable());
    assert!(!key.validity.trusted());
    assert!(!key.vouched_for(SIX_ADDR));
    let stored = super::Store::of(&me).unwrap().find(&f).unwrap();
    assert!(!stored.is_tsk());

    trust_key(&me, &f, None).expect("checked");
    let key = listed(&me).unwrap();
    assert!(key.validity.trusted() && key.vouched_for(SIX_ADDR) && key.fully_vouched());

    // A user id added later is not checked until the key is checked again.
    let p = StandardPolicy::new();
    let mut signer = six
        .primary_key()
        .key()
        .clone()
        .parts_into_secret()
        .unwrap()
        .into_keypair()
        .unwrap();
    let late = openpgp::packet::UserID::from("Late <late@hylki.invalid>");
    let binding = late
        .bind(
            &mut signer,
            &six,
            openpgp::packet::signature::SignatureBuilder::new(
                openpgp::types::SignatureType::PositiveCertification,
            ),
        )
        .unwrap();
    let (grown, _) = six
        .clone()
        .insert_packets([openpgp::Packet::from(late), binding.into()])
        .unwrap();
    assert!(grown.with_policy(&p, None).is_ok());
    import_keys(&me, &public(&grown)).expect("updated");
    let key = listed(&me).unwrap();
    assert!(key.vouched_for(SIX_ADDR));
    assert!(!key.vouched_for("late@hylki.invalid"));
    assert!(!key.fully_vouched());

    delete_key(&me, &f, false).expect("removed");
    assert!(listed(&me).is_none());
    import_keys(&me, &public(&six)).expect("back");
    assert!(
        !listed(&me).unwrap().validity.trusted(),
        "the check went with it"
    );
}

#[test]
fn a_v6_signature_on_pgp_mime_is_checked() {
    let root = Root::new("sig");
    let me = root.keyring("me");
    let six = v6_cert(&[SIX]);
    let mail = signed_mail(SIX, PART, &detached(&six, PART.as_bytes()));

    let status = |raw: &[u8]| unwrap_message(raw, &me).expect("signed").status;
    // Not in the keyring yet: the key the signature names is asked for.
    match status(&mail).signature {
        // The signing subkey's fingerprint, as RFC 9580 signatures carry it.
        PgpSignature::NoKey { key_id } => assert!(
            six.keys()
                .any(|k| super::hex(&k.key().fingerprint()) == key_id),
            "{key_id}"
        ),
        other => panic!("{other:?}"),
    }

    import_keys(&me, &public(&six)).unwrap();
    let st = status(&mail);
    match &st.signature {
        PgpSignature::Good {
            trust,
            from_mismatch,
            signer,
            ..
        } => {
            assert_eq!(*trust, PgpTrust::Unknown);
            assert!(!from_mismatch);
            assert_eq!(signer, SIX);
        }
        other => panic!("{other:?}"),
    }
    let inner = unwrap_message(&mail, &me).unwrap().inner.unwrap();
    assert!(String::from_utf8_lossy(&inner).contains("signed by six"));

    trust_key(&me, &fpr(&six), None).unwrap();
    assert!(matches!(
        status(&mail).signature,
        PgpSignature::Good {
            trust: PgpTrust::Full,
            ..
        }
    ));

    // The same signature over other bytes.
    let tampered = signed_mail(
        SIX,
        "Content-Type: text/plain\r\n\r\nsigned by sux",
        &detached(&six, PART.as_bytes()),
    );
    assert!(matches!(
        status(&tampered).signature,
        PgpSignature::Bad { .. }
    ));

    // Somebody else's From: the key does not carry it.
    let forged = signed_mail(
        "Boss <boss@hylki.invalid>",
        PART,
        &detached(&six, PART.as_bytes()),
    );
    assert!(matches!(
        status(&forged).signature,
        PgpSignature::Good {
            from_mismatch: true,
            ..
        }
    ));
}

#[test]
fn a_v6_clear_signed_body_is_checked() {
    let root = Root::new("clear");
    let me = root.keyring("me");
    let six = v6_cert(&[SIX]);
    import_keys(&me, &public(&six)).unwrap();
    let block = clear_signed(&six, b"clear text from six\n");
    let mail = format!(
        "From: {SIX}\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\n{}",
        String::from_utf8_lossy(&block)
    );
    let u = unwrap_message(mail.as_bytes(), &me).expect("signed");
    assert!(
        matches!(u.status.signature, PgpSignature::Good { .. }),
        "{:?}",
        u.status
    );
    let inner = String::from_utf8_lossy(u.inner.as_deref().unwrap()).into_owned();
    assert!(inner.contains("clear text from six"));
    assert!(!inner.contains("BEGIN PGP"));
}

#[test]
fn mail_a_v6_key_signed_and_encrypted_to_the_user_reads() {
    if !available() {
        eprintln!("gpg not installed; skipping");
        return;
    }
    let root = Root::new("read");
    let me = root.keyring("me");
    let own = generate_key(&me, "Me", "me@hylki.invalid", "never", "").expect("own key");
    let own_cert = Cert::from_bytes(&export_public(&me, &own).unwrap()).unwrap();
    let six = v6_cert(&[SIX]);
    import_keys(&me, &public(&six)).unwrap();

    let body = b"Content-Type: text/plain\r\n\r\nsealed by six";
    let mail = encrypted_mail(SIX, &sign_and_encrypt(&six, &own_cert, body));
    let u = unwrap_message(&mail, &me).expect("encrypted");
    assert!(u.status.decrypted, "{:?}", u.status);
    assert!(
        matches!(
            u.status.signature,
            PgpSignature::Good {
                trust: PgpTrust::Unknown,
                ..
            }
        ),
        "{:?}",
        u.status
    );
    assert!(String::from_utf8_lossy(u.inner.as_deref().unwrap()).contains("sealed by six"));
}

#[test]
fn encrypting_to_a_v6_key_keeps_the_sent_copy_readable() {
    if !available() {
        eprintln!("gpg not installed; skipping");
        return;
    }
    let root = Root::new("send");
    let me = root.keyring("me");
    let own = generate_key(&me, "Me", "me@hylki.invalid", "never", "").expect("own key");
    let six = v6_cert(&[SIX]);
    import_keys(&me, &public(&six)).unwrap();
    let data = b"Content-Type: text/plain\r\n\r\nto six";

    // Keys gpg holds alone: gpg encrypts, as it always has.
    assert!(super::encrypt(&me, data, &[Recipient::Id(own.clone())], &[], None).is_none());

    let sealed = encrypt(
        &me,
        data,
        &[Recipient::Id(fpr(&six)), Recipient::Id(own.clone())],
        &[],
        Some(&own),
    )
    .expect("sealed");
    let out = run(&me, &["--decrypt"], &sealed, None);
    assert_eq!(out.stdout, data, "gpg reads the Sent copy");
    assert!(
        out.status_lines.iter().any(|l| l.starts_with("GOODSIG ")),
        "{:?}",
        out.status_lines
    );
    assert_eq!(sequoia_decrypts(&six, &sealed), data);

    // A Bcc with a v6 key is in the message without its key id.
    let hidden = encrypt(
        &me,
        data,
        &[Recipient::Id(own.clone())],
        &[Recipient::Id(fpr(&six))],
        None,
    )
    .expect("sealed");
    assert!(encrypted_to(&me, &hidden)
        .iter()
        .any(|id| id == "0000000000000000"));
    assert_eq!(sequoia_decrypts(&six, &hidden), data);
    assert_eq!(run(&me, &["--decrypt"], &hidden, None).stdout, data);

    // A key handed over as bytes (one Hylki found) counts too.
    let found = encrypt(
        &me,
        data,
        &[Recipient::Key(six.to_vec().unwrap()), Recipient::Id(own)],
        &[],
        None,
    )
    .expect("sealed");
    assert_eq!(sequoia_decrypts(&six, &found), data);
}

#[test]
fn a_found_v6_key_keeps_only_its_address() {
    let root = Root::new("found");
    let found = root.keyring("found");
    let six = v6_cert(&[SIX, "Other <other@hylki.invalid>"]);
    let f = discovery::import_one(&found, &six.to_vec().unwrap(), SIX_ADDR).expect("taken");
    assert_eq!(f, fpr(&six));
    let key = list_keys(&found, false)
        .into_iter()
        .find(|k| k.fingerprint == f)
        .unwrap();
    assert_eq!(key.uids, vec![SIX.to_string()]);
    assert!(discovery::import_one(&found, &six.to_vec().unwrap(), "nobody@hylki.invalid").is_err());

    let gossip = discovery::export_minimal(&found, &f, SIX_ADDR).expect("exported");
    let gossip = Cert::from_bytes(&gossip).unwrap();
    assert_eq!(gossip.fingerprint(), six.fingerprint());
    assert_eq!(gossip.userids().count(), 1);
    let p = StandardPolicy::new();
    let vc = gossip.with_policy(&p, None).expect("still valid");
    assert!(vc.keys().subkeys().count() > 0);
    assert!(vc.keys().subkeys().all(|k| k.for_transport_encryption()));
}

/// Armor marker lines inside the signed text are dash-escaped, and quoted
/// ones above the block are prose: only a marker that starts its line ends
/// or begins the block.
#[test]
fn marker_lines_in_a_v6_clear_signed_body_do_not_cut_it_short() {
    let root = Root::new("markers");
    let me = root.keyring("me");
    let six = v6_cert(&[SIX]);
    import_keys(&me, &public(&six)).unwrap();
    let begin = "-----BEGIN PGP SIGNATURE-----";
    let end = "-----END PGP SIGNATURE-----";
    let signed = "-----BEGIN PGP SIGNED MESSAGE-----";
    for (preamble, body) in [
        (String::new(), format!("before\n{end}\nafter\n")),
        (String::new(), format!("before\n{begin}\nafter\n")),
        (
            String::new(),
            format!("before\n{begin}\n\nx\n{end}\nafter\n"),
        ),
        (String::new(), format!("before\n> {end}\nafter\n")),
        (format!("> {signed}\n\n"), "before\nafter\n".to_string()),
        (
            format!("See {signed} below.\n"),
            "before\nafter\n".to_string(),
        ),
    ] {
        let block = clear_signed(&six, body.as_bytes());
        let mail = format!(
            "From: {SIX}\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\n{preamble}{}",
            String::from_utf8_lossy(&block)
        );
        let u = unwrap_message(mail.as_bytes(), &me).expect("signed");
        assert!(
            matches!(u.status.signature, PgpSignature::Good { .. }),
            "{preamble:?} {body:?}: {:?}",
            u.status
        );
        let inner = String::from_utf8_lossy(u.inner.as_deref().unwrap()).replace("\r\n", "\n");
        assert!(inner.contains(body.trim_end()), "{body:?}: {inner:?}");
    }
}

/// `data` signed by each of `signers`, in the order given.
fn signed_by(signers: &[&Cert], data: &[u8], form: Form, to: Option<&Cert>) -> Vec<u8> {
    let p = StandardPolicy::new();
    let mut sink = Vec::new();
    let mut m = Message::new(&mut sink);
    if form == Form::Detached {
        m = Armorer::new(m)
            .kind(armor::Kind::Signature)
            .build()
            .unwrap();
    }
    if let Some(to) = to {
        let recipients = to
            .keys()
            .with_policy(&p, None)
            .supported()
            .for_transport_encryption();
        m = Armorer::new(m).build().unwrap();
        m = Encryptor::for_recipients(m, recipients).build().unwrap();
    }
    let mut s = Signer::new(m, signing_pair(signers[0])).unwrap();
    for other in &signers[1..] {
        s = s.add_signer(signing_pair(other)).unwrap();
    }
    s = match form {
        Form::Detached => s.detached(),
        Form::Clear => s.cleartext(),
        Form::Encrypted => s,
    };
    let mut m = s.build().unwrap();
    if form == Form::Encrypted {
        m = LiteralWriter::new(m).build().unwrap();
    }
    m.write_all(data).unwrap();
    m.finalize().unwrap();
    sink
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Form {
    Detached,
    Clear,
    Encrypted,
}

/// A sender moving to v6 signs with both keys, so older clients still check
/// the v4 signature: whichever comes first, a key the user holds is used.
#[test]
fn mail_signed_with_a_v4_and_a_v6_key_is_checked_with_the_key_held() {
    if !available() {
        eprintln!("gpg not installed; skipping");
        return;
    }
    const FROM: &str = "Two <two@hylki.invalid>";
    let four = v4_cert(FROM);
    let six = v6_cert(&[FROM]);
    let root = Root::new("two");
    let me = root.keyring("me");
    let own = generate_key(&me, "Me", "me@hylki.invalid", "never", "").expect("own key");
    let own_cert = Cert::from_bytes(&export_public(&me, &own).unwrap()).unwrap();
    let secret = export_secret_of(&me, &own);

    let mut wrong = Vec::new();
    for held in ["neither", "v4", "v6", "both", "v4, v6 found", "v6 found"] {
        let keyring = root.keyring(&held.replace([' ', ','], ""));
        let taken = run(&keyring, &["--import"], &secret, None).status_lines;
        assert!(
            taken.iter().any(|l| l.starts_with("IMPORT_OK ")),
            "{taken:?}"
        );
        if matches!(held, "v4" | "both" | "v4, v6 found") {
            import_keys(&keyring, &public(&four)).unwrap();
        }
        if matches!(held, "v6" | "both") {
            import_keys(&keyring, &public(&six)).unwrap();
        }
        if held.ends_with("v6 found") {
            let found = keyring.found_keyring().unwrap();
            discovery::import_one(&found, &six.to_vec().unwrap(), "two@hylki.invalid").unwrap();
        }
        for (order, signers) in [("v6, v4", [&six, &four]), ("v4, v6", [&four, &six])] {
            for form in [Form::Detached, Form::Clear, Form::Encrypted] {
                let mail = match form {
                    Form::Detached => signed_mail(
                        FROM,
                        PART,
                        &signed_by(&signers, PART.as_bytes(), form, None),
                    ),
                    Form::Clear => format!(
                        "From: {FROM}\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\n{}",
                        String::from_utf8_lossy(&signed_by(
                            &signers,
                            b"signed by two\n",
                            form,
                            None
                        ))
                    )
                    .into_bytes(),
                    Form::Encrypted => encrypted_mail(
                        FROM,
                        &signed_by(&signers, PART.as_bytes(), form, Some(&own_cert)),
                    ),
                };
                let u = unwrap_message(&mail, &keyring).expect("signed");
                let signature = u.status.signature;
                let by = |cert: &Cert| match &signature {
                    PgpSignature::Good { key_id, .. } => cert
                        .keys()
                        .any(|k| super::hex(&k.key().fingerprint()) == *key_id),
                    _ => false,
                };
                let right = match held {
                    "neither" => matches!(signature, PgpSignature::NoKey { .. }),
                    // The key in the user's keyring over one Hylki found.
                    "v4" | "v4, v6 found" => by(&four),
                    "v6" | "v6 found" => by(&six),
                    _ => by(&four) || by(&six),
                };
                let text = String::from_utf8_lossy(u.inner.as_deref().unwrap_or_default());
                if !right || !text.contains("signed by") {
                    wrong.push(format!("{held}; {order}; {form:?}: {signature:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Sequoia calls good signatures bad when a clear-signed block carries two
/// of its own, so each is checked alone.
#[test]
fn a_clear_signed_body_two_v6_keys_signed_is_checked_with_either() {
    let a = v6_cert(&[SIX]);
    let b = v6_cert(&[SIX]);
    for held in [&a, &b] {
        let root = Root::new("clear_two");
        let me = root.keyring("me");
        import_keys(&me, &public(held)).unwrap();
        for signers in [[&a, &b], [&b, &a]] {
            let detached = signed_by(&signers, PART.as_bytes(), Form::Detached, None);
            let status = unwrap_message(&signed_mail(SIX, PART, &detached), &me)
                .unwrap()
                .status;
            assert!(
                matches!(status.signature, PgpSignature::Good { .. }),
                "{:?}",
                status.signature
            );
            let block = signed_by(&signers, b"signed by two\n", Form::Clear, None);
            let mail = format!(
                "From: {SIX}\r\nContent-Type: text/plain\r\n\r\n{}",
                String::from_utf8_lossy(&block)
            );
            let status = unwrap_message(mail.as_bytes(), &me).unwrap().status;
            assert!(
                matches!(status.signature, PgpSignature::Good { .. }),
                "{:?}",
                status.signature
            );
        }
    }
}

/// A clear-signed body, not only a detached signature or encrypted mail, is
/// checked when its v4 key is in Sequoia's stores alone, as `sq cert import`
/// leaves it.
#[test]
fn a_clear_signed_body_is_checked_by_a_v4_key_only_sequoia_has() {
    if !crate::mail::pgp::available() {
        eprintln!("gpg not installed; skipping");
        return;
    }
    let root = Root::new("sq-clear");
    let me = root.keyring("me");
    let pal = v4_cert("Pal Four <pal4@hylki.invalid>");
    super::Store::of(&me)
        .unwrap()
        .insert(pal.clone())
        .expect("in the certificate store");

    let mut mail =
        b"From: Pal Four <pal4@hylki.invalid>\r\nContent-Type: text/plain\r\n\r\n".to_vec();
    mail.extend(clear_signed(&pal, b"clear-signed by a key sq imported\n"));
    let u = unwrap_message(&mail, &me).expect("signed");
    assert!(
        matches!(
            u.status.signature,
            PgpSignature::Good {
                trust: crate::models::PgpTrust::Unknown,
                from_mismatch: false,
                ..
            }
        ),
        "{:?}",
        u.status
    );
}
