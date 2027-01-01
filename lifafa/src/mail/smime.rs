//! S/MIME signing (#478): outgoing mail signed with the user's X.509
//! certificate through `gpgsm`, the S/MIME half of the GnuPG that OpenPGP
//! already goes through. The certificate sits in gpgsm's keybox and its key
//! in gpg-agent, which asks for a passphrase through pinentry; Hylki never
//! sees the key.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::i18n::i18n;

/// A gpgsm to talk to: the user's, or one with its own home (tests).
#[derive(Debug, Clone, Default)]
pub(crate) struct Gpgsm {
    /// `GNUPGHOME` for the child process; `None` = the user's own.
    home: Option<PathBuf>,
}

impl Gpgsm {
    /// The user's gpgsm, honoring `HYLKI_GNUPGHOME` as OpenPGP does.
    pub(crate) fn system() -> Gpgsm {
        Gpgsm {
            home: std::env::var_os("HYLKI_GNUPGHOME").map(PathBuf::from),
        }
    }

    #[cfg(test)]
    pub(crate) fn at(home: PathBuf) -> Gpgsm {
        Gpgsm { home: Some(home) }
    }

    pub(crate) fn command(&self) -> Command {
        let mut c = self.tool("gpgsm");
        c.args(["--batch", "--no-tty", "--status-fd", "2"]);
        c
    }

    /// Another GnuPG program, on the same home and so the same gpg-agent.
    pub(crate) fn tool(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        if let Some(h) = &self.home {
            c.env("GNUPGHOME", h);
        }
        crate::mail::pgp::sandbox_free_env(&mut c);
        c
    }
}

/// What gpgsm imported from a certificate file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ImportSummary {
    pub(crate) imported: u32,
    pub(crate) unchanged: u32,
    pub(crate) secret_keys_imported: u32,
    secret_keys_seen: u32,
}

/// Why a certificate file could not be imported for signing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImportError {
    GpgsmMissing,
    PassphraseOrCancelled,
    NotCertificateFile,
    NoSecretKey,
    Other(String),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::GpgsmMissing => write!(f, "gpgsm is not installed."),
            ImportError::PassphraseOrCancelled => {
                write!(
                    f,
                    "The passphrase was incorrect or certificate import was cancelled."
                )
            }
            ImportError::NotCertificateFile => write!(f, "That file contains no certificate."),
            ImportError::NoSecretKey => {
                write!(
                    f,
                    "The certificate was imported, but it has no private key for signing."
                )
            }
            ImportError::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ImportError {}

/// Import a certificate without ever reading its bytes into Lifafa. gpgsm
/// hands any PKCS#12 passphrase prompt to gpg-agent and pinentry.
pub(crate) fn import_certificate(gpgsm: &Gpgsm, path: &Path) -> Result<ImportSummary, ImportError> {
    let output = gpgsm
        .command()
        .arg("--import")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                ImportError::GpgsmMissing
            } else {
                ImportError::Other(format!("Could not run gpgsm: {error}"))
            }
        })?;
    let status = String::from_utf8_lossy(&output.stderr);
    let summary = parse_import_status(&status);
    if !output.status.success() {
        if import_passphrase_failed(&status) {
            return Err(ImportError::PassphraseOrCancelled);
        }
        if import_has_no_certificate(&status) {
            return Err(ImportError::NotCertificateFile);
        }
        return Err(ImportError::Other(
            status
                .lines()
                .rfind(|line| !line.starts_with("[GNUPG:]") && !line.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("gpgsm exited with {}", output.status)),
        ));
    }
    if summary.imported + summary.unchanged == 0 {
        return Err(ImportError::NotCertificateFile);
    }
    if summary.secret_keys_seen == 0 {
        return Err(ImportError::NoSecretKey);
    }
    Ok(summary)
}

