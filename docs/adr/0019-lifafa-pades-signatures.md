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
   job. The certificates still come from gpgsm (`--with-keygrip -K`,
   `--export`). This needs no newer GnuPG. Mail signing (`smime.rs`) keeps
   using `gpgsm --detach-sign`.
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

### What the implementation must keep or check

- gpgsm validates the chain and the revocation list before it signs, and
  `PKSIGN` does neither. The new path must run that validation itself
  (`gpgsm --with-validation --list-chain`) and refuse an expired, revoked or
  untrusted certificate, with the same offline fallback as `sign_detached`.
- Put the signer's certificate in the CMS even when it is self-signed (gpgsm
  leaves it out).
- Only RSA was tried (below). ECDSA's `(r, s)` result needs its own encoding
  and test.

### Evidence for decision 1

A throwaway prototype on gpgsm and gpg-agent 2.4.9 with an RSA 2048 key built
a CMS with content-type, message-digest and signing-certificate-v2 and had the
agent sign it. `openssl cms -verify -cades` accepted it and `gpgsm --verify`
reported a good signature. The same openssl command rejects gpgsm's own
signature with *missing signing certificate attribute*. The prototype did not
exercise a passphrase prompt, a smartcard or the Flatpak sandbox.

## How CI checks it

The check is Lifafa's `gpgsm_signature_verifies` test, in the `Lifafa (check,
tests)` job of `lifafa.yml`.

**It must not skip.** Today it returns early, and passes, when `gpgsm` or the
`openssl` command is missing, and the job installs neither `gnupg2-smime` nor
`openssl`. The implementation adds both packages to the job and makes a
missing tool fail the test when `CI` is set.

For B-B, on the PDF the test signs:

- `/SubFilter` is `ETSI.CAdES.detached`, `/M` is present, and `/ByteRange`
  covers all of the file but `/Contents`.
- `openssl cms -verify -cades -binary` succeeds over those bytes. This checks
  the signature and that signing-certificate-v2 matches the signer.
- `openssl cms -cmsout -print` shows `contentType`, `messageDigest` and
  `id-smime-aa-signingCertificateV2`, and shows neither `signingTime` nor
  `id-smime-aa-timeStampToken`.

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

Revisit decision 1 if a gpgsm that Lifafa's runtime ships can both add
signing-certificate-v2 and leave out `signing-time`.
