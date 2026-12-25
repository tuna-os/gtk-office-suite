//! PDF signing (#2537): an approval signature (`/ETSI.CAdES.detached`)
//! appended to a PDF as an incremental update. The original bytes are never
//! rewritten, so earlier signatures stay valid.
//!
//! The signature is invisible, on the first page, unless it is given a
//! [`VisibleStamp`]: that says who signed and when, and is drawn in the bottom
//! right corner of the last page or at the [`StampPlace`] it names.
//!
//! The module makes no signature itself. [`sign_pdf`] hands the bytes a
//! signature covers to a callback; [`sign_pdf_with_gpgsm`] has `cms` build the
//! signature ADR 0019 describes, with the S/MIME certificate gpgsm picks, so
//! the key stays in gpg-agent.
//!
//! A PDF with a cross-reference stream gets its update as a new (unfiltered)
//! cross-reference stream. A catalog or page kept inside an object stream is
//! read from there and rewritten as a plain object, so the update leaves the
//! stream itself untouched.
//!
//! A PDF that already has an `/AcroForm` keeps it: the widget joins its
//! `/Fields` and earlier signatures stay in place. The form, its `/Fields`
//! and the page's `/Annots` may each be inline or an indirect object; an
//! indirect one is rewritten in the update under its own number.
//!
//! Out of scope here, each with its own error: encrypted PDFs, hybrid
//! `/XRefStm` files, an `/AcroForm`, `/Fields` or `/Annots` that cannot be
//! read and extended (a dangling reference, or not a dictionary or array).

use std::collections::{HashMap, HashSet};

use super::smime::{Gpgsm, SignError};

mod cms;

/// Bytes reserved for the DER signature; the hex placeholder is twice this.
const SIG_BYTES: usize = 16384;

/// A classic-xref one-page PDF fixture shared with S/MIME integration tests.
#[cfg(test)]
pub(crate) fn fixture_for_tests(
    catalog_extra: &str,
    trailer_extra: &str,
    page_extra: &str,
) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for body in [
        format!("<< /Type /Catalog /Pages 2 0 R {catalog_extra} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] {page_extra} >>"),
    ] {
        offs.push(pdf.len());
        let n = offs.len();
        pdf.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for o in offs {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 4 /Root 1 0 R {trailer_extra} >>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    pdf
}

/// The stamp's size, and its distance from the page's edges, in points. A
/// page too small for these gets a smaller stamp.
const STAMP_SIZE: (f64, f64) = (220.0, 50.0);
const STAMP_INSET: f64 = 36.0;

/// Why a PDF was not signed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PdfSignError<E> {
    Encrypted,
    /// The PDF is a hybrid file (`/XRefStm`) or has a cross-reference stream
    /// this module does not decode.
    XrefStream,
    /// The catalog's `/AcroForm` (or its `/Fields`) cannot be read and
    /// extended.
    AcroFormExists,
    /// The structure is not one this module reads.
    Unparseable(&'static str),
    /// The signature does not fit the placeholder.
    SignatureTooLarge {
        len: usize,
        max: usize,
    },
    /// The PDF has no such page as a [`StampPlace`] names, or its position is
    /// not a number.
    NoSuchPlace,
    /// The signing callback refused.
    Sign(E),
}

/// Where a stamp goes, as the person sees the page: `page` counts from zero,
/// and `x` and `y` are the stamp's centre as fractions of the displayed page,
/// from its top left corner. The stamp is moved to be wholly on the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StampPlace {
    pub(crate) page: usize,
    pub(crate) x: f64,
    pub(crate) y: f64,
}

/// What a visible signature shows, and where.
#[derive(Debug, PartialEq)]
pub(crate) struct VisibleStamp {
    pub(crate) signer: String,
    /// The date, as it is to be read.
    pub(crate) signed_at: String,
    /// `None`: the bottom right corner of the last page.
    pub(crate) place: Option<StampPlace>,
}

/// Signs `pdf` through gpgsm for `signer` (an address or fingerprint), with
/// `stamp` drawn on one of its pages when there is one.
pub(crate) fn sign_pdf_with_gpgsm(
    gpgsm: &Gpgsm,
    pdf: &[u8],
    signer: &str,
    stamp: Option<&VisibleStamp>,
) -> Result<Vec<u8>, PdfSignError<SignError>> {
    sign_pdf_named(pdf, Some(signer), stamp, |data| {
        cms::sign(gpgsm, data, signer)
    })
}

/// A PDF literal string for `s`: parentheses and backslashes escaped, and
/// anything outside printable ASCII dropped (the field is a label only).
fn pdf_literal(s: &str) -> String {
    let mut out = String::from("(");
    for c in s.chars().filter(|c| (' '..='~').contains(c)) {
        if matches!(c, '(' | ')' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(')');
    out
}

/// `s` as a PDF literal string in WinAnsiEncoding: accented letters are
/// written as octal escapes, and what Latin-1 cannot print becomes `?`.
fn latin1_literal(s: &str) -> String {
    let mut out = String::from("(");
    for c in s.chars() {
        match c {
            '(' | ')' | '\\' => out.extend(['\\', c]),
            ' '..='~' => out.push(c),
            '\u{a0}'..='\u{ff}' => out.push_str(&format!("\\{:03o}", c as u32)),
            _ => out.push('?'),
        }
    }
    out.push(')');
    out
}

/// No less than the width of `s` in Helvetica, in ems.
fn helvetica_width(s: &str) -> f64 {
    s.chars()
        .map(|c| match c {
            'm' | 'w' | 'M' | 'W' | '@' | '%' => 1.02,
            ' ' | '-' | '.' | '/' | 'I' | 'f' | 'i' | 'j' | 'l' | 'r' | 't' => 0.34,
            'A'..='Z' | '&' => 0.78,
            ' '..='~' => 0.59,
            _ => 1.0,
        })
        .sum()
}

impl VisibleStamp {
    /// The body of the Form XObject that draws the stamp `w` by `h` points:
    /// a thin border and two lines of text, upright on a page turned by
    /// `rotate` degrees.
    fn form(&self, w: f64, h: f64, rotate: u32) -> String {
        let line = format!("Digitally signed by {}", self.signer);
        let pad = w * 0.04;
        let longest = helvetica_width(&line).max(helvetica_width(&self.signed_at));
        // A long name is set smaller rather than cut off at the border.
        let size = (h * 0.2).min((w - 2.0 * pad) / longest);
        let draw = format!(
            "q 0.5 w 0.25 0.25 {:.2} {:.2} re S Q\n\
             BT /F1 {size:.2} Tf {pad:.2} {:.2} Td {} Tj 0 {:.2} Td {} Tj ET",
            w - 0.5,
            h - 0.5,
            h * 0.58,
            latin1_literal(&line),
            h * -0.34,
            latin1_literal(&self.signed_at),
        );
        let matrix = match rotate {
            90 => format!("/Matrix [0 1 -1 0 {h:.2} 0] "),
            180 => format!("/Matrix [-1 0 0 -1 {w:.2} {h:.2}] "),
            270 => format!("/Matrix [0 -1 1 0 0 {w:.2}] "),
            _ => String::new(),
        };
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 {w:.2} {h:.2}] {matrix}\
             /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 \
             /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> \
             /Length {} >>\nstream\n{draw}\nendstream",
            draw.len()
        )
    }
}

/// `[left, bottom, right, top]` in points, or `[left, top, right, bottom]`
/// where it is measured down from the top of a page as displayed.
pub(crate) type Rect = [f64; 4];

/// Where the stamp goes by itself on a page that shows `page`.
fn stamp_rect(page: Rect) -> Rect {
    // How much of an edge of `len` is margin, and how much is stamp.
    let fit = |len: f64, want: f64| {
        let inset = STAMP_INSET.min(len / 4.0);
        (inset, want.min(len - 2.0 * inset))
    };
    let (dx, w) = fit(page[2] - page[0], STAMP_SIZE.0);
    let (dy, h) = fit(page[3] - page[1], STAMP_SIZE.1);
    let (right, bottom) = (page[2] - dx, page[1] + dy);
    [right - w, bottom, right, bottom + h]
}

/// Where the stamp is on a displayed page of `w` by `h` points, measured from
/// its top left: around `centre` (fractions of the page) but wholly on the
/// page, or in the bottom right corner.
pub(crate) fn stamp_outline((w, h): (f64, f64), centre: Option<(f64, f64)>) -> Rect {
    let [left, bottom, right, top] = stamp_rect([0.0, 0.0, w, h]);
    let (sw, sh) = (right - left, top - bottom);
    let (left, top) = match centre {
        None => (left, h - top),
        Some((x, y)) => (
            (x * w - sw / 2.0).clamp(0.0, w - sw),
            (y * h - sh / 2.0).clamp(0.0, h - sh),
        ),
    };
    [left, top, left + sw, top + sh]
}

/// Takes a rectangle between a page's own space and its displayed one, for a
/// page turned clockwise by `rotate` degrees. The first is measured up from
/// the bottom left, the second down from the top left; `(w, h)` is the page's
/// size in the space `r` is in. The same swap serves both ways.
fn turned([x0, y0, x1, y1]: Rect, (w, h): (f64, f64), rotate: u32) -> Rect {
    match rotate {
        90 => [y0, x0, y1, x1],
        180 => [w - x1, y0, w - x0, y1],
        270 => [h - y1, w - x1, h - y0, w - x0],
        _ => [x0, h - y1, x1, h - y0],
    }
}

/// Where a stamp without a place shows up on the last page of `pdf` as
/// displayed, for a preview of it. `None` for a PDF that cannot be read.
pub(crate) fn usual_outline(pdf: &[u8]) -> Option<Rect> {
    let (_, xref, trailer, _) = read_xref::<()>(pdf).ok()?;
    let (root, _) = ref_after(trailer, b"/Root")?;
    let catalog = object_body::<()>(pdf, &xref, root).ok()?;
    let (pages, _) = ref_after(&catalog, b"/Pages")?;
    let (_, body, mut path) = outer_page::<()>(pdf, &xref, pages, true).ok()?;
    path.insert(0, body);
    let shown = visible_box(pdf, &xref, &path)?;
    let [x0, y0, x1, y1] = stamp_rect(shown);
    let on_page = [x0 - shown[0], y0 - shown[1], x1 - shown[0], y1 - shown[1]];
    let size = (shown[2] - shown[0], shown[3] - shown[1]);
    let outline = turned(on_page, size, rotation(pdf, &xref, &path));
    // The edges of the page may be too far apart to measure.
    (size.0.is_finite() && size.1.is_finite()).then_some(outline)
}

/// How far readers turn a page clockwise: 0, 90, 180 or 270 degrees. `path`
/// is as for [`visible_box`].
fn rotation(pdf: &[u8], xref: &Xref, path: &[Vec<u8>]) -> u32 {
    let degrees = || {
        let (node, at) = path
            .iter()
            .find_map(|n| Some((n, find_key(n, b"/Rotate")?)))?;
        match ref_at(node, at) {
            Some((num, _)) => number_at(&object_body::<()>(pdf, xref, num).ok()?, &mut 0),
            None => number_at(node, &mut { at }),
        }
    };
    match degrees().unwrap_or(0.0).rem_euclid(360.0) {
        90.0 => 90,
        180.0 => 180,
        270.0 => 270,
        _ => 0,
    }
}

/// The part of a page readers show: its `/MediaBox`, cut to its `/CropBox`
/// when it has one. `path` holds the page and then its ancestors, nearest
/// first, which it inherits both from.
fn visible_box(pdf: &[u8], xref: &Xref, path: &[Vec<u8>]) -> Option<Rect> {
    let inherited = |key: &[u8]| {
        let (node, at) = path.iter().find_map(|n| Some((n, find_key(n, key)?)))?;
        match ref_at(node, at) {
            Some((num, _)) => rect_at(&object_body::<()>(pdf, xref, num).ok()?, 0),
            None => rect_at(node, at),
        }
    };
    let media = inherited(b"/MediaBox")?;
    let cut = inherited(b"/CropBox").map(|crop| {
        [
            media[0].max(crop[0]),
            media[1].max(crop[1]),
            media[2].min(crop[2]),
            media[3].min(crop[3]),
        ]
    });
    let has_area = |r: &Rect| r[0] < r[2] && r[1] < r[3];
    Some(cut.filter(has_area).unwrap_or(media)).filter(has_area)
}