fn parse_import_status(status: &str) -> ImportSummary {
    let mut summary = ImportSummary::default();
    for line in status.lines() {
        let Some(rest) = line.strip_prefix("[GNUPG:] IMPORT_OK ") else {
            if let Some(rest) = line.strip_prefix("[GNUPG:] IMPORT_RES ") {
                let values: Option<Vec<u32>> = rest
                    .split_whitespace()
                    .map(|value| value.parse().ok())
                    .collect();
                // IMPORT_RES's final secret-key counters are sec_read,
                // sec_imported and sec_dups.
                if let Some(values) = values.filter(|values| values.len() >= 12) {
                    summary.secret_keys_imported = values[10];
                    summary.secret_keys_seen = values[10].saturating_add(values[11]);
                }
            }
            continue;
        };
        let reason = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<u32>().ok());
        match reason {
            Some(flags) if flags & 0x0f == 0 => summary.unchanged += 1,
            Some(_) => summary.imported += 1,
            None => {}
        }
    }
    summary
}

fn import_passphrase_failed(status: &str) -> bool {
    status.contains("[GNUPG:] BAD_PASSPHRASE")
        || status.contains("[GNUPG:] MISSING_PASSPHRASE")
        || status.contains("[GNUPG:] CANCELED_BY_USER")
        || status.contains("[GNUPG:] CANCELLED_BY_USER")
        || {
            let status = status.to_lowercase();
            status.contains("bad passphrase")
                || status.contains("cancelled")
                || status.contains("canceled")
        }
}

fn import_has_no_certificate(status: &str) -> bool {
    status.contains("[GNUPG:] NODATA")
        || status.to_lowercase().contains("no certificate")
        || status.to_lowercase().contains("not a certificate")
        || status.lines().any(|line| {
            line.strip_prefix("[GNUPG:] IMPORT_PROBLEM ")
                .and_then(|rest| rest.split_whitespace().next())
                .is_some_and(|reason| reason == "1")
        })
}

/// Whether gpgsm holds a certificate with a private key for `signer` (an
/// address or fingerprint). Lists only; nothing is signed and no passphrase
/// is asked, so a dialog can offer signing only when it can work (#2537).
pub(crate) fn has_signing_certificate(gpgsm: &Gpgsm, signer: &str) -> bool {
    gpgsm
        .command()
        .args(["--list-secret-keys", "--with-colons", "--", signer])
        .stdin(Stdio::null())
        .output()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(false)
}

/// Why gpgsm would not sign, from the reason on its `INV_SGNR` line, so
/// the sender hears what to do rather than gpgsm's last words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SignError {
    /// No certificate with a private key names the address.
    NoCertificate,
    Revoked,
    Expired,
    /// Its chain ends at a root missing from `trustlist.txt`.
    NotTrusted,
    /// Anything else, in gpgsm's words.
    Other(String),
}

/// A detached CMS signature (DER) over `data` by the certificate gpgsm
/// finds for `signer` (an address or fingerprint), with the `micalg` value
/// RFC 8551 wants beside it ("sha-256"), read from gpgsm's SIG_CREATED line.
/// The certificate chain, all but the root, travels inside the signature.
///
/// gpgsm checks the certificate's revocation list before it signs, and
/// refuses when it cannot fetch one: offline, behind a proxy, or with a
/// certificate authority that is down. That check is tried first; when it
/// is what failed, the signature is made without it, as Thunderbird goes
/// ahead when a revocation server does not answer. A certificate the list
/// says is revoked is still refused.
pub(crate) fn sign_detached(
    gpgsm: &Gpgsm,
    data: &[u8],
    signer: &str,
) -> Result<(Vec<u8>, &'static str), SignError> {
    sign_detached_naming(gpgsm, data, signer).map(|(der, micalg, _)| (der, micalg))
}

