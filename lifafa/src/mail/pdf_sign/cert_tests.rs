//! Which certificate signs a PDF, and whether it may (ADR 0019), with a
//! throwaway certificate authority made by openssl.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use super::tests::verify;
use super::*;
use crate::mail::smime::{import_certificate, silent_pinentry, test_tools};

const SIGN: &str = "critical,digitalSignature,nonRepudiation";
const ENCRYPT: &str = "critical,keyEncipherment";
const RSA: &[&str] = &["rsa:2048"];
/// An unreachable revocation list: `.invalid` never resolves.
const CRL_POINT: &str = "crlDistributionPoints=URI:http://crl.invalid/ca.crl\n";

fn run(command: &mut Command) {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A keybox of its own, a trusted root CA and an intermediate under it.
struct Pki {
    dir: PathBuf,
    /// The CA that issues and revokes: the intermediate, unless changed.
    issuer: &'static str,
    gpgsm: Gpgsm,
}

impl Drop for Pki {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .env("GNUPGHOME", self.dir.join("gnupg"))
            .args(["--kill", "all"])
            .status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Pki {
    fn new() -> Option<Pki> {
        if !test_tools(&["gpgsm", "openssl"]) {
            return None;
        }
        let dir = suite_common_core::mail::staging_dir().unwrap();
        let home = dir.join("gnupg");
        std::fs::create_dir_all(&home).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        silent_pinentry(&home);
        let pki = Pki {
            gpgsm: Gpgsm::at(home.clone()),
            dir,
            issuer: "ca",
        };
        pki.authority("root", None);
        pki.authority("ca", Some("root"));
        let print = Command::new("openssl")
            .args(["x509", "-noout", "-fingerprint", "-sha1", "-in"])
            .arg(pki.path("root.pem"))
            .output()
            .unwrap();
        let print = String::from_utf8_lossy(&print.stdout);
        let print = print.split('=').nth(1).unwrap().trim().replace(':', "");
        std::fs::write(home.join("trustlist.txt"), format!("{print} S relax\n")).unwrap();
        Some(pki)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// A CA certificate `name`.pem, self-signed or issued by `issuer`.
    fn authority(&self, name: &str, issuer: Option<&str>) {
        let mut c = Command::new("openssl");
        c.args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
        ])
        .args(["-subj", &format!("/CN=Test {name}")])
        .args(["-addext", "basicConstraints=critical,CA:true"])
        .args(["-addext", "keyUsage=critical,keyCertSign,cRLSign"])
        .arg("-keyout")
        .arg(self.path(&format!("{name}.key")))
        .arg("-out")
        .arg(self.path(&format!("{name}.pem")));
        if let Some(issuer) = issuer {
            c.arg("-CA")
                .arg(self.path(&format!("{issuer}.pem")))
                .arg("-CAkey")
                .arg(self.path(&format!("{issuer}.key")));
        }
        run(&mut c);
    }

    /// Issues `id`.pem for `cn`@hylki.invalid from `issuer`, and
    /// imports it, with its key and the two CAs, into the keybox.
    fn issue(&self, id: &str, cn: &str, key: &[&str], usage: &str, extra: &str) {
        self.issue_until(id, cn, key, usage, extra, "20400101000000Z");
    }

    fn issue_until(&self, id: &str, cn: &str, key: &[&str], usage: &str, extra: &str, until: &str) {
        let file = |ext: &str| self.path(&format!("{id}.{ext}"));
        let mail = format!("{cn}@hylki.invalid");
        let mut req = Command::new("openssl");
        req.args(["req", "-new", "-nodes", "-newkey"])
            .args(key)
            .args(["-subj", &format!("/CN={cn}")])
            .arg("-keyout")
            .arg(file("key"))
            .arg("-out")
            .arg(file("csr"));
        run(&mut req);
        std::fs::write(
            file("ext"),
            format!(
                "keyUsage={usage}\nsubjectAltName=email:{mail}\n\
                 authorityKeyIdentifier=keyid\n{extra}"
            ),
        )
        .unwrap();
        run(Command::new("openssl")
            .args(["x509", "-req", "-not_before", "20000101000000Z"])
            .args(["-not_after", until, "-set_serial"])
            .arg(format!("0x{:x}", serial()))
            .arg("-in")
            .arg(file("csr"))
            .arg("-CA")
            .arg(self.path(&format!("{}.pem", self.issuer)))
            .arg("-CAkey")
            .arg(self.path(&format!("{}.key", self.issuer)))
            .arg("-extfile")
            .arg(file("ext"))
            .arg("-out")
            .arg(file("pem")));
        let chain = [self.path("ca.pem"), self.path("root.pem")]
            .map(|p| std::fs::read_to_string(p).unwrap())
            .concat();
        std::fs::write(self.path("chain.pem"), chain).unwrap();
        run(Command::new("openssl")
            .args(["pkcs12", "-export", "-passout", "pass:", "-in"])
            .arg(file("pem"))
            .arg("-inkey")
            .arg(file("key"))
            .arg("-certfile")
            .arg(self.path("chain.pem"))
            .arg("-out")
            .arg(file("p12")));
        import_certificate(&self.gpgsm, &file("p12")).unwrap();
    }

    fn sign(&self, cn: &str) -> Result<Vec<u8>, PdfSignError<SignError>> {
        let pdf = fixture_for_tests("", "", "");
        let mail = format!("{cn}@hylki.invalid");
        sign_pdf_with_gpgsm(&self.gpgsm, &pdf, &mail, None)
    }

    /// Signs as `cn` and checks the result, which must name certificate `id`.
    fn signs(&self, cn: &str, id: &str) {
        let out = self.sign(cn).expect("signed");
        let signer = verify(&self.dir, &self.path("root.pem"), &out);
        assert_eq!(der_of(&signer), der_of(&self.path(&format!("{id}.pem"))));
    }

    /// Revokes certificate `id` and loads the CA's list into dirmngr. The CA
    /// has to be the root: dirmngr, asked through `loadcrl`, cannot vouch
    /// for an intermediate.
    fn revoke(&self, id: &str) {
        std::fs::write(self.path("index"), "").unwrap();
        std::fs::write(self.path("crlnumber"), "01\n").unwrap();
        std::fs::write(
            self.path("ca.cnf"),
            format!(
                "[ca]\ndefault_ca=t\n[t]\ndatabase={}\ncrlnumber={}\n\
                 default_md=sha256\ndefault_crl_days=2\n",
                self.path("index").display(),
                self.path("crlnumber").display()
            ),
        )
        .unwrap();
        let ca = || {
            let mut c = Command::new("openssl");
            c.args(["ca", "-config"])
                .arg(self.path("ca.cnf"))
                .arg("-cert")
                .arg(self.path(&format!("{}.pem", self.issuer)))
                .arg("-keyfile")
                .arg(self.path(&format!("{}.key", self.issuer)));
            c
        };
        run(ca().arg("-revoke").arg(self.path(&format!("{id}.pem"))));
        run(ca().args(["-gencrl", "-out"]).arg(self.path("ca.crl.pem")));
        run(Command::new("openssl")
            .args(["crl", "-outform", "DER", "-in"])
            .arg(self.path("ca.crl.pem"))
            .arg("-out")
            .arg(self.path("ca.crl")));
        run(self
            .gpgsm
            .command()
            .args(["--call-dirmngr", "loadcrl"])
            .arg(self.path("ca.crl")));
    }
}

fn serial() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(0x1000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The DER of the certificate in a PEM file.
fn der_of(pem: &Path) -> Vec<u8> {
    let out = Command::new("openssl")
        .args(["x509", "-outform", "DER", "-in"])
        .arg(pem)
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

/// Why `cn` got no PDF.
fn refusal(pki: &Pki, cn: &str) -> SignError {
    match pki.sign(cn) {
        Err(PdfSignError::Sign(why)) => why,
        other => panic!("{cn} was not refused: {:?}", other.map(|_| "a PDF")),
    }
}

#[test]
fn a_revoked_certificate_makes_no_pdf() {
    let Some(mut pki) = Pki::new() else {
        return;
    };
    pki.issuer = "root";
    pki.issue("revoked", "revoked", RSA, SIGN, CRL_POINT);
    pki.revoke("revoked");
    assert_eq!(refusal(&pki, "revoked"), SignError::Revoked);
}

#[test]
fn a_certificate_that_may_not_sign_makes_no_pdf() {
    let Some(pki) = Pki::new() else {
        return;
    };
    let refused = |cn: &str| refusal(&pki, cn);

    pki.issue("untrusted", "untrusted", RSA, SIGN, "");
    pki.issue_until("late", "late", RSA, SIGN, "", "20010101000000Z");
    assert_eq!(refused("late"), SignError::Expired);

    pki.issue("encrypt", "encrypt", RSA, ENCRYPT, "");
    refused("encrypt");

    pki.issue("first", "twice", RSA, SIGN, "");
    pki.issue("second", "twice", &["rsa:3072"], SIGN, "");
    refused("twice");

    // Without the root in the trust list, the same chain is not trusted.
    std::fs::write(pki.path("gnupg/trustlist.txt"), "").unwrap();
    run(Command::new("gpgconf")
        .env("GNUPGHOME", pki.path("gnupg"))
        .args(["--kill", "all"]));
    assert_eq!(refused("untrusted"), SignError::NotTrusted);
}

#[test]
fn the_signing_certificate_of_a_pair_signs() {
    let Some(pki) = Pki::new() else {
        return;
    };
    pki.issue("encrypt", "pair", RSA, ENCRYPT, "");
    pki.issue("sign", "pair", RSA, SIGN, "");
    pki.signs("pair", "sign");
}

#[test]
fn signing_works_when_the_revocation_list_cannot_be_fetched() {
    let Some(pki) = Pki::new() else {
        return;
    };
    pki.issue("offline", "offline", RSA, SIGN, CRL_POINT);
    std::fs::write(pki.path("data"), "data").unwrap();
    let plain = pki
        .gpgsm
        .command()
        .args(["--detach-sign", "--local-user", "offline@hylki.invalid"])
        .arg(pki.path("data"))
        .output()
        .unwrap();
    assert!(!plain.status.success(), "the fallback would not be reached");
    pki.signs("offline", "offline");
}

#[test]
fn an_ecdsa_certificate_signs() {
    let Some(pki) = Pki::new() else {
        return;
    };
    for (cn, curve) in [("p256", "P-256"), ("p384", "P-384"), ("p521", "P-521")] {
        let curve = format!("ec_paramgen_curve:{curve}");
        pki.issue(cn, cn, &["ec", "-pkeyopt", &curve], SIGN, "");
        // More than once: r and s vary in length with the signature.
        for _ in 0..3 {
            pki.signs(cn, cn);
        }
    }
}