/// The rectangle at `p`: an array of four numbers, any two opposite corners.
fn rect_at(d: &[u8], p: usize) -> Option<Rect> {
    let mut p = skip_ws(d, p);
    if d.get(p) != Some(&b'[') {
        return None;
    }
    p += 1;
    let mut v = [0.0; 4];
    for n in &mut v {
        *n = number_at(d, &mut p)?;
    }
    let [a, b, c, e] = v;
    (d.get(skip_ws(d, p)) == Some(&b']')).then_some([a.min(c), b.min(e), a.max(c), b.max(e)])
}

/// The number at `p`, which moves past it.
fn number_at(d: &[u8], p: &mut usize) -> Option<f64> {
    let s = skip_ws(d, *p);
    let len = d[s..]
        .iter()
        .take_while(|b| b.is_ascii_digit() || b"+-.".contains(b))
        .count();
    *p = s + len;
    let text = std::str::from_utf8(&d[s..*p]).ok()?;
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

/// `pdf` with an incremental update holding an invisible signature field.
/// `sign` gets the signed bytes (everything but the `/Contents` hex string)
/// and returns the detached DER signature.
pub(crate) fn sign_pdf<E>(
    pdf: &[u8],
    sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, PdfSignError<E>> {
    sign_pdf_named(pdf, None, None, sign)
}

/// [`sign_pdf`] that also records `name` as the signature's `/Name`, which
/// readers show as the signer, and draws `stamp` where it says. Without a
/// stamp the signature field is invisible and sits on the first page.
pub(crate) fn sign_pdf_named<E>(
    pdf: &[u8],
    name: Option<&str>,
    stamp: Option<&VisibleStamp>,
    sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, PdfSignError<E>> {
    use PdfSignError::*;

    let (xref_at, xref, trailer, stream_xref) = read_xref(pdf)?;
    let size = int_after(trailer, b"/Size").ok_or(Unparseable("no /Size"))? as u32;
    let (root, root_gen) = ref_after(trailer, b"/Root").ok_or(Unparseable("no /Root"))?;

    let catalog = object_body(pdf, &xref, root)?;
    let (pages, _) = ref_after(&catalog, b"/Pages").ok_or(Unparseable("no /Pages"))?;

    let place = stamp.and_then(|s| s.place);
    let (page, page_body, mut path) = match place {
        None => outer_page(pdf, &xref, pages, stamp.is_some())?,
        Some(at) if !(at.x.is_finite() && at.y.is_finite()) => return Err(NoSuchPlace),
        Some(at) => {
            let (mut before, mut path) = (at.page, Vec::new());
            let seen = &mut HashSet::new();
            let (page, body) = nth_page(pdf, &xref, pages, &mut before, &mut path, seen)?
                .ok_or(NoSuchPlace)?;
            (page, body, path)
        }
    };
    let page_gen = match xref.get(&page) {
        Some(XrefEntry::Direct { gen, .. }) => *gen,
        _ => 0,
    };

    let sig_num = size;
    let widget_num = size + 1;
    let form_num = size + 2;
    let mut next_num = size + 2;
    let mut look = "/Rect [0 0 0 0] /F 132".to_string();
    let mut form = None;
    if let Some(stamp) = stamp {
        path.insert(0, page_body.clone());
        let shown = visible_box(pdf, &xref, &path).ok_or(Unparseable("page /MediaBox"))?;
        let rotate = place.map_or(0, |_| rotation(pdf, &xref, &path));
        let ([x0, y0, x1, y1], (w, h)) = match place {
            None => {
                let r = stamp_rect(shown);
                (r, (r[2] - r[0], r[3] - r[1]))
            }
            Some(at) => {
                let (mut w, mut h) = (shown[2] - shown[0], shown[3] - shown[1]);
                if matches!(rotate, 90 | 270) {
                    (w, h) = (h, w);
                }
                if !(w.is_finite() && h.is_finite()) {
                    return Err(Unparseable("page /MediaBox"));
                }
                let seen = stamp_outline((w, h), Some((at.x, at.y)));
                let [l, b, r, t] = turned(seen, (w, h), rotate);
                let on_page = [l + shown[0], b + shown[1], r + shown[0], t + shown[1]];
                (on_page, (seen[2] - seen[0], seen[3] - seen[1]))
            }
        };
        look = format!("/Rect [{x0:.2} {y0:.2} {x1:.2} {y1:.2}] /F 4 /AP << /N {form_num} 0 R >>");
        form = Some(stamp.form(w, h, rotate));
        next_num += 1;
    }
    let mut edit = Edit {
        pdf,
        xref: &xref,
        taken: vec![root, page],
        rewrites: Vec::new(),
    };
    let widget_ref = format!("{widget_num} 0 R");
    let field_name = format!("Signature{}", next_signature_number(pdf));
    let new_catalog = match find_key(&catalog, b"/AcroForm") {
        None => with_entry(
            &catalog,
            format!("/AcroForm << /Fields [{widget_ref}] /SigFlags 3 >>").as_bytes(),
        )
        .ok_or(Unparseable("catalog is not a dictionary"))?,
        Some(k) => edit
            .acroform(&catalog, k, &widget_ref)
            .ok_or(AcroFormExists)?,
    };
    let new_page = match find_key(&page_body, b"/Annots") {
        None => with_entry(&page_body, format!("/Annots [{widget_ref}]").as_bytes())
            .ok_or(Unparseable("page /Annots"))?,
        Some(k) => edit
            .push_to_array(&page_body, k, &widget_ref)
            .ok_or(Unparseable("page /Annots"))?,
    };
    let rewrites = edit.rewrites;

    let mut out = pdf.to_vec();
    if out.last() != Some(&b'\n') {
        out.push(b'\n');
    }
    let mut offsets: Vec<(u32, u16, usize)> = Vec::new();

    let sig_off = out.len();
    offsets.push((sig_num, 0, sig_off));
    out.extend_from_slice(
        format!(
            "{sig_num} 0 obj\n<< /Type /Sig /Filter /Adobe.PPKLite \
             /SubFilter /ETSI.CAdES.detached /M ({}) {}\
             /ByteRange [0 0000000000 0000000000 0000000000] /Contents <",
            chrono::Utc::now().format("D:%Y%m%d%H%M%SZ"),
            name.map(|n| format!("/Name {} ", pdf_literal(n)))
                .unwrap_or_default()
        )
        .as_bytes(),
    );
    let lt = out.len() - 1;
    out.extend(std::iter::repeat_n(b'0', SIG_BYTES * 2));
    out.push(b'>');
    let gt_after = out.len();
    out.extend_from_slice(b" >>\nendobj\n");

    offsets.push((widget_num, 0, out.len()));
    out.extend_from_slice(
        format!(
            "{widget_num} 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Sig \
             /T ({field_name}) {look} /P {page} {page_gen} R \
             /V {sig_num} 0 R >>\nendobj\n"
        )
        .as_bytes(),
    );

    if let Some(form) = form {
        offsets.push((form_num, 0, out.len()));
        out.extend_from_slice(format!("{form_num} 0 obj\n{form}\nendobj\n").as_bytes());
    }

    offsets.push((root, root_gen, out.len()));
    out.extend_from_slice(format!("{root} {root_gen} obj\n").as_bytes());
    out.extend_from_slice(&new_catalog);
    out.extend_from_slice(b"\nendobj\n");

    offsets.push((page, page_gen, out.len()));
    out.extend_from_slice(format!("{page} {page_gen} obj\n").as_bytes());
    out.extend_from_slice(&new_page);
    out.extend_from_slice(b"\nendobj\n");

    for (n, g, body) in &rewrites {
        offsets.push((*n, *g, out.len()));
        out.extend_from_slice(format!("{n} {g} obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }

    let new_xref = out.len();
    offsets.sort_unstable();
    if stream_xref {
        let xref_num = next_num;
        let mut data = Vec::new();
        let mut index = String::new();
        let all = offsets.iter().copied().chain([(xref_num, 0, new_xref)]);
        for (n, g, off) in all {
            let off = u32::try_from(off).map_err(|_| Unparseable("file too large"))?;
            data.push(1);
            data.extend_from_slice(&off.to_be_bytes());
            data.extend_from_slice(&g.to_be_bytes());
            index.push_str(&format!("{n} 1 "));
        }
        out.extend_from_slice(
            format!(
                "{xref_num} 0 obj\n<< /Type /XRef /Size {} /W [1 4 2] /Index [{}] \
                 /Root {root} {root_gen} R /Prev {xref_at} /Length {} >>\nstream\n",
                xref_num + 1,
                index.trim_end(),
                data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&data);
        out.extend_from_slice(
            format!("\nendstream\nendobj\nstartxref\n{new_xref}\n%%EOF\n").as_bytes(),
        );
    } else {
        out.extend_from_slice(b"xref\n");
        for (n, g, off) in &offsets {
            out.extend_from_slice(format!("{n} 1\n{off:010} {g:05} n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root {root} {root_gen} R /Prev {xref_at} >>\n\
                 startxref\n{new_xref}\n%%EOF\n",
                next_num
            )
            .as_bytes(),
        );
    }

    // /ByteRange: the whole file but the hex string with its brackets.
    let br = format!("[0 {lt:010} {gt_after:010} {:010}]", out.len() - gt_after);
    let at = find(&out[sig_off..], b"[0 0000000000 0000000000 0000000000]")
        .map(|i| i + sig_off)
        .ok_or(Unparseable("placeholder lost"))?;
    out[at..at + br.len()].copy_from_slice(br.as_bytes());

    let mut signed = out[..lt].to_vec();
    signed.extend_from_slice(&out[gt_after..]);
    let der = sign(&signed).map_err(Sign)?;
    if der.len() > SIG_BYTES {
        return Err(SignatureTooLarge {
            len: der.len(),
            max: SIG_BYTES,
        });
    }
    let hex: String = der.iter().map(|b| format!("{b:02x}")).collect();
    out[lt + 1..lt + 1 + hex.len()].copy_from_slice(hex.as_bytes());
    Ok(out)
}

/// The number and body of a page, and the bodies of the nodes above it,
/// nearest first.
type PageAt = (u32, Vec<u8>, Vec<Vec<u8>>);

/// The first page of the tree at `pages`, or the `last` one.
fn outer_page<E>(
    pdf: &[u8],
    xref: &Xref,
    pages: u32,
    last: bool,
) -> Result<PageAt, PdfSignError<E>> {
    use PdfSignError::*;
    let mut page = pages;
    let mut path: Vec<Vec<u8>> = Vec::new();
    loop {
        let body = object_body(pdf, xref, page)?;
        if name_after(&body, b"/Type") == Some(&b"Page"[..]) {
            return Ok((page, body, path));
        }
        let kids = find_key(&body, b"/Kids").ok_or(Unparseable("page tree without /Kids"))?;
        let mut q = skip_ws(&body, kids);
        if path.len() >= 32 || body.get(q) != Some(&b'[') {
            return Err(Unparseable("page tree"));
        }
        q += 1;
        page = read_ref(&body, &mut q).ok_or(Unparseable("empty /Kids"))?.0;
        while let (true, Some((kid, _))) = (last, read_ref(&body, &mut q)) {
            page = kid;
        }
        path.insert(0, body);
    }
}

/// The page under `node` that has `before` pages ahead of it, in reading
/// order, with the nodes above it added to `path`. `None`, with the pages
/// under `node` taken off `before`, when there are not that many. `seen` are
/// the nodes gone through, so that a tree that loops is an error.
fn nth_page<E>(
    pdf: &[u8],
    xref: &Xref,
    node: u32,
    before: &mut usize,
    path: &mut Vec<Vec<u8>>,
    seen: &mut HashSet<u32>,
) -> Result<Option<(u32, Vec<u8>)>, PdfSignError<E>> {
    use PdfSignError::*;
    let body = object_body(pdf, xref, node)?;
    if find_key(&body, b"/Type").is_some_and(|p| name_at(&body, p) == Some(&b"Page"[..])) {
        if *before == 0 {
            return Ok(Some((node, body)));
        }
        *before -= 1;
        return Ok(None);
    }
    let kids = find_key(&body, b"/Kids").ok_or(Unparseable("page tree without /Kids"))?;
    let mut q = skip_ws(&body, kids);
    if path.len() >= 32 || !seen.insert(node) || body.get(q) != Some(&b'[') {
        return Err(Unparseable("page tree"));
    }
    q += 1;
    path.insert(0, body.clone());
    while body.get(skip_ws(&body, q)) != Some(&b']') {
        // Anything else in here would make the count of pages a guess.
        let (kid, _) = read_ref(&body, &mut q).ok_or(Unparseable("page tree"))?;
        if let Some(found) = nth_page(pdf, xref, kid, before, path, seen)? {
            return Ok(Some(found));
        }
    }
    path.remove(0);
    Ok(None)
}

/// Where the newest cross-reference section is, and [`read_xref_chain`] from
/// there.
fn read_xref<E>(pdf: &[u8]) -> Result<(usize, Xref, &[u8], bool), PdfSignError<E>> {
    use PdfSignError::*;
    let start = rfind(pdf, b"startxref").ok_or(Unparseable("no startxref"))?;
    let mut p = start + b"startxref".len();
    let at = read_uint(pdf, &mut p).ok_or(Unparseable("bad startxref"))? as usize;
    let (xref, trailer, stream_xref) = read_xref_chain(pdf, at)?;
    Ok((at, xref, trailer, stream_xref))
}

/// Where the cross-reference says an object lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XrefEntry {
    Free,
    Direct { off: usize, gen: u16 },
    /// Inside object stream `stm`, at index `idx`.
    Compressed { stm: u32, idx: u32 },
}

type Xref = HashMap<u32, XrefEntry>;

/// The merged cross-reference sections (newest wins), the newest trailer
/// (or cross-reference stream dictionary), and whether the newest section
/// is a cross-reference stream.
fn read_xref_chain<E>(pdf: &[u8], first: usize) -> Result<(Xref, &[u8], bool), PdfSignError<E>> {
    use PdfSignError::*;
    let mut xref = Xref::new();
    let mut newest: Option<&[u8]> = None;
    let mut newest_is_stream = false;
    let mut at = first;
    for _ in 0..64 {
        if at >= pdf.len() {
            return Err(Unparseable("xref offset past the end"));
        }
        let mut p = skip_ws(pdf, at);
        if !pdf[p..].starts_with(b"xref") {
            let dict = read_xref_stream(pdf, p, &mut xref)?;
            if newest.is_none() {
                newest = Some(dict);
                newest_is_stream = true;
            }
            match int_after(dict, b"/Prev") {
                Some(prev) => {
                    at = prev as usize;
                    continue;
                }
                None => return Ok((xref, newest.unwrap_or(dict), newest_is_stream)),
            }
        }
        p += 4;
        loop {
            p = skip_ws(pdf, p);
            if pdf[p..].starts_with(b"trailer") {
                p += 7;
                break;
            }
            let first_obj = read_uint(pdf, &mut p).ok_or(Unparseable("xref subsection"))?;
            let count = read_uint(pdf, &mut p).ok_or(Unparseable("xref subsection"))?;
            for i in 0..count {
                let off = read_uint(pdf, &mut p).ok_or(Unparseable("xref entry"))?;
                let gen = read_uint(pdf, &mut p).ok_or(Unparseable("xref entry"))?;
                p = skip_ws(pdf, p);
                let flag = *pdf.get(p).ok_or(Unparseable("xref entry"))?;
                p += 1;
                let entry = match flag {
                    b'n' => XrefEntry::Direct {
                        off: off as usize,
                        gen: gen as u16,
                    },
                    b'f' => XrefEntry::Free,
                    _ => return Err(Unparseable("xref entry flag")),
                };
                xref.entry((first_obj + i) as u32).or_insert(entry);
            }
        }
        p = skip_ws(pdf, p);
        if !pdf[p..].starts_with(b"<<") {
            return Err(Unparseable("trailer"));
        }
        let end = object_end(pdf, p).ok_or(Unparseable("trailer"))?;
        let dict = &pdf[p..end];
        if find_key(dict, b"/Encrypt").is_some() {
            return Err(Encrypted);
        }
        if find_key(dict, b"/XRefStm").is_some() {
            return Err(XrefStream);
        }
        newest.get_or_insert(dict);
        match int_after(dict, b"/Prev") {
            Some(prev) => at = prev as usize,
            None => {
                return newest
                    .map(|t| (xref, t, newest_is_stream))
                    .ok_or(Unparseable("no trailer"));
            }
        }
    }
    Err(Unparseable("xref chain too long"))
}

/// Reads the cross-reference stream object at `p` into `xref` (entries
/// already present win) and gives its dictionary.
fn read_xref_stream<'a, E>(
    pdf: &'a [u8],
    mut p: usize,
    xref: &mut Xref,
) -> Result<&'a [u8], PdfSignError<E>> {
    use PdfSignError::*;
    read_uint(pdf, &mut p).ok_or(Unparseable("no xref table"))?;
    read_uint(pdf, &mut p).ok_or(Unparseable("no xref table"))?;
    p = skip_ws(pdf, p);
    if !pdf[p..].starts_with(b"obj") {
        return Err(Unparseable("no xref table"));
    }
    p = skip_ws(pdf, p + 3);
    if !pdf[p..].starts_with(b"<<") {
        return Err(Unparseable("xref stream"));
    }
    let end = object_end(pdf, p).ok_or(Unparseable("xref stream"))?;
    let dict = &pdf[p..end];
    if find_key(dict, b"/Encrypt").is_some() {
        return Err(Encrypted);
    }
    if name_after(dict, b"/Type") != Some(&b"XRef"[..]) {
        return Err(Unparseable("not an xref stream"));
    }
    let mut s = skip_ws(pdf, end);
    if !pdf[s..].starts_with(b"stream") {
        return Err(Unparseable("xref stream"));
    }
    s += 6;
    if pdf.get(s) == Some(&b'\r') {
        s += 1;
    }
    if pdf.get(s) != Some(&b'\n') {
        return Err(Unparseable("xref stream"));
    }
    s += 1;
    let len = int_after(dict, b"/Length").ok_or(Unparseable("xref stream /Length"))? as usize;
    let raw = pdf
        .get(s..s.checked_add(len).ok_or(Unparseable("xref stream"))?)
        .ok_or(Unparseable("xref stream"))?;

    let mut data = match find_key(dict, b"/Filter") {
        None => raw.to_vec(),
        Some(_) => {
            if find(dict, b"/FlateDecode").is_none() {
                return Err(XrefStream);
            }
            use std::io::Read;
            let mut v = Vec::new();
            flate2::read::ZlibDecoder::new(raw)
                .take(64 << 20)
                .read_to_end(&mut v)
                .map_err(|_| Unparseable("xref stream inflate"))?;
            v
        }
    };
    let predictor = decode_parm(dict, b"/Predictor").unwrap_or(1);
    if predictor >= 10 {
        let columns = decode_parm(dict, b"/Columns").unwrap_or(1) as usize;
        data = png_unpredict(&data, columns).ok_or(Unparseable("xref stream predictor"))?;
    } else if predictor != 1 {
        return Err(XrefStream);
    }

    let w = int_array_after(dict, b"/W").ok_or(Unparseable("xref stream /W"))?;
    if w.len() != 3 || w.iter().any(|&n| n > 8) {
        return Err(Unparseable("xref stream /W"));
    }
    let w: Vec<usize> = w.into_iter().map(|n| n as usize).collect();
    let row = w[0] + w[1] + w[2];
    if row == 0 {
        return Err(Unparseable("xref stream /W"));
    }
    let size = int_after(dict, b"/Size").ok_or(Unparseable("no /Size"))?;
    let index = int_array_after(dict, b"/Index").unwrap_or_else(|| vec![0, size]);
    if !index.len().is_multiple_of(2) {
        return Err(Unparseable("xref stream /Index"));
    }
    let field = |r: &[u8], from: usize, n: usize| -> u64 {
        r[from..from + n].iter().fold(0, |a, &b| a << 8 | b as u64)
    };
    let mut rows = data.chunks_exact(row);
    for pair in index.chunks(2) {
        for i in 0..pair[1] {
            let r = rows.next().ok_or(Unparseable("xref stream too short"))?;
            let kind = if w[0] == 0 { 1 } else { field(r, 0, w[0]) };
            let entry = match kind {
                1 => XrefEntry::Direct {
                    off: field(r, w[0], w[1]) as usize,
                    gen: field(r, w[0] + w[1], w[2]) as u16,
                },
                2 => XrefEntry::Compressed {
                    stm: field(r, w[0], w[1]) as u32,
                    idx: field(r, w[0] + w[1], w[2]) as u32,
                },
                _ => XrefEntry::Free,
            };
            xref.entry((pair[0] + i) as u32).or_insert(entry);
        }
    }
    Ok(dict)
}

/// Undoes the PNG row predictors (`/Predictor` 10..=15) of `columns` bytes.
fn png_unpredict(data: &[u8], columns: usize) -> Option<Vec<u8>> {
    if columns == 0 {
        return None;
    }
    let mut out: Vec<u8> = Vec::with_capacity(data.len());
    let mut prev = vec![0u8; columns];
    for row in data.chunks_exact(columns + 1) {
        let mut cur = row[1..].to_vec();
        for i in 0..columns {
            let left = if i > 0 { cur[i - 1] } else { 0 };
            let up = prev[i];
            let up_left = if i > 0 { prev[i - 1] } else { 0 };
            let add = match row[0] {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((left as u16 + up as u16) / 2) as u8,
                4 => {
                    let (a, b, c) = (left as i32, up as i32, up_left as i32);
                    let pp = a + b - c;
                    let (pa, pb, pc) = ((pp - a).abs(), (pp - b).abs(), (pp - c).abs());
                    if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        up_left
                    }
                }
                _ => return None,
            };
            cur[i] = cur[i].wrapping_add(add);
        }
        out.extend_from_slice(&cur);
        prev = cur;
    }
    Some(out)
}

/// The integers of the array after `key`.
fn int_array_after(d: &[u8], key: &[u8]) -> Option<Vec<u64>> {
    let mut p = skip_ws(d, find_key(d, key)?);
    if d.get(p) != Some(&b'[') {
        return None;
    }
    p += 1;
    let mut v = Vec::new();
    loop {
        p = skip_ws(d, p);
        if d.get(p) == Some(&b']') {
            return Some(v);
        }
        v.push(read_uint(d, &mut p)?);
    }
}

/// The text between `N G obj` and `endobj` of object `num`, or inside its
/// object stream when the cross-reference says it is compressed there.
fn object_body<E>(pdf: &[u8], xref: &Xref, num: u32) -> Result<Vec<u8>, PdfSignError<E>> {
    use PdfSignError::*;
    match xref.get(&num).copied() {
        Some(XrefEntry::Direct { off, gen }) => {
            let head = format!("{num} {gen} obj");
            if !pdf
                .get(off..)
                .is_some_and(|r| r.starts_with(head.as_bytes()))
            {
                return Err(Unparseable("xref offset misses its object"));
            }
            let from = off + head.len();
            let mut end = skip_ws(pdf, from);
            while !pdf[end..].starts_with(b"endobj") {
                end = skip_ws(pdf, token_end(pdf, end).ok_or(Unparseable("no endobj"))?);
            }
            Ok(trim(&pdf[from..end]).to_vec())
        }
        Some(XrefEntry::Compressed { stm, idx }) => read_compressed(pdf, xref, num, stm, idx),
        Some(XrefEntry::Free) | None => Err(Unparseable("object missing from xref")),
    }
}

/// The body of compressed object `num`, from object stream `stm` at index `idx`.
fn read_compressed<E>(
    pdf: &[u8],
    xref: &Xref,
    num: u32,
    stm: u32,
    idx: u32,
) -> Result<Vec<u8>, PdfSignError<E>> {
    use PdfSignError::*;
    let (off, gen) = match xref.get(&stm) {
        Some(XrefEntry::Direct { off, gen }) => (*off, *gen),
        _ => return Err(Unparseable("object stream missing")),
    };
    let head = format!("{stm} {gen} obj");
    if !pdf
        .get(off..)
        .is_some_and(|r| r.starts_with(head.as_bytes()))
    {
        return Err(Unparseable("xref offset misses its object"));
    }
    let from = off + head.len();
    let end = find(&pdf[from..], b"endobj").ok_or(Unparseable("no endobj"))?;
    let obj = &pdf[from..from + end];
    let start = skip_ws(obj, 0);
    if !obj[start..].starts_with(b"<<") {
        return Err(Unparseable("object stream"));
    }
    let dend = object_end(obj, start).ok_or(Unparseable("object stream"))?;
    let dict = &obj[start..dend];
    if name_after(dict, b"/Type") != Some(&b"ObjStm"[..]) {
        return Err(Unparseable("not an object stream"));
    }
    let n = int_after(dict, b"/N").ok_or(Unparseable("object stream /N"))? as usize;
    let first = int_after(dict, b"/First").ok_or(Unparseable("object stream /First"))? as usize;
    let len = int_after(dict, b"/Length").ok_or(Unparseable("object stream /Length"))? as usize;
    let mut s = skip_ws(obj, dend);
    if !obj[s..].starts_with(b"stream") {
        return Err(Unparseable("object stream"));
    }
    s += 6;
    if obj.get(s) == Some(&b'\r') {
        s += 1;
    }
    if obj.get(s) != Some(&b'\n') {
        return Err(Unparseable("object stream"));
    }
    s += 1;
    let raw = obj
        .get(s..s.checked_add(len).ok_or(Unparseable("object stream"))?)
        .ok_or(Unparseable("object stream"))?;

    let mut data = match find_key(dict, b"/Filter") {
        None => raw.to_vec(),
        Some(_) => {
            if find(dict, b"/FlateDecode").is_none() {
                return Err(Unparseable("object stream filter"));
            }
            use std::io::Read;
            let mut v = Vec::new();
            flate2::read::ZlibDecoder::new(raw)
                .take(64 << 20)
                .read_to_end(&mut v)
                .map_err(|_| Unparseable("object stream inflate"))?;
            v
        }
    };
    let predictor = decode_parm(dict, b"/Predictor").unwrap_or(1);
    if predictor >= 10 {
        let columns = decode_parm(dict, b"/Columns").unwrap_or(1) as usize;
        data = png_unpredict(&data, columns).ok_or(Unparseable("object stream predictor"))?;
    } else if predictor != 1 {
        return Err(Unparseable("object stream predictor"));
    }

    if n == 0 || first > data.len() {
        return Err(Unparseable("object stream header"));
    }
    let mut p = 0;
    let mut entries = Vec::new();
    for _ in 0..n {
        let m = read_uint(&data, &mut p).ok_or(Unparseable("object stream header"))? as u32;
        let o = read_uint(&data, &mut p).ok_or(Unparseable("object stream header"))? as usize;
        entries.push((m, o));
    }
    // The index names the slot; fall back to the number when a writer disagrees.
    let off_in_stream = if (idx as usize) < entries.len() && entries[idx as usize].0 == num {
        entries[idx as usize].1
    } else {
        entries
            .iter()
            .find(|&&(m, _)| m == num)
            .map(|&(_, o)| o)
            .ok_or(Unparseable("object not in its stream"))?
    };
    let mut offs: Vec<usize> = entries.iter().map(|&(_, o)| o).collect();
    offs.sort_unstable();
    let pos = offs
        .iter()
        .position(|&o| o == off_in_stream)
        .ok_or(Unparseable("object stream header"))?;
    let start = first
        .checked_add(off_in_stream)
        .ok_or(Unparseable("object stream"))?;
    let end = match offs.get(pos + 1) {
        Some(&next) => first.checked_add(next).ok_or(Unparseable("object stream"))?,
        None => data.len(),
    };
    if start >= end || end > data.len() {
        return Err(Unparseable("object stream"));
    }
    Ok(trim(&data[start..end]).to_vec())
}

/// `dict` with `entry` added before its closing `>>`.
fn with_entry(dict: &[u8], entry: &[u8]) -> Option<Vec<u8>> {
    if !dict.starts_with(b"<<") {
        return None;
    }
    let close = object_end(dict, 0)? - 2;
    Some([&added_to(&dict[..close], entry), &b" "[..], &dict[close..]].concat())
}

/// `inside`, an array or dictionary up to its closing bracket, with `entry`
/// added: on a line of its own if a comment could swallow it.
fn added_to(inside: &[u8], entry: &[u8]) -> Vec<u8> {
    let mut v = inside.to_vec();
    while v.last().is_some_and(|&b| is_ws(b)) {
        v.pop();
    }
    v.push(if v.contains(&b'%') { b'\n' } else { b' ' });
    v.extend_from_slice(entry);
    v
}

/// Objects the update rewrites besides the signature, widget, catalog and
/// page: an indirect `/AcroForm`, `/Fields` or `/Annots` that gains the widget.
struct Edit<'a> {
    pdf: &'a [u8],
    xref: &'a Xref,
    /// Object numbers already rewritten; none is rewritten twice.
    taken: Vec<u32>,
    rewrites: Vec<(u32, u16, Vec<u8>)>,
}

impl Edit<'_> {
    /// The body and generation of object `num`, which is then marked as
    /// rewritten. `None` when it was already or cannot be read.
    fn take(&mut self, num: u32) -> Option<(Vec<u8>, u16)> {
        if self.taken.contains(&num) {
            return None;
        }
        let body = object_body::<()>(self.pdf, self.xref, num).ok()?;
        self.taken.push(num);
        let gen = match self.xref.get(&num) {
            Some(XrefEntry::Direct { gen, .. }) => *gen,
            _ => 0,
        };
        Some((body, gen))
    }

    /// `d` with `entry` added to the array that follows the key ending at
    /// `key_end`. An inline array is edited in `d`. An indirect one is read,
    /// extended and queued as a rewrite, and `d` comes back unchanged.
    fn push_to_array(&mut self, d: &[u8], key_end: usize, entry: &str) -> Option<Vec<u8>> {
        let open = skip_ws(d, key_end);
        if d.get(open) == Some(&b'[') {
            let close = object_end(d, open)? - 1;
            return Some([&added_to(&d[..close], entry.as_bytes()), &d[close..]].concat());
        }
        let (num, _) = ref_at(d, open)?;
        let (body, gen) = self.take(num)?;
        if !body.starts_with(b"[") {
            return None;
        }
        let close = object_end(&body, 0)? - 1;
        let v = [&added_to(&body[..close], entry.as_bytes()), &body[close..]].concat();
        self.rewrites.push((num, gen, v));
        Some(d.to_vec())
    }

    /// `catalog` with its `/AcroForm` (whose value follows `key_end`)
    /// extended by `widget`. An indirect form is queued as a rewrite and the
    /// catalog comes back unchanged. `None` for a form that is not a
    /// dictionary or cannot be read.
    fn acroform(&mut self, catalog: &[u8], key_end: usize, widget: &str) -> Option<Vec<u8>> {
        let start = skip_ws(catalog, key_end);
        if catalog[start..].starts_with(b"<<") {
            let end = object_end(catalog, start)?;
            let form = self.extend_form(&catalog[start..end], widget)?;
            let mut out = catalog[..start].to_vec();
            out.extend_from_slice(&form);
            out.extend_from_slice(&catalog[end..]);
            return Some(out);
        }
        let (num, _) = ref_at(catalog, start)?;
        let (body, gen) = self.take(num)?;
        if !body.starts_with(b"<<") {
            return None;
        }
        let form = self.extend_form(&body, widget)?;
        self.rewrites.push((num, gen, form));
        Some(catalog.to_vec())
    }

    /// The form dictionary with `widget` in `/Fields` and bits 1 and 2 set
    /// in `/SigFlags`, so signatures already in the form keep their fields.
    fn extend_form(&mut self, form: &[u8], widget: &str) -> Option<Vec<u8>> {
        let mut form = match find_key(form, b"/Fields") {
            None => with_entry(form, format!("/Fields [{widget}]").as_bytes())?,
            Some(k) => self.push_to_array(form, k, widget)?,
        };
        form = match find_key(&form, b"/SigFlags") {
            None => with_entry(&form, b"/SigFlags 3")?,
            Some(k) => {
                if ref_at(&form, skip_ws(&form, k)).is_some() {
                    return None; // an indirect number: not rewritten here
                }
                let mut e = k;
                let flags = read_uint(&form, &mut e)? | 3;
                let mut v = form[..k].to_vec();
                v.extend_from_slice(format!(" {flags}").as_bytes());
                v.extend_from_slice(&form[e..]);
                v
            }
        };
        Some(form)
    }
}

fn is_ws(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delim(b: u8) -> bool {
    is_ws(b) || b"()<>[]{}/%".contains(&b)
}

/// The first index from `p` that is no whitespace and in no comment.
fn skip_ws(d: &[u8], mut p: usize) -> usize {
    let mut comment = false;
    while let Some(&b) = d.get(p) {
        comment = (comment || b == b'%') && !matches!(b, b'\r' | b'\n');
        if !(comment || is_ws(b)) {
            break;
        }
        p += 1;
    }
    p
}

fn trim(d: &[u8]) -> &[u8] {
    let s = skip_ws(d, 0);
    let mut e = d.len();
    while e > s && is_ws(d[e - 1]) {
        e -= 1;
    }
    &d[s..e]
}

fn read_uint(d: &[u8], p: &mut usize) -> Option<u64> {
    let s = skip_ws(d, *p);
    let mut e = s;
    while e < d.len() && d[e].is_ascii_digit() {
        e += 1;
    }
    if e == s {
        return None;
    }
    let v = std::str::from_utf8(&d[s..e]).ok()?.parse().ok()?;
    *p = e;
    Some(v)
}

fn ref_at(d: &[u8], mut p: usize) -> Option<(u32, u16)> {
    read_ref(d, &mut p)
}

/// The reference at `p`, which moves past it.
fn read_ref(d: &[u8], p: &mut usize) -> Option<(u32, u16)> {
    let mut q = *p;
    let n = read_uint(d, &mut q)?;
    let g = read_uint(d, &mut q)?;
    q = skip_ws(d, q);
    if d.get(q) != Some(&b'R') {
        return None;
    }
    *p = q + 1;
    Some((n as u32, g as u16))
}

/// The number for the next `/T (SignatureN)` field name, one past the
/// highest already in the file, so a countersigned PDF keeps unique names.
fn next_signature_number(pdf: &[u8]) -> u32 {
    const KEY: &[u8] = b"/T (Signature";
    let mut highest = 0;
    let mut from = 0;
    while let Some(i) = find(&pdf[from..], KEY) {
        let mut p = from + i + KEY.len();
        if let Some(n) = read_uint(pdf, &mut p) {
            highest = highest.max(n as u32);
        }
        from += i + KEY.len();
    }
    highest + 1
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn rfind(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).rposition(|w| w == n)
}

/// Index just after the token at `p`, which is no whitespace or comment: a
/// whole string, a name, a number, a keyword, or a bracket. `None` at the end
/// of `d`, and for a string that does not end.
fn token_end(d: &[u8], p: usize) -> Option<usize> {
    let rest = d.get(p..)?;
    let word = |from: usize| {
        let len = rest[from..].iter().take_while(|&&b| !is_delim(b)).count();
        p + from + len
    };
    match rest {
        [] => None,
        [b'<', b'<', ..] | [b'>', b'>', ..] => Some(p + 2),
        [b'<', ..] => Some(p + 1 + rest.iter().position(|&b| b == b'>')?),
        [b'(', ..] => {
            let mut depth = 0usize;
            let mut i = 0;
            loop {
                match *rest.get(i)? {
                    b'\\' => i += 1,
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                i += 1;
                if depth == 0 {
                    return Some(p + i);
                }
            }
        }
        [b'/', ..] => Some(word(1)),
        [b, ..] if is_delim(*b) => Some(p + 1),
        _ => Some(word(0)),
    }
}

/// Index just after the object at or after `p`: a token, or a dictionary or
/// array with all that is in it. `None` when there is none.
fn object_end(d: &[u8], p: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut p = skip_ws(d, p);
    loop {
        let end = token_end(d, p)?;
        match &d[p..end] {
            b"<<" | b"[" => depth += 1,
            b">>" | b"]" => depth = depth.checked_sub(1)?,
            _ => {}
        }
        if depth == 0 {
            return Some(end);
        }
        p = skip_ws(d, end);
    }
}

/// Index just after `key` in the dictionary `d` starts with: one of its own
/// keys, not one of a dictionary inside it, and not a value, a string or a
/// comment that looks like it.
fn find_key(d: &[u8], key: &[u8]) -> Option<usize> {
    let mut p = skip_ws(d, 0);
    if !d[p..].starts_with(b"<<") {
        return None;
    }
    p += 2;
    loop {
        p = skip_ws(d, p);
        let end = object_end(d, p)?;
        // What is no name is the rest of a value: the `0 R` of a reference.
        if d[p] == b'/' {
            if &d[p..end] == key {
                return Some(end);
            }
            p = object_end(d, end)?;
        } else {
            p = end;
        }
    }
}

/// The integer `key` of a stream's `/DecodeParms`, given for its one filter.
fn decode_parm(dict: &[u8], key: &[u8]) -> Option<u64> {
    let mut p = skip_ws(dict, find_key(dict, b"/DecodeParms")?);
    if dict.get(p) == Some(&b'[') {
        p += 1;
    }
    int_after(&dict[p..], key)
}

fn int_after(d: &[u8], key: &[u8]) -> Option<u64> {
    read_uint(d, &mut find_key(d, key)?)
}

fn ref_after(d: &[u8], key: &[u8]) -> Option<(u32, u16)> {
    ref_at(d, find_key(d, key)?)
}

/// The name that follows `key`, without its slash.
fn name_after<'a>(d: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    name_at(d, find_key(d, key)?)
}

/// The name at `p`, without its slash.
fn name_at(d: &[u8], p: usize) -> Option<&[u8]> {
    let p = skip_ws(d, p);
    if d.get(p) != Some(&b'/') {
        return None;
    }
    let s = p + 1;
    let e = d[s..]
        .iter()
        .position(|&b| is_delim(b))
        .map_or(d.len(), |i| s + i);
    Some(&d[s..e])
}

#[cfg(test)]
mod cert_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::smime::test_tools;
    use std::convert::Infallible;

    const FAKE_SIG: [u8; 5] = [0x30, 0x03, 0x01, 0x02, 0x03];

    #[test]
    fn named_signature_records_an_escaped_name() {
        let pdf = fixture("", "", "");
        let out = sign_pdf_named(&pdf, Some("a(b)\\c@x.example"), None, |_| {
            Ok::<_, Infallible>(FAKE_SIG.to_vec())
        })
        .unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("/Name (a\\(b\\)\\\\c@x.example) "), "{text}");
        assert!(out.starts_with(&pdf));
        let plain = sign_pdf(&pdf, |_| Ok::<_, Infallible>(FAKE_SIG.to_vec())).unwrap();
        assert!(!String::from_utf8_lossy(&plain).contains("/Name"));
    }

    /// A one-page PDF with a classic xref.
    fn fixture(catalog_extra: &str, trailer_extra: &str, page_extra: &str) -> Vec<u8> {
        super::fixture_for_tests(catalog_extra, trailer_extra, page_extra)
    }

    /// Like [`fixture`] with classic-xref objects 4, 5, ... from `extra`.
    fn fixture_with(catalog_extra: &str, page_extra: &str, extra: &[&str]) -> Vec<u8> {
        let mut bodies = vec![
            format!("<< /Type /Catalog /Pages 2 0 R {catalog_extra} >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] {page_extra} >>"),
        ];
        bodies.extend(extra.iter().map(|b| b.to_string()));
        classic_pdf(&bodies)
    }

    /// A classic-xref PDF of objects 1, 2, ... with these bodies; 1 is the
    /// catalog.
    fn classic_pdf<S: AsRef<str>>(bodies: &[S]) -> Vec<u8> {
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for body in bodies {
            let body = body.as_ref();
            offs.push(pdf.len());
            let n = offs.len();
            pdf.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref = pdf.len();
        let size = bodies.len() + 1;
        pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for o in offs {
            pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        );
        pdf
    }

    /// The text of object `n` as the newest xref entry points at it.
    fn newest_object(out: &[u8], n: u32) -> String {
        let sx = rfind(out, b"startxref").unwrap();
        let mut p = sx + 9;
        let at = read_uint(out, &mut p).unwrap() as usize;
        let end = at + find(&out[at..], b"trailer").unwrap();
        let toks: Vec<&str> = std::str::from_utf8(&out[at + 5..end])
            .unwrap()
            .split_whitespace()
            .collect();
        let e = toks
            .chunks(5)
            .find(|e| e[0] == n.to_string())
            .unwrap_or_else(|| panic!("object {n} not in the update"));
        let off: usize = e[2].parse().unwrap();
        let stop = off + find(&out[off..], b"endobj").unwrap();
        String::from_utf8_lossy(&out[off..stop]).to_string()
    }

    #[test]
    fn an_indirect_acroform_with_indirect_fields_is_rewritten() {
        // 4: the form, 5: its /Fields, 6: the page's /Annots.
        let pdf = fixture_with(
            "/AcroForm 4 0 R",
            "/Annots 6 0 R",
            &[
                "<< /Fields 5 0 R /NeedAppearances true /SigFlags 1 >>",
                "[ 2 0 R ]",
                "[ 3 0 R ]",
            ],
        );
        let out = signed(&pdf);
        assert!(out.starts_with(&pdf));
        // The catalog and page keep pointing at the same objects.
        let catalog = newest_object(&out, 1);
        assert!(catalog.contains("/AcroForm 4 0 R"), "{catalog}");
        assert!(!catalog.contains("/Fields"), "{catalog}");
        assert!(newest_object(&out, 3).contains("/Annots 6 0 R"));
        // The signature is object 7 (/Size was 7), the widget object 8.
        let form = newest_object(&out, 4);
        assert!(form.contains("/Fields 5 0 R"), "{form}");
        assert!(form.contains("/NeedAppearances true"), "{form}");
        assert!(form.contains("/SigFlags 3"), "{form}");
        assert!(newest_object(&out, 5).contains("[ 2 0 R 8 0 R]"));
        assert!(newest_object(&out, 6).contains("[ 3 0 R 8 0 R]"));
        assert!(String::from_utf8_lossy(&out).contains("/Size 9"));
    }

    #[test]
    fn an_indirect_acroform_with_inline_fields_is_rewritten() {
        let pdf = fixture_with(
            "/AcroForm 4 0 R",
            "",
            &["<< /Fields [2 0 R] >>"],
        );
        let out = signed(&pdf);
        let form = newest_object(&out, 4);
        assert!(form.contains("/Fields [2 0 R 6 0 R]"), "{form}");
        assert!(form.contains("/SigFlags 3"), "{form}");
        assert!(newest_object(&out, 1).contains("/AcroForm 4 0 R"));
    }

    #[test]
    fn an_unreadable_indirect_form_still_errors() {
        // Object 4 is an array, not a dictionary.
        assert_eq!(
            sign_pdf(&fixture_with("/AcroForm 4 0 R", "", &["[ 1 2 ]"]), fake),
            Err(PdfSignError::AcroFormExists)
        );
        // /Fields points at a dictionary.
        assert_eq!(
            sign_pdf(
                &fixture_with("/AcroForm 4 0 R", "", &["<< /Fields 5 0 R >>", "<< >>"]),
                fake
            ),
            Err(PdfSignError::AcroFormExists)
        );
        // /Annots is an indirect non-array.
        assert!(matches!(
            sign_pdf(&fixture_with("", "/Annots 4 0 R", &["<< >>"]), fake),
            Err(PdfSignError::Unparseable(_))
        ));
    }

    fn fake(_: &[u8]) -> Result<Vec<u8>, Infallible> {
        Ok(FAKE_SIG.to_vec())
    }

    fn signed(pdf: &[u8]) -> Vec<u8> {
        sign_pdf(pdf, fake).expect("signs")
    }

    /// The `/ByteRange` numbers of a signed file.
    fn byte_range(out: &[u8]) -> [usize; 4] {
        let at = find(out, b"/ByteRange [").unwrap() + b"/ByteRange [".len();
        let end = at + out[at..].iter().position(|&b| b == b']').unwrap();
        let v: Vec<usize> = std::str::from_utf8(&out[at..end])
            .unwrap()
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        v.try_into().unwrap()
    }

    #[test]
    fn a_second_signature_gets_its_own_field_name() {
        let once = signed(&fixture("", "", ""));
        let twice = signed(&once);
        let tail = String::from_utf8_lossy(&twice[once.len()..]).to_string();
        assert!(tail.contains("/T (Signature2)"), "{tail}");
        assert!(!tail.contains("/T (Signature1)"), "{tail}");
    }

    #[test]
    fn original_bytes_stay_a_prefix() {
        let pdf = fixture("", "", "");
        assert!(signed(&pdf).starts_with(&pdf));
    }

    #[test]
    fn byte_range_covers_all_but_the_contents_string() {
        let out = signed(&fixture("", "", ""));
        let [a, b, c, d] = byte_range(&out);
        assert_eq!(a, 0);
        assert_eq!(out[b], b'<');
        assert_eq!(out[c - 1], b'>');
        assert_eq!(c + d, out.len());
        let hex = std::str::from_utf8(&out[b + 1..c - 1]).unwrap();
        assert_eq!(hex.len(), SIG_BYTES * 2);
        assert!(hex.starts_with("3003010203"));
        assert!(hex[10..].bytes().all(|x| x == b'0'));
    }

    #[test]
    fn the_callback_gets_exactly_the_covered_bytes() {
        let mut seen = Vec::new();
        let out = sign_pdf(&fixture("", "", ""), |d| -> Result<_, Infallible> {
            seen = d.to_vec();
            Ok(FAKE_SIG.to_vec())
        })
        .unwrap();
        let [_, b, c, _] = byte_range(&out);
        let mut want = out[..b].to_vec();
        want.extend_from_slice(&out[c..]);
        assert_eq!(seen, want);
    }

    #[test]
    fn new_xref_offsets_point_at_their_objects() {
        let out = signed(&fixture("", "", ""));
        let sx = rfind(&out, b"startxref").unwrap();
        let mut p = sx + 9;
        let at = read_uint(&out, &mut p).unwrap() as usize;
        assert!(out[at..].starts_with(b"xref\n"));
        let end = at + find(&out[at..], b"trailer").unwrap();
        let toks: Vec<&str> = std::str::from_utf8(&out[at + 5..end])
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(toks.len(), 4 * 5);
        let mut seen = Vec::new();
        for e in toks.chunks(5) {
            let (n, off, gen) = (e[0], e[2].parse::<usize>().unwrap(), e[3]);
            assert_eq!(e[4], "n");
            let head = format!("{n} {} obj", gen.parse::<u16>().unwrap());
            assert!(out[off..].starts_with(head.as_bytes()), "{head} at {off}");
            seen.push(n.to_string());
        }
        assert_eq!(seen, ["1", "3", "4", "5"]);
        let trailer = std::str::from_utf8(&out[end..]).unwrap();
        assert!(trailer.contains("/Size 6"));
        assert!(trailer.contains("/Root 1 0 R"));
        assert!(trailer.contains("/Prev "));
    }

    #[test]
    fn catalog_and_page_gain_the_form_and_widget() {
        let out = String::from_utf8_lossy(&signed(&fixture("", "", ""))).to_string();
        assert!(out.contains("/AcroForm << /Fields [5 0 R] /SigFlags 3 >>"));
        assert!(out.contains("/Annots [5 0 R]"));
        assert!(out.contains("/P 3 0 R"));
        let out = String::from_utf8_lossy(&signed(&fixture("", "", "/Annots [9 0 R]"))).to_string();
        assert!(out.contains("/Annots [9 0 R 5 0 R]"));
    }

    #[test]
    fn an_inline_acroform_is_extended_not_replaced() {
        let form = "/AcroForm << /Fields [8 0 R] /NeedAppearances true /SigFlags 1 >>";
        let out = String::from_utf8_lossy(&signed(&fixture(form, "", ""))).to_string();
        assert!(
            out.contains("/AcroForm << /Fields [8 0 R 5 0 R] /NeedAppearances true /SigFlags 3 >>")
        );
        // No /Fields and no /SigFlags: both are added to the existing form.
        let out = String::from_utf8_lossy(&signed(&fixture("/AcroForm << /DA (x) >>", "", "")))
            .to_string();
        assert!(out.contains("/AcroForm << /DA (x) /Fields [5 0 R] /SigFlags 3 >>"));
    }

    /// A one-page PDF whose only cross-reference is a stream (object 4),
    /// optionally Flate-compressed with the PNG "up" predictor.
    fn stream_fixture(flate: bool) -> Vec<u8> {
        let mut pdf = b"%PDF-1.5\n".to_vec();
        let mut offs = Vec::new();
        for body in [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
        ] {
            offs.push(pdf.len());
            let n = offs.len();
            pdf.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let at = pdf.len();
        offs.push(at);
        // W [1 2 1]: free head, then four in-use entries.
        let mut rows: Vec<[u8; 4]> = vec![[0, 0, 0, 255]];
        for o in &offs {
            rows.push([1, (o >> 8) as u8, *o as u8, 0]);
        }
        let (data, extra) = if flate {
            use std::io::Write;
            let mut prev = [0u8; 4];
            let mut raw = Vec::new();
            for r in &rows {
                raw.push(2);
                raw.extend((0..4).map(|i| r[i].wrapping_sub(prev[i])));
                prev = *r;
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).unwrap();
            (
                z.finish().unwrap(),
                "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4 >>",
            )
        } else {
            (rows.concat(), "")
        };
        pdf.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /XRef /Size 5 /W [1 2 1] /Root 1 0 R {extra} /Length {} >>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&data);
        pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
        pdf
    }

    #[test]
    fn xref_stream_pdfs_get_an_xref_stream_update() {
        for flate in [false, true] {
            let pdf = stream_fixture(flate);
            let out = signed(&pdf);
            assert!(out.starts_with(&pdf));
            let sx = rfind(&out, b"startxref").unwrap();
            let mut p = sx + 9;
            let at = read_uint(&out, &mut p).unwrap() as usize;
            assert!(out[at..].starts_with(b"7 0 obj"), "flate={flate}");
            let text = String::from_utf8_lossy(&out[at..]).to_string();
            assert!(text.contains("/Type /XRef /Size 8 /W [1 4 2]"));
            assert!(text.contains("/Index [1 1 3 1 5 1 6 1 7 1]"));
            assert!(text.contains("/Root 1 0 R"));
            assert!(text.contains(&format!("/Prev {}", find(&pdf, b"4 0 obj").unwrap())));
            // Every entry of the new stream points at its object.
            let s = at + find(&out[at..], b"stream\n").unwrap() + 7;
            let entries = &out[s..s + 5 * 7];
            for (e, n) in entries.chunks(7).zip([1u32, 3, 5, 6, 7]) {
                let off = u32::from_be_bytes([e[1], e[2], e[3], e[4]]) as usize;
                let head = format!("{n} 0 obj");
                assert!(out[off..].starts_with(head.as_bytes()), "{head} at {off}");
            }
        }
    }

    /// A one-page PDF whose catalog (1) and page (3) live in object stream 5,
    /// with the cross-reference itself a stream (4). The object stream is
    /// Flate-compressed when `flate` is set.
    fn objstm_fixture(flate: bool) -> Vec<u8> {
        let mut pdf = b"%PDF-1.5\n".to_vec();
        let pages_off = pdf.len();
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

        let catalog = "<< /Type /Catalog /Pages 2 0 R >>";
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>";
        let second = catalog.len() + 1;
        let header = format!("1 0 3 {second} ");
        let first = header.len();
        let mut decoded = header.into_bytes();
        decoded.extend_from_slice(catalog.as_bytes());
        decoded.push(b' ');
        decoded.extend_from_slice(page.as_bytes());

        let (data, extra) = if flate {
            use std::io::Write;
            let mut z =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&decoded).unwrap();
            (z.finish().unwrap(), " /Filter /FlateDecode")
        } else {
            (decoded, "")
        };
        let objstm_off = pdf.len();
        pdf.extend_from_slice(
            format!(
                "5 0 obj\n<< /Type /ObjStm /N 2 /First {first}{extra} /Length {} >>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&data);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        let xref_at = pdf.len();
        let bytes = |off: usize| [(off >> 8) as u8, off as u8];
        let [p_hi, p_lo] = bytes(pages_off);
        let [o_hi, o_lo] = bytes(objstm_off);
        let [x_hi, x_lo] = bytes(xref_at);
        let rows: [[u8; 4]; 6] = [
            [0, 0, 0, 255],
            [2, 0, 5, 0],
            [1, p_hi, p_lo, 0],
            [2, 0, 5, 1],
            [1, x_hi, x_lo, 0],
            [1, o_hi, o_lo, 0],
        ];
        let xref_data = rows.concat();
        pdf.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /XRef /Size 6 /W [1 2 1] /Root 1 0 R /Length {} >>\nstream\n",
                xref_data.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&xref_data);
        pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
        pdf
    }

    #[test]
    fn catalog_and_page_in_an_object_stream_sign() {
        for flate in [false, true] {
            let pdf = objstm_fixture(flate);
            let out = signed(&pdf);
            assert!(out.starts_with(&pdf), "flate={flate}");
            let [a, b, c, d] = byte_range(&out);
            assert_eq!(a, 0, "flate={flate}");
            assert_eq!(out[b], b'<', "flate={flate}");
            assert_eq!(out[c - 1], b'>', "flate={flate}");
            assert_eq!(c + d, out.len(), "flate={flate}");

            let text = String::from_utf8_lossy(&out).to_string();
            assert!(
                text.contains("/AcroForm << /Fields [7 0 R] /SigFlags 3 >>"),
                "flate={flate}"
            );
            assert!(text.contains("/Annots [7 0 R]"), "flate={flate}");
            assert!(text.contains("/P 3 0 R"), "flate={flate}");

            let sx = rfind(&out, b"startxref").unwrap();
            let mut p = sx + 9;
            let at = read_uint(&out, &mut p).unwrap() as usize;
            assert!(out[at..].starts_with(b"8 0 obj"), "flate={flate}");
            let update = String::from_utf8_lossy(&out[at..]).to_string();
            assert!(update.contains("/Type /XRef /Size 9 /W [1 4 2]"), "flate={flate}");
            assert!(
                update.contains("/Index [1 1 3 1 6 1 7 1 8 1]"),
                "flate={flate}"
            );
            assert!(update.contains("/Root 1 0 R"), "flate={flate}");
            let old_sx = rfind(&pdf, b"startxref").unwrap();
            let mut q = old_sx + 9;
            let old_at = read_uint(&pdf, &mut q).unwrap();
            assert!(update.contains(&format!("/Prev {old_at}")), "flate={flate}");
            let s = at + find(&out[at..], b"stream\n").unwrap() + 7;
            let entries = &out[s..s + 5 * 7];
            for (e, n) in entries.chunks(7).zip([1u32, 3, 6, 7, 8]) {
                assert_eq!(e[0], 1, "flate={flate}");
                let off = u32::from_be_bytes([e[1], e[2], e[3], e[4]]) as usize;
                let head = format!("{n} 0 obj");
                assert!(out[off..].starts_with(head.as_bytes()), "{head} at {off}");
            }
        }
    }

    // --- the visible stamp ------------------------------------------------

    fn stamp(signer: &str) -> VisibleStamp {
        VisibleStamp {
            signer: signer.to_string(),
            signed_at: "2026-12-22".to_string(),
            place: None,
        }
    }

    fn stamped(pdf: &[u8], signer: &str) -> Vec<u8> {
        sign_pdf_named(pdf, Some(signer), Some(&stamp(signer)), fake).expect("signs")
    }

    /// Three pages under two levels of `/Pages`; the last one (6) has no
    /// `/MediaBox` of its own. `inherited` goes into its parent (5).
    fn nested_fixture(inherited: &str) -> Vec<u8> {
        classic_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 3 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 5 0 R /MediaBox [0 0 200 200] >>",
            &format!("<< /Type /Pages /Parent 2 0 R /Kids [4 0 R 6 0 R] /Count 2 {inherited} >>"),
            "<< /Type /Page /Parent 5 0 R >>",
            "[0 0 612 792]",
        ])
    }

    /// The numbers of the array after `key`.
    fn numbers(d: &str, key: &str) -> Vec<f64> {
        let from = d.find(key).unwrap_or_else(|| panic!("{key} in {d}")) + key.len();
        let open = from + d[from..].find('[').unwrap() + 1;
        let close = open + d[open..].find(']').unwrap();
        d[open..close]
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect()
    }

    /// The page, widget and appearance stream of the stamp in `out`, read
    /// through the cross-reference as a PDF reader would.
    fn stamp_objects(out: &[u8], page: u32) -> [String; 3] {
        let mut p = rfind(out, b"startxref").unwrap() + 9;
        let at = read_uint(out, &mut p).unwrap() as usize;
        let (xref, _, _) = read_xref_chain::<()>(out, at).unwrap();
        let body = |n| object_body::<()>(out, &xref, n).unwrap();
        let page = body(page);
        let mut q = find_key(&page, b"/Annots").expect("the page has /Annots");
        q = skip_ws(&page, q) + 1;
        let widget = body(ref_at(&page, q).unwrap().0);
        let ap = find_key(&widget, b"/AP").expect("the widget has an appearance");
        let form = body(ref_after(&widget[ap..], b"/N").unwrap().0);
        [page, widget, form].map(|b| String::from_utf8(b).expect("ASCII"))
    }

    #[test]
    fn a_stamp_goes_on_the_last_page() {
        let pdf = nested_fixture("/MediaBox [0 0 612 792]");
        let out = stamped(&pdf, "me@x.example");
        assert!(out.starts_with(&pdf));
        let update = String::from_utf8_lossy(&out[pdf.len()..]).to_string();
        assert!(
            !update.contains("\n3 0 obj"),
            "the first page is left alone"
        );

        let [_, widget, form] = stamp_objects(&out, 6);
        assert!(widget.contains("/P 6 0 R"), "{widget}");
        assert!(widget.contains("/F 4 "), "{widget}");
        // 220 x 50, 36 from the right and bottom edges.
        assert_eq!(numbers(&widget, "/Rect"), [356.0, 36.0, 576.0, 86.0]);
        assert_eq!(numbers(&form, "/BBox"), [0.0, 0.0, 220.0, 50.0]);
        assert!(form.contains("/Subtype /Form"), "{form}");
        assert!(form.contains("/BaseFont /Helvetica"), "{form}");
        assert!(
            form.contains("(Digitally signed by me@x.example) Tj"),
            "{form}"
        );
        assert!(form.contains("(2026-12-22) Tj"), "{form}");
        // /Length is the length of the stream's data.
        let data = form.find("stream\n").unwrap() + 7;
        let len = int_after(form.as_bytes(), b"/Length").unwrap() as usize;
        assert_eq!(&form[data + len..], "\nendstream");
    }

    #[test]
    fn a_stamped_update_keeps_the_rules_of_an_invisible_one() {
        for (what, pdf) in [
            ("classic", fixture("", "", "")),
            ("xref stream", stream_fixture(false)),
            ("flate xref stream", stream_fixture(true)),
            ("object stream", objstm_fixture(true)),
        ] {
            let out = stamped(&pdf, "me@x.example");
            assert!(out.starts_with(&pdf), "{what}");

            let [a, b, c, d] = byte_range(&out);
            assert_eq!((a, c + d), (0, out.len()), "{what}");
            assert_eq!((out[b], out[c - 1]), (b'<', b'>'), "{what}");
            assert_eq!(c - b, SIG_BYTES * 2 + 2, "{what}");

            // Every new entry points at its object, and all of them are there:
            // catalog, page, signature, widget, appearance.
            let mut p = rfind(&out, b"startxref").unwrap() + 9;
            let at = read_uint(&out, &mut p).unwrap() as usize;
            let (xref, trailer, _) = read_xref_chain::<()>(&out, at).unwrap();
            let size = int_after(trailer, b"/Size").unwrap() as u32;
            let mut new = 0;
            for (&n, e) in &xref {
                assert!(n < size, "{what}: object {n}, /Size {size}");
                if let XrefEntry::Direct { off, gen } = *e {
                    let head = format!("{n} {gen} obj");
                    assert!(
                        out[off..].starts_with(head.as_bytes()),
                        "{what}: {head} at {off}"
                    );
                    new += usize::from(off >= pdf.len() && off != at);
                }
            }
            assert_eq!(new, 5, "{what}");

            // The page is 200 x 200: the stamp narrows to stay inside it.
            let [_, widget, _] = stamp_objects(&out, 3);
            assert_eq!(
                numbers(&widget, "/Rect"),
                [36.0, 36.0, 164.0, 86.0],
                "{what}"
            );
        }
    }

    /// The second update must number its objects after the first one's, or it
    /// replaces the first signature.
    #[test]
    fn a_second_signature_on_an_xref_stream_pdf_keeps_the_first() {
        let once = signed(&stream_fixture(false));
        let twice = signed(&once);
        assert!(twice.starts_with(&once));
        let tail = String::from_utf8_lossy(&twice[once.len()..]).to_string();
        // The first update used 5, 6 and 7.
        assert!(tail.contains("8 0 obj\n<< /Type /Sig"), "{tail}");
        assert!(tail.contains("/Fields [6 0 R 9 0 R]"), "{tail}");
        assert!(tail.contains("/Type /XRef /Size 11 "), "{tail}");
    }

    #[test]
    fn a_stamp_escapes_the_name() {
        let out = stamped(&fixture("", "", ""), "A (B) \\ Zo\u{eb} \u{141}\n");
        let [_, _, form] = stamp_objects(&out, 3);
        assert!(
            form.contains(r"(Digitally signed by A \(B\) \\ Zo\353 ??) Tj"),
            "{form}"
        );
    }

    #[test]
    fn a_long_name_is_set_smaller_not_cut_off() {
        let size = |name: &str| -> f64 {
            let [_, _, form] = stamp_objects(&stamped(&nested_fixture("/MediaBox 7 0 R"), name), 6);
            let end = form.find(" Tf").unwrap();
            form[..end].rsplit(' ').next().unwrap().parse().unwrap()
        };
        assert_eq!(size("me@x.example"), 10.0);
        // Helvetica's W is 0.944 em wide.
        let wide = size(&"W".repeat(60));
        assert!(wide > 0.0 && wide * 0.944 * 60.0 < 220.0, "{wide}");
    }

    #[test]
    fn the_stamp_follows_the_box_the_page_shows() {
        let rect = |inherited: &str| {
            let out = stamped(&nested_fixture(inherited), "me@x.example");
            numbers(&stamp_objects(&out, 6)[1], "/Rect")
        };
        // An indirect box, one with its corners swapped, one off the origin.
        assert_eq!(rect("/MediaBox 7 0 R"), [356.0, 36.0, 576.0, 86.0]);
        assert_eq!(rect("/MediaBox [612 792 0 0]"), [356.0, 36.0, 576.0, 86.0]);
        assert_eq!(
            rect("/MediaBox [-10 -20.5 602 771.5]"),
            [346.0, 15.5, 566.0, 65.5]
        );
        // Readers show the /CropBox only.
        assert_eq!(
            rect("/MediaBox [0 0 612 792] /CropBox [50 50 500 700]"),
            [244.0, 86.0, 464.0, 136.0]
        );
        // A page smaller than the margins still holds the stamp.
        assert_eq!(rect("/MediaBox [0 0 40 40]"), [10.0, 10.0, 30.0, 30.0]);
    }

    #[test]
    fn a_page_without_a_usable_media_box_is_an_error() {
        for bad in [
            "",
            "/MediaBox 9 0 R",
            "/MediaBox [0 0 612]",
            "/MediaBox [0 0 x 792]",
            "/MediaBox [0 0 0 792]",
        ] {
            let pdf = nested_fixture(bad);
            assert_eq!(
                sign_pdf_named(&pdf, None, Some(&stamp("me")), fake),
                Err(PdfSignError::Unparseable("page /MediaBox")),
                "{bad}"
            );
            // The invisible signature needs no box.
            assert!(sign_pdf(&pdf, fake).is_ok(), "{bad}");
        }
    }

    // --- a stamp at a chosen place ----------------------------------------

    fn try_place(
        pdf: &[u8],
        page: usize,
        x: f64,
        y: f64,
    ) -> Result<Vec<u8>, PdfSignError<Infallible>> {
        let stamp = VisibleStamp {
            place: Some(StampPlace { page, x, y }),
            ..stamp("me@x.example")
        };
        sign_pdf_named(pdf, None, Some(&stamp), fake)
    }

    /// The `/Rect` and appearance form of a stamp placed on page object `obj`.
    fn placed(pdf: &[u8], page: usize, obj: u32, x: f64, y: f64) -> (Vec<f64>, String) {
        let out = try_place(pdf, page, x, y).expect("signs");
        assert!(out.starts_with(pdf));
        let [_, widget, form] = stamp_objects(&out, obj);
        assert!(widget.contains(&format!("/P {obj} 0 R")), "{widget}");
        (numbers(&widget, "/Rect"), form)
    }

    #[test]
    fn a_chosen_page_gets_the_stamp_and_the_others_are_left_alone() {
        let pdf = nested_fixture("/MediaBox [0 0 612 792]");
        // The pages in reading order: 3, then 4 and 6 inside node 5.
        for (page, obj) in [(0, 3), (1, 4), (2, 6)] {
            let out = try_place(&pdf, page, 0.5, 0.5).expect("signs");
            assert!(out.starts_with(&pdf));
            let [_, widget, _] = stamp_objects(&out, obj);
            assert!(widget.contains(&format!("/P {obj} 0 R")), "{widget}");
            let update = String::from_utf8_lossy(&out[pdf.len()..]).to_string();
            for other in [3, 4, 6].into_iter().filter(|o| *o != obj) {
                assert!(!update.contains(&format!("\n{other} 0 obj")), "{update}");
            }
        }
    }

    #[test]
    fn a_page_is_found_past_a_nested_type_key() {
        // Some writers sort the keys, so /Group's /Type comes before the page's.
        let pdf = classic_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] /Type /Pages >>",
            "<< /Group << /S /Transparency /Type /Group >> /Parent 2 0 R /Type /Page >>",
            "<< /Parent 2 0 R /Type /Page >>",
        ]);
        placed(&pdf, 0, 3, 0.5, 0.5);
        placed(&pdf, 1, 4, 0.5, 0.5);
    }

    /// Text in strings and comments is not structure, whatever it looks like.
    #[test]
    fn markers_in_strings_and_comments_are_not_read_as_structure() {
        for noise in [
            "/Note (<< >> /Type /Page)",
            "/Note (a \\) >> \\\\ (nested >>) /Type /Page /Kids [9 0 R])",
            "/Note (<< << /Type /Page)",
            "/Note (] endobj >> /Annots [ /Rotate 90 /MediaBox [0 0 9 9])",
            "/Note <2F54797065> /Type#20 /Page",
            "% >> /Type /Page ) ( ] endobj\n",
            "/Private << /Note (>>) /Type /Page /Kids 9 /MediaBox [0 0 9 9] /Annots 9 >>",
            "/Private [ (]) << /Type /Page /Rotate 90 >> ]",
            // A name as a value is no key.
            "/Private /Type /Other /Kids /Note /MediaBox /More /Annots",
        ] {
            let pdf = classic_pdf(&[
                &format!("<< {noise} /Type /Catalog /Pages 2 0 R >>"),
                &format!("<< {noise} /Type /Pages /Kids [3 0 R 4 0 R] /Count 3 >>"),
                &format!("<< {noise} /Type /Page /MediaBox [0 0 612 792] >>"),
                &format!(
                    "<< {noise} /Type /Pages /Kids [ % 9 0 R ]\n5 % R\n0 R 6 0 R] /Count 2 \
                     /MediaBox [0 0 612 % ]\n792] >>"
                ),
                &format!("<< {noise} /Type /Page >>"),
                &format!("<< {noise} /Type /Page >>"),
            ]);
            for (page, obj) in [(0, 3), (1, 5), (2, 6)] {
                let out = try_place(&pdf, page, 0.5, 0.5);
                let out = out.unwrap_or_else(|e| panic!("{noise}: {e:?}"));
                assert!(out.starts_with(&pdf), "{noise}");
                let [_, widget, _] = stamp_objects(&out, obj);
                assert_eq!(
                    numbers(&widget, "/Rect"),
                    [196.0, 371.0, 416.0, 421.0],
                    "{noise}"
                );
            }
            // The usual places read the same tree.
            let [_, widget, _] = stamp_objects(&stamped(&pdf, "me"), 6);
            assert!(widget.contains("/P 6 0 R"), "{noise}: {widget}");
            let out = signed(&pdf);
            let update = String::from_utf8_lossy(&out[pdf.len()..]).to_string();
            assert!(update.contains("\n3 0 obj"), "{noise}: {update}");
        }
    }

    /// What the update adds to an array or a dictionary is not commented out,
    /// and goes in at its end.
    #[test]
    fn the_widget_is_added_past_strings_and_comments() {
        for (page_extra, extra) in [
            ("/Annots [ << /Contents (a ] b) >> % a ] here\n]", "null"),
            ("/Annots 4 0 R", "[ << /Contents (a ] b) >> % a ] here\n]"),
            ("% the end", "null"),
            ("/Note (>>) % the end >>", "null"),
        ] {
            let pdf = classic_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R /AcroForm << /DA (>> ]) /Fields [ % ]\n] % f\n>> % c\n>>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                &format!("<< /Type /Page /MediaBox [0 0 200 200] {page_extra}\n>>"),
                extra,
            ]);
            let out =
                try_place(&pdf, 0, 0.5, 0.5).unwrap_or_else(|e| panic!("{page_extra}: {e:?}"));
            let mut p = rfind(&out, b"startxref").unwrap() + 9;
            let at = read_uint(&out, &mut p).unwrap() as usize;
            let (xref, _, _) = read_xref_chain::<()>(&out, at).unwrap();
            let body = |n| object_body::<()>(&out, &xref, n).unwrap();
            // 5 is the signature and 6 the widget.
            let last_of = |d: &[u8], key: &[u8]| {
                let at = find_key(d, key).unwrap_or_else(|| panic!("{page_extra}: no key"));
                let array = match ref_at(d, at) {
                    Some((n, _)) => body(n),
                    None => d[at..object_end(d, at).unwrap()].to_vec(),
                };
                assert!(array.ends_with(b"6 0 R]"), "{page_extra}: {array:?}");
            };
            last_of(&body(3), b"/Annots");
            let catalog = body(1);
            let form = find_key(&catalog, b"/AcroForm").unwrap();
            last_of(&catalog[form..], b"/Fields");
            assert_eq!(int_after(&catalog[form..], b"/SigFlags"), Some(3));
        }
    }

    #[test]
    fn a_chosen_place_is_kept_wholly_on_the_page() {
        let pdf = nested_fixture("/MediaBox [0 0 612 792]");
        let rect = |x, y| placed(&pdf, 2, 6, x, y).0;
        assert_eq!(rect(0.5, 0.5), [196.0, 371.0, 416.0, 421.0]);
        assert_eq!(rect(0.0, 0.0), [0.0, 742.0, 220.0, 792.0]);
        assert_eq!(rect(1.0, 0.0), [392.0, 742.0, 612.0, 792.0]);
        assert_eq!(rect(0.0, 1.0), [0.0, 0.0, 220.0, 50.0]);
        assert_eq!(rect(1.0, 1.0), [392.0, 0.0, 612.0, 50.0]);
        assert_eq!(rect(-7.0, 1e300), [0.0, 0.0, 220.0, 50.0]);
        // The part readers show, off the origin.
        let cropped = nested_fixture("/MediaBox [0 0 612 792] /CropBox [50 60 500 700]");
        let rect = |x, y| placed(&cropped, 2, 6, x, y).0;
        assert_eq!(rect(0.0, 0.0), [50.0, 650.0, 270.0, 700.0]);
        assert_eq!(rect(1.0, 1.0), [280.0, 60.0, 500.0, 110.0]);
    }

    #[test]
    fn a_stamp_on_a_turned_page_reads_upright() {
        // 220 x 50 around a quarter across and a quarter down, as displayed.
        let turned = [
            ("0", [43.0, 569.0, 263.0, 619.0], None),
            ("90", [128.0, 88.0, 178.0, 308.0], Some([0.0, 1.0, -1.0, 0.0, 50.0, 0.0])),
            ("180", [349.0, 173.0, 569.0, 223.0], Some([-1.0, 0.0, 0.0, -1.0, 220.0, 50.0])),
            ("270", [434.0, 484.0, 484.0, 704.0], Some([0.0, -1.0, 1.0, 0.0, 0.0, 220.0])),
            ("-90", [434.0, 484.0, 484.0, 704.0], Some([0.0, -1.0, 1.0, 0.0, 0.0, 220.0])),
        ];
        for (rotate, rect, matrix) in turned {
            let inherited = nested_fixture(&format!("/MediaBox [0 0 612 792] /Rotate {rotate}"));
            // The page's own /Rotate wins over its parent's.
            let own = classic_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 /Rotate 45 >>",
                &format!("<< /Type /Page /MediaBox [0 0 612 792] /Rotate {rotate} >>"),
            ]);
            for (pdf, page, obj) in [(inherited, 2, 6), (own, 0, 3)] {
                let (got, form) = placed(&pdf, page, obj, 0.25, 0.25);
                assert_eq!(got, rect, "/Rotate {rotate}");
                assert_eq!(numbers(&form, "/BBox"), [0.0, 0.0, 220.0, 50.0]);
                match matrix {
                    Some(m) => assert_eq!(numbers(&form, "/Matrix"), m, "/Rotate {rotate}"),
                    None => assert!(!form.contains("/Matrix"), "{form}"),
                }
            }
        }
    }

    #[test]
    fn a_place_the_pdf_does_not_have_is_an_error() {
        let pdf = nested_fixture("/MediaBox [0 0 612 792]");
        assert_eq!(try_place(&pdf, 3, 0.5, 0.5), Err(PdfSignError::NoSuchPlace));
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(try_place(&pdf, 0, bad, 0.5), Err(PdfSignError::NoSuchPlace));
            assert_eq!(try_place(&pdf, 0, 0.5, bad), Err(PdfSignError::NoSuchPlace));
        }
    }

    #[test]
    fn a_page_too_large_to_measure_is_an_error_not_a_panic() {
        // Each edge is a number, but the distance between them is not.
        let far = format!("{}", 1.7e308);
        for turn in ["", "/Rotate 90", "/Rotate 180", "/Rotate 270"] {
            for media in [
                format!("[-{far} 0 {far} 200]"),
                format!("[0 -{far} 200 {far}]"),
            ] {
                let pdf = nested_fixture(&format!("/MediaBox {media} {turn}"));
                assert_eq!(
                    try_place(&pdf, 2, 0.5, 0.0),
                    Err(PdfSignError::Unparseable("page /MediaBox")),
                    "{turn}"
                );
                assert_eq!(usual_outline(&pdf), None, "{turn}");
            }
        }
    }

    #[test]
    fn a_looping_or_broken_page_tree_is_an_error_not_a_hang() {
        let tree = |kids: &str, node: &str| {
            classic_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>",
                &format!("<< /Type /Pages /Kids [{kids}] /Count 9 >>"),
                "<< /Type /Page /MediaBox [0 0 200 200] >>",
                node,
            ])
        };
        for pdf in [
            tree("3 0 R 2 0 R", "null"),
            tree("4 0 R 4 0 R", "<< /Type /Pages /Kids [4 0 R 4 0 R] >>"),
            // Skipping what is no reference would count the pages wrong.
            tree("3 0 R null 3 0 R", "null"),
        ] {
            let got = try_place(&pdf, 5, 0.5, 0.5);
            assert_eq!(got, Err(PdfSignError::Unparseable("page tree")));
        }
    }

    /// What the placing dialog draws is where the stamp then is.
    #[test]
    fn the_outline_of_the_usual_place_is_where_the_stamp_goes() {
        for (rotate, outline) in [
            (0, [356.0, 706.0, 576.0, 756.0]),
            (90, [36.0, 356.0, 86.0, 576.0]),
            (180, [36.0, 36.0, 256.0, 86.0]),
            (270, [706.0, 36.0, 756.0, 256.0]),
        ] {
            let pdf = nested_fixture(&format!("/MediaBox [0 0 612 792] /Rotate {rotate}"));
            assert_eq!(usual_outline(&pdf), Some(outline), "/Rotate {rotate}");
            let rect = numbers(&stamp_objects(&stamped(&pdf, "me"), 6)[1], "/Rect");
            assert_eq!(rect, [356.0, 36.0, 576.0, 86.0]);
        }
        assert_eq!(usual_outline(b"not a pdf"), None);
    }

    #[test]
    fn unsupported_inputs_get_their_errors() {
        assert_eq!(
            sign_pdf(&fixture("", "/Encrypt 9 0 R", ""), fake),
            Err(PdfSignError::Encrypted)
        );
        assert_eq!(
            sign_pdf(&fixture("/AcroForm 9 0 R", "", ""), fake),
            Err(PdfSignError::AcroFormExists)
        );
        assert_eq!(
            sign_pdf(&fixture("/AcroForm << /Fields 9 0 R >>", "", ""), fake),
            Err(PdfSignError::AcroFormExists)
        );
        assert_eq!(
            sign_pdf(&fixture("", "/XRefStm 9", ""), fake),
            Err(PdfSignError::XrefStream)
        );
        assert!(matches!(
            sign_pdf(b"not a pdf", fake),
            Err(PdfSignError::Unparseable(_))
        ));
        assert_eq!(
            sign_pdf(&fixture("", "", ""), |_| -> Result<_, Infallible> {
                Ok(vec![0; SIG_BYTES + 1])
            }),
            Err(PdfSignError::SignatureTooLarge {
                len: SIG_BYTES + 1,
                max: SIG_BYTES
            })
        );
        assert_eq!(
            sign_pdf(&fixture("", "", ""), |_| Err("no".to_string())),
            Err(PdfSignError::Sign("no".to_string()))
        );
    }

    // --- a real signature through gpgsm -----------------------------------

    use std::io::Write;
    use std::process::{Command, Stdio};

    /// Stops the keybox's gpg-agent and removes it, also on failure.
    struct DropKeybox(std::path::PathBuf);

    impl Drop for DropKeybox {
        fn drop(&mut self) {
            let _ = Command::new("gpgconf")
                .env("GNUPGHOME", &self.0)
                .args(["--kill", "all"])
                .status();
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A keybox with a self-signed certificate for `sender@hylki.invalid`.
    fn keybox(home: &std::path::Path) -> Gpgsm {
        let gpgsm = Gpgsm::at(home.to_path_buf());
        let _ = std::fs::remove_dir_all(home);
        std::fs::create_dir_all(home).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let params = home.join("params");
        std::fs::write(
            &params,
            "Key-Type: RSA\nKey-Length: 2048\nKey-Usage: sign\nSerial: random\n\
             Name-DN: CN=Sender\nName-Email: sender@hylki.invalid\n",
        )
        .unwrap();
        // PEM, because `openssl cms -certfile` reads PEM.
        let cert = home.join("cert.pem");
        let mut gen = gpgsm
            .command()
            .args(["--pinentry-mode", "loopback", "--passphrase-fd", "0"])
            .arg("--armor")
            .arg("--generate-key")
            .arg("-o")
            .arg(&cert)
            .arg(&params)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        gen.stdin.take().unwrap().write_all(b"\n").unwrap();
        assert!(gen.wait().unwrap().success(), "certificate made");
        assert!(gpgsm
            .command()
            .arg("--import")
            .arg(&cert)
            .output()
            .unwrap()
            .status
            .success());
        let listing = gpgsm
            .command()
            .args(["--with-colons", "-K"])
            .output()
            .unwrap();
        let fpr = String::from_utf8_lossy(&listing.stdout)
            .lines()
            .find(|l| l.starts_with("fpr:"))
            .and_then(|l| l.split(':').nth(9).map(str::to_string))
            .expect("a secret key");
        std::fs::write(home.join("trustlist.txt"), format!("{fpr} S relax\n")).unwrap();
        gpgsm
    }

    #[test]
    fn gpgsm_signature_verifies() {
        if !test_tools(&["gpgsm", "openssl"]) {
            return;
        }
        let home = std::env::temp_dir().join(format!("hylki-pdfsign-{}", std::process::id()));
        let _guard = DropKeybox(home.clone());
        let gpgsm = keybox(&home);
        // Self-signed, so it is its own root.
        let root = home.join("cert.pem");

        let signer = "sender@hylki.invalid";
        let out = sign_pdf_with_gpgsm(&gpgsm, &fixture("", "", ""), signer, None)
            .expect("signed through gpgsm");
        verify(&home, &root, &out);
        let out = sign_pdf_with_gpgsm(&gpgsm, &fixture("", "", ""), signer, Some(&stamp(signer)))
            .expect("signed through gpgsm with a stamp");
        verify(&home, &root, &out);
    }

    /// Runs ADR 0019's B-B checks on `out`, with `root` as the trusted
    /// certificate, and returns the signer's certificate as openssl names it.
    pub(super) fn verify(
        home: &std::path::Path,
        root: &std::path::Path,
        out: &[u8],
    ) -> std::path::PathBuf {
        let [a, b, c, d] = byte_range(out);
        assert_eq!((a, c + d), (0, out.len()), "all of the file is covered");
        assert_eq!((out[b], out[c - 1]), (b'<', b'>'), "but /Contents");
        assert!(find(&out[..b], b"/SubFilter /ETSI.CAdES.detached").is_some());
        assert!(find(&out[..b], b"/M (D:").is_some());
        let hex = std::str::from_utf8(&out[b + 1..c - 1]).unwrap();
        let der: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        // The zeros after the signature are not part of it.
        let len = match der[1] {
            0x82 => 4 + usize::from(u16::from_be_bytes([der[2], der[3]])),
            other => panic!("unexpected length byte {other:#x}"),
        };
        let mut data = out[..b].to_vec();
        data.extend_from_slice(&out[c..]);

        let dir = home.join("verify");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sig.der"), &der[..len]).unwrap();
        std::fs::write(dir.join("data.bin"), &data).unwrap();
        let v = Command::new("openssl")
            .args(["cms", "-verify", "-cades", "-binary", "-inform", "DER"])
            .arg("-CAfile")
            .arg(root)
            .arg("-in")
            .arg(dir.join("sig.der"))
            .arg("-content")
            .arg(dir.join("data.bin"))
            .arg("-signer")
            .arg(dir.join("signer.pem"))
            .arg("-out")
            .arg(dir.join("out.bin"))
            .output()
            .unwrap();
        assert!(v.status.success(), "{}", String::from_utf8_lossy(&v.stderr));

        let p = Command::new("openssl")
            .args([
                "cms", "-cmsout", "-print", "-noout", "-inform", "DER", "-in",
            ])
            .arg(dir.join("sig.der"))
            .output()
            .unwrap();
        let printed = String::from_utf8_lossy(&p.stdout);
        for attribute in [
            "contentType",
            "messageDigest",
            "id-smime-aa-signingCertificateV2",
        ] {
            assert!(printed.contains(attribute), "{attribute}: {printed}");
        }
        for attribute in ["signingTime", "id-smime-aa-timeStampToken"] {
            assert!(!printed.contains(attribute), "{attribute}: {printed}");
        }

        if Command::new("pdfsig").arg("-v").output().is_ok() {
            let f = dir.join("signed.pdf");
            std::fs::write(&f, out).unwrap();
            let r = Command::new("pdfsig").arg(&f).output().unwrap();
            eprintln!("pdfsig: {}", String::from_utf8_lossy(&r.stdout));
        } else {
            eprintln!("pdfsig is not installed; checked with openssl only");
        }
        dir.join("signer.pem")
    }
}