/// A signature, its `micalg` and the fingerprint of the certificate that made
/// it.
type Signed = (Vec<u8>, &'static str, String);

/// [`sign_detached`] that also says which certificate gpgsm used.
pub(crate) fn sign_detached_naming(
    gpgsm: &Gpgsm,
    data: &[u8],
    signer: &str,
) -> Result<Signed, SignError> {
    match run_sign(gpgsm, data, signer, false) {
        Err(Refused {
            crl_failed: true, ..
        }) => {
            tracing::info!("gpgsm could not check the revocation list; signing without it");
            run_sign(gpgsm, data, signer, true).map_err(|r| r.error)
        }
        other => other.map_err(|r| r.error),
    }
}

struct Refused {
    error: SignError,
    /// The revocation list could not be fetched or was out of date.
    crl_failed: bool,
}

fn run_sign(gpgsm: &Gpgsm, data: &[u8], signer: &str, skip_crl: bool) -> Result<Signed, Refused> {
    let mut command = gpgsm.command();
    if skip_crl {
        command.arg("--disable-crl-checks");
    }
    command.args(["--detach-sign", "--local-user", signer]);
    let out = output_fed(command, data).map_err(|e| Refused {
        error: SignError::Other(format!("gpgsm: {e}")),
        crl_failed: false,
    })?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let created = stderr
        .lines()
        .find_map(|l| l.strip_prefix("[GNUPG:] SIG_CREATED "));
    match created {
        Some(rest) if out.status.success() && !out.stdout.is_empty() => {
            // The fingerprint is SIG_CREATED's last field.
            let fingerprint = rest.split_whitespace().last().unwrap_or_default();
            Ok((out.stdout, micalg(rest), fingerprint.to_string()))
        }
        _ => Err(refusal(&stderr)),
    }
}

/// What `command` says when `data` is its standard input.
pub(crate) fn output_fed(mut command: Command, data: &[u8]) -> std::io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Fed from a thread: gpgsm may write before it has read everything, and
    // a pipe full both ways is a deadlock.
    let stdin = child.stdin.take();
    let input = data.to_vec();
    let feeder = std::thread::spawn(move || {
        if let Some(mut s) = stdin {
            let _ = s.write_all(&input);
        }
    });
    let out = child.wait_with_output()?;
    let _ = feeder.join();
    Ok(out)
}

/// What gpgsm's status and log lines say went wrong. The `INV_SGNR`
/// reasons are GnuPG's (doc/DETAILS); 0 is "no specific reason", which is
/// what a failed revocation-list fetch gives, so that one is told from
/// the log line gpgsm writes for it.
fn refusal(stderr: &str) -> Refused {
    let reason = stderr
        .lines()
        .find_map(|l| l.strip_prefix("[GNUPG:] INV_SGNR "))
        .and_then(|rest| rest.split(' ').next());
    // Only a refusal with no other reason: a revoked certificate stays
    // refused whatever else the log says.
    let crl_failed = match reason {
        Some("6" | "7") => true,
        Some("0") | None => {
            stderr.contains("checking the CRL failed") || stderr.contains("dirmngr")
        }
        _ => false,
    };
    let error = match reason {
        Some("1" | "9" | "11") => SignError::NoCertificate,
        Some("4") => SignError::Revoked,
        Some("5") => SignError::Expired,
        Some("10" | "12") => SignError::NotTrusted,
        _ => SignError::Other(
            stderr
                .lines()
                .rfind(|l| !l.starts_with("[GNUPG:]") && !l.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| i18n("gpgsm did not sign the message.")),
        ),
    };
    Refused { error, crl_failed }
}

/// RFC 8551's name for the hash in `SIG_CREATED <type> <pk algo> <hash
/// algo> …`, which gives libgcrypt's number for it.
fn micalg(sig_created: &str) -> &'static str {
    match sig_created.split(' ').nth(2) {
        Some("2") => "sha-1",
        Some("9") => "sha-384",
        Some("10") => "sha-512",
        Some("11") => "sha-224",
        _ => "sha-256",
    }
}

/// Whether a test that needs `tools` can run. A missing one skips the test on
/// a developer's machine and fails it in CI (ADR 0019).
#[cfg(test)]
pub(crate) fn test_tools(tools: &[&str]) -> bool {
    tools.iter().all(|tool| {
        let there = Command::new(tool).arg("--version").output().is_ok();
        assert!(
            there || std::env::var_os("CI").is_none(),
            "{tool} is not installed, and CI may not skip this test"
        );
        if !there {
            eprintln!("skipped: {tool} is not installed");
        }
        there
    })
}

