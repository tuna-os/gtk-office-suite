// image_px.rs — a picture's pixel size from its file header.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// ODF states a picture's crop (`fo:clip`) as lengths against its natural
// size, so reading and writing one needs the size: PNG, JPEG or GIF, at
// 96 dpi, which is what Impress takes for a picture that states none.

/// Width and height in pixels, for PNG, JPEG and GIF.
pub fn pixel_size(b: &[u8]) -> Option<(u32, u32)> {
    let be32 = |i: usize| b.get(i..i + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
    let be16 = |i: usize| b.get(i..i + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as u32);
    if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.get(12..16) == Some(b"IHDR") {
        return Some((be32(16)?, be32(20)?));
    }
    if b.starts_with(b"GIF8") {
        let le16 = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as u32);
        return Some((le16(6)?, le16(8)?));
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 4 <= b.len() {
            if b[i] != 0xFF {
                return None;
            }
            let marker = b[i + 1];
            let len = be16(i + 2)? as usize;
            // SOF0..SOF15, except DHT (C4), JPG (C8) and DAC (CC).
            if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                return Some((be16(i + 7)?, be16(i + 5)?));
            }
            i += 2 + len;
        }
    }
    None
}

/// The extension and media type a saved picture part gets, for the file
/// at `path`: from its extension, and for an extension nobody recognises
/// (or none) from the first bytes of the file. A file that says nothing
/// either way is labelled PNG rather than refusing the save, since the
/// alternative is losing the deck. Both writers name parts with this, so
/// a JPEG is never stored as a `.png` part (#1984).
pub fn media_type(path: &str) -> (&'static str, &'static str) {
    media_type_for_extension(path)
        .or_else(|| {
            use std::io::Read;
            let mut head = [0u8; 512];
            let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
            media_type_for_bytes(&head[..n])
        })
        .unwrap_or(("png", "image/png"))
}

fn media_type_for_extension(path: &str) -> Option<(&'static str, &'static str)> {
    let ext = std::path::Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => ("png", "image/png"),
        "jpg" | "jpeg" => ("jpg", "image/jpeg"),
        "gif" => ("gif", "image/gif"),
        "svg" => ("svg", "image/svg+xml"),
        "webp" => ("webp", "image/webp"),
        "bmp" => ("bmp", "image/bmp"),
        "tif" | "tiff" => ("tiff", "image/tiff"),
        "emf" => ("emf", "image/x-emf"),
        _ => return None,
    })
}

/// SVG text: an `<svg` root, after an XML declaration or comment if any.
fn is_svg(b: &[u8]) -> bool {
    let text = String::from_utf8_lossy(b);
    let t = text.trim_start_matches('\u{feff}').trim_start();
    t.starts_with("<svg") || ((t.starts_with("<?xml") || t.starts_with("<!--")) && text.contains("<svg"))
}

/// The format a file's first bytes announce, for the formats above
/// whose files start with a signature, and SVG by its root element.
fn media_type_for_bytes(b: &[u8]) -> Option<(&'static str, &'static str)> {
    Some(if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("png", "image/png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("jpg", "image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        ("gif", "image/gif")
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        ("webp", "image/webp")
    } else if b.starts_with(b"BM") {
        ("bmp", "image/bmp")
    } else if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") {
        ("tiff", "image/tiff")
    } else if is_svg(b) {
        ("svg", "image/svg+xml")
    } else if b.starts_with(&[1, 0, 0, 0]) && b.get(40..44) == Some(b" EMF") {
        // An Enhanced Metafile: a header record with its signature.
        ("emf", "image/x-emf")
    } else {
        return None;
    })
}

/// The dots per inch a picture says it has, across and down: a PNG's
/// `pHYs`, or a JPEG's JFIF header.
fn density(b: &[u8]) -> Option<(f64, f64)> {
    let be = |at: usize, n: usize| Some(b.get(at..at + n)?.iter().fold(0u32, |v, x| v << 8 | u32::from(*x)));
    let said = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut at = 8;
        loop {
            let len = be(at, 4)? as usize;
            match b.get(at + 4..at + 8)? {
                b"pHYs" => {
                    // Per metre, or of no unit: only the shape of a dot.
                    let per_inch = |v: u32| f64::from(v) * 0.0254;
                    break (*b.get(at + 16)? == 1).then_some((per_inch(be(at + 8, 4)?), per_inch(be(at + 12, 4)?)))?;
                }
                b"IDAT" => return None,
                _ => at = at.checked_add(len)?.checked_add(12)?,
            }
        }
    } else if b.starts_with(&[0xff, 0xd8, 0xff, 0xe0]) && b.get(6..11)? == b"JFIF\0" {
        let unit = match b.get(13)? {
            1 => 1.0,
            2 => 2.54,
            _ => return None,
        };
        (f64::from(be(14, 2)?) * unit, f64::from(be(16, 2)?) * unit)
    } else {
        return None;
    };
    (said.0 >= 1.0 && said.1 >= 1.0).then_some(said)
}

/// A picture's natural size in points: its pixels at the density it says
/// it has, or at 96 dpi.
pub fn natural_size(b: &[u8]) -> Option<(f64, f64)> {
    let (w, h) = pixel_size(b)?;
    let (x, y) = density(b).unwrap_or((96.0, 96.0));
    Some((f64::from(w) * 72.0 / x, f64::from(h) * 72.0 / y))
}

/// [`natural_size`] of the picture at `path`.
pub fn natural_size_pt(path: &str) -> Option<(f64, f64)> {
    let mut head = vec![0u8; 64 * 1024];
    use std::io::Read;
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    natural_size(&head[..n])
}

#[cfg(test)]
mod tests {
    use super::pixel_size;

    #[test]
    fn png_gif_and_jpeg_headers_give_their_size() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(pixel_size(&png), Some((640, 480)));
        let gif = [b'G', b'I', b'F', b'8', b'9', b'a', 0x20, 0x03, 0x58, 0x02];
        assert_eq!(pixel_size(&gif), Some((800, 600)));
        // SOI, an APP0 of length 4, then SOF0 with height 300, width 400.
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 17, 8, 0x01, 0x2C, 0x01, 0x90];
        assert_eq!(pixel_size(&jpeg), Some((400, 300)));
        assert_eq!(pixel_size(b"not an image"), None);
    }

    #[test]
    fn an_enhanced_metafile_is_named_emf_not_png() {
        use super::media_type_for_bytes;
        let mut emf = vec![0u8; 88];
        emf[0] = 1;
        emf[40..44].copy_from_slice(b" EMF");
        assert_eq!(media_type_for_bytes(&emf), Some(("emf", "image/x-emf")));
        emf[40] = b'X';
        assert_eq!(media_type_for_bytes(&emf), None);
    }

    #[test]
    fn svg_text_is_named_svg_not_png() {
        use super::media_type_for_bytes;
        let svg = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96"/>"#;
        assert_eq!(media_type_for_bytes(svg), Some(("svg", "image/svg+xml")));
        assert_eq!(media_type_for_bytes(b"<svg/>"), Some(("svg", "image/svg+xml")));
        assert_eq!(media_type_for_bytes(b"<html>"), None);
    }
}
