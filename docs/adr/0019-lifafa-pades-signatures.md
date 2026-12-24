# ADR 0019: PAdES signatures and trusted timestamps for PDFs signed in Lifafa

Date: 2026-12-24 · Status: **accepted** (merging this record accepts it) · Relates to: [#3375](https://github.com/tuna-os/gtk-office-suite/issues/3375), [#2537](https://github.com/tuna-os/gtk-office-suite/issues/2537)

ODF and OOXML signatures are a separate topic
([DOCUMENT-SECURITY.md](../DOCUMENT-SECURITY.md)).

## Context

`lifafa/src/mail/pdf_sign.rs` writes `/SubFilter /adbe.pkcs7.detached`. The
CMS comes from `gpgsm --detach-sign` and carries no trusted timestamp.

A PAdES baseline signature (B-B,
[ETSI EN 319 142-1](https://www.etsi.org/deliver/etsi_en/319100_319199/31914201/01.02.01_60/en_31914201v010201p.pdf))
has `/SubFilter /ETSI.CAdES.detached`, `/M` in the signature dictionary, a
signing-certificate (or -v2) signed attribute, and **no** CMS `signing-time`
attribute.

## What gpgsm can do

| GnuPG | signing-certificate-v2 | Leaves out `signing-time` |
|---|---|---|
| 2.2.45 | no: there is no way to add a signed attribute | no |
| 2.4.9 (GNOME 50 Flatpak runtime, Fedora 44 and 45) | no: `--attribute` is accepted, but a signed attribute fails with *Not implemented* | no |
| 2.5.20 and later | yes: `--attribute _signingCertificateV2` | no |

So **no gpgsm version listed here makes a conforming signature**. 2.5 closes
only half of the gap: `sm/sign.c` still sets the signing time on every
signature, with no option to turn it off.

The Flatpak's gpgsm is the runtime's (2.4.9 in freedesktop-sdk 25.08, which
GNOME 50 builds on). Native builds use the host's. Lifafa states no minimum
version.

## Decision

1. **Lifafa builds the CMS of a PDF signature itself, and gpg-agent signs
   it.** Lifafa hashes the signed attributes and asks gpg-agent to sign that
   digest over Assuan (`SIGKEY <keygrip>`, `SETHASH`, `PKSIGN`). The private
   key never leaves gpg-agent, and pinentry and smartcards stay the agent's
   job. gpgsm still decides which certificate signs, and whether it may (see
   below). This needs no newer GnuPG. Mail signing (`smime.rs`) keeps using
   `gpgsm --detach-sign`.
2. **The target is PAdES B-B.** `/SubFilter` changes to
   `ETSI.CAdES.detached` in the same change that writes the new CMS and adds
   the checks below, never before. Until then it stays as it is, and the
   documentation claims no PAdES conformance.
3. **No trusted timestamp for now, and no bundled timestamp authority.** A
   request sends a hash of the signed document, and the sender's IP address,
   to a third party, and the choice of authority decides what the timestamp
   is worth to the reader. If timestamps (B-T) are added, they are off by
   default, the user enters the authority's URL, and the setting says what is
   sent. There is no default URL. If the user asked for a timestamp and the
   request fails, signing fails; it does not quietly produce B-B.

Rejected:

- *Require gpgsm 2.5.* The Flatpak would have to ship its own GnuPG, and the
  result would still carry `signing-time`.
- *Rewrite gpgsm's CMS.* Signed attributes are covered by the signature, so
  any change to them needs a new signature.
- *Use a PKCS#12 file or a key exported from gpg-agent.* The private key
  would be in Lifafa's memory.
- *Choose and validate the certificate in Lifafa.* `PKSIGN` signs with
  whatever keygrip it is given. `--with-keygrip -K` lists encryption
  certificates too, and `gpgsm --with-validation --list-chain` does not check
  key usage for signing and exits 0 even for a certificate it calls bad.

### gpgsm picks and checks the certificate

Before it builds the CMS, Lifafa has gpgsm sign a throwaway input through
`smime::sign_detached`, as it signs today, and discards that signature. The
`SIG_CREATED` status line ends with the fingerprint of the certificate gpgsm
used. Lifafa signs with that certificate and no other: it reads its keygrip
(`--with-colons --with-keygrip -K <fingerprint>`) and exports it
(`--export <fingerprint>`).

This keeps what gpgsm does today, without a second implementation of it:

- A certificate whose key usage does not allow signing is refused. With a
  signing and an encryption certificate of one subject, the signing one is
  used. Several matches that gpgsm cannot tell apart are refused as ambiguous.
- An expired or untrusted certificate is refused, and so is a revoked one that
  gpgsm's CRL check finds. By default gpgsm checks no CRL for a certificate
  that names no distribution point.
- The offline fallback and the `SignError` messages stay as they are.

If this first signature fails, signing fails: Lifafa sends no `PKSIGN` and
never picks a certificate from a key listing.

### What else the implementation must keep

- Put the signer's certificate in the CMS even when it is self-signed (gpgsm
  leaves it out), and keep the intermediate certificates that gpgsm includes.
- Before writing the PDF, check the finished CMS with
  `gpgsm --disable-crl-checks --verify`. Accept it only if the status lines
  hold both `GOODSIG` and `VALIDSIG` for the fingerprint from `SIG_CREATED`.
  **Ignore the exit status and the `TRUST_*` lines.** This step checks what
  Lifafa built; gpgsm's first signature has already judged the certificate and
  its revocation. A plain `--verify` exits non-zero when the CRL cannot be
  fetched, which would undo the offline fallback.
- Talk to the agent of the same `GNUPGHOME`, and give it the session's display
  and terminal options, or a passphrase or PIN prompt may not appear.
- Only RSA was tried (below). ECDSA's `(r, s)` result needs its own encoding
  and test.

### Evidence for decision 1

A throwaway prototype on gpgsm and gpg-agent 2.4.9 with an RSA 2048 key built
a CMS with content-type, message-digest and signing-certificate-v2 and had the
agent sign it. `openssl cms -verify -cades` accepted it and `gpgsm --verify`
reported a good signature. The same openssl command rejects gpgsm's own
signature with *missing signing certificate attribute*. The prototype did not
exercise a passphrase prompt, a smartcard or the Flatpak sandbox.

With test certificates, `gpgsm --detach-sign` 2.4.9 refused an encryption-only,
an expired, an untrusted and (with its CRL loaded) a revoked certificate. For
a signing and an encryption certificate of one subject it named the signing
one in `SIG_CREATED`.

The offline case was tried with a certificate from a trusted test CA whose CRL
distribution point cannot be reached. `--detach-sign` failed until
`--disable-crl-checks` was added. On that signature, and on a CMS without
`signing-time` made with `openssl cms -sign`, a plain `--verify` printed
`GOODSIG` and `VALIDSIG` but exited 2. With `--disable-crl-checks` it exited 0.
Changed input gave `BADSIG` either way. Listing and exporting the certificate
worked.

## How CI checks it

The checks are Lifafa tests, in the `Lifafa (check, tests)` job of
`lifafa.yml`. The signature assertions extend `gpgsm_signature_verifies`.

**No gpgsm test may skip in CI.** The job installs neither `gnupg2-smime` nor
the `openssl` command, and these tests pass without them:

- `gpgsm_signature_verifies` (`pdf_sign.rs`) returns early.
- `imports_pkcs12_and_signs_pdf_through_gpgsm` (`smime.rs`) returns early.
- `signs_into_multipart_signed_that_verifies` (`smime_mime.rs`) returns early.
- `an_empty_keybox_has_no_signing_certificate` (`smime.rs`) passes because a
  missing gpgsm also gives `false`.

The implementation adds `gnupg2-smime`, `gnupg2-dirmngr` (for the revocation
and offline cases below) and `openssl` to the job, and makes a missing tool fail each of
these tests when `CI` is set.

For B-B, on the PDF the test signs:

- `/SubFilter` is `ETSI.CAdES.detached`, `/M` is present, and `/ByteRange`
  covers all of the file but `/Contents`.
- `openssl cms -verify -cades -binary -CAfile <test root certificate>` succeeds
  over those bytes. This checks the signature and that signing-certificate-v2
  matches the signer. The existing `verify` helper's `-noverify` has to go:
  openssl rejects it together with `-cades`.
- `openssl cms -cmsout -print` shows `contentType`, `messageDigest` and
  `id-smime-aa-signingCertificateV2`, and shows neither `signingTime` nor
  `id-smime-aa-timeStampToken`.

For the certificate gpgsm picks, with test certificates the test makes:

- Signing returns an error and no PDF for a certificate that is untrusted
  (`SignError::NotTrusted`), expired (`SignError::Expired`), revoked
  (`SignError::Revoked`) or not allowed to sign by its key usage, and for two
  usable certificates that match one address.
- The revoked certificate comes from a test CA, names a CRL distribution
  point, and its CRL is loaded with `gpgsm --call-dirmngr loadcrl`, so the
  test needs no network.
- With a signing and an encryption certificate of one subject for the address,
  the CMS names the signing one.
- **Offline signing still works.** A certificate from a trusted test CA names a
  CRL distribution point under `.invalid`, and no CRL is loaded. Signing
  produces a PDF that passes the B-B checks above. The test first asserts that
  a plain `gpgsm --detach-sign` with this certificate fails, so that it cannot
  pass without reaching the fallback.

If B-T is added:

- The test makes a throwaway authority with `openssl req` and answers
  requests with `openssl ts -reply`. **CI contacts no real authority.**
- With timestamps off, the test's request transport fails the test if called.
- With timestamps on, the CMS has the `id-smime-aa-timeStampToken` unsigned
  attribute, and `openssl ts -verify` accepts that token over the signature
  value.
- A refused or malformed reply makes signing fail.

These checks prove the properties listed, not the whole of EN 319 142-1.
Before the documentation says "PAdES", check one signed PDF by hand with a
PAdES validator (such as the EU DSS demonstration tool, run locally) and
record the result here.

## Consequences

Lifafa takes on building CMS, which is security-relevant code that gpgsm does
today, preferably with an existing DER/CMS crate instead of hand-written
encoding. It stays limited to PDF signing.

Each PDF is signed twice. gpg-agent usually caches a passphrase, but a
smartcard that asks for its PIN on every signature will ask twice.

Revisit decision 1 if a gpgsm that Lifafa's runtime ships can both add
signing-certificate-v2 and leave out `signing-time`.