/// Has `home`'s agent answer every prompt with an empty passphrase: importing
/// a PKCS#12 file asks for one, and a test has nobody to type it.
#[cfg(test)]
pub(crate) fn silent_pinentry(home: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let program = home.join("pinentry");
    let script = "#!/bin/sh\necho OK\nwhile read -r line; do echo OK; \
                  [ \"$line\" = BYE ] && exit; done\n";
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    // No prompt to trust a root either.
    let conf = format!(
        "pinentry-program {}\nno-allow-mark-trusted\n",
        program.display()
    );
    std::fs::write(home.join("gpg-agent.conf"), conf).unwrap();
}

/// One of the user's certificates: one gpgsm has the private key for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Certificate {
    /// The subject's common name, or the whole subject without one.
    pub(crate) subject: String,
    pub(crate) emails: Vec<String>,
    /// The issuer's common name, or its whole name.
    pub(crate) issuer: String,
    pub(crate) fingerprint: String,
    pub(crate) expires: Option<i64>,
    /// Revoked or expired, as gpgsm's validity field says.
    pub(crate) unusable: bool,
}

/// gpgsm's version ("2.4.9"), or `None` when there is no gpgsm.
pub(crate) fn version(gpgsm: &Gpgsm) -> Option<String> {
    let out = gpgsm.command().arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .next()?
        .split_whitespace()
        .last()
        .map(str::to_string)
}

/// The certificates gpgsm can sign with, for Settings → Encryption.
pub(crate) fn own_certificates(gpgsm: &Gpgsm) -> Vec<Certificate> {
    let Ok(out) = gpgsm
        .command()
        .args(["--with-colons", "--list-secret-keys"])
        .output()
    else {
        return Vec::new();
    };
    parse_certificates(&String::from_utf8_lossy(&out.stdout))
}

/// `--with-colons` records for X.509 (doc/DETAILS): `crs` opens a
/// certificate with its issuer in field 10, `fpr` names it, and its `uid`
/// records are the subject and then its addresses.
fn parse_certificates(text: &str) -> Vec<Certificate> {
    let mut out: Vec<Certificate> = Vec::new();
    let mut expect_fpr = false;
    for line in text.lines() {
        let f: Vec<&str> = line.split(':').collect();
        let field = |i: usize| f.get(i).copied().unwrap_or("");
        match f.first().copied() {
            Some("crs") | Some("crt") => {
                let expires = x509_time(field(6));
                out.push(Certificate {
                    subject: String::new(),
                    emails: Vec::new(),
                    issuer: common_name(&unescape(field(9))),
                    fingerprint: String::new(),
                    expires,
                    unusable: field(1).starts_with(['r', 'e'])
                        || expires.is_some_and(|e| e <= crate::datefmt::now()),
                });
                expect_fpr = true;
            }
            Some("fpr") if expect_fpr => {
                if let Some(c) = out.last_mut() {
                    c.fingerprint = field(9).to_string();
                }
                expect_fpr = false;
            }
            Some("uid") => {
                if let Some(c) = out.last_mut() {
                    let uid = unescape(field(9));
                    if let Some(addr) = uid.strip_prefix('<').and_then(|u| u.strip_suffix('>')) {
                        c.emails.push(addr.to_string());
                    } else if c.subject.is_empty() {
                        c.subject = common_name(&uid);
                    }
                }
            }
            _ => {}
        }
    }
    out.retain(|c| !c.fingerprint.is_empty());
    out
}

/// gpgsm writes a colon in a name as `\x3a`.
fn unescape(s: &str) -> String {
    s.replace("\\x3a", ":")
}

/// The `CN=` part of a distinguished name, or the whole name.
fn common_name(dn: &str) -> String {
    dn.split(',')
        .find_map(|part| part.trim().strip_prefix("CN="))
        .map(str::to_string)
        .unwrap_or_else(|| dn.to_string())
}

/// gpgsm's time: `20280101T000000` in UTC, or seconds since 1970.
fn x509_time(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse().ok().filter(|t: &i64| *t > 0);
    }
    chrono::NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%S")
        .ok()
        .map(|t| t.and_utc().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock")
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("hylki-smime-import-{}-{nonce}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn import_status_summarizes_new_unchanged_and_secret_keys() {
        let summary = parse_import_status(
            "[GNUPG:] IMPORT_OK 1 ABCD\n\
             [GNUPG:] IMPORT_OK 16 QRST\n\
             [GNUPG:] IMPORT_OK 0 EFGH\n\
             [GNUPG:] IMPORT_RES 3 0 1 0 2 0 0 0 0 1 1 1 0",
        );
        assert_eq!(summary.imported, 1);
        assert_eq!(summary.unchanged, 2);
        assert_eq!(summary.secret_keys_imported, 1);
        assert_eq!(summary.secret_keys_seen, 2);
    }

    #[test]
    fn import_status_handles_empty_and_malformed_lines() {
        let summary = parse_import_status(
            "[GNUPG:] IMPORT_OK malformed\n\
             [GNUPG:] IMPORT_RES malformed\n\
             [GNUPG:] IMPORT_OK 0 ABCD",
        );
        assert_eq!(summary.imported, 0);
        assert_eq!(summary.unchanged, 1);
        assert_eq!(summary.secret_keys_imported, 0);
    }

    #[test]
    fn import_errors_distinguish_bad_passphrases_and_invalid_certificates() {
        assert!(import_passphrase_failed("[GNUPG:] BAD_PASSPHRASE 1234"));
        assert!(import_passphrase_failed("[GNUPG:] CANCELED_BY_USER"));
        assert!(import_has_no_certificate("[GNUPG:] IMPORT_PROBLEM 1 FPR"));
        assert!(!import_has_no_certificate("[GNUPG:] IMPORT_PROBLEM 4 FPR"));
    }

    #[test]
    fn imports_pkcs12_and_signs_pdf_through_gpgsm() {
        if !test_tools(&["openssl", "gpgsm"]) {
            return;
        }

        let temp = TestDir::new();
        let home = temp.0.join("gnupg");
        std::fs::create_dir(&home).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let key = temp.0.join("signing-key.pem");
        let certificate = temp.0.join("signing-cert.pem");
        let bundle = temp.0.join("signing-cert.p12");
        let email = "pdf-signer@example.invalid";
        let generated = Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout"])
            .arg(&key)
            .arg("-out")
            .arg(&certificate)
            .args([
                "-days",
                "1",
                "-subj",
                "/CN=Hylki Test/emailAddress=pdf-signer@example.invalid",
                "-addext",
                "subjectAltName=email:pdf-signer@example.invalid",
            ])
            .output()
            .unwrap();
        assert!(
            generated.status.success(),
            "openssl req failed: {}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let bundled = Command::new("openssl")
            .args(["pkcs12", "-export", "-in"])
            .arg(&certificate)
            .arg("-inkey")
            .arg(&key)
            .arg("-out")
            .arg(&bundle)
            .args(["-passout", "pass:"])
            .output()
            .unwrap();
        assert!(
            bundled.status.success(),
            "openssl pkcs12 failed: {}",
            String::from_utf8_lossy(&bundled.stderr)
        );

        silent_pinentry(&home);
        let gpgsm = Gpgsm::at(home.clone());
        let summary = import_certificate(&gpgsm, &bundle).unwrap();
        assert!(summary.imported + summary.unchanged > 0);
        assert!(summary.secret_keys_imported > 0);
        assert!(has_signing_certificate(&gpgsm, email));

        let listing = gpgsm
            .command()
            .args(["--list-secret-keys", "--with-colons", "--", email])
            .output()
            .unwrap();
        let listing_text = String::from_utf8_lossy(&listing.stdout);
        let fingerprint = listing_text
            .lines()
            .find_map(|line| {
                line.strip_prefix("fpr:::::::::")
                    .and_then(|rest| rest.split(':').next())
            })
            .expect("gpgsm listed the imported secret key");
        std::fs::write(home.join("trustlist.txt"), format!("{fingerprint} S\n")).unwrap();

        let pdf = crate::mail::pdf_sign::fixture_for_tests("", "", "");
        crate::mail::pdf_sign::sign_pdf_with_gpgsm(&gpgsm, &pdf, email, None).unwrap();
    }

    #[test]
    fn an_empty_keybox_has_no_signing_certificate() {
        if !test_tools(&["gpgsm"]) {
            return;
        }
        let home = std::env::temp_dir().join(format!("hylki-empty-gpgsm-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let gpgsm = Gpgsm::at(home.clone());
        assert!(!has_signing_certificate(&gpgsm, "nobody@example.org"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn micalg_follows_the_hash_gpgsm_used() {
        assert_eq!(micalg("D 1 8 00 20261123T144859 FPR"), "sha-256");
        assert_eq!(micalg("D 1 10 00 20261123T144859 FPR"), "sha-512");
        assert_eq!(micalg("D 1 2 00 20261123T144859 FPR"), "sha-1");
    }

    /// gpgsm 2.4.9's own output, from a certificate missing from the
    /// keybox and from one whose revocation list could not be fetched.
    #[test]
    fn refusals_are_told_apart() {
        let missing = "gpgsm: can't sign using 'a@b.invalid': No public key\n\
                       [GNUPG:] INV_SGNR 1 a@b.invalid\n[GNUPG:] INV_RECP 1 a@b.invalid\n";
        let r = refusal(missing);
        assert_eq!(r.error, SignError::NoCertificate);
        assert!(!r.crl_failed);

        let crl = "gpgsm: certificate #2F27/CN=Test CA\n\
                   gpgsm: checking the CRL failed: Server indicated a failure\n\
                   gpgsm: can't sign using 'a@b.invalid': Server indicated a failure\n\
                   [GNUPG:] INV_SGNR 0 a@b.invalid\n";
        let r = refusal(crl);
        assert!(r.crl_failed);
        assert_eq!(
            r.error,
            SignError::Other(
                "gpgsm: can't sign using 'a@b.invalid': Server indicated a failure".into()
            )
        );

        let revoked = "gpgsm: dirmngr cache-only key lookup\n[GNUPG:] INV_SGNR 4 a@b.invalid\n";
        let r = refusal(revoked);
        assert_eq!(r.error, SignError::Revoked);
        assert!(!r.crl_failed, "a revoked certificate is not retried");
    }

    /// gpgsm 2.4.9's listing of a self-signed certificate.
    #[test]
    fn reads_the_certificates_gpgsm_lists() {
        let text = "/tmp/gh/pubring.kbx\n\
            ---------------------\n\
            crs:n:2048:1:DF93FEDE2F7C57ED:20261212T142410:20280101T000000:172034EA42F0189D::CN=Sam Test,O=Example,C=FI::esES::::::23:\n\
            fpr:::::::::CA34DBB32ACB95166619B398DF93FEDE2F7C57ED:::CA34DBB32ACB95166619B398DF93FEDE2F7C57ED:\n\
            grp:::::::::237FF1137666D2D7CCF2BB3B6B9F5AEA2B896287:\n\
            uid:n::::::::CN=Sam Test,O=Example,C=FI:::\n\
            uid:n::::::::<sam@example.org>::\n";
        let certs = parse_certificates(text);
        assert_eq!(certs.len(), 1);
        let c = &certs[0];
        assert_eq!(c.subject, "Sam Test");
        assert_eq!(c.issuer, "Sam Test");
        assert_eq!(c.emails, vec!["sam@example.org".to_string()]);
        assert_eq!(c.fingerprint, "CA34DBB32ACB95166619B398DF93FEDE2F7C57ED");
        assert_eq!(c.expires, Some(1830297600));
        assert!(!c.unusable);
    }
}
