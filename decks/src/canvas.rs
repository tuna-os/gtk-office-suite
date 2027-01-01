// canvas.rs — Slide canvas rendering and image loading.
// SPDX-License-Identifier: GPL-3.0-or-later

use gtk4::cairo;
use std::cell::RefCell;
use std::collections::HashMap;
use decks_core::engine::{BackgroundPicture, Slide, SlideObject, MasterSlide};
use decks_core::engine::Run;
use decks_core::engine::VertAlign;
use decks_core::page_fields::SlidePosition;

// ── Image loading with cache ─────────────────────────────────────────

thread_local! {
    static IMAGE_CACHE: RefCell<HashMap<String, cairo::ImageSurface>> =
        RefCell::new(HashMap::new());
    /// Each background picture's mean colour, by path: what text drawn
    /// over it contrasts with. Read once from a small resample.
    static MEAN_CACHE: RefCell<HashMap<String, (f64, f64, f64)>> =
        RefCell::new(HashMap::new());
}

/// A picture's mean colour, 0..1 per channel, from a 16×16 resample of
/// it composited over white (a transparent picture shows the slide).
fn mean_rgb(path: &str, surf: &cairo::ImageSurface) -> Option<(f64, f64, f64)> {
    if let Some(m) = MEAN_CACHE.with(|c| c.borrow().get(path).copied()) {
        return Some(m);
    }
    const N: i32 = 16;
    let (iw, ih) = (f64::from(surf.width()), f64::from(surf.height()));
    if iw < 1.0 || ih < 1.0 {
        return None;
    }
    let mut small = cairo::ImageSurface::create(cairo::Format::ARgb32, N, N).ok()?;
    {
        let cr = cairo::Context::new(&small).ok()?;
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().ok()?;
        cr.scale(f64::from(N) / iw, f64::from(N) / ih);
        cr.set_source_surface(surf, 0.0, 0.0).ok()?;
        cr.paint().ok()?;
    }
    let stride = small.stride() as usize;
    let data = small.data().ok()?;
    let mut sum = (0.0, 0.0, 0.0);
    for y in 0..N as usize {
        for x in 0..N as usize {
            // Opaque ARGB32: BGRA in memory on little-endian.
            let px = &data[y * stride + x * 4..y * stride + x * 4 + 4];
            let (b, g, r) = if cfg!(target_endian = "little") { (px[0], px[1], px[2]) } else { (px[3], px[2], px[1]) };
            sum = (sum.0 + f64::from(r), sum.1 + f64::from(g), sum.2 + f64::from(b));
        }
    }
    let n = f64::from(N * N) * 255.0;
    let mean = (sum.0 / n, sum.1 / n, sum.2 / n);
    MEAN_CACHE.with(|c| c.borrow_mut().insert(path.to_string(), mean));
    Some(mean)
}

/// Draw `picture` stretched over the slide frame (`ox`, `oy`, `w`, `h`),
/// at its `a:fillRect` and clipped to the slide, as PowerPoint and
/// Impress stretch a background picture. Returns its mean colour, which
/// text over it contrasts with; `None` when the picture cannot be loaded
/// (the background colour under it then stays what is seen).
pub fn draw_background_picture(cr: &cairo::Context, picture: &BackgroundPicture, (ox, oy, w, h): (f64, f64, f64, f64)) -> Option<(f64, f64, f64)> {
    let surf = load_image(&picture.path)?;
    let (iw, ih) = (f64::from(surf.width()).max(1.0), f64::from(surf.height()).max(1.0));
    let (px, py, pw, ph) = match picture.tile {
        Some(t) => (ox + t.x / 960.0 * w, oy + t.y / 540.0 * h, t.w / 960.0 * w, t.h / 540.0 * h),
        None => picture.fill.place(ox, oy, w, h),
    };
    cr.save().ok()?;
    cr.rectangle(ox, oy, w, h);
    cr.clip();
    cr.translate(px, py);
    cr.scale(pw / iw, ph / ih);
    let painted = cr.set_source_surface(&surf, 0.0, 0.0).is_ok() && {
        // Edge pixels reach the edge: scaled up, the picture would
        // otherwise fade into what lies beyond it.
        match picture.tile {
            Some(_) => cr.source().set_extend(cairo::Extend::Repeat),
            None => {
                cr.source().set_extend(cairo::Extend::Pad);
                cr.rectangle(0.0, 0.0, iw, ih);
                cr.clip();
            }
        }
        cr.paint_with_alpha(picture.alpha.unwrap_or(1.0)).is_ok()
    };
    cr.restore().ok()?;
    if painted { mean_rgb(&picture.path, &surf) } else { None }
}

/// The most pixels a picture may have to be decoded: about 134 MP, a 16384
/// by 8192 image, which is 512 MiB as RGBA. A 60 KB file can claim far more
/// (one bit a pixel, deflated), so the size in its header is read first.
const MAX_PICTURE_PIXELS: u64 = 16384 * 8192;

/// Whether the raster picture at `path` is small enough to decode. A file
/// whose header cannot be read is left to the decoders to refuse.
fn within_pixel_limit(path: &str) -> bool {
    let dims = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.into_dimensions().ok());
    dims.is_none_or(|(w, h)| u64::from(w) * u64::from(h) <= MAX_PICTURE_PIXELS)
}

pub fn load_image(path: &str) -> Option<cairo::ImageSurface> {
    let cached = IMAGE_CACHE.with(|cache| cache.borrow().get(path).cloned());
    if let Some(surf) = cached { return Some(surf); }
    // An SVG has no header the image crate reads, so it passes: `load_svg`
    // rasterises it to a size of its own choosing.
    if !within_pixel_limit(path) { return None; }
    if path.ends_with(".png") {
        if let Ok(mut file) = std::fs::File::open(path) {
            if let Ok(surf) = cairo::ImageSurface::create_from_png(&mut file) {
                IMAGE_CACHE.with(|c| { c.borrow_mut().insert(path.to_string(), surf.clone()); });
                return Some(surf);
            }
        }
    }
    if let Some(surf) = load_svg(path).or_else(|| load_emf(path)) {
        IMAGE_CACHE.with(|c| { c.borrow_mut().insert(path.to_string(), surf.clone()); });
        return Some(surf);
    }
    // Sniff the format from the bytes: images extracted from a pptx are
    // written to extensionless temp files on purpose (gh-268: the
    // extension came from the untrusted document), and `image::open`
    // guesses by extension only, so every imported picture failed to load
    // and was drawn as the `<image>` placeholder (render lab `decks/image`).
    let img = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32).ok()?;
    {
        // Cairo's ARGB32 is premultiplied, native-endian (BGRA in memory
        // on little-endian), with a row stride that can exceed w * 4.
        let stride = surface.stride() as usize;
        let mut data = surface.data().ok()?;
        for (y, row) in rgba.rows().enumerate() {
            for (x, p) in row.enumerate() {
                let a = p[3] as u16;
                let pm = |c: u8| ((c as u16 * a + 127) / 255) as u8;
                let o = y * stride + x * 4;
                data[o] = pm(p[2]);
                data[o + 1] = pm(p[1]);
                data[o + 2] = pm(p[0]);
                data[o + 3] = p[3];
            }
        }
    }
    surface.flush();
    IMAGE_CACHE.with(|c| { c.borrow_mut().insert(path.to_string(), surface.clone()); });
    Some(surface)
}

/// An SVG picture (Office's SVG-only graphics: icons, a title slide's
/// artwork), rasterised through gdk-pixbuf's SVG loader at a size that
/// stays sharp when the picture fills a slide. `None` for anything that is
/// not SVG text, which the other decoders handle.
fn load_svg(path: &str) -> Option<cairo::ImageSurface> {
    use gtk4::gdk::prelude::GdkCairoContextExt;
    use std::io::Read;
    let mut head = [0u8; 512];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head[..n]);
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if !(t.starts_with("<svg") || (t.starts_with("<?xml") || t.starts_with("<!--")) && text.contains("<svg")) {
        return None;
    }
    let (_, w, h) = gtk4::gdk_pixbuf::Pixbuf::file_info(path)?;
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    // The long side at 2048 px: an icon drawn small, or artwork filling a
    // slide, both stay crisp, and memory stays bounded.
    let k = 2048.0 / w.max(h);
    let (pw, ph) = ((w * k).round().max(1.0) as i32, (h * k).round().max(1.0) as i32);
    let pixbuf = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, pw, ph, true).ok()?;
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, pixbuf.width(), pixbuf.height()).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.set_source_pixbuf(&pixbuf, 0.0, 0.0);
        cr.paint().ok()?;
    }
    surface.flush();
    Some(surface)
}

/// An Enhanced Metafile picture (a diagram or logo Office kept as EMF),
/// drawn by `suite_common::emf` at a size that stays sharp when it fills a
/// slide. `None` for anything that is not EMF.
fn load_emf(path: &str) -> Option<cairo::ImageSurface> {
    use std::io::Read;
    let mut head = [0u8; 44];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if !suite_common::emf::is_emf(&head) { return None; }
    // A metafile is records, not pixels: 64 MiB is far past any Office
    // writes, and bounds what one file can make us read.
    if std::fs::metadata(path).ok()?.len() > 64 << 20 { return None; }
    suite_common::emf::render(&std::fs::read(path).ok()?)
}

// ── Snap-to-grid ──────────────────────────────────────────────────────

pub const GRID_SPACING: f64 = 20.0;

pub fn snap_to_grid(value: f64, grid: f64) -> f64 {
    (value / grid).round() * grid
}

// ── Slide geometry: fit-to-viewport ──────────────────────────────────

thread_local! {
    /// The deck's page, height over width: 9:16 unless the file says
    /// otherwise (`Deck::page_size`). The model is 960 by 540 units
    /// whatever the page, and a page of another shape takes each axis's
    /// own factor, as an export draws it (`Chrome::Export`).
    static PAGE_ASPECT: std::cell::Cell<f64> = const { std::cell::Cell::new(540.0 / 960.0) };
}

/// Show slides on a page `page` EMU (width, height) in size, or 16:9 for
/// `None`: the editor calls this as it draws, so hit-testing and the show
/// that follow a draw use the deck's own page.
pub fn set_page_size(page: Option<(f64, f64)>) {
    let aspect = page.filter(|&(w, h)| w > 0.0 && h > 0.0).map_or(540.0 / 960.0, |(w, h)| h / w);
    PAGE_ASPECT.with(|a| a.set(aspect));
}

/// The slide, the deck's page in shape, fitted into `w` by `h` and
/// centred: (origin_x, origin_y, slide_w, slide_h) at `k` of the fit.
fn fit_page(w: f64, h: f64, k: f64, min: f64) -> (f64, f64, f64, f64) {
    let aspect = PAGE_ASPECT.with(std::cell::Cell::get);
    let scale = (w / 960.0).min(h / (960.0 * aspect)).max(min) * k;
    let (slide_w, slide_h) = (960.0 * scale, 960.0 * aspect * scale);
    ((w - slide_w) / 2.0, (h - slide_h) / 2.0, slide_w, slide_h)
}

/// Slide placement inside the canvas: scale the deck's page to fit the
/// viewport (whichever axis binds), leave an 8% margin, center. Returns
/// (origin_x, origin_y, slide_w, slide_h). Used identically by drawing,
/// hit-testing, and coordinate conversion so they can never disagree.
/// A 4:3 deck's slide is 4:3 here, as Impress shows it: at 16:9 its foot
/// was cut off (#3644).
pub fn slide_geometry(canvas_w: f64, canvas_h: f64) -> (f64, f64, f64, f64) {
    let (ox, oy, slide_w, slide_h) = fit_page(canvas_w, canvas_h, 0.92, 0.05);
    // A whole-pixel origin: at a fraction, every glyph and line of the slide
    // is spread over two pixels, and how badly depends on the window's height.
    (ox.round(), oy.round(), slide_w, slide_h)
}

// ── Coordinate conversion ────────────────────────────────────────────

/// Convert canvas (x,y) to slide coordinates (960x540 at 16:9).
pub fn canvas_to_slide(x: f64, y: f64, canvas_w: f64, canvas_h: f64) -> (f64, f64) {
    let (ox, oy, slide_w, slide_h) = slide_geometry(canvas_w, canvas_h);
    let sx = (x - ox) / slide_w * 960.0;
    let sy = (y - oy) / slide_h * 540.0;
    (sx, sy)
}

/// Convert slide coordinates to canvas position.
pub fn slide_to_canvas(sx: f64, sy: f64, canvas_w: f64, canvas_h: f64) -> (f64, f64) {
    let (ox, oy, slide_w, slide_h) = slide_geometry(canvas_w, canvas_h);
    let x = ox + (sx / 960.0) * slide_w;
    let y = oy + (sy / 540.0) * slide_h;
    (x, y)
}

// ── Hit test ─────────────────────────────────────────────────────────

/// Hit-test slide objects. Returns index of topmost object under (x, y)
/// in slide coordinates, or None.
pub fn hit_test_object(objects: &[SlideObject], sx: f64, sy: f64) -> Option<usize> {
    for (oi, obj) in objects.iter().enumerate().rev() {
        match obj {
            SlideObject::TextBox { x, y, w, h, .. }
            | SlideObject::Rect { x, y, w, h, .. }
            | SlideObject::Image { x, y, w, h, .. } => {
                if sx >= *x && sx <= *x + *w && sy >= *y && sy <= *y + *h {
                    return Some(oi);
                }
            }
            // The true outline: a click in an ellipse's bounding-box
            // corner is not a click on the ellipse.
            SlideObject::Shape { kind, x, y, w, h, .. } => {
                if decks_core::engine::shape::contains(kind, *w, *h, sx - *x, sy - *y) {
                    return Some(oi);
                }
            }
            SlideObject::Table { x, y, w, h, .. } | SlideObject::Chart { x, y, w, h, .. } => {
                if sx >= *x && sx <= *x + *w && sy >= *y && sy <= *y + *h {
                    return Some(oi);
                }
            }
            SlideObject::Circle { x: cx, y: cy, r, .. } => {
                let dx = sx - *cx;
                let dy = sy - *cy;
                if dx * dx + dy * dy <= *r * *r { return Some(oi); }
            }
        }
    }
    None
}

// ── Selection Handle Definitions ──────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionHandle {
    TopLeft,
    TopCenter,
    TopRight,
    RightCenter,
    BottomRight,
    BottomCenter,
    BottomLeft,
    LeftCenter,
    Rotate,
}

pub const HANDLE_SIZE: f64 = 8.0;

/// Returns handle hit under canvas coords (cx, cy) if within threshold of object's handles.
pub fn hit_test_handles(
    obj: &SlideObject,
    cx: f64, cy: f64,
    canvas_w: f64, canvas_h: f64,
) -> Option<SelectionHandle> {
    let (ox, oy, slide_w, slide_h) = slide_geometry(canvas_w, canvas_h);
    let (x, y, w, h) = decks_core::undo::obj_bounds(obj);
    let sx = ox + (x / 960.0) * slide_w;
    let sy = oy + (y / 540.0) * slide_h;
    let sw = (w / 960.0) * slide_w;
    let sh = (h / 540.0) * slide_h;

    let rot_y = sy - 20.0;
    let rot_x = sx + sw / 2.0;
    let dist_sq = (cx - rot_x).powi(2) + (cy - rot_y).powi(2);
    if dist_sq <= 8.0 * 8.0 {
        return Some(SelectionHandle::Rotate);
    }

    let positions = [
        (SelectionHandle::TopLeft, sx, sy),
        (SelectionHandle::TopCenter, sx + sw / 2.0, sy),
        (SelectionHandle::TopRight, sx + sw, sy),
        (SelectionHandle::RightCenter, sx + sw, sy + sh / 2.0),
        (SelectionHandle::BottomRight, sx + sw, sy + sh),
        (SelectionHandle::BottomCenter, sx + sw / 2.0, sy + sh),
        (SelectionHandle::BottomLeft, sx, sy + sh),
        (SelectionHandle::LeftCenter, sx, sy + sh / 2.0),
    ];

    // A handle reaches HANDLE_SIZE from its centre, but never past a third
    // of the box: on a small box (a text box at a narrow window's zoom is
    // 15px tall) the top and bottom handles otherwise met in its middle,
    // and a double-click there grabbed a resize handle instead of opening
    // the text.
    let reach_x = HANDLE_SIZE.min((sw / 3.0).max(3.0));
    let reach_y = HANDLE_SIZE.min((sh / 3.0).max(3.0));
    for (handle, hx, hy) in positions {
        if (cx - hx).abs() <= reach_x && (cy - hy).abs() <= reach_y {
            return Some(handle);
        }
    }
    None
}

pub fn draw_handles(cr: &cairo::Context, sx: f64, sy: f64, sw: f64, sh: f64, accent: (f64, f64, f64)) {
    let (ar, ag, ab) = accent;

    // Bounding stroke
    cr.set_source_rgb(ar, ag, ab);
    cr.set_line_width(1.5);
    cr.rectangle(sx - 1.0, sy - 1.0, sw + 2.0, sh + 2.0);
    cr.stroke().unwrap();

    // Rotation handle stem and circle
    let rot_x = sx + sw / 2.0;
    let rot_y = sy - 20.0;
    cr.move_to(rot_x, sy);
    cr.line_to(rot_x, rot_y);
    cr.stroke().unwrap();

    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.arc(rot_x, rot_y, 5.0, 0.0, 2.0 * std::f64::consts::PI);
    cr.fill().unwrap();
    cr.set_source_rgb(ar, ag, ab);
    cr.arc(rot_x, rot_y, 5.0, 0.0, 2.0 * std::f64::consts::PI);
    cr.stroke().unwrap();

    // 8 resize handle boxes
    let positions = [
        (sx, sy),
        (sx + sw / 2.0, sy),
        (sx + sw, sy),
        (sx + sw, sy + sh / 2.0),
        (sx + sw, sy + sh),
        (sx + sw / 2.0, sy + sh),
        (sx, sy + sh),
        (sx, sy + sh / 2.0),
    ];

    let hs = 6.0;
    for (hx, hy) in positions {
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.rectangle(hx - hs / 2.0, hy - hs / 2.0, hs, hs);
        cr.fill().unwrap();
        cr.set_source_rgb(ar, ag, ab);
        cr.set_line_width(1.5);
        cr.rectangle(hx - hs / 2.0, hy - hs / 2.0, hs, hs);
        cr.stroke().unwrap();
    }
}

// ── Main slide rendering ─────────────────────────────────────────────

/// Selection-highlight color, in place of a hardcoded blue
/// (tuna-os/gtk-office-suite#78). `AdwStyleManager::accent_color_rgba()`
/// would be the direct way to ask for this, but it's gated behind
/// libadwaita's v1_6 feature and CI's Ubuntu 24.04 runner only ships
/// libadwaita 1.5 — so this reads the `@accent_bg_color` named CSS color
/// instead, which is a plain GTK4 mechanism available since libadwaita
/// 1.0. `lookup_color` only exists on the (deprecated-since-4.10)
/// StyleContext; there's no non-deprecated widget-level replacement for
/// looking up a *named* color yet.
#[allow(deprecated)]
pub fn accent_rgb(widget: &impl gtk4::prelude::WidgetExt) -> (f64, f64, f64) {
    use gtk4::prelude::StyleContextExt;
    widget
        .style_context()
        .lookup_color("accent_bg_color")
        .map(|c| (c.red() as f64, c.green() as f64, c.blue() as f64))
        .unwrap_or((0.0, 0.5, 1.0))
}

/// The master a slide is drawn against, if it has one that exists.
///
/// `master_id` is a stable id a reader, an undo step or a snapshot may
/// have removed, so an unknown id resolves to no master rather than a
/// positional guess; a slide naming none inherits the first master
/// (what a fresh slide gets) — the same policy as `Deck::master_of`,
/// mirrored here on slices because the renderer only has those. A slide
/// on a layout with a look of its own gets the master with that
/// layout's background and decorations over it (`layouts::effective_master`).
pub fn master_for<'a>(
    slides: &[Slide],
    slide: usize,
    masters: &'a [MasterSlide],
) -> Option<std::borrow::Cow<'a, MasterSlide>> {
    let slide = slides.get(slide)?;
    let m = match slide.master_id {
        Some(id) => masters.iter().find(|m| m.id == id)?,
        None => masters.first()?,
    };
    let own_look = slide.layout_id.and_then(|lid| m.layouts.iter().find(|l| l.id == lid)).is_some_and(|l| l.background.is_some() || !l.shapes.is_empty() || !l.show_master_shapes);
    Some(if own_look {
        std::borrow::Cow::Owned(decks_core::layouts::effective_master(m, slide.layout_id))
    } else {
        std::borrow::Cow::Borrowed(m)
    })
}

/// The font family a slide's **document** text is drawn in: the master's
/// `default_font`, or the renderer's own default when there is no master or
/// it names nothing.
///
/// The blank-and-absent policy itself lives on `MasterSlide::font_family`,
/// because the renderer and both format writers have to agree on it: a
/// font carried into a package that the canvas would not have drawn is a
/// round-trip of something nothing honours, which is the defect this whole
/// row keeps collecting.
///
/// Chrome keeps its own hardcoded face on purpose: the `<image>` placeholder
/// label and the "Slide N" empty-slide indicator are this application's
/// furniture, not the author's content, and a deck whose master asks for a
/// display face should not restyle them.
pub fn master_font_family(master: Option<&MasterSlide>) -> &str {
    master.map(|m| m.font_family()).unwrap_or(MasterSlide::DEFAULT_FONT)
}

/// The pango description slide text is drawn with, at `base_pt` points.
///
/// Built here rather than inline at the draw site so a test can assert the
/// family actually reaches pango. `master_font_family` alone would only
/// prove which string was chosen, not that the renderer put it anywhere —
/// and a resolver whose answer is dropped on the floor is the shape of
/// defect this whole row keeps turning up.
pub fn document_font_description(
    master: Option<&MasterSlide>,
    base_pt: f64,
) -> pango::FontDescription {
    // The family is a name, not a description string: `from_string` reads
    // trailing style words, so "Segoe UI Semilight" became Segoe UI at
    // semilight weight, a lighter and narrower face than the regular one
    // PowerPoint and Impress fall back to when the font is missing, and a
    // banner that wraps in both fitted on one line.
    let mut desc = pango::FontDescription::new();
    desc.set_family(master_font_family(master));
    desc.set_absolute_size(base_pt * 96.0 / 72.0 * pango::SCALE as f64);
    // Text is drawn at the font's text optical size, as Impress and
    // PowerPoint draw it. Left unset, pango sets a variable font's `opsz`
    // axis to the size the text is drawn at, so Adwaita Sans (the GNOME
    // runtime's Segoe UI) took its tighter display cut above 14 pt: a 48 pt
    // title came out 6% narrower than Impress's and kept on one line a title
    // Impress wraps (the CNSC roundtable deck). 14 is the default of the
    // runtime's variable faces; fonts with no `opsz` axis ignore it.
    desc.set_variations(Some(TEXT_OPTICAL_SIZE));
    desc
}

/// The `opsz` slide text is drawn at, whatever its size.
pub const TEXT_OPTICAL_SIZE: &str = "opsz=14";

/// Put a text box's content into `layout`, styled run by run.
///
/// Slides and master decorations share this so that a run style honoured on
/// one is honoured on the other: the master path drew `text` with cairo's
/// toy API and ignored `runs` entirely, which is how a master could carry
/// styling that nothing drew. The empty-`runs` case is not a special style
/// but the absence of one — the box is plain text and `text` is the whole
/// of it.
///
/// `scale` converts a run's point size to the canvas's current zoom; it is
/// the same factor the caller used for the layout's base font.
pub fn set_styled_text(
    layout: &pango::Layout,
    text: &str,
    runs: &[Run],
    scale: f64,
) {
    // A word too long for its line breaks without a hyphen in PowerPoint
    // and Impress ("TECHNOLOG" over "Y"); Pango adds one by default.
    let mut attrs = pango::AttrList::new();
    attrs.insert(pango::AttrInt::new_insert_hyphens(false));
    if runs.is_empty() {
        let kept = break_lines_like_impress(&attrs, text, &[]);
        hang_trailing_spaces(&attrs, text);
        layout.set_text(text);
        layout.set_attributes(Some(&attrs));
        fill_broken_words(layout, &attrs, &kept);
        return;
    }
    let mut buf = String::new();
    // Each linked run's byte range, kept whole below.
    let mut links: Vec<(u32, u32)> = Vec::new();
    // How many pieces this layout's underlines may still be cut into.
    let mut spans_left = decks_core::engine::text_body::MAX_UNDERLINE_SPANS;
    for run in runs {
        let start = buf.len() as u32;
        buf.push_str(&run.text);
        let end = buf.len() as u32;
        let add = |mut a: pango::Attribute| {
            a.set_start_index(start);
            a.set_end_index(end);
            attrs.insert(a);
        };
        if run.style.bold {
            add(pango::AttrInt::new_weight(pango::Weight::Bold).into());
        }
        if run.style.italic {
            add(pango::AttrInt::new_style(pango::Style::Italic).into());
        }
        // Impress lays a linked run out as one field: it breaks nowhere
        // inside, at a hyphen or a slash, and starts a line of its own
        // when it doesn't fit after the text before it.
        if run.style.link.is_some() {
            add(pango::AttrInt::new_allow_breaks(false).into());
            links.push((start, end));
        } else if run.style.field {
            // A field breaks nowhere, even where it is wider than its line
            // (a slide number in a box 8 px wide): LibreOffice lets it run
            // past the box, as a link is not.
            add(pango::AttrInt::new_allow_breaks(false).into());
        }
        // The run's own typeface (pptx a:latin, theme fonts resolved; odp
        // fo:font-family). Without it every run took the master's font.
        if let Some(family) = run.style.font_family.as_deref().filter(|f| !f.trim().is_empty()) {
            add(pango::AttrString::new_family(family).into());
        }
        if run.style.strikethrough {
            add(pango::AttrInt::new_strikethrough(true).into());
        }
        // Capitals as the run asks (pptx `cap="all"` / `cap="small"`), drawn
        // by Pango so the stored text keeps its case: a title typed in lower
        // case under `cap="small"` reads as small capitals in PowerPoint and
        // Impress, and was drawn in lower case.
        if run.style.caps {
            add(pango::AttrInt::new_text_transform(pango::TextTransform::Uppercase).into());
        } else if run.style.small_caps {
            add(pango::AttrInt::new_variant(pango::Variant::SmallCaps).into());
        }
        // The exact size where the reader kept one (a 19 pt run on a
        // 13.33-inch deck is 14.25 pt here, not the 14.5 its half points say).
        // A superscript or subscript run is drawn as Impress draws one
        // from a pptx: at 58% of its size (`DFLT_ESC_PROP`), raised a
        // third of that size or lowered a quarter of it. Drawn full size, a data table's
        // superscript labels were too big for their boxes and wrapped
        // (dashboard-overpayment-project-2019's "CIRN / AC").
        // Character spacing (pptx `spc`, hundredths of a point), at the
        // drawing's scale as the size is: a title set 0.75 pt apart in
        // PowerPoint was drawn tight and narrow (#1404).
        if let Some(cpt) = run.style.letter_spacing_cpt.filter(|c| *c != 0) {
            let px = f64::from(cpt) / 100.0 * scale * 96.0 / 72.0;
            add(pango::AttrInt::new_letter_spacing((px * pango::SCALE as f64).round() as i32).into());
        }
        let full = run.style.size_pt().map(|pt| pt * scale * 96.0 / 72.0 * pango::SCALE as f64).or_else(|| base_size(layout));
        match (run.style.vert_align, full) {
            (Some(v), Some(full)) => {
                add(pango::AttrSize::new_size_absolute((full * ESCAPED_SIZE) as i32).into());
                let rise = match v {
                    VertAlign::Superscript => SUPERSCRIPT_RISE,
                    VertAlign::Subscript => -SUBSCRIPT_DROP,
                };
                add(pango::AttrInt::new_rise((full * rise) as i32).into());
            }
            _ => {
                if let Some(pt) = run.style.size_pt() {
                    let pt = pt * scale;
                    add(pango::AttrSize::new_size_absolute(
                        (pt * 96.0 / 72.0 * pango::SCALE as f64) as i32,
                    )
                    .into());
                }
            }
        }
        // The run's own colour. The readers have always stored it (pptx
        // a:rPr solidFill, odp fo:color) and the writers write it back,
        // but nothing drew it: every run took the canvas text colour
        // (render lab decks/text-styles: red and blue text drawn black).
        // A link takes the theme's hyperlink colour over it.
        if let Some((r, g, b)) = run.style.draw_color().and_then(hex_rgb16) {
            add(pango::AttrColor::new_foreground(r, g, b).into());
        }
        // pptx `a:highlight`: a band behind the run's own glyphs.
        if let Some((r, g, b)) = run.style.highlight_color.as_deref().and_then(hex_rgb16) {
            add(pango::AttrColor::new_background(r, g, b).into());
        }
        // A linked run is drawn underlined, as a link is in PowerPoint and
        // Impress (#1998); Ctrl+click on it opens the link.
        // Impress underlines no tab, at a line's end or inside it, though
        // it underlines spaces: a PDF-converted dashboard's underlined
        // lone tab (a legend swatch's leftover) drew a rule an inch long
        // across its chart's bars.
        // A link that says it has no underline (`u="none"`) is drawn
        // without one, as Impress draws the status report's footer link.
        // These come last for the run: a piece starts after the run does,
        // and Pango searches its whole list for the place of an attribute
        // that starts before the last one it holds.
        if run.style.underline || (run.style.link.is_some() && !run.style.no_underline) {
            for (from, to) in decks_core::engine::text_body::underline_spans(&run.text, &mut spans_left) {
                let mut a: pango::Attribute = pango::AttrInt::new_underline(pango::Underline::Single).into();
                a.set_start_index(start + from as u32);
                a.set_end_index(start + to as u32);
                attrs.insert(a);
            }
        }
    }
    let kept = break_lines_like_impress(&attrs, &buf, &links);
    hang_trailing_spaces(&attrs, &buf);
    layout.set_text(&buf);
    layout.set_attributes(Some(&attrs));
    // A link longer than a whole line can't be kept whole: Impress starts
    // it on a line of its own and breaks it a character at a time, where
    // the line is full, never at its hyphens or slashes; Pango would run
    // it past the box. Such a link is kept whole a line's worth at a time,
    // so the only places it can break are where Impress breaks it.
    if layout.width() > 0 && !links.is_empty() && layout.extents().1.width() > layout.width() {
        // Each link is handed only the attributes that reach into it: a
        // pass over the whole list for every link costs links times
        // attributes, both counts the file's (#2999).
        let mut rest = attrs.attributes().into_iter().peekable();
        let mut reaching: Vec<pango::Attribute> = Vec::new();
        let mut chunks = Vec::new();
        for &(s, e) in &links {
            reaching.extend(std::iter::from_fn(|| rest.next_if(|a| a.start_index() < e)));
            reaching.retain(|a| a.end_index() > s);
            chunks.extend(line_chunks(layout, &reaching, &buf, s, e));
        }
        let _ = attrs.filter(|a| a.type_() == pango::AttrType::AllowBreaks && links.binary_search(&(a.start_index(), a.end_index())).is_ok());
        let kept_whole = chunks.into_iter().map(|(s, e)| {
            let mut a: pango::Attribute = pango::AttrInt::new_allow_breaks(false).into();
            a.set_start_index(s);
            a.set_end_index(e);
            a
        });
        attrs = with_attributes(Some(attrs), kept_whole.collect());
        layout.set_attributes(Some(&attrs));
    }
    fill_broken_words(layout, &attrs, &kept);
}

/// `attrs` and `more` in one new list, as inserting `more` one by one
/// would order them. Pango searches its list for the place of an attribute
/// that starts before the last one it holds, so many such inserts cost the
/// square of their count.
pub(crate) fn with_attributes(attrs: Option<pango::AttrList>, more: Vec<pango::Attribute>) -> pango::AttrList {
    let mut all = attrs.map_or_else(Vec::new, |a| a.attributes());
    all.extend(more);
    all.sort_by_key(|a| a.start_index());
    let out = pango::AttrList::new();
    for a in all {
        out.insert(a);
    }
    out
}

/// Break the lines of `text`, one paragraph, inside its words where Impress
/// does (`impress_line_breaks`). Attributes only, so the text and its
/// indices are unchanged. `links` are left alone: they are kept whole.
/// Returns the byte ranges no line breaks inside.
fn break_lines_like_impress(attrs: &pango::AttrList, text: &str, links: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let breaks = decks_core::engine::line_breaks::impress_line_breaks(text);
    let ranges = |found: Vec<std::ops::Range<usize>>| -> Vec<(u32, u32)> {
        let unlinked = |&(start, end): &(u32, u32)| !links.iter().any(|&(s, e)| start < e && s < end);
        found.into_iter().map(|r| (r.start as u32, r.end as u32)).filter(unlinked).collect()
    };
    let add = |mut a: pango::Attribute, (start, end): (u32, u32)| {
        a.set_start_index(start);
        a.set_end_index(end);
        attrs.insert(a);
    };
    for r in ranges(breaks.before) {
        // Pango lets a line start at a range marked as a word.
        add(pango::AttrInt::new_word().into(), r);
    }
    let kept = ranges(breaks.never);
    for &r in &kept {
        add(pango::AttrInt::new_allow_breaks(false).into(), r);
    }
    kept
}

/// Fill the lines of a word too long for one. Such a word breaks wherever
/// its line is full, and where that is inside a range of `kept` Pango broke
/// a character early, before the slash and not after it. That range is let
/// go where its first character fits the line: the text up to it fills that
/// line, so no earlier one can take it.
fn fill_broken_words(layout: &pango::Layout, attrs: &pango::AttrList, kept: &[(u32, u32)]) {
    if layout.width() <= 0 {
        return;
    }
    let text = layout.text();
    let in_a_word = |at: u32| !text[..at as usize].ends_with(char::is_whitespace);
    let apply = || {
        // Cleared first: the layout holds this very list (see above).
        layout.set_attributes(None);
        layout.set_attributes(Some(attrs));
    };
    let starts = || layout.lines_readonly().iter().skip(1).map(|l| l.start_index() as u32).collect::<Vec<_>>();
    // Each pass settles one line; a slide has no room for more.
    let mut settled = 0;
    for _ in 0..64 {
        let lines = starts();
        let Some(&range) = kept.iter().find(|r| r.0 >= settled && lines.contains(&r.0) && in_a_word(r.0)) else {
            return;
        };
        let let_go = attrs.filter(|a| a.type_() == pango::AttrType::AllowBreaks && (a.start_index(), a.end_index()) == range);
        apply();
        if starts().contains(&range.0) {
            // It does not fit: the line ends before it after all.
            for a in let_go.iter().flat_map(|l| l.attributes()) {
                attrs.insert(a);
            }
            apply();
        }
        settled = range.0 + 1;
    }
}

/// The byte ranges of `buf[start..end]`, a link, that each fill one line of
/// `layout`'s width when the link starts a line and breaks a character at
/// a time; the whole range when it fits on one line.
fn line_chunks(layout: &pango::Layout, attrs: &[pango::Attribute], buf: &str, start: u32, end: u32) -> Vec<(u32, u32)> {
    let alone = pango::Layout::new(&layout.context());
    alone.set_font_description(layout.font_description().as_ref());
    alone.set_text(&buf[start as usize..end as usize]);
    // The link's own attributes, moved to its text alone.
    let own = pango::AttrList::new();
    for a in attrs {
        if a.type_() == pango::AttrType::AllowBreaks || a.end_index() <= start || a.start_index() >= end {
            continue;
        }
        let mut a = a.clone();
        a.set_start_index(a.start_index().max(start) - start);
        a.set_end_index(a.end_index().min(end) - start);
        own.insert(a);
    }
    alone.set_attributes(Some(&own));
    alone.set_width(layout.width());
    alone.set_wrap(pango::WrapMode::Char);
    let starts: Vec<u32> = alone.lines_readonly().iter().map(|l| l.start_index() as u32).chain(std::iter::once(end - start)).collect();
    starts.windows(2).filter(|w| w[1] > w[0]).map(|w| (start + w[0], start + w[1])).collect()
}

/// A superscript's or subscript's size, as a share of its run's
/// (Impress's `DFLT_ESC_PROP`, which its pptx import gives every shifted
/// run), and how far each is raised or lowered, as a share of the full
/// size. Impress shifts a run as far as its `baseline` says; the model
/// keeps only the direction, so these are the shifts PowerPoint's own
/// superscript and subscript come close to (a third up; its subscript's
/// `baseline="-25000"`, which the writer writes, down).
const ESCAPED_SIZE: f64 = 0.58;
const SUPERSCRIPT_RISE: f64 = 0.33;
const SUBSCRIPT_DROP: f64 = 0.25;

/// The layout's base font size in absolute Pango units (device pixels
/// times `pango::SCALE`), for a run that has no size of its own.
fn base_size(layout: &pango::Layout) -> Option<f64> {
    let desc = layout.font_description()?;
    let size = f64::from(desc.size());
    (size > 0.0).then(|| if desc.is_size_absolute() { size } else { size * 96.0 / 72.0 })
}

/// Spaces that end a paragraph take no room: PowerPoint and Impress let
/// them hang past the box's edge, so they neither wrap the last word nor
/// shift a centred line. Pango counts them, and "Phase One & Two
/// Transactions" followed by two spaces wrapped its last word in a box it
/// fits (aiva-progress-dashboard, slide 2). Given zero width, not removed,
/// so the text and its indices are unchanged; a paragraph of nothing but
/// spaces keeps them, as they hold its line open.
fn hang_trailing_spaces(attrs: &pango::AttrList, text: &str) {
    let kept = text.trim_end_matches([' ', '\t', '\u{a0}']).len();
    if kept == 0 || kept == text.len() {
        return;
    }
    let none = pango::Rectangle::new(0, 0, 0, 0);
    let mut a: pango::Attribute = pango::AttrShape::new(&none, &none).into();
    a.set_start_index(kept as u32);
    a.set_end_index(text.len() as u32);
    attrs.insert(a);
}

/// `RRGGBB` (optionally `#`-prefixed) as Pango's 16-bit colour channels.
fn hex_rgb16(hex: &str) -> Option<(u16, u16, u16)> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| v as u16 * 257);
    Some((c(0)?, c(2)?, c(4)?))
}

/// What surrounds a slide: the editor's (grey, a shadow and a border, a
/// margin) or a show's (black, the slide as large as fits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chrome {
    #[default]
    Editor,
    Show,
    /// A slide shown inside other UI (the presenter display): as large as
    /// fits, a hairline border, nothing painted around it.
    Preview,
    /// A slide exported (export.rs): the slide alone, nothing around it
    /// and no border.
    Export,
}

/// The slide's frame on a `w`×`h` canvas for `chrome`.
pub fn slide_frame(width: f64, height: f64, chrome: Chrome) -> (f64, f64, f64, f64) {
    match chrome {
        Chrome::Editor => slide_geometry(width, height),
        // An export is drawn into a box of the deck's own page, 16:9 or
        // not, and the slide is that whole box: positions take each axis's
        // own factor and sizes the horizontal one, as the importers map a
        // page of another size onto the model (`SlideScale`).
        Chrome::Export => (0.0, 0.0, width, height),
        Chrome::Show | Chrome::Preview => fit_page(width, height, 1.0, 0.01),
    }
}

/// A whole slide with `chrome` around it, without editor marks.
pub fn draw_slide_in(cr: &cairo::Context, width: f64, height: f64, slides: &[Slide], index: usize, masters: &[MasterSlide], chrome: Chrome) {
    let objects: Vec<decks_core::magic_move::FrameObject> = slides
        .get(index)
        .map(|s| s.objects.iter().map(|o| decks_core::magic_move::FrameObject { object: o.clone(), opacity: 1.0 }).collect())
        .unwrap_or_default();
    draw_slide_objects(cr, width, height, slides, index, masters, chrome, &objects);
}

/// A slide's background and master with `objects` (each at its opacity)
/// instead of the slide's own: one moment of a build or a Magic Move.
/// Objects are clipped to the slide, so a build moving in from beyond an
/// edge enters from the edge.
#[allow(clippy::too_many_arguments)]
pub fn draw_slide_objects(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    slides: &[Slide],
    index: usize,
    masters: &[MasterSlide],
    chrome: Chrome,
    objects: &[decks_core::magic_move::FrameObject],
) {
    draw_slide_objects_at(cr, (width, height), &SlideView::new(slides, index, masters), chrome, objects);
}

/// `slide` as a show presents it, taken out of its deck, where it stood
/// `at`: what a transition slides and fades.
pub fn draw_slide_alone(cr: &cairo::Context, width: f64, height: f64, slide: &Slide, at: SlidePosition, masters: &[MasterSlide]) {
    let objects: Vec<_> = slide.objects.iter().map(|o| decks_core::magic_move::FrameObject { object: o.clone(), opacity: 1.0 }).collect();
    draw_slide_objects_at(cr, (width, height), &SlideView::alone(slide, at, masters), Chrome::Show, &objects);
}

/// The slide being drawn: one of `slides`, over `masters`, and where it
/// stands in its deck, which its slide number says.
pub struct SlideView<'a> {
    slides: &'a [Slide],
    index: usize,
    masters: &'a [MasterSlide],
    at: SlidePosition,
}

impl<'a> SlideView<'a> {
    fn new(slides: &'a [Slide], index: usize, masters: &'a [MasterSlide]) -> Self {
        SlideView { slides, index, masters, at: SlidePosition::of(index, slides) }
    }

    /// A slide taken out of its deck, as a transition draws one, where it
    /// stood `at`.
    pub fn alone(slide: &'a Slide, at: SlidePosition, masters: &'a [MasterSlide]) -> Self {
        SlideView { slides: std::slice::from_ref(slide), index: 0, masters, at }
    }
}

fn draw_slide_objects_at(
    cr: &cairo::Context,
    size: (f64, f64),
    view: &SlideView,
    chrome: Chrome,
    objects: &[decks_core::magic_move::FrameObject],
) {
    let (frame, bg) = draw_slide_view_base(cr, size, view, chrome);
    let master = master_for(view.slides, view.index, view.masters);
    let master = master.as_deref();
    let _ = cr.save();
    cr.rectangle(frame.0, frame.1, frame.2, frame.3);
    cr.clip();
    for f in objects {
        if f.opacity <= 0.001 {
            continue;
        }
        if f.opacity >= 0.999 {
            draw_object(cr, &f.object, frame, bg, master);
        } else {
            cr.push_group();
            draw_object(cr, &f.object, frame, bg, master);
            let _ = cr.pop_group_to_source();
            let _ = cr.paint_with_alpha(f.opacity);
        }
    }
    let _ = cr.restore();
}

/// A slide's frame on the canvas `(x, y, w, h)` and the background colour
/// (Cairo channels) text contrasts with.
pub type SlideFrame = ((f64, f64, f64, f64), (f64, f64, f64));

/// Everything under a slide's objects: the canvas around it, its shadow,
/// its background (the master's when the slide has none) and the master's
/// decorations. Returns the slide's frame on the canvas and the background
/// colour text contrasts with. Shared by the editor and Magic Move frames.
pub fn draw_slide_base(
    cr: &cairo::Context, width: f64, height: f64,
    slides: &[Slide], slide: usize, masters: &[MasterSlide], chrome: Chrome,
) -> SlideFrame {
    draw_slide_view_base(cr, (width, height), &SlideView::new(slides, slide, masters), chrome)
}

/// `draw_slide_base` for a [`SlideView`].
pub fn draw_slide_view_base(cr: &cairo::Context, (width, height): (f64, f64), view: &SlideView, chrome: Chrome) -> SlideFrame {
    let SlideView { slides, index: slide, masters, at } = *view;
    use_slide_font_rendering(cr);
    let (ox, oy, slide_w, slide_h) = slide_frame(width, height, chrome);
    if chrome == Chrome::Show {
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.paint().unwrap();
    } else if chrome == Chrome::Editor {
        let (r, g, b) = suite_common::canvas_backdrop();
        cr.set_source_rgb(r, g, b);
        cr.paint().unwrap();
        // A soft shadow, a little below: rings that add up towards the edge.
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.018);
        for spread in [1.0, 2.0, 3.0, 4.0, 5.0] {
            cr.rectangle(ox - spread, oy - spread + 1.5, slide_w + spread * 2.0, slide_h + spread * 2.0);
            cr.fill().unwrap();
        }
    }

    // Slide background: the slide's own when it states one, else its
    // layout's and master's (folded into the effective master above),
    // else the documented fallback. An explicit white slide on a coloured
    // master stays white (DCK-006).
    // Captured for the text-color contrast check below
    // (tuna-os/gtk-office-suite#78).
    let mut slide_bg_rgb: (f64, f64, f64) = (1.0, 1.0, 1.0);
    if slide < slides.len() {
        let slide_bg = &slides[slide].background;
        let master = master_for(slides, slide, masters);
        let master_bg = master.as_deref().map(|m| m.background.as_str()).unwrap_or("");
        let bg: &str = decks_core::layouts::resolve_background(slide_bg, None, master_bg);
        let resolved_bg = if bg == "#ffffff" {
            (1.0, 1.0, 1.0)
        } else if bg.starts_with('#') && bg.len() >= 7 {
            let r = u8::from_str_radix(&bg[1..3], 16).unwrap_or(255) as f64 / 255.0;
            let g = u8::from_str_radix(&bg[3..5], 16).unwrap_or(255) as f64 / 255.0;
            let b = u8::from_str_radix(&bg[5..7], 16).unwrap_or(255) as f64 / 255.0;
            (r, g, b)
        } else { (1.0, 1.0, 1.0) };
        cr.set_source_rgb(resolved_bg.0, resolved_bg.1, resolved_bg.2);
        slide_bg_rgb = resolved_bg;
    } else { cr.set_source_rgb(1.0, 1.0, 1.0); }
    cr.rectangle(ox, oy, slide_w, slide_h);
    cr.fill().unwrap();
    // The gradient or picture the slide's background, or the one it
    // inherits, is filled with, over its colour (a gradient's average).
    if let Some(s) = slides.get(slide) {
        let master = master_for(slides, slide, masters);
        let (gradient, picture) = decks_core::layouts::background_paint(s, master.as_deref());
        if let Some(gradient) = gradient {
            cr.set_source(gradient_pattern(gradient, (ox, oy, slide_w, slide_h))).unwrap();
            cr.rectangle(ox, oy, slide_w, slide_h);
            cr.fill().unwrap();
        }
        if let Some(picture) = picture {
            if let Some(mean) = draw_background_picture(cr, picture, (ox, oy, slide_w, slide_h)) {
                let (a, under) = (picture.alpha.unwrap_or(1.0), slide_bg_rgb);
                let mix = |over: f64, under: f64| over * a + under * (1.0 - a);
                slide_bg_rgb = (mix(mean.0, under.0), mix(mean.1, under.1), mix(mean.2, under.2));
            }
        }
    }

    if chrome == Chrome::Editor || chrome == Chrome::Preview {
        // A hairline that reads on a white slide and a coloured one alike.
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.15);
        cr.set_line_width(1.0);
        cr.rectangle(ox, oy, slide_w, slide_h);
        cr.stroke().unwrap();
    }

    // Draw master slide shapes (background pattern, logos, headers)
    if let Some(master) = master_for(slides, slide, masters) {
        let master: &MasterSlide = &master;
        let fields = slides.get(slide).map(|s| s.fields.clone()).unwrap_or_default();
        for obj in master.shapes.iter().filter_map(|o| decks_core::page_fields::on_slide(o, &fields, at)) {
            let obj = &*obj;
            cr.save().unwrap();
            // Decoration belongs to the slide: what runs off its edge (a
            // theme's hill) is not drawn on the desk around it.
            cr.rectangle(ox, oy, slide_w, slide_h);
            cr.clip();
            // Render master shapes with reduced opacity
            match obj {
                SlideObject::Rect { x, y, w, h, .. } => {
                    let sx = ox + (x / 960.0) * slide_w;
                    let sy = oy + (y / 540.0) * slide_h;
                    let sw = (w / 960.0) * slide_w;
                    let sh = (h / 540.0) * slide_h;
                    cr.set_source_rgba(0.8, 0.8, 0.8, 0.3);
                    cr.rectangle(sx, sy, sw, sh);
                    cr.fill().unwrap();
                }
                // Text on the master (a footer, a slide number) is drawn as
                // a slide's text box is, in its own look and the master's
                // font, with this slide's number and texts already in it
                // (`page_fields::on_slide`). It used to be drawn grey at 40%
                // and nudged 4 px, whatever the file said.
                SlideObject::TextBox { .. } => {
                    draw_object(cr, obj, (ox, oy, slide_w, slide_h), slide_bg_rgb, Some(master));
                }
                // A styled shape (an odp master's, a theme's decoration)
                // carries its own paint, and a picture (a logo, a band of
                // colour) is itself: drawn as on a slide.
                SlideObject::Shape { .. } | SlideObject::Image { .. } => {
                    draw_object(cr, obj, (ox, oy, slide_w, slide_h), slide_bg_rgb, Some(master));
                }
                _ => {}
            }
            cr.restore().unwrap();
        }
    }

    ((ox, oy, slide_w, slide_h), slide_bg_rgb)
}

/// An empty layout placeholder, while editing: a dashed outline and its
/// prompt ("Click to add title"), dimmed. Never drawn in a show, a
/// thumbnail or an export, which is where an empty box is simply empty.
fn draw_placeholder_prompt(cr: &cairo::Context, obj: &SlideObject, rect: (f64, f64, f64, f64), scale: f64, bg: (f64, f64, f64)) {
    let SlideObject::TextBox { text, body, .. } = obj else { return };
    let Some(role) = body.placeholder.filter(|_| text.is_empty()) else { return };
    let dark = 0.299 * bg.0 + 0.587 * bg.1 + 0.114 * bg.2 < 0.5;
    let ink = if dark { 1.0 } else { 0.0 };
    let (x, y, w, h) = rect;
    let _ = cr.save();
    cr.set_source_rgba(ink, ink, ink, 0.35);
    cr.set_line_width(1.0);
    cr.set_dash(&[4.0, 3.0], 0.0);
    cr.rectangle(x, y, w, h);
    let _ = cr.stroke();
    let layout = pangocairo::functions::create_layout(cr);
    let size = if role == decks_core::layouts::Placeholder::Title { 28.0 } else { 18.0 };
    // The editor's furniture, like the "Slide N" caption: not the author's font.
    let mut desc = pango::FontDescription::from_string("Sans");
    desc.set_absolute_size(size * scale * pango::SCALE as f64);
    layout.set_font_description(Some(&desc));
    layout.set_text(role.prompt());
    let (tw, th) = layout.pixel_size();
    cr.set_source_rgba(ink, ink, ink, 0.45);
    cr.move_to(x + (w - tw as f64) / 2.0, y + (h - th as f64) / 2.0);
    pangocairo::functions::show_layout(cr, &layout);
    let _ = cr.restore();
}

/// A text box being edited in place (DCK-007): the session's working
/// copy drawn in place of the box at z-position `index`, with its caret or
/// selection (bytes of its text). The document is not touched; this is
/// the editor's preview, transformed exactly as the box is.
pub struct TextPreview {
    pub index: usize,
    pub object: SlideObject,
    pub range: (usize, usize),
}

#[allow(clippy::too_many_arguments)]
pub fn draw_slide_multi(
    cr: &cairo::Context, width: f64, height: f64,
    slides: &[Slide], slide: usize, selected_indices: &std::collections::HashSet<usize>,
    marquee: Option<(f64, f64, f64, f64)>,
    masters: &[MasterSlide], accent: (f64, f64, f64),
    preview: Option<&TextPreview>,
) {
    use_slide_font_rendering(cr);
    let (ar, ag, ab) = accent;
    let ((ox, oy, slide_w, slide_h), slide_bg_rgb) = draw_slide_base(cr, width, height, slides, slide, masters, Chrome::Editor);

    // Draw objects
    if slide < slides.len() {
        let master = master_for(slides, slide, masters);
        let master = master.as_deref();
        let frame = (ox, oy, slide_w, slide_h);
        for (oi, obj) in slides[slide].objects.iter().enumerate() {
            let editing = preview.filter(|p| p.index == oi);
            let obj = editing.map_or(obj, |p| &p.object);
            let rect = draw_object(cr, obj, frame, slide_bg_rgb, master);
            draw_placeholder_prompt(cr, obj, rect, slide_w / 960.0, slide_bg_rgb);
            if let Some(p) = editing {
                draw_text_range(cr, &p.object, frame, master, p.range, (ar, ag, ab));
            }
            if selected_indices.contains(&oi) {
                draw_selection(cr, selected_indices.len(), rect, (ar, ag, ab));
            }
        }
    }

    // Marquee drag rectangle
    if let Some((mx, my, mw, mh)) = marquee {
        let msx = ox + (mx / 960.0) * slide_w;
        let msy = oy + (my / 540.0) * slide_h;
        let msw = (mw / 960.0) * slide_w;
        let msh = (mh / 540.0) * slide_h;

        cr.set_source_rgba(ar, ag, ab, 0.15);
        cr.rectangle(msx, msy, msw, msh);
        cr.fill().unwrap();
        cr.set_source_rgba(ar, ag, ab, 0.8);
        cr.set_line_width(1.0);
        cr.set_dash(&[4.0, 4.0], 0.0);
        cr.rectangle(msx, msy, msw, msh);
        cr.stroke().unwrap();
        cr.set_dash(&[], 0.0);
    }

    // Empty slide indicator, where the slide's footer isn't.
    if slides.get(slide).is_some_and(|s| s.objects.is_empty() && !s.fields.show_footer) {
        cr.set_source_rgba(0.5, 0.5, 0.5, 0.5);
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        cr.set_font_size(14.0);
        let text = format!("Slide {}", slide + 1);
        let extents = cr.text_extents(&text).unwrap();
        cr.move_to(ox + (slide_w - extents.width()) / 2.0, oy + slide_h - 20.0);
        cr.show_text(&text).unwrap();
    }
}

/// Draw a chart in its box `(sx, sy, sw, sh)`, in the slide's own units
/// scaled by `slide_w / 960`.
fn draw_chart_object(
    cr: &cairo::Context,
    chart: &decks_core::engine::chart::ChartData,
    frame: (f64, f64, f64, f64),
    slide_w: f64,
) {
    let (sx, sy, sw, sh) = frame;
    let k = (slide_w / 960.0).max(1e-6);
    cr.save().unwrap();
    cr.translate(sx, sy);
    cr.scale(k, k);
    let (w, h) = (sw / k, sh / k);
    cr.rectangle(0.0, 0.0, w, h);
    cr.clip();
    if chart.is_rich() {
        // Every series over the first's categories, stacked,
        // labelled or axis-less as the file draws them (#2327).
        let categories: Vec<String> = chart.points.iter().map(|p| p.0.clone()).collect();
        let all = chart.all_series();
        let series: Vec<suite_common::charts::Series> = all
            .iter()
            .map(|(name, values)| suite_common::charts::Series {
                name: (!name.trim().is_empty()).then_some(*name),
                values: values.as_slice(),
            })
            .collect();
        let colors: Vec<Option<(f64, f64, f64)>> = chart
            .point_colors
            .iter()
            .map(|c| c.map(|[r, g, b]| (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)))
            .collect();
        let series_colors: Vec<Option<(f64, f64, f64)>> = chart
            .series_colors
            .iter()
            .map(|c| c.map(|[r, g, b]| (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)))
            .collect();
        // Hand-placed labels' offsets, fractions of the chart, in the
        // drawing's units.
        let label_offsets: Vec<Option<(f64, f64)>> = chart.label_offsets.iter().map(|o| o.map(|[x, y]| (x * w, y * h))).collect();
        let opts = suite_common::charts::Options {
            stacked: chart.stacked,
            percent_stacked: chart.percent_stacked,
            labels: chart.labels,
            hide_value_axis: chart.hide_value_axis,
            hole: chart.hole as f64 / 100.0,
            point_colors: &colors,
            no_legend: chart.no_legend,
            transparent: chart.transparent,
            horizontal: chart.horizontal,
            reversed: chart.reversed,
            percent: chart.percent,
            text_color: chart.text_color.map(|[r, g, b]| (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)),
            // Hundredths of a point on the model's slide (the
            // reader scaled the file's), in the model's units
            // of 96 to the inch.
            text_px: chart.text_size.map(|v| v as f64 / 100.0 * 96.0 / 72.0),
            text_bold: chart.text_bold,
            legend_bold: chart.legend_bold,
            series_colors: &series_colors,
            gap: chart.gap.map(f64::from),
            hide_category_axis: chart.hide_category_axis,
            title: chart.title.as_ref().map(|t| t.text.as_str()),
            title_px: chart.title.as_ref().and_then(|t| t.size).map(|v| v as f64 / 100.0 * 96.0 / 72.0),
            title_bold: chart.title.as_ref().is_some_and(|t| t.bold),
            title_color: chart.title.as_ref().and_then(|t| t.color).map(|[r, g, b]| (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)),
            label_texts: &chart.label_texts,
            legend_color: chart.legend_color.map(|[r, g, b]| (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)),
            legend_below: chart.legend_below,
            pie_inset: Some(chart.pie_inset.unwrap_or(decks_core::engine::chart::ChartData::PIE_INSET)),
            plot: chart.plot,
            plot_outer: chart.plot_outer,
            unlabelled: &chart.unlabelled,
            label_offsets: &label_offsets,
        };
        suite_common::charts::draw_chart_with(cr, &categories, &series, chart.kind, w, h, &opts);
    } else {
        suite_common::charts::draw_chart(cr, &chart.points, chart.kind, w, h, chart.legend());
    }
    cr.restore().unwrap();
}

/// Draw one slide object in the slide frame `(ox, oy, slide_w, slide_h)`
/// (canvas pixels), text that names no colour contrasting with
/// `slide_bg_rgb`. Returns the object's box on the canvas, for selection
/// handles. Shared by the editor canvas and Magic Move's frames.
pub fn draw_object(
    cr: &cairo::Context,
    obj: &SlideObject,
    frame: (f64, f64, f64, f64),
    slide_bg_rgb: (f64, f64, f64),
    master: Option<&MasterSlide>,
) -> (f64, f64, f64, f64) {
    let (ox, oy, slide_w, slide_h) = frame;
    let rot = obj.rotation();
    cr.save().unwrap();
    let (x, y, w, h) = decks_core::undo::obj_bounds(obj);
    let sx = ox + (x / 960.0) * slide_w;
    let sy = oy + (y / 540.0) * slide_h;
    let sw = (w / 960.0) * slide_w;
    let sh = (h / 540.0) * slide_h;

    if rot != 0.0 {
        let cx = sx + sw / 2.0;
        let cy = sy + sh / 2.0;
        cr.translate(cx, cy);
        cr.rotate(rot.to_radians());
        cr.translate(-cx, -cy);
    }

    match obj {
        SlideObject::TextBox { text, runs, body, .. } => {
            // The shape the text sits in, under it.
            if let Some(frame) = &body.frame {
                draw_shape(cr, &frame.kind, &frame.style, (sx, sy, sw, sh), slide_w / 960.0);
            }
            // The colour for runs that name none; runs read from a
            // file carry the colour their styles resolve to.
            let luminance = 0.299 * slide_bg_rgb.0 + 0.587 * slide_bg_rgb.1 + 0.114 * slide_bg_rgb.2;
            if luminance < 0.5 {
                cr.set_source_rgb(0.95, 0.95, 0.95);
            } else {
                cr.set_source_rgb(0.1, 0.1, 0.1);
            }
            let scale = slide_w / 960.0;
            let desc = document_font_description(master, 18.0 * scale);
            // Every box is laid out as Impress lays it out, paragraph by
            // paragraph: the old single plain layout (no paragraph styles,
            // a 4 px inset) drew a file's plain text box apart from
            // Impress (#1392).
            let mut body = std::borrow::Cow::Borrowed(body);
            if body.columns.is_some() {
                // An export's frame can be the deck's own shape.
                body.to_mut().text_factor = body.text_factor.in_frame((slide_w, slide_h));
            }
            crate::text_render::draw_text_body(cr, text, runs, &body, (sx, sy, sw, sh), (scale, slide_h / 540.0), &desc, crate::text_render::Pitch::Slide);
        }
        SlideObject::Rect { .. } => {
            cr.set_source_rgb(0.3, 0.5, 0.9);
            cr.rectangle(sx, sy, sw, sh);
            cr.fill().unwrap();
        }
        SlideObject::Shape { kind, style, .. } => {
            draw_shape(cr, kind, style, (sx, sy, sw, sh), slide_w / 960.0);
        }
        SlideObject::Table { table, .. } => {
            let desc = document_font_description(master, 18.0 * slide_w / 960.0);
            draw_table(cr, table, (sx, sy, sw, sh), (slide_w / 960.0, slide_h / 540.0), &desc);
        }
        // Drawn by Tables' renderer in the slide's own units (its text is
        // 10 pt of a 960-wide slide) and scaled with the slide, so it
        // stays vector in a PDF export.
        SlideObject::Chart { chart, .. } => draw_chart_object(cr, chart, (sx, sy, sw, sh), slide_w),
        SlideObject::Circle { x: cx_slide, y: cy_slide, r: r_slide, .. } => {
            let cx = ox + (cx_slide / 960.0) * slide_w;
            let cy = oy + (cy_slide / 540.0) * slide_h;
            let radius = (r_slide / 540.0) * slide_h;
            cr.set_source_rgb(0.9, 0.3, 0.2);
            cr.arc(cx, cy, radius, 0.0, 2.0 * std::f64::consts::PI);
            cr.fill().unwrap();
        }
        SlideObject::Image { path, crop, .. } => {
            if let Some(img_surf) = load_image(path) {
                // What PowerPoint and Impress draw: the part of the source
                // the crop leaves, stretched to the picture's box.
                let (cx, cy, cw, ch) = crop.source_rect(img_surf.width() as f64, img_surf.height() as f64);
                // A picture with no area, or cropped to none, draws nothing:
                // its scale would be 0 or infinite, which Cairo refuses.
                if [sw, sh, cw, ch].iter().all(|v| v.is_finite() && *v > 0.0) {
                    cr.save().unwrap();
                    cr.rectangle(sx, sy, sw, sh);
                    cr.clip();
                    cr.translate(sx, sy);
                    // A mirrored picture is mirrored within its box.
                    if crop.flip_h {
                        cr.translate(sw, 0.0);
                        cr.scale(-1.0, 1.0);
                    }
                    if crop.flip_v {
                        cr.translate(0.0, sh);
                        cr.scale(1.0, -1.0);
                    }
                    cr.scale(sw / cw, sh / ch);
                    cr.set_source_surface(&img_surf, -cx, -cy).unwrap();
                    cr.paint().unwrap();
                    cr.restore().unwrap();
                }
            } else {
                cr.set_source_rgb(0.92, 0.92, 0.92);
                cr.rectangle(sx, sy, sw, sh);
                cr.fill().unwrap();
                cr.set_source_rgb(0.6, 0.6, 0.6);
                cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
                cr.set_font_size(11.0);
                let txt = "<image>";
                let ext = cr.text_extents(txt).unwrap();
                cr.move_to(sx + (sw - ext.width()) / 2.0, sy + (sh + ext.height()) / 2.0);
                cr.show_text(txt).unwrap();
            }
        }
    }
    cr.restore().unwrap();
    (sx, sy, sw, sh)
}

/// A text box's box on the canvas `(x, y, w, h)` in the slide `frame`, and
/// the rotation the canvas draws it with, about the box's centre.
fn text_box_frame(obj: &SlideObject, frame: (f64, f64, f64, f64)) -> ((f64, f64, f64, f64), f64) {
    let (ox, oy, slide_w, slide_h) = frame;
    let (x, y, w, h) = decks_core::undo::obj_bounds(obj);
    ((ox + (x / 960.0) * slide_w, oy + (y / 540.0) * slide_h, (w / 960.0) * slide_w, (h / 540.0) * slide_h), obj.rotation())
}

/// The caret (a bar) or selection (a tint) of a text box being edited,
/// on its text as the canvas lays it out and rotated with the box.
fn draw_text_range(
    cr: &cairo::Context,
    obj: &SlideObject,
    frame: (f64, f64, f64, f64),
    master: Option<&MasterSlide>,
    range: (usize, usize),
    (ar, ag, ab): (f64, f64, f64),
) {
    let SlideObject::TextBox { text, runs, body, .. } = obj else { return };
    let (rect, rot) = text_box_frame(obj, frame);
    let (sx, sy, sw, sh) = rect;
    let _ = cr.save();
    if rot != 0.0 {
        cr.translate(sx + sw / 2.0, sy + sh / 2.0);
        cr.rotate(rot.to_radians());
        cr.translate(-(sx + sw / 2.0), -(sy + sh / 2.0));
    }
    let scale = frame.2 / 960.0;
    let desc = document_font_description(master, 18.0 * scale);
    let rects = crate::text_render::range_rects(cr, text, runs, body, rect, scale, &desc, range);
    if range.0 == range.1 {
        cr.set_source_rgb(ar, ag, ab);
    } else {
        cr.set_source_rgba(ar, ag, ab, 0.3);
    }
    for (x, y, w, h) in rects {
        cr.rectangle(x, y, w, h);
    }
    let _ = cr.fill();
    let _ = cr.restore();
}

/// The byte offset in text box `obj`'s text under the canvas point
/// `(cx, cy)`, the box drawn in the slide `frame`: where a double-click
/// puts the caret. A rotated box is measured in its own frame.
pub fn text_offset_at(obj: &SlideObject, frame: (f64, f64, f64, f64), master: Option<&MasterSlide>, (cx, cy): (f64, f64)) -> Option<usize> {
    let SlideObject::TextBox { text, runs, body, .. } = obj else { return None };
    let (rect, rot) = text_box_frame(obj, frame);
    let (sx, sy, sw, sh) = rect;
    let (mx, my) = (sx + sw / 2.0, sy + sh / 2.0);
    let (sin, cos) = (-rot).to_radians().sin_cos();
    let (dx, dy) = (cx - mx, cy - my);
    let point = (mx + dx * cos - dy * sin, my + dx * sin + dy * cos);
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    use_slide_font_rendering(&cr);
    let scale = frame.2 / 960.0;
    let desc = document_font_description(master, 18.0 * scale);
    Some(crate::text_render::offset_at(&cr, text, runs, body, rect, scale, &desc, point))
}

/// Smart guides (decks_core::guides) in the accent colour: solid lines
/// for alignment, and for equal spacing and matched sizes a line with end
/// ticks across each measured gap or side.
pub fn draw_guides(cr: &cairo::Context, width: f64, height: f64, guides: &[decks_core::guides::Guide], accent: (f64, f64, f64)) {
    use decks_core::guides::GuideKind;
    if guides.is_empty() {
        return;
    }
    let (ox, oy, sw, sh) = slide_geometry(width, height);
    let (kx, ky) = (sw / 960.0, sh / 540.0);
    let _ = cr.save();
    cr.set_source_rgb(accent.0, accent.1, accent.2);
    cr.set_line_width(1.0);
    for g in guides {
        // Canvas coordinates, on the half pixel so a 1 px line is crisp.
        let (x0, y0, x1, y1) = if g.vertical {
            let x = (ox + g.at * kx).round() + 0.5;
            (x, oy + g.from * ky, x, oy + g.to * ky)
        } else {
            let y = (oy + g.at * ky).round() + 0.5;
            (ox + g.from * kx, y, ox + g.to * kx, y)
        };
        cr.move_to(x0, y0);
        cr.line_to(x1, y1);
        if matches!(g.kind, GuideKind::Spacing | GuideKind::Size) {
            let t = 4.0;
            for (x, y) in [(x0, y0), (x1, y1)] {
                if g.vertical {
                    cr.move_to(x - t, y);
                    cr.line_to(x + t, y);
                } else {
                    cr.move_to(x, y - t);
                    cr.line_to(x, y + t);
                }
            }
        }
    }
    let _ = cr.stroke();
    let _ = cr.restore();
}

/// Handles for a single selection, an outline for one of several.
fn draw_selection(cr: &cairo::Context, count: usize, rect: (f64, f64, f64, f64), accent: (f64, f64, f64)) {
    let (sx, sy, sw, sh) = rect;
    if count == 1 {
        draw_handles(cr, sx, sy, sw, sh, accent);
    } else {
        cr.set_source_rgb(accent.0, accent.1, accent.2);
        cr.set_line_width(1.5);
        cr.rectangle(sx - 1.0, sy - 1.0, sw + 2.0, sh + 2.0);
        cr.stroke().unwrap();
    }
}

/// Draw a preset shape's outline in the box `(x, y, w, h)` (canvas pixels),
/// then fill and stroke it in its own style. `scale` is canvas pixels per
/// model unit, for the stroke width.
pub fn draw_shape(
    cr: &cairo::Context,
    kind: &decks_core::engine::shape::ShapeKind,
    style: &decks_core::engine::shape::ShapeStyle,
    (x, y, w, h): (f64, f64, f64, f64),
    scale: f64,
) {
    use decks_core::engine::shape::{is_elliptical, is_line, outline, ShapeKind};
    cr.new_path();
    match kind {
        // A line (a separator rule, a connector) is its outline alone,
        // corner to corner; a horizontal one has no height at all.
        k if is_line(k) => {
            cr.move_to(x, y);
            cr.line_to(x + w, y + h);
            paint_effects(cr, style, scale, false);
            paint_path(cr, style, (x, y, w, h), scale, false, true);
            cr.new_path();
            return;
        }
        ShapeKind::Freeform(paths) => {
            // Its filled paths filled, then its outlined paths outlined: a
            // chart's axis line is outlined and not filled.
            for p in paths.iter().filter(|p| p.fill) {
                trace_freeform(cr, p, (x, y, w, h));
            }
            paint_effects(cr, style, scale, true);
            let style = &*without_effects(style);
            paint_path(cr, style, (x, y, w, h), scale, true, false);
            cr.new_path();
            for p in paths.iter().filter(|p| p.stroke) {
                trace_freeform(cr, p, (x, y, w, h));
            }
            paint_path(cr, style, (x, y, w, h), scale, false, true);
            cr.new_path();
            return;
        }
        k if is_elliptical(k) => {
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            cr.save().unwrap();
            cr.translate(x + w / 2.0, y + h / 2.0);
            cr.scale(w / 2.0, h / 2.0);
            cr.arc(0.0, 0.0, 1.0, 0.0, 2.0 * std::f64::consts::PI);
            cr.restore().unwrap();
        }
        ShapeKind::RoundRect { radius } => {
            let r = radius.clamp(0.0, 0.5) * w.min(h);
            let pi = std::f64::consts::PI;
            cr.new_sub_path();
            cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
            cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
            cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
            cr.arc(x + r, y + r, r, pi, 1.5 * pi);
            cr.close_path();
        }
        _ => {
            // Each layer painted over the one before (a cube's faces); a hole
            // in a layer (a donut's) is a subpath wound against it. The
            // effects are cast once, from every layer together, under all.
            let layers = outline(kind, w, h).unwrap_or_default();
            if style.glow.is_some() || style.shadow.is_some() {
                for layer in &layers {
                    for poly in layer {
                        for (i, (px, py)) in poly.iter().enumerate() {
                            if i == 0 {
                                cr.move_to(x + px, y + py);
                            } else {
                                cr.line_to(x + px, y + py);
                            }
                        }
                        cr.close_path();
                    }
                }
                paint_effects(cr, style, scale, true);
                cr.new_path();
            }
            let style = &*without_effects(style);
            for layer in layers {
                for poly in layer {
                    for (i, (px, py)) in poly.into_iter().enumerate() {
                        if i == 0 {
                            cr.move_to(x + px, y + py);
                        } else {
                            cr.line_to(x + px, y + py);
                        }
                    }
                    cr.close_path();
                }
                paint_path(cr, style, (x, y, w, h), scale, true, true);
                cr.new_path();
            }
            return;
        }
    }
    paint_effects(cr, style, scale, true);
    paint_path(cr, &without_effects(style), (x, y, w, h), scale, true, true);
    cr.new_path();
}

/// Paint the current path blurred, for a shadow or a glow: filled if
/// `filled`, outlined `stroke` wide if given, rendered into an alpha mask
/// at device resolution, box-blurred three times (near enough a Gaussian of
/// half the radius, as DrawingML's `blurRad` and LibreOffice draw it), then
/// painted through in the colour. False, with nothing painted, when the
/// mask would be too big to blur.
fn blurred(cr: &cairo::Context, blur: f64, filled: bool, stroke: Option<f64>, (r, g, b, a): (f64, f64, f64, f64)) -> bool {
    let m = cr.matrix();
    // The radius in device pixels, along the context's scale.
    let dev_blur = blur * (m.xx() * m.yy() - m.xy() * m.yx()).abs().sqrt();
    let (mut x1, mut y1, mut x2, mut y2) = cr.fill_extents().unwrap();
    if let Some(width) = stroke {
        cr.set_line_width(width);
        let (sx1, sy1, sx2, sy2) = cr.stroke_extents().unwrap();
        (x1, y1, x2, y2) = (x1.min(sx1), y1.min(sy1), x2.max(sx2), y2.max(sy2));
    }
    let corners = [(x1, y1), (x2, y1), (x1, y2), (x2, y2)].map(|(x, y)| cr.user_to_device(x, y));
    let pad = (2.0 * dev_blur).ceil() + 2.0;
    let bx = corners.iter().map(|c| c.0).fold(f64::INFINITY, f64::min).floor() - pad;
    let by = corners.iter().map(|c| c.1).fold(f64::INFINITY, f64::min).floor() - pad;
    let ex = corners.iter().map(|c| c.0).fold(f64::NEG_INFINITY, f64::max).ceil() + pad;
    let ey = corners.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max).ceil() + pad;
    let (w, h) = (ex - bx, ey - by);
    if !(w > 0.0 && h > 0.0 && w * h <= 16_000_000.0) {
        return false;
    }
    let Ok(mut mask) = cairo::ImageSurface::create(cairo::Format::A8, w as i32, h as i32) else { return false };
    {
        let Ok(mc) = cairo::Context::new(&mask) else { return false };
        let path = cr.copy_path().unwrap();
        mc.translate(-bx, -by);
        mc.transform(m);
        mc.append_path(&path);
        mc.set_source_rgba(0.0, 0.0, 0.0, 1.0);
        if filled {
            mc.fill_preserve().unwrap();
        }
        if let Some(width) = stroke {
            mc.set_line_width(width);
            mc.stroke().unwrap();
        }
    }
    mask.flush();
    let stride = mask.stride() as usize;
    let (w, h) = (w as usize, h as usize);
    {
        let Ok(mut data) = mask.data() else { return false };
        // Three box passes of this half-width give a Gaussian of sigma
        // blur / 2.
        let sigma = dev_blur / 2.0;
        let radius = (((12.0 * sigma * sigma / 3.0 + 1.0).sqrt() - 1.0) / 2.0).round().max(1.0) as usize;
        let mut line = Vec::new();
        for _ in 0..3 {
            for y in 0..h {
                box_blur(&mut data[y * stride..y * stride + w], 1, radius, &mut line);
            }
            for x in 0..w {
                box_blur(&mut data[x..(h - 1) * stride + x + 1], stride, radius, &mut line);
            }
        }
    }
    mask.mark_dirty();
    // The path stays: the shape is painted from it after its effects.
    cr.save().unwrap();
    cr.identity_matrix();
    cr.set_source_rgba(r, g, b, a);
    cr.mask_surface(&mask, bx, by).unwrap();
    cr.restore().unwrap();
    true
}

/// One box-blur pass of half-width `radius` along a line of samples
/// `step` apart, in place.
fn box_blur(data: &mut [u8], step: usize, radius: usize, line: &mut Vec<u32>) {
    let n = data.len().div_ceil(step);
    line.clear();
    line.extend((0..n).map(|i| data[i * step] as u32));
    let width = (2 * radius + 1) as u32;
    let at = |i: isize| if i < 0 || i as usize >= n { 0 } else { line[i as usize] };
    let mut sum: u32 = (-(radius as isize)..=radius as isize).map(at).sum();
    for i in 0..n {
        data[i * step] = ((sum + width / 2) / width) as u8;
        sum += at(i as isize + radius as isize + 1);
        sum -= at(i as isize - radius as isize);
    }
}

/// How much denser than its stated opacity LibreOffice draws a glow (#2345).
const GLOW_DENSITY: f64 = 1.5;

/// A shape's effects, under it: its shadow, then its glow, from the
/// current path (left as it was). Painted once per shape, before any of its
/// layers, as PowerPoint and LibreOffice cast one shadow for the whole shape
/// (#2332).
///
/// `area` is whether the path encloses anything: a line has none, so its
/// shadow is its outline's even when its style carries a fill.
fn paint_effects(cr: &cairo::Context, style: &decks_core::engine::shape::ShapeStyle, scale: f64, area: bool) {
    // The shadow, under everything: the shape's path moved by the offset
    // and filled in the shadow's colour, blurred to its radius (#2332). A
    // shape with no fill casts its outline's shadow.
    // A shape with neither fill nor outline casts no shadow of its own;
    // PowerPoint and LibreOffice shadow its text instead.
    let casts = (area && (style.fill.is_some() || style.gradient.is_some())) || style.stroke.is_some();
    if let (true, Some(sh)) = (casts, style.shadow) {
        let (r, g, b) = sh.color.to_f64();
        let path = cr.copy_path().unwrap();
        cr.save().unwrap();
        cr.new_path();
        // The context is already turned with the shape (draw_object). A
        // shadow fixed to the slide undoes that turn for its offset.
        let (mut dx, mut dy) = (sh.dx * scale, sh.dy * scale);
        if !sh.rotate_with_shape {
            let m = cr.matrix();
            let turn = m.yx().atan2(m.xx());
            let (sin, cos) = (-turn).sin_cos();
            (dx, dy) = (dx * cos - dy * sin, dx * sin + dy * cos);
        }
        cr.translate(dx, dy);
        cr.append_path(&path);
        let filled = area && (style.fill.is_some() || style.gradient.is_some());
        let line_width = style.stroke.map_or(1.0, |s| s.width * scale).max(0.5);
        let blur = sh.blur * scale;
        let outline = (!filled).then_some(line_width);
        if !(blur > 0.0 && blurred(cr, blur, filled, outline, (r, g, b, sh.alpha))) {
            cr.set_source_rgba(r, g, b, sh.alpha);
            if filled {
                cr.fill().unwrap();
            } else {
                cr.set_line_width(line_width);
                cr.stroke().unwrap();
            }
        }
        cr.restore().unwrap();
        cr.new_path();
        cr.append_path(&path);
    }
    // The glow, under the shape: the shape grown by half the radius and
    // blurred over the other half, so it is solid at the edge and fades out
    // to the radius, as PowerPoint and LibreOffice draw it (#2332). A
    // glow too big to blur falls back to strokes ever narrower.
    if let Some(glow) = style.glow {
        let (r, g, b) = glow.color.to_f64();
        let reach = glow.radius * scale;
        let filled = area && (style.fill.is_some() || style.gradient.is_some());
        let outline = style.stroke.map_or(0.0, |s| s.width * scale);
        // LibreOffice paints a glow denser than its stated opacity: against
        // its render of a 60% glow the edge reads about 0.9 opaque, so the
        // colour it shows (a fuller cyan) was missing from ours.
        let alpha = (glow.alpha * GLOW_DENSITY).min(1.0);
        if reach > 0.0 && !blurred(cr, reach / 2.0, filled, Some(reach + outline), (r, g, b, alpha)) {
            const PASSES: u32 = 8;
            for i in (1..=PASSES).rev() {
                cr.set_source_rgba(r, g, b, alpha / PASSES as f64);
                cr.set_line_width(2.0 * reach * i as f64 / PASSES as f64);
                cr.stroke_preserve().unwrap();
            }
        }
    }
}

/// The style without its effects, for layers painted after `paint_effects`.
fn without_effects(style: &decks_core::engine::shape::ShapeStyle) -> std::borrow::Cow<'_, decks_core::engine::shape::ShapeStyle> {
    if style.glow.is_none() && style.shadow.is_none() {
        return std::borrow::Cow::Borrowed(style);
    }
    let mut s = style.clone();
    s.glow = None;
    s.shadow = None;
    std::borrow::Cow::Owned(s)
}

/// `grad` across a box. Colours run along its angle (clockwise from
/// left-to-right): the line through the box's centre, from the box's
/// projection at one end to the other.
fn gradient_pattern(grad: &decks_core::engine::shape::LinearGradient, (x, y, w, h): (f64, f64, f64, f64)) -> cairo::LinearGradient {
    let a = grad.angle.to_radians();
    let (dx, dy) = (a.cos(), a.sin());
    let half = (w * dx.abs() + h * dy.abs()) / 2.0;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let pattern = cairo::LinearGradient::new(cx - dx * half, cy - dy * half, cx + dx * half, cy + dy * half);
    for stop in &grad.stops {
        let (r, g, b) = stop.color.to_f64();
        pattern.add_color_stop_rgb(stop.pos, r, g, b);
    }
    pattern
}

/// Fill (with `fill`) and outline (with `stroke`) the current path in a
/// shape's style; the box `(x, y, w, h)` is what a gradient spans.
fn paint_path(
    cr: &cairo::Context,
    style: &decks_core::engine::shape::ShapeStyle,
    (x, y, w, h): (f64, f64, f64, f64),
    scale: f64,
    fill: bool,
    stroke: bool,
) {
    if fill {
        if let Some(grad) = &style.gradient {
            cr.set_source(gradient_pattern(grad, (x, y, w, h))).unwrap();
            cr.fill_preserve().unwrap();
        } else if let Some(fill) = style.fill {
            let (r, g, b) = fill.to_f64();
            cr.set_source_rgba(r, g, b, style.fill_alpha.unwrap_or(1.0));
            cr.fill_preserve().unwrap();
        }
    }
    if stroke {
        if let Some(stroke) = style.stroke {
            let (r, g, b) = stroke.color.to_f64();
            cr.set_source_rgb(r, g, b);
            let line_width = (stroke.width * scale).max(0.5);
            cr.set_line_width(line_width);
            // A preset dash is in multiples of the line's width.
            let dashes: Vec<f64> = stroke.dash.pattern().iter().map(|d| d * line_width).collect();
            cr.set_dash(&dashes, 0.0);
            cr.stroke_preserve().unwrap();
            cr.set_dash(&[], 0.0);
        }
    }
}

/// Add a freeform path to the current path, its own `w`×`h` space
/// stretched to the box `(x, y, w, h)`. An arc and a quadratic curve are
/// drawn as the cubic Béziers they are.
fn trace_freeform(cr: &cairo::Context, path: &decks_core::engine::freeform::FreePath, (x, y, w, h): (f64, f64, f64, f64)) {
    use decks_core::engine::freeform::{arc_as_cubics, PathCmd};
    let (sx, sy) = (w / path.w.max(1e-9), h / path.h.max(1e-9));
    let at = |px: f64, py: f64| (x + px * sx, y + py * sy);
    let mut cur = (0.0, 0.0);
    for c in &path.cmds {
        match *c {
            PathCmd::Move(px, py) => {
                cr.new_sub_path();
                let (a, b) = at(px, py);
                cr.move_to(a, b);
                cur = (px, py);
            }
            PathCmd::Line(px, py) => {
                let (a, b) = at(px, py);
                cr.line_to(a, b);
                cur = (px, py);
            }
            PathCmd::Cubic(x1, y1, x2, y2, px, py) => {
                let ((a1, b1), (a2, b2), (a, b)) = (at(x1, y1), at(x2, y2), at(px, py));
                cr.curve_to(a1, b1, a2, b2, a, b);
                cur = (px, py);
            }
            PathCmd::Quad(qx, qy, px, py) => {
                let c1 = (cur.0 + 2.0 / 3.0 * (qx - cur.0), cur.1 + 2.0 / 3.0 * (qy - cur.1));
                let c2 = (px + 2.0 / 3.0 * (qx - px), py + 2.0 / 3.0 * (qy - py));
                let ((a1, b1), (a2, b2), (a, b)) = (at(c1.0, c1.1), at(c2.0, c2.1), at(px, py));
                cr.curve_to(a1, b1, a2, b2, a, b);
                cur = (px, py);
            }
            PathCmd::Arc { wr, hr, start, swing } => {
                for [c1, c2, e] in arc_as_cubics(cur, wr, hr, start, swing) {
                    let ((a1, b1), (a2, b2), (a, b)) = (at(c1.0, c1.1), at(c2.0, c2.1), at(e.0, e.1));
                    cr.curve_to(a1, b1, a2, b2, a, b);
                    cur = e;
                }
            }
            PathCmd::Close => cr.close_path(),
        }
    }
}

/// Whether lines along the axes can be put on whole pixels: not in a PDF,
/// which has none, nor under a rotation.
/// Render a slide's text as the widgets' (`use_ui_font_rendering`), but
/// unhinted. A slide's lines rest anywhere between two pixels, and Cairo cuts
/// a hinted glyph moved there to its unmoved box: small capitals lost their
/// tops ("Uverpayment") at about one window size in four.
fn use_slide_font_rendering(cr: &cairo::Context) {
    suite_common::use_ui_font_rendering(cr);
    if let Ok(mut options) = cr.font_options() {
        options.set_hint_style(cairo::HintStyle::None);
        cr.set_font_options(&options);
    }
}

fn has_pixel_rows(cr: &cairo::Context) -> bool {
    let m = cr.matrix();
    cr.target().type_() != cairo::SurfaceType::Pdf && m.xy().abs() < 1e-9 && m.yx().abs() < 1e-9
}

/// A table rule's width: a whole number of pixels, so both its sides are
/// sharp. One thinner than a pixel stays thin.
fn rule_width(cr: &cairo::Context, width: f64) -> f64 {
    let px = cr.matrix().xx().abs();
    if width * px < 1.0 || !has_pixel_rows(cr) {
        return width;
    }
    (width * px).round() / px
}

/// Add a table rule along an axis to the path, moved onto whole pixels for
/// the line width set (`rule_width`): between two, a one-pixel rule is a
/// pale band two pixels wide.
fn add_rule(cr: &cairo::Context, (x0, y0): (f64, f64), (x1, y1): (f64, f64)) {
    let (mut from, mut to) = ((x0, y0), (x1, y1));
    if has_pixel_rows(cr) {
        let px = (cr.line_width() * cr.matrix().xx().abs()).round() as i64;
        // An even width straddles a pixel's edge; any other sits in a pixel.
        let on_pixel = |v: f64| if px > 0 && px % 2 == 0 { v.round() } else { v.floor() + 0.5 };
        let (dx, dy) = cr.user_to_device(x0, y0);
        let (sx, sy) = cr.device_to_user(on_pixel(dx), on_pixel(dy)).unwrap_or((x0, y0));
        if x0 == x1 {
            (from.0, to.0) = (sx, sx);
        } else {
            (from.1, to.1) = (sy, sy);
        }
    }
    cr.move_to(from.0, from.1);
    cr.line_to(to.0, to.1);
}

/// Fill a cell's box, its sides moved onto whole pixels: two fills that meet
/// inside one each cover part of it and leave the slide showing through, a
/// pale seam between the cells of a table with no rules.
fn fill_cell(cr: &cairo::Context, (x, y, w, h): (f64, f64, f64, f64)) {
    let (mut from, mut to) = ((x, y), (x + w, y + h));
    if has_pixel_rows(cr) {
        for at in [&mut from, &mut to] {
            let (dx, dy) = cr.user_to_device(at.0, at.1);
            *at = cr.device_to_user(dx.round(), dy.round()).unwrap_or(*at);
        }
    }
    cr.rectangle(from.0, from.1, to.0 - from.0, to.1 - from.1);
    cr.fill().unwrap();
}

/// Draw a table in the box `(x, y, w, h)` (canvas pixels): each cell's
/// fill from the table style, its text at DrawingML's default cell margins
/// (0.1 in across, 0.05 in down), then the style's white 1 pt rules.
/// `scale` is canvas pixels per model unit.
pub fn draw_table(
    cr: &cairo::Context,
    table: &decks_core::engine::table::TableData,
    (x, y, w, h): (f64, f64, f64, f64),
    scale: impl Into<crate::text_render::Scale>,
    font: &pango::FontDescription,
) {
    let scale = scale.into();
    let (cols, _) = table.fitted(w, h);
    let (mx, my) = table.margins();
    // A merged cell is drawn once, over every column and row it spans; a
    // cell it covers draws nothing of its own.
    let owners = table.owners();
    let owner = |r: usize, c: usize| owners.get(r).and_then(|o| o.get(c)).copied().unwrap_or((r, c));
    // A cell's text, laid out to its width (`cw`) in its paint.
    // A cell's text as a text body: its paragraph styles and anchor, at
    // its own margins, else the table's (model units).
    let body_of = |r: usize, c: usize| -> Option<(String, Vec<Run>, decks_core::engine::TextBody)> {
        let cell = table.rows.get(r)?.get(c)?;
        let (l, t, rr, b) = cell.margins.unwrap_or((mx, my, mx, my));
        let body = decks_core::engine::TextBody {
            paras: cell.paras.clone(),
            anchor: cell.anchor,
            insets: Some(decks_core::engine::Insets { left: l, top: t, right: rr, bottom: b }),
            text_factor: table.text_factor,
            ..Default::default()
        };
        // A style's bold header, on each run that doesn't state itself
        // regular (b="0"); of the built-in styles only Light Style 1 bolds
        // it, as in Impress (see `TableData::cell_paint`).
        let mut runs = cell.runs.clone();
        if table.cell_paint(r, c).bold {
            for run in runs.iter_mut().filter(|run| !run.style.regular) {
                run.style.bold = true;
            }
        }
        Some((cell.text(), runs, body))
    };
    // Each row as tall as the file says or its text needs
    // (`TableData::laid_out_rows`).
    let rows = table.laid_out_rows(w, h, |r, c, cw| {
        body_of(r, c).map(|(text, runs, body)| crate::text_render::text_body_height(cr, &text, &runs, &body, cw, scale, font))
    });
    let spanned = |r: usize, c: usize| {
        let (cs, rs) = table.rows.get(r).and_then(|row| row.get(c)).map_or((1, 1), |cell| cell.span());
        let w: f64 = cols.iter().skip(c).take(cs).sum();
        let h: f64 = rows.iter().skip(r).take(rs).sum();
        (w, h)
    };
    let mut cy = y;
    for (r, row_h) in rows.iter().enumerate() {
        let mut cx = x;
        for (c, col_w) in cols.iter().enumerate() {
            if owner(r, c) != (r, c) {
                cx += col_w;
                continue;
            }
            let (cw, rh) = spanned(r, c);
            let (cw, rh) = (&cw, &rh);
            let paint = table.cell_paint(r, c);
            if let Some(fill) = paint.fill {
                let (fr, fg, fb) = fill.to_f64();
                cr.set_source_rgb(fr, fg, fb);
                fill_cell(cr, (cx, cy, *cw, *rh));
            }
            if let Some((text, runs, body)) = body_of(r, c) {
                let (tr, tg, tb) = paint.text.to_f64();
                cr.set_source_rgb(tr, tg, tb);
                cr.save().unwrap();
                cr.rectangle(cx, cy, *cw, *rh);
                cr.clip();
                crate::text_render::draw_text_body(cr, &text, &runs, &body, (cx, cy, *cw, *rh), scale, font, crate::text_render::Pitch::Font);
                cr.restore().unwrap();
            }
            cx += col_w;
        }
        cy += row_h;
    }
    // At least half a pixel, as a shape's outline is: a whole pixel drew
    // a large slide's thin rules (a 22 in dashboard's 0.75 pt grey, 0.34
    // pt on the model) three times as heavy as Impress does.
    let width = |pt: f64| rule_width(cr, (pt * 960.0 / 720.0 * scale.x).max(0.5));
    let col_x: Vec<f64> = std::iter::once(x).chain(cols.iter().scan(x, |at, cw| { *at += cw; Some(*at) })).collect();
    let row_y: Vec<f64> = std::iter::once(y).chain(rows.iter().scan(y, |at, rh| { *at += rh; Some(*at) })).collect();
    // Square ends, so the rules meeting at a corner fill it.
    cr.save().unwrap();
    cr.set_line_cap(cairo::LineCap::Square);
    if let Some(rules) = table.rules() {
        draw_table_rules(cr, &rules, &col_x, &row_y, &owner, width);
    }
    // Each cell's own edges (`a:tcPr/a:lnL` and the like), over the
    // style's rules: a table whose every cell states a black 1 pt box was
    // drawn with the style's rules alone, no verticals at all.
    for (r, row) in table.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if owner(r, c) != (r, c) || cell.edges.iter().all(Option::is_none) {
                continue;
            }
            let (cs, rs) = cell.span();
            let (x0, x1) = (col_x[c], col_x[(c + cs).min(cols.len())]);
            let (y0, y1) = (row_y[r], row_y[(r + rs).min(rows.len())]);
            let lines = [((x0, y0), (x0, y1)), ((x1, y0), (x1, y1)), ((x0, y0), (x1, y0)), ((x0, y1), (x1, y1))];
            for (edge, (from, to)) in cell.edges.iter().zip(lines) {
                let Some(decks_core::engine::table::CellEdge { color: Some(color), width_pt }) = edge else { continue };
                let (er, eg, eb) = color.to_f64();
                cr.set_source_rgb(er, eg, eb);
                cr.set_line_width(width(*width_pt));
                add_rule(cr, from, to);
                cr.stroke().unwrap();
            }
        }
    }
    cr.restore().unwrap();
}

/// A table style's rules ("Medium Style 2": white 1 pt rules inside),
/// between two grid positions only where they are different cells.
fn draw_table_rules(
    cr: &cairo::Context,
    rules: &decks_core::engine::table::Rules,
    col_x: &[f64],
    row_y: &[f64],
    owner: &dyn Fn(usize, usize) -> (usize, usize),
    width: impl Fn(f64) -> f64,
) {
    let (cols, rows) = (col_x.len() - 1, row_y.len() - 1);
    let (x, y) = (col_x[0], row_y[0]);
    let (lr, lg, lb) = rules.color.to_f64();
    cr.set_source_rgb(lr, lg, lb);
    cr.set_line_width(width(rules.width_pt));
    let (right, bottom) = (col_x[cols], row_y[rows]);
    for r in 0..rows {
        for c in 0..cols {
            if rules.inside_v && c + 1 < cols && owner(r, c) != owner(r, c + 1) {
                add_rule(cr, (col_x[c + 1], row_y[r]), (col_x[c + 1], row_y[r + 1]));
            }
            if rules.inside_h && r + 1 < rows && owner(r, c) != owner(r + 1, c) {
                add_rule(cr, (col_x[c], row_y[r + 1]), (col_x[c + 1], row_y[r + 1]));
            }
        }
    }
    if rules.outer || rules.top_bottom {
        add_rule(cr, (x, y), (right, y));
        add_rule(cr, (x, bottom), (right, bottom));
    }
    if rules.outer {
        add_rule(cr, (x, y), (x, bottom));
        add_rule(cr, (right, y), (right, bottom));
    }
    cr.stroke().unwrap();
    if let (Some(pt), Some(&under)) = (rules.header, row_y.get(1)) {
        cr.set_line_width(width(pt));
        add_rule(cr, (x, under), (right, under));
        cr.stroke().unwrap();
    }
}

/// The narrowest a slide is captured, in pixels: a 13.33 in widescreen
/// page at 96 dpi.
const CAPTURE_MIN_WIDTH: f64 = 1280.0;

/// The size in pixels `deck`'s slides are captured at (`render_slide_png`):
/// its own page at 96 dpi, the size of LibreOffice's reference, or a
/// smaller page's shape `CAPTURE_MIN_WIDTH` wide. Drawn 1280 x 720 whatever
/// the page, the overpayment dashboard's 14 x 8.5 in slide was enlarged and
/// stretched 8% taller onto its reference, and its 6.56 pt captions could
/// not be read (#3340).
fn capture_size(deck: &decks_core::engine::Deck) -> (i32, i32) {
    const EMU_PER_PX: f64 = 914_400.0 / 96.0;
    let (page_w, page_h) = deck.page_emu();
    let width = (page_w / EMU_PER_PX).round().max(CAPTURE_MIN_WIDTH);
    (width as i32, (width * page_h / page_w).round().max(1.0) as i32)
}

/// Render slide `index` of `deck`, its objects drawn by the same
/// `draw_object` the editor canvas and a show use, without the editor's own
/// marks, on the deck's own page (`capture_size`). Used by the render lab's
/// Tier A capture (`test-render-dump`): what we compare against LibreOffice
/// is the slide the user sees, not the border the editor puts
/// around it.
pub fn render_slide_png(deck: &decks_core::engine::Deck, index: usize, path: &std::path::Path) -> Result<(), String> {
    let (width, height) = capture_size(deck);
    // The slide alone, as an export draws it: no editor chrome (the slide's
    // number, drawn top right in every capture), border or placeholder
    // prompt, none of which is in the document or in LibreOffice's page.
    let out = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).map_err(|e| e.to_string())?;
    {
        let cr = cairo::Context::new(&out).map_err(|e| e.to_string())?;
        draw_slide_in(&cr, width as f64, height as f64, &deck.slides, index, &deck.masters, Chrome::Export);
    }
    let mut file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    out.write_to_png(&mut file).map_err(|e| e.to_string())
}

/// Render every slide to a PDF at `path`, one PDF page per slide at the
/// model's own size (`decks_core::engine::slide_page_size_pt`) — explicitly
/// not the Typst path in `export.rs`, which reflows text into plain
/// paragraphs and replaces shapes with generic rects. Goes through
/// `draw_slide_in` with `Chrome::Show`, the same chrome-free path presenting
/// uses (no selection or editor surround), so the PDF is
/// what the audience sees. Used by the headless `--export-pdf` hook.
pub fn render_slides_pdf(
    slides: &[Slide], masters: &[MasterSlide], path: &std::path::Path,
) -> Result<(), String> {
    if slides.is_empty() {
        return Err("no slides to export".to_string());
    }
    let (page_w, page_h) = decks_core::engine::slide_page_size_pt();
    let surface = cairo::PdfSurface::new(page_w, page_h, path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    // PDF 1.4 like Letters' export: no compressed object streams, so the
    // page tree is plain text a test can count.
    surface.restrict(cairo::PdfVersion::_1_4).map_err(|e| e.to_string())?;
    let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
    // Model units are 1/96in; PDF points are 1/72in.
    const MODEL_W: f64 = 960.0;
    const MODEL_H: f64 = 540.0;
    // A hidden slide is left out, as Impress and PowerPoint leave it out.
    for index in decks_core::engine::shown_slides(slides) {
        // A slide of another aspect keeps its own page size; today every
        // slide shares the model's size, but the call is per-page anyway.
        surface.set_size(page_w, page_h).map_err(|e| e.to_string())?;
        cr.save().map_err(|e| e.to_string())?;
        cr.scale(page_w / MODEL_W, page_h / MODEL_H);
        draw_slide_in(&cr, MODEL_W, MODEL_H, slides, index, masters, Chrome::Show);
        cr.restore().map_err(|e| e.to_string())?;
        cr.show_page().map_err(|e| e.to_string())?;
    }
    drop(cr);
    surface.finish();
    match surface.status() {
        Ok(()) => Ok(()),
        Err(e) => Err(format!("cannot write {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod page_aspect_tests {
    use super::*;

    /// The editor shows a slide in the deck's own proportions: a 4:3 deck
    /// (`decks/table-height-sweep-tall-slide`, 12192000 by 9144000 EMU) is
    /// 4:3 on the canvas and in a show, and a deck with no size is 16:9.
    /// Model points still map to the same place on the page, each axis by
    /// its own factor, so a point at the model's foot is at the slide's.
    #[test]
    fn the_slide_takes_the_decks_own_proportions() {
        set_page_size(Some((12_192_000.0, 9_144_000.0)));
        let (ox, oy, w, h) = slide_geometry(1600.0, 900.0);
        assert!((w / h - 4.0 / 3.0).abs() < 1e-9, "4:3: {w} by {h}");
        assert!((h - 900.0 * 0.92).abs() < 1e-9, "the height binds: {h}");
        assert!((ox - (1600.0 - w) / 2.0).abs() < 1e-9 && (oy - (900.0 - h) / 2.0).abs() < 1e-9, "centred");
        let (_, foot) = slide_to_canvas(0.0, 540.0, 1600.0, 900.0);
        assert!((foot - (oy + h)).abs() < 1e-9, "the model's foot is the slide's: {foot}");
        let (_, _, sw, sh) = slide_frame(1600.0, 900.0, Chrome::Show);
        assert!((sw / sh - 4.0 / 3.0).abs() < 1e-9 && (sh - 900.0).abs() < 1e-9, "a show fills the height: {sw} by {sh}");
        set_page_size(None);
        let (_, _, w, h) = slide_geometry(1600.0, 900.0);
        assert!((w / h - 16.0 / 9.0).abs() < 1e-9, "16:9 by default: {w} by {h}");
    }
}

#[cfg(test)]
mod capture_tests {
    use decks_core::engine::Deck;

    /// A capture is the deck's own page at 96 dpi, as LibreOffice's
    /// reference is, and no narrower than 1280 px (#3340).
    #[test]
    fn a_slide_is_captured_on_the_decks_own_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("A-1.png");
        for (page, size) in [
            (Some((12_801_600.0, 7_772_400.0)), (1344, 816)),
            // PowerPoint's 13.33 in widescreen, also as python-pptx rounds it.
            (Some((12_192_000.0, 6_858_000.0)), (1280, 720)),
            (Some((12_191_695.0, 6_858_000.0)), (1280, 720)),
            (Some((9_144_000.0, 6_858_000.0)), (1280, 960)),
            (None, (1280, 720)),
        ] {
            let mut deck = Deck::new();
            deck.page_size = page;
            super::render_slide_png(&deck, 0, &path).unwrap();
            let png = cairo::ImageSurface::create_from_png(&mut std::fs::File::open(&path).unwrap()).unwrap();
            assert_eq!((png.width(), png.height()), size, "{page:?}");
        }
    }
}

#[cfg(test)]
mod table_tests {
    use decks_core::engine::table::{TableCell, TableData};
    use decks_core::engine::Run;

    /// A row's height in the file is a least height: text that wraps
    /// grows the row, and the grid's bottom rule moves down with it.
    #[test]
    fn a_row_grows_to_fit_the_text_that_wraps() {
        let table = TableData {
            col_widths: vec![60.0],
            row_heights: vec![20.0],
            rows: vec![vec![TableCell { runs: vec![Run::plain("several words that wrap over lines")], ..Default::default() }]],
            style_id: Some("{5940675A-B579-460E-94D1-54222C63F5DA}".into()),
            ..Default::default()
        };
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 100, 200).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            let font = pango::FontDescription::from_string("Sans 8");
            super::draw_table(&cr, &table, (10.0, 10.0, 60.0, 20.0), 1.0, &font);
        }
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        // The grid's left rule, at x = 10, reaches well below the file's
        // 20 units.
        let lowest = (0..200).rev().find(|&y| data[y * stride + 10 * 4 + 3] > 0).unwrap();
        assert!(lowest > 45, "the rule ends at y = {lowest}");
    }

    /// The painted pixels, as (alpha, position), of a grid of two columns
    /// at x = 10.3, 40.7 and 71.1 across the row of pixels at y = 20.
    fn rules_across(angle: f64) -> Vec<(u8, usize)> {
        let table = TableData {
            col_widths: vec![30.4, 30.4],
            row_heights: vec![30.0],
            rows: vec![vec![TableCell::default(), TableCell::default()]],
            style_id: Some("{5940675A-B579-460E-94D1-54222C63F5DA}".into()),
            ..Default::default()
        };
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 100, 60).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.rotate(angle);
            let font = pango::FontDescription::from_string("Sans 8");
            super::draw_table(&cr, &table, (10.3, 10.3, 60.8, 30.0), 1.0, &font);
        }
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        (0..100).map(|x| (data[20 * stride + x * 4 + 3], x)).filter(|(alpha, _)| *alpha > 0).collect()
    }

    /// A 1 pt rule is one whole pixel wherever its grid line falls, as in
    /// the LibreOffice rendering: spread over two pixels it was a wide
    /// pale band, and OCR read none of the numbers between such rules
    /// (render lab `decks/table-numeric-cells`).
    #[test]
    fn a_rule_is_drawn_on_whole_pixels() {
        assert_eq!(rules_across(0.0), [(255, 10), (255, 40), (255, 71)]);
    }

    /// A rotated table's rules follow no row of pixels: they stay where
    /// the grid puts them.
    #[test]
    fn a_rotated_tables_rules_are_not_moved_to_pixels() {
        assert!(rules_across(0.05).iter().any(|(alpha, _)| *alpha < 255));
    }

    /// A 960x720 (4:3) slide's table stores its top and bottom cell margins
    /// in the model's Y units (`scale.y`), so an export at the deck's own
    /// shape (`Chrome::Export`) must scale them by `slide_h / 540.0`, not
    /// `slide_w / 960.0` (render lab `decks/table-height-sweep-tall-slide`:
    /// 21.0 pt/row instead of 22.8 pt/row, 46 pt short over 24 rows).
    #[test]
    fn a_tall_slides_table_keeps_its_vertical_cell_margins() {
        use decks_core::engine::text_body::FileTextFactor;
        use decks_core::engine::{Deck, RunStyle, SlideObject};

        let render_table_px = |slide_h_pt: f64| -> usize {
            let (cx, cy) = (960.0 * 12700.0, slide_h_pt * 12700.0);
            let sx = 960.0 / cx;
            let sy = 540.0 / cy;
            let rows = 15usize;
            let table = TableData {
                col_widths: vec![140.0 * 12700.0],
                row_heights: vec![20.0 * 12700.0; rows],
                rows: (0..rows)
                    .map(|r| {
                        vec![TableCell {
                            runs: vec![Run {
                                text: format!("T{rows} r{}", r + 1),
                                style: RunStyle {
                                    font_size_hp: Some(21),
                                    font_family: Some("Arial".into()),
                                    ..Default::default()
                                },
                            }],
                            ..Default::default()
                        }]
                    })
                    .collect(),
                cell_margins: Some((91440.0 * sx, 45720.0 * sy)),
                style_id: Some("{5940675A-B579-460E-94D1-54222C63F5DA}".into()),
                text_factor: FileTextFactor {
                    type_size: Some(FileTextFactor::thousandths(sx * 9525.0)),
                    stretch: Some(FileTextFactor::thousandths(sx / sy)),
                },
                ..Default::default()
            };
            let mut deck = Deck::new();
            deck.page_size = Some((cx, cy));
            deck.slides[0].objects.push(SlideObject::Table {
                x: 35.0 * 12700.0 * sx,
                y: 36.0 * 12700.0 * sy,
                w: 140.0 * 12700.0 * sx,
                h: (rows as f64) * 24.0 * 12700.0 * sy,
                rotation: 0.0,
                table,
            });
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("A-1.png");
            super::render_slide_png(&deck, 0, &path).unwrap();
            let mut png = cairo::ImageSurface::create_from_png(&mut std::fs::File::open(&path).unwrap()).unwrap();
            let height = png.height() as usize;
            let stride = png.stride() as usize;
            let data = png.data().unwrap();
            let x = (135.0_f64 * 4.0 / 3.0).round() as usize;
            let is_rule = |y: usize| data[y * stride + x * 4] < 200;
            let top = (0..height).find(|&y| is_rule(y)).unwrap();
            let bot = (0..height).rev().find(|&y| is_rule(y)).unwrap();
            bot - top
        };

        let wide_h = render_table_px(540.0);
        let tall_h = render_table_px(720.0);
        assert!(
            wide_h.abs_diff(tall_h) <= 1,
            "15-row table height on 720pt slide ({tall_h}px) should match 540pt slide ({wide_h}px)"
        );
    }
}

#[cfg(test)]
mod underline_tests {
    use decks_core::engine::{Run, RunStyle};

    /// An underlined run is underlined round its tabs, not across them,
    /// as Impress draws it: a lone underlined tab draws nothing.
    #[test]
    fn an_underlined_runs_tabs_are_not_underlined() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let ul = |text: &str| Run { text: text.into(), style: RunStyle { underline: true, ..Default::default() } };
        super::set_styled_text(&layout, "x\tA\tB\t", &[Run::plain("x"), ul("\tA\tB\t")], 1.0);
        let underlined: Vec<_> = layout.attributes().unwrap().attributes().iter()
            .filter(|a| a.type_() == pango::AttrType::Underline)
            .map(|a| (a.start_index(), a.end_index()))
            .collect();
        assert_eq!(underlined, [(2, 3), (4, 5)]);
    }

    /// A link is underlined unless it says it has no underline (`u="none"`).
    #[test]
    fn a_link_that_says_no_underline_is_drawn_without_one() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let link = |text: &str, no_underline: bool| Run {
            text: text.into(),
            style: RunStyle { link: Some("https://example.org".into()), no_underline, ..Default::default() },
        };
        super::set_styled_text(&layout, "ab", &[link("a", false), link("b", true)], 1.0);
        let underlined: Vec<_> = layout.attributes().unwrap().attributes().iter()
            .filter(|a| a.type_() == pango::AttrType::Underline)
            .map(|a| (a.start_index(), a.end_index()))
            .collect();
        assert_eq!(underlined, [(0, 1)]);
    }

    /// One layout's underlines are cut into a bounded count of pieces: the
    /// run that would pass the count is underlined whole, its tabs too.
    #[test]
    fn a_layout_underlines_a_run_whole_past_its_count_of_pieces() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let ul = |text: &str| Run { text: text.into(), style: RunStyle { underline: true, ..Default::default() } };
        let many = "a\t".repeat(decks_core::engine::text_body::MAX_UNDERLINE_SPANS);
        let text = format!("b\tc{many}");
        super::set_styled_text(&layout, &text, &[ul("b\tc"), ul(many.as_str())], 1.0);
        let underlined: Vec<_> = layout.attributes().unwrap().attributes().iter()
            .filter(|a| a.type_() == pango::AttrType::Underline)
            .map(|a| (a.start_index(), a.end_index()))
            .collect();
        assert_eq!(underlined, [(0, 1), (2, 3), (3, 3 + many.len() as u32)]);
    }
}

#[cfg(test)]
mod freeform_tests {
    use decks_core::engine::freeform::{FreePath, PathCmd};
    use decks_core::engine::shape::{Color, ShapeKind, ShapeStyle};

    /// A freeform is drawn as its paths: a quarter-circle wedge fills the
    /// quarter its arc closes, and leaves the rest of its box empty.
    #[test]
    fn a_freeform_draws_its_paths_not_its_box() {
        let wedge = FreePath {
            w: 100.0,
            h: 100.0,
            cmds: vec![PathCmd::Move(0.0, 0.0), PathCmd::Line(100.0, 0.0), PathCmd::Arc { wr: 100.0, hr: 100.0, start: 0.0, swing: 90.0 }, PathCmd::Close],
            fill: true,
            stroke: true,
        };
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 100, 100).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            let style = ShapeStyle { glow: None, shadow: None, fill_alpha: None, fill: Some(Color(255, 0, 0)), gradient: None, stroke: None, fill_src: None, stroke_src: None };
            super::draw_shape(&cr, &ShapeKind::Freeform(vec![wedge]), &style, (0.0, 0.0, 100.0, 100.0), 1.0);
        }
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let alpha = |x: usize, y: usize| data[y * stride + x * 4 + 3];
        assert_eq!(alpha(20, 20), 255, "inside the wedge");
        assert_eq!(alpha(95, 95), 0, "outside the arc, inside the box");
    }
}

#[cfg(test)]
mod font_tests {
    use super::*;
    use decks_core::engine::RunStyle;

    /// A build half way, through the show's own drawing (builds::frame →
    /// draw_slide_objects): a square moving in from the left edge is half
    /// way from beyond the edge to its place, clipped to the slide, and a
    /// dissolving one is half opaque. The PNG is left in target/ to look at.
    #[test]
    fn a_build_midpoint_is_drawn_part_way_and_clipped_to_the_slide() {
        use decks_core::builds::{Build, BuildEffect, Edge};
        use decks_core::engine::shape::{Color, ShapeKind, ShapeStyle};
        let sq = |x: f64, y: f64, c: Color| SlideObject::Shape {
            kind: ShapeKind::Rect,
            x,
            y,
            w: 200.0,
            h: 100.0,
            rotation: 0.0,
            style: ShapeStyle { glow: None, shadow: None, fill_alpha: None, fill: Some(c), gradient: None, stroke: None, fill_src: None, stroke_src: None },
        };
        let slide = Slide { hidden: false, fields: Default::default(),
            title: String::new(),
            background: "#ffffff".into(),
            background_picture: None, background_gradient: None,
            objects: vec![sq(400.0, 100.0, Color(220, 0, 0)), sq(400.0, 300.0, Color(0, 0, 220))],
            notes: String::new(),
            master_id: None,
            transition: Default::default(),
            builds: vec![
                Build { object: 10, effect: BuildEffect::Move(Edge::Left), out: false },
                Build { object: 11, effect: BuildEffect::Dissolve, out: false },
            ],
            ids: decks_core::ops::SlideIds { slide: 1, objects: vec![10, 11], deleted: vec![] },
            layout_id: None,
        };
        let slides = [slide];
        let (w, h) = (960, 540);
        let draw = |step, t| {
            let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).unwrap();
            {
                let cr = cairo::Context::new(&surface).unwrap();
                let objects = decks_core::builds::frame(&slides[0], step, t);
                draw_slide_objects(&cr, w as f64, h as f64, &slides, 0, &[], Chrome::Show, &objects);
            }
            surface
        };
        let px = |surface: &mut cairo::ImageSurface, x: usize, y: usize| {
            let stride = surface.stride() as usize;
            let d = surface.data().unwrap();
            let i = y * stride + x * 4;
            (d[i + 2], d[i + 1], d[i])
        };
        // Move in from the left, half way: from x = -200 to 400, now at 100.
        let mut first = draw(0, 0.5);
        assert_eq!(px(&mut first, 150, 150), (220, 0, 0), "the red square half way in");
        assert_eq!(px(&mut first, 450, 150), (255, 255, 255), "not yet at its place");
        assert_eq!(px(&mut first, 450, 350), (255, 255, 255), "the blue one waits for its click");
        // After the first build, the second dissolves in.
        let mut second = draw(1, 0.5);
        assert_eq!(px(&mut second, 450, 150), (220, 0, 0));
        let (r, _, b) = px(&mut second, 450, 350);
        assert!(b > 200 && (100..160).contains(&r), "half-faded blue: {:?}", (r, b));
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/render-frames");
        std::fs::create_dir_all(&dir).unwrap();
        first.write_to_png(&mut std::fs::File::create(dir.join("build-move-in-midpoint.png")).unwrap()).unwrap();
    }

    /// The headless `--export-pdf` PDF is the presented slides: one PDF page
    /// per slide at the model slide's size, with the slide's text in it.
    #[test]
    fn the_pdf_export_has_one_sized_page_per_slide() {
        let mut two = slide(Some(7));
        two.objects.push(SlideObject::TextBox {
            text: "Hello export".into(),
            x: 100.0, y: 100.0, w: 400.0, h: 100.0, rotation: 0.0,
            runs: vec![decks_core::engine::Run::plain("Hello export")],
            body: Default::default(),
        });
        let slides = [slide(Some(7)), two];
        let masters = [master(7, "Sans")];
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.pdf");
        render_slides_pdf(&slides, &masters, &path).expect("export two slides");
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"%PDF"), "a real PDF");
        assert!(bytes.len() > 1000, "text and pages take space: {}", bytes.len());
        let text = String::from_utf8_lossy(&bytes);
        let page_objects = text.matches("/Type /Page").count() - text.matches("/Type /Pages").count();
        assert_eq!(page_objects, 2, "one PDF page per slide");
        assert!(text.contains("/MediaBox [ 0 0 720 405 ]"), "pages are the model slide in points");
        // That the slide's text lands on the page is checked by rasterising
        // the PDF (pdftoppm) and looking, not here: Cairo may subset fonts.
    }

    /// A hidden slide gets no page, as Impress prints none for it.
    #[test]
    fn the_pdf_export_leaves_out_a_hidden_slide() {
        let mut hidden = slide(Some(7));
        hidden.hidden = true;
        let slides = [slide(Some(7)), hidden, slide(Some(7))];
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.pdf");
        render_slides_pdf(&slides, &[master(7, "Sans")], &path).expect("export");
        let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        let page_objects = text.matches("/Type /Page").count() - text.matches("/Type /Pages").count();
        assert_eq!(page_objects, 2, "the hidden slide has no page");
    }

    #[test]
    fn exporting_no_slides_is_an_error_not_an_empty_pdf() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let err = render_slides_pdf(&[], &[master(7, "Sans")], &dir.join("out.pdf")).unwrap_err();
        assert!(err.contains("no slides"), "{err}");
    }

    fn master(id: u64, font: &str) -> MasterSlide {
        MasterSlide {
            id,
            name: "M".into(),
            background: "#ffffff".into(),
            default_font: font.into(),
            shapes: vec![],
            theme_id: None,
            color_map: Default::default(), background_paint: Default::default(),
            layouts: Vec::new(),
        }
    }

    fn slide(master_id: Option<u64>) -> Slide {
        Slide { hidden: false, fields: Default::default(),
            title: "S".into(),
            background: "#ffffff".into(),
            background_picture: None, background_gradient: None,
            objects: vec![],
            notes: String::new(),
            master_id,
            transition: Default::default(),
            builds: Vec::new(),
            ids: Default::default(),
            layout_id: None,
        }
    }

    /// A navy-left, yellow-right picture saved as a PNG in `dir`.
    fn two_tone_png(dir: &std::path::Path) -> String {
        let path = dir.join("bg.png");
        let pic = cairo::ImageSurface::create(cairo::Format::Rgb24, 8, 4).unwrap();
        {
            let cr = cairo::Context::new(&pic).unwrap();
            cr.set_source_rgb(23.0 / 255.0, 42.0 / 255.0, 69.0 / 255.0);
            cr.rectangle(0.0, 0.0, 4.0, 4.0);
            cr.fill().unwrap();
            cr.set_source_rgb(1.0, 0.85, 0.0);
            cr.rectangle(4.0, 0.0, 4.0, 4.0);
            cr.fill().unwrap();
        }
        pic.write_to_png(&mut std::fs::File::create(&path).unwrap()).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// The pixels at `at` of a slide drawn for export, and the colour its
    /// text contrasts with.
    fn export_pixels(slide: Slide, at: &[(usize, usize)]) -> (Vec<[u8; 3]>, (f64, f64, f64)) {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 960, 540).unwrap();
        let bg = {
            let cr = cairo::Context::new(&surface).unwrap();
            draw_slide_base(&cr, 960.0, 540.0, &[slide], 0, &[], Chrome::Export).1
        };
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let px = at.iter().map(|&(x, y)| {
            let p = &data[y * stride + x * 4..y * stride + x * 4 + 4];
            [p[2], p[1], p[0]]
        });
        (px.collect(), bg)
    }

    /// The lines of text each half of the slide shows, as `chrome` draws it
    /// on a `w` by `h` canvas: the runs of pixel rows with ink, each its top
    /// and foot in model units down the slide.
    fn lines_per_half(slide: &Slide, (w, h): (i32, i32), chrome: Chrome) -> [Vec<(f64, f64)>; 2] {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            draw_slide_in(&cr, f64::from(w), f64::from(h), std::slice::from_ref(slide), 0, &[], chrome);
        }
        let (fx, fy, fw, fh) = slide_frame(f64::from(w), f64::from(h), chrome);
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        // Clear of the frame's own edge.
        let half = |from: f64, to: f64| {
            let xs = (fx + from * fw) as usize..(fx + to * fw) as usize;
            let (mut lines, mut top) = (Vec::new(), None);
            for y in (fy + 2.0) as usize..(fy + fh - 2.0) as usize {
                let at = (y as f64 - fy) / fh * 540.0;
                match (xs.clone().any(|x| data[y * stride + x * 4 + 1] < 128), top) {
                    (true, None) => top = Some(at),
                    (false, Some(t)) => {
                        lines.push((t, at));
                        top = None;
                    }
                    _ => {}
                }
            }
            lines
        };
        [half(0.05, 0.45), half(0.5, 0.85)]
    }

    /// A box set in columns breaks them at the same line in the editor's
    /// 16:9 frame and on an export's page of the deck's own shape, where
    /// the box is already as tall for its type as in the file: stretched
    /// there too, a 4:3 deck's column ran a third past its box (#1407).
    #[test]
    fn columns_break_alike_in_the_editor_and_on_the_decks_own_page() {
        use decks_core::engine::{text_body::FileTextFactor, Columns, Insets, TextBody};
        const LINE: f64 = 28.8; // 18 pt type, 1.2 to the line
        let text = vec!["H"; 13].join("\n");
        // The 4:3 file's box holds ten lines, and the model's, three
        // quarters as tall, seven, with room for ten over its foot inset.
        let body = |autofit| TextBody {
            insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 2.5 * LINE }),
            columns: Some(Columns { count: 2, gap: 0.0 }),
            text_factor: FileTextFactor { type_size: None, stretch: Some(1333) },
            autofit,
            ..Default::default()
        };
        for autofit in [None, Some(decks_core::engine::Autofit { font_scale: 1.0, line_reduction: 0.0 })] {
            let boxed = SlideObject::TextBox {
                x: 96.0, y: 54.0, w: 768.0, h: (7.55 + 2.5) * LINE,
                runs: vec![decks_core::engine::Run::plain(&text)],
                text: text.clone(),
                body: body(autofit),
                rotation: 0.0,
            };
            let slide = Slide { objects: vec![boxed], ..slide(None) };
            for (what, size, chrome) in [
                ("the editor", (1200, 675), Chrome::Editor),
                ("a show", (960, 540), Chrome::Show),
                ("a 16:9 export", (960, 540), Chrome::Export),
                ("the deck's own page", (960, 720), Chrome::Export),
            ] {
                assert_eq!(lines_per_half(&slide, size, chrome).map(|l| l.len()), [10, 3], "{what}, autofit {autofit:?}");
            }
        }
    }

    /// A 4:3 slide's body box in two columns shows every line inside itself,
    /// wherever its text is anchored. Broken as in the file, 16 to a column,
    /// the text ran a third past the model's box: the slide's foot cut two
    /// lines off, and anchored to the box's foot it stood over the title
    /// (#1407). On the deck's own page the file's breaks fit.
    #[test]
    fn a_four_three_slides_columns_stay_on_the_slide() {
        use decks_core::engine::{text_body::FileTextFactor, Anchor, Autofit, Columns, TextBody};
        // Off 457200, 1600200, ext 8229600 x 4525963, on 9144000 x 6858000.
        let (y, h) = (126.0, 356.375);
        for (items, on_page) in [(20, [16, 4]), (24, [16, 8])] {
            let text = vec!["H"; items].join("\n");
            for anchor in [Anchor::Top, Anchor::Middle, Anchor::Bottom] {
                for autofit in [None, Some(Autofit { font_scale: 1.0, line_reduction: 0.0 })] {
                    let boxed = SlideObject::TextBox {
                        x: 48.0, y, w: 864.0, h,
                        runs: vec![decks_core::engine::Run::plain(&text)],
                        text: text.clone(),
                        body: TextBody {
                            anchor,
                            columns: Some(Columns { count: 2, gap: 0.0 }),
                            text_factor: FileTextFactor { type_size: None, stretch: Some(1333) },
                            autofit,
                            ..Default::default()
                        },
                        rotation: 0.0,
                    };
                    let slide = Slide { objects: vec![boxed], ..slide(None) };
                    for (what, size, chrome) in [("a show", (960, 540), Chrome::Show), ("the editor", (1200, 675), Chrome::Editor)] {
                        let lines = lines_per_half(&slide, size, chrome);
                        let what = format!("{items} items in {what}, {anchor:?}, autofit {autofit:?}: {lines:?}");
                        assert_eq!(lines.each_ref().map(|l| l.len()), [12, items - 12], "{what}");
                        assert!(lines.iter().flatten().all(|(top, foot)| *top >= y && *foot <= y + h), "{what}");
                    }
                    let page = lines_per_half(&slide, (960, 720), Chrome::Export).map(|l| l.len());
                    assert_eq!(page, on_page, "{items} items on the deck's own page, {anchor:?}, autofit {autofit:?}");
                }
            }
        }
    }

    fn near(px: [u8; 3], rgb: [u8; 3]) -> bool {
        px.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) < 6)
    }

    /// DCK-004 (#1397): the pay centre title slide is a picture under white
    /// text. The picture fills the slide over its colour, and text over it
    /// contrasts with the picture, not the white slide colour beneath.
    #[test]
    fn a_background_picture_fills_the_slide() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = slide(None);
        s.background_picture = Some(BackgroundPicture { path: two_tone_png(dir.path()), fill: Default::default(), tile: None, alpha: None });
        let (px, bg) = export_pixels(s, &[(20, 20), (200, 270), (760, 270), (940, 520)]);
        let (navy, yellow) = ([23, 42, 69], [255, 217, 0]);
        assert!(near(px[0], navy) && near(px[1], navy), "left half navy: {px:?}");
        assert!(near(px[2], yellow) && near(px[3], yellow), "right half yellow: {px:?}");
        assert!(bg.2 < 0.5, "the contrast colour is the picture's mean, not white: {bg:?}");
    }

    /// `a:fillRect` places the stretched picture: a left inset of -100%
    /// doubles its width leftwards, so only its yellow half is on the slide.
    /// (Sampled clear of the slide's left edge, where the navy half's
    /// last column is filtered into the first yellow one.)
    #[test]
    fn a_background_picture_honours_its_fill_rect() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = slide(None);
        let fill = decks_core::engine::FillRect { left: -1.0, ..Default::default() };
        s.background_picture = Some(BackgroundPicture { path: two_tone_png(dir.path()), fill, tile: None, alpha: None });
        let (px, _) = export_pixels(s, &[(300, 20), (940, 520)]);
        assert!(px.iter().all(|p| near(*p, [255, 217, 0])), "all yellow: {px:?}");
    }

    /// Pictures imported from a pptx live in extensionless temp files
    /// (gh-268), so the loader must sniff the format from the bytes.
    /// Half-transparent red must come out premultiplied, as Cairo expects.
    #[test]
    fn an_image_without_an_extension_still_loads() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("picture"); // no extension
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 0, 0, 128]));
        img.save_with_format(&path, image::ImageFormat::Png).unwrap();

        let surf = load_image(path.to_str().unwrap()).expect("extensionless png should load");
        assert_eq!((surf.width(), surf.height()), (3, 2));
        // BGRA, premultiplied: red 255 at alpha 128 is stored as 128.
        surf.with_data(|data| assert_eq!(&data[0..4], &[0, 0, 128, 128])).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run's colour reaches the layout as a foreground attribute; before,
    /// every run drew in the canvas text colour.
    #[test]
    fn a_coloured_run_is_drawn_in_its_colour() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let runs = vec![
            Run { text: "plain ".into(), style: Default::default() },
            Run { text: "red".into(), style: RunStyle { color: Some("C80000".into()), ..Default::default() } },
        ];
        set_styled_text(&layout, "plain red", &runs, 1.0);
        let attrs = layout.attributes().expect("attributes set");
        let fg: Vec<_> = attrs
            .attributes()
            .into_iter()
            .filter(|a| a.type_() == pango::AttrType::Foreground)
            .collect();
        assert_eq!(fg.len(), 1, "one coloured run, one foreground attribute");
        let c = fg[0].downcast_ref::<pango::AttrColor>().unwrap().color();
        assert_eq!((c.red(), c.green(), c.blue()), (0xC8 * 257, 0, 0));
        assert_eq!((fg[0].start_index(), fg[0].end_index()), (6, 9), "only the red run");
        assert_eq!(hex_rgb16("#0000c8"), Some((0, 0, 0xC8 * 257)));
        assert_eq!(hex_rgb16("bad"), None);
    }

    #[test]
    fn a_highlighted_run_alone_gets_a_background() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let marked = RunStyle { highlight: true, highlight_color: Some("b2e0f1".into()), ..Default::default() };
        let runs = vec![Run::plain("one "), Run { text: "two".into(), style: marked }, Run::plain(" three")];
        set_styled_text(&layout, "one two three", &runs, 1.0);
        let attrs = layout.attributes().expect("attributes set").attributes();
        let bg: Vec<_> = attrs.iter().filter(|a| a.type_() == pango::AttrType::Background).collect();
        assert_eq!(bg.len(), 1);
        let c = bg[0].downcast_ref::<pango::AttrColor>().unwrap().color();
        assert_eq!((c.red(), c.green(), c.blue()), (0xB2 * 257, 0xE0 * 257, 0xF1 * 257));
        assert_eq!((bg[0].start_index(), bg[0].end_index()), (4, 7));
        assert!(!attrs.iter().any(|a| a.type_() == pango::AttrType::Foreground));
    }

    #[test]
    fn a_link_uses_its_link_paint_or_falls_back_to_its_text_colour() {
        use decks_core::engine::{LinkPaint, RunStyle};

        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let runs = [
            Run {
                text: "theme".into(),
                style: RunStyle {
                    link: Some("https://example.org/theme".into()),
                    link_paint: Some(LinkPaint::Theme("003764".into())),
                    color: Some("2a2d41".into()),
                    ..Default::default()
                },
            },
            Run {
                text: " text".into(),
                style: RunStyle {
                    link: Some("https://example.org/text".into()),
                    link_paint: Some(LinkPaint::Text),
                    color: Some("c00000".into()),
                    ..Default::default()
                },
            },
        ];
        set_styled_text(&layout, "theme text", &runs, 1.0);
        let mut foreground: Vec<_> = layout
            .attributes()
            .expect("attributes set")
            .attributes()
            .into_iter()
            .filter(|a| a.type_() == pango::AttrType::Foreground)
            .map(|a| {
                let c = a.downcast_ref::<pango::AttrColor>().unwrap().color();
                (a.start_index(), a.end_index(), (c.red(), c.green(), c.blue()))
            })
            .collect();
        foreground.sort_by_key(|a| a.0);
        assert_eq!(
            foreground,
            [
                (0, 5, (0, 0x37 * 257, 0x64 * 257)),
                (5, 10, (0xC0 * 257, 0, 0)),
            ]
        );
    }

    /// A run's typeface reaches the layout as a family attribute over
    /// exactly that run.
    #[test]
    fn a_runs_font_family_is_drawn() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let runs = vec![
            Run { text: "plain ".into(), style: Default::default() },
            Run { text: "serif".into(), style: RunStyle { font_family: Some("Liberation Serif".into()), ..Default::default() } },
        ];
        set_styled_text(&layout, "plain serif", &runs, 1.0);
        let attrs = layout.attributes().expect("attributes set");
        let fam: Vec<_> = attrs.attributes().into_iter().filter(|a| a.type_() == pango::AttrType::Family).collect();
        assert_eq!(fam.len(), 1);
        assert_eq!(fam[0].downcast_ref::<pango::AttrString>().unwrap().value().as_str(), "Liberation Serif");
        assert_eq!((fam[0].start_index(), fam[0].end_index()), (6, 11));
    }

    /// A superscript or subscript run is drawn as Impress draws one: at
    /// 58% of its size, raised a third of its size or lowered a quarter,
    /// whether it states its size or takes the layout's.
    #[test]
    fn a_shifted_run_is_drawn_smaller_and_raised_or_lowered() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let px = |pt: f64| pt * 96.0 / 72.0 * pango::SCALE as f64;
        for (own, base) in [(Some(20), None), (None, Some(10.0))] {
            let layout = pangocairo::functions::create_layout(&cr);
            if let Some(pt) = base {
                let mut desc = pango::FontDescription::from_string("Sans");
                desc.set_size((pt * pango::SCALE as f64) as i32);
                layout.set_font_description(Some(&desc));
            }
            let style = |v| RunStyle { font_size_hp: own, vert_align: Some(v), ..Default::default() };
            let runs = vec![Run { text: "up".into(), style: style(VertAlign::Superscript) }, Run { text: "down".into(), style: style(VertAlign::Subscript) }];
            set_styled_text(&layout, "updown", &runs, 1.0);
            let attrs = layout.attributes().expect("attributes set").attributes();
            let full = px(own.map_or(10.0, |hp| f64::from(hp) / 2.0));
            let sizes: Vec<i32> = attrs.iter().filter(|a| a.type_() == pango::AttrType::AbsoluteSize).map(|a| a.downcast_ref::<pango::AttrSize>().unwrap().size()).collect();
            assert_eq!(sizes, [(full * 0.58) as i32; 2], "{own:?} {base:?}");
            let rises: Vec<i32> = attrs.iter().filter(|a| a.type_() == pango::AttrType::Rise).map(|a| a.downcast_ref::<pango::AttrInt>().unwrap().value()).collect();
            assert_eq!(rises, [(full * 0.33) as i32, (full * -0.25) as i32], "{own:?} {base:?}");
        }
    }

    /// A run in capitals or small capitals is drawn so, whatever case it
    /// is typed in: "lower" under `cap="all"` takes the width of "LOWER",
    /// and under `cap="small"` more than the lower case and less than the
    /// full capitals (render-real staffing questionnaire's titles).
    #[test]
    fn a_runs_capitals_are_drawn() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 10, 10).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let width = |text: &str, style: RunStyle| {
            let layout = pangocairo::functions::create_layout(&cr);
            layout.set_font_description(Some(&pango::FontDescription::from_string("Liberation Sans 20")));
            set_styled_text(&layout, text, &[Run { text: text.into(), style }], 1.0);
            layout.pixel_size().0
        };
        let (lower, upper) = (width("lower", RunStyle::default()), width("LOWER", RunStyle::default()));
        assert_eq!(width("lower", RunStyle { caps: true, ..Default::default() }), upper, "all capitals");
        let small = width("lower", RunStyle { small_caps: true, ..Default::default() });
        assert!(small > lower && small < upper, "small capitals: {lower} < {small} < {upper}");
    }

    #[test]
    fn a_slide_resolves_the_master_it_points_at() {
        let masters = vec![master(7, "A"), master(8, "B")];
        let slides = vec![slide(Some(8))];
        assert_eq!(
            master_for(&slides, 0, &masters).map(|m| m.default_font.clone()).as_deref(),
            Some("B")
        );
    }

    // A master id can outlive the list it names — a reader, an undo step
    // or a recovered snapshot can all leave one naming nothing. There is
    // one place to get that right now, not three hand-rolled resolutions.
    #[test]
    fn an_unknown_master_id_resolves_to_no_master() {
        let masters = vec![master(7, "A")];
        let slides = vec![slide(Some(99))];
        assert!(master_for(&slides, 0, &masters).is_none());
        // ...and the font falls back rather than panicking on the id.
        assert_eq!(master_font_family(master_for(&slides, 0, &masters).as_deref()), "Sans");
    }

    #[test]
    fn a_slide_index_past_the_end_resolves_to_no_master() {
        let masters = vec![master(7, "A")];
        let slides = vec![slide(Some(7))];
        assert!(master_for(&slides, 4, &masters).is_none());
        assert!(master_for(&[], 0, &masters).is_none());
    }

    #[test]
    fn a_slide_with_no_master_inherits_the_first() {
        let masters = vec![master(7, "A")];
        let slides = vec![slide(None)];
        assert_eq!(
            master_for(&slides, 0, &masters).map(|m| m.default_font.clone()).as_deref(),
            Some("A")
        );
    }

    #[test]
    fn a_master_that_names_a_font_gets_it() {
        let m = master(7, "Liberation Serif");
        assert_eq!(master_font_family(Some(&m)), "Liberation Serif");
    }

    #[test]
    fn a_slide_with_no_master_falls_back_to_the_renderer_default() {
        assert_eq!(master_font_family(None), "Sans");
    }

    // A master read from a package that records no font leaves the field
    // empty, and `FontDescription::from_string("")` asks pango for a family
    // with no name — which resolves to whatever it likes rather than to the
    // default we intend. Blank-but-present is the case a naive
    // `unwrap_or` misses, so it gets its own test.
    #[test]
    fn a_master_whose_font_is_blank_falls_back_rather_than_asking_for_nothing() {
        for blank in ["", "   ", "\t"] {
            let m = master(7, blank);
            assert_eq!(
                master_font_family(Some(&m)),
                "Sans",
                "a master whose font is {blank:?} should fall back"
            );
        }
    }

    // The point of the row: the family has to reach pango, not merely be
    // chosen. This asserts against the description the renderer itself
    // builds, and needs no display and no font installed — pango reports
    // back the family it was asked for whether or not it can resolve it.
    #[test]
    fn the_masters_font_reaches_the_description_the_renderer_draws_with() {
        let m = master(7, "Liberation Serif");
        let desc = document_font_description(Some(&m), 18.0);
        assert_eq!(desc.family().map(|f| f.to_string()).as_deref(), Some("Liberation Serif"));
    }

    #[test]
    fn a_word_broken_across_lines_gets_no_hyphen() {
        let l = layout();
        let mut d = pango::FontDescription::from_string("Sans");
        d.set_absolute_size(20.0 * pango::SCALE as f64);
        l.set_font_description(Some(&d));
        l.set_width(60 * pango::SCALE);
        l.set_wrap(pango::WrapMode::WordChar);
        set_styled_text(&l, "TECHNOLOGY", &[], 1.0);
        assert!(l.line_count() > 1, "the word must break to test anything");
        let shown: String = (0..l.line_count())
            .map(|i| {
                let line = l.line_readonly(i).unwrap();
                let (start, len) = (line.start_index() as usize, line.length() as usize);
                l.text()[start..start + len].to_string()
            })
            .collect();
        assert_eq!(shown, "TECHNOLOGY");
        // Pango draws an inserted hyphen as an extra glyph on the line's end;
        // with hyphens off each line holds exactly its own characters.
        let hyphenated = (0..l.line_count()).any(|i| {
            let line = l.line_readonly(i).unwrap();
            line.runs().iter().any(|r| r.glyph_string().num_glyphs() > r.item().num_chars())
        });
        assert!(!hyphenated, "no hyphen glyph was added");
    }

    #[test]
    fn a_family_named_after_a_weight_keeps_its_whole_name() {
        let m = master(7, "Segoe UI Semilight");
        let desc = document_font_description(Some(&m), 18.0);
        assert_eq!(desc.family().map(|f| f.to_string()).as_deref(), Some("Segoe UI Semilight"));
        assert_eq!(desc.weight(), pango::Weight::Normal);
    }

    /// A variable font's optical size stays at its text cut at every
    /// size, as in Impress, rather than following the size it is drawn at.
    #[test]
    fn the_description_pins_the_text_optical_size() {
        for pt in [12.0, 48.0] {
            let desc = document_font_description(None, pt);
            assert_eq!(desc.variations().map(|v| v.to_string()).as_deref(), Some(TEXT_OPTICAL_SIZE));
        }
    }

    #[test]
    fn the_description_carries_the_size_it_was_asked_for() {
        let desc = document_font_description(None, 18.0);
        assert_eq!(desc.family().map(|f| f.to_string()).as_deref(), Some("Sans"));
        assert_eq!(desc.size(), (18.0 * 96.0 / 72.0 * pango::SCALE as f64) as i32);
        assert!(desc.is_size_absolute());
    }

    /// Spaces that end a paragraph hang past the edge, as in PowerPoint
    /// and Impress: a title exactly as wide as its box with two spaces
    /// after it stays on one line, and the text keeps its spaces. Spaces
    /// inside a paragraph still take room.
    #[test]
    fn spaces_that_end_a_paragraph_take_no_room() {
        let font = pango::FontDescription::from_string("Sans Bold 44");
        let title = "Phase One & Two Transactions";
        let l = layout();
        l.set_font_description(Some(&font));
        set_styled_text(&l, title, &[], 1.0);
        let width = l.extents().1.width();
        let l = layout();
        l.set_font_description(Some(&font));
        l.set_wrap(pango::WrapMode::WordChar);
        l.set_width(width + pango::SCALE);
        let padded = format!("{title}  ");
        set_styled_text(&l, &padded, &[Run { text: padded.clone(), style: Default::default() }], 1.0);
        assert_eq!(l.line_count(), 1, "the trailing spaces wrapped the last word");
        assert_eq!(l.text().as_str(), padded, "the spaces are kept");
        let inner = layout();
        inner.set_font_description(Some(&font));
        set_styled_text(&inner, "Phase  One", &[], 1.0);
        let one = layout();
        one.set_font_description(Some(&font));
        set_styled_text(&one, "Phase One", &[], 1.0);
        assert!(inner.extents().1.width() > one.extents().1.width(), "a space inside the text still takes room");
    }

    fn layout() -> pango::Layout {
        use pangocairo::prelude::FontMapExt;
        pango::Layout::new(&pangocairo::FontMap::default().create_context())
    }

    fn run(text: &str, style: RunStyle) -> Run {
        Run { text: text.to_string(), style }
    }

    /// Small text keeps its whole letters wherever its lines fall between
    /// pixels: at some canvas heights an "O" lost its top row.
    #[test]
    fn small_letters_are_whole_at_every_canvas_size() {
        // All the ink of the letters, for a slide of one size.
        let ink = |half_points: u16, h: i32| {
            let mut slide = slide(None);
            slide.objects = vec![SlideObject::TextBox {
                text: "OOOO".into(), x: 100.0, y: 100.0, w: 300.0, h: 40.0, rotation: 0.0,
                runs: vec![run("OOOO", RunStyle { font_size_hp: Some(half_points), ..RunStyle::default() })],
                body: Default::default(),
            }];
            let mut surface = cairo::ImageSurface::create(cairo::Format::Rgb24, 1560, h).unwrap();
            let cr = cairo::Context::new(&surface).unwrap();
            draw_slide_in(&cr, 1560.0, f64::from(h), std::slice::from_ref(&slide), 0, &[], Chrome::Editor);
            drop(cr);
            let (ox, oy, w, sh) = slide_frame(1560.0, f64::from(h), Chrome::Editor);
            let k = w / 960.0;
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            let mut sum = 0.0;
            for y in (oy + 0.1 * sh) as usize..(oy + 0.35 * sh) as usize {
                for x in (ox + 80.0 * k) as usize..(ox + 420.0 * k) as usize {
                    sum += 255.0 - f64::from(data[y * stride + x * 4]);
                }
            }
            sum / (k * k)
        };
        for half_points in [11, 12, 13, 14, 15, 16] {
            let inks: Vec<f64> = (850..880).map(|h| ink(half_points, h)).collect();
            let (least, most) = inks.iter().fold((f64::MAX, 0.0_f64), |(a, b), &v| (a.min(v), b.max(v)));
            assert!(least > 0.0, "the text is drawn");
            assert!(least > 0.95 * most, "letters lose ink at some sizes: {inks:.0?}");
        }
    }

    /// A box with no runs is plain text, not a styled box that happens to
    /// have no styles: whatever a previous layout left behind must not
    /// survive into it.
    #[test]
    fn a_box_without_runs_is_drawn_as_plain_text() {
        let l = layout();
        l.set_attributes(Some(&pango::AttrList::new()));
        set_styled_text(&l, "just text", &[], 1.0);
        assert_eq!(l.text(), "just text");
        let kinds: Vec<_> = l.attributes().map(|a| a.attributes().iter().map(|x| x.type_()).collect()).unwrap_or_default();
        assert_eq!(kinds, vec![pango::AttrType::InsertHyphens], "a stale attribute list survived");
    }

    /// The drawn string is the runs concatenated — the same string the model
    /// keeps in `text` — with no separator invented between them.
    #[test]
    fn runs_are_drawn_as_one_string_with_no_separator() {
        let l = layout();
        set_styled_text(
            &l,
            "ignored when runs are present",
            &[
                run("Plain ", RunStyle::default()),
                run("Bold", RunStyle { bold: true, ..RunStyle::default() }),
            ],
            1.0,
        );
        assert_eq!(l.text(), "Plain Bold");
    }

    /// Emphasis lands on the run that asked for it and nothing else. The
    /// offsets are byte offsets into the concatenated string, so an
    /// off-by-one here bolds the wrong characters rather than failing
    /// loudly.
    #[test]
    fn a_runs_emphasis_covers_exactly_that_run() {
        let l = layout();
        set_styled_text(
            &l,
            "",
            &[
                run("Plain ", RunStyle::default()),
                run("Bold", RunStyle { bold: true, ..RunStyle::default() }),
            ],
            1.0,
        );
        let attrs = l.attributes().expect("styled runs produce an attribute list");
        let bold: Vec<_> = attrs
            .attributes()
            .into_iter()
            .filter(|a| a.type_() == pango::AttrType::Weight)
            .map(|a| (a.start_index(), a.end_index()))
            .collect();
        assert_eq!(
            bold,
            vec![("Plain ".len() as u32, "Plain Bold".len() as u32)],
            "bold did not cover exactly the emphasised run"
        );
    }
}

#[cfg(test)]
mod line_tests {
    use super::*;
    use decks_core::engine::shape::{Color, ShapeKind, ShapeStyle, Stroke};

    /// #1397's tile separators are `line` presets: a line from the box's
    /// top-left corner to its bottom-right, stroked in its outline colour,
    /// with nothing filled. The shared outline path has no outline for a
    /// line and fell back to the box, so a line with any height drew as a
    /// rectangle, filled with a shape's default accent.
    #[test]
    fn a_line_is_stroked_corner_to_corner_and_never_filled() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 100, 40).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            cr.paint().unwrap();
            let style = ShapeStyle { glow: None, shadow: None, fill_alpha: None,
                fill: Some(Color(68, 114, 196)),
                gradient: None,
                stroke: Some(Stroke { color: Color(255, 255, 255), width: 2.0, dash: Default::default() }),
                fill_src: None,
                stroke_src: None,
            };
            draw_shape(&cr, &ShapeKind::Other("line".into()), &style, (10.0, 5.0, 80.0, 30.0), 1.0);
        }
        let mut surface = surface;
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let px = |x: usize, y: usize| {
            let i = y * stride + x * 4;
            (data[i + 2], data[i + 1], data[i])
        };
        assert_eq!(px(50, 20), (255, 255, 255), "the middle of the diagonal, in white");
        assert_eq!(px(80, 5), (0, 0, 0), "no box: its top edge is not drawn");
        assert_eq!(px(70, 30), (0, 0, 0), "nothing filled below the line");
    }

    /// A `dash` outline (4 on, 3 off, in line widths) leaves gaps along a
    /// line; a solid one does not. The dashed boxes on the future-delivery
    /// deck's slide 4 drew solid.
    #[test]
    fn a_dashed_outline_leaves_gaps() {
        use decks_core::engine::shape::LineDash;
        let lit = |dash: LineDash| {
            let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 100, 20).unwrap();
            {
                let cr = cairo::Context::new(&surface).unwrap();
                cr.set_source_rgb(0.0, 0.0, 0.0);
                cr.paint().unwrap();
                let style = ShapeStyle {
                    stroke: Some(Stroke { color: Color(255, 255, 255), width: 2.0, dash }),
                    ..ShapeStyle::default()
                };
                draw_shape(&cr, &ShapeKind::Other("line".into()), &style, (0.0, 10.0, 98.0, 0.0), 1.0);
            }
            let mut surface = surface;
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            (0..98).filter(|x| data[10 * stride + x * 4 + 1] > 128).count()
        };
        assert!(lit(LineDash::Solid) >= 96, "solid: {}", lit(LineDash::Solid));
        // 8 px on of every 14: about 56 of 98.
        let dashed = lit(LineDash::Dash);
        assert!((50..=62).contains(&dashed), "dash: {dashed} of 98 lit");
    }
}

#[cfg(test)]
mod handle_tests {
    use super::{hit_test_handles, slide_geometry, SelectionHandle};
    use decks_core::engine::SlideObject;

    fn text_box(x: f64, y: f64, w: f64, h: f64) -> SlideObject {
        SlideObject::TextBox { text: "Text".into(), x, y, w, h, rotation: 0.0, runs: vec![], body: Default::default() }
    }

    /// Canvas point of slide point (x, y) on a canvas `cw`×`ch`.
    fn at(x: f64, y: f64, cw: f64, ch: f64) -> (f64, f64) {
        let (ox, oy, sw, sh) = slide_geometry(cw, ch);
        (ox + x / 960.0 * sw, oy + y / 540.0 * sh)
    }

    /// The middle of a small box is the box, not a resize handle: a 40-unit
    /// text box is 15px tall in a 400px window, where the top and bottom
    /// handles' 8px reach used to meet in its middle and a double-click
    /// there grabbed a handle instead of opening the text.
    #[test]
    fn the_middle_of_a_small_box_is_not_a_handle() {
        let (cw, ch) = (390.0, 650.0);
        let obj = text_box(200.0, 150.0, 200.0, 40.0);
        let (mx, my) = at(300.0, 170.0, cw, ch);
        assert_eq!(hit_test_handles(&obj, mx, my, cw, ch), None);
        // Its handles are still there, on its edges.
        let (tx, ty) = at(300.0, 150.0, cw, ch);
        assert_eq!(hit_test_handles(&obj, tx, ty, cw, ch), Some(SelectionHandle::TopCenter));
        let (bx, by) = at(400.0, 190.0, cw, ch);
        assert_eq!(hit_test_handles(&obj, bx, by, cw, ch), Some(SelectionHandle::BottomRight));
    }

    /// A box at full size keeps the handles' whole 8px reach.
    #[test]
    fn a_large_box_keeps_the_full_handle_reach() {
        let (cw, ch) = (1600.0, 900.0);
        let obj = text_box(200.0, 150.0, 360.0, 60.0);
        let (tx, ty) = at(380.0, 150.0, cw, ch);
        assert_eq!(hit_test_handles(&obj, tx, ty + 7.5, cw, ch), Some(SelectionHandle::TopCenter));
        assert_eq!(hit_test_handles(&obj, tx, ty + 8.5, cw, ch), None);
    }

    /// A PNG of 60 KB can name 22,000 by 22,000 pixels. Its header is read
    /// before any decoder allocates for it, and the picture is refused.
    #[test]
    fn a_picture_that_claims_too_many_pixels_is_not_decoded() {
        use crate::canvas::{load_image, within_pixel_limit};
        fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
            let mut crc = 0xffff_ffffu32;
            for b in kind.iter().chain(data) {
                crc ^= u32::from(*b);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
                }
            }
            let mut out = (data.len() as u32).to_be_bytes().to_vec();
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&(!crc).to_be_bytes());
            out
        }
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&22_000u32.to_be_bytes());
        ihdr.extend_from_slice(&22_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[1, 0, 0, 0, 0]); // 1 bit, greyscale
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"IDAT", &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]));
        png.extend(chunk(b"IEND", &[]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.png");
        std::fs::write(&path, &png).unwrap();
        let path = path.to_str().unwrap();
        assert!(!within_pixel_limit(path));
        assert!(load_image(path).is_none());
    }
}

#[cfg(test)]
mod chart_tests {
    use super::*;
    use decks_core::engine::chart::{ChartData, ChartKind};
    use decks_core::engine::Deck;

    /// Render a ring with no legend or title, read from a saved deck of slide
    /// size `page` onto a 1280px-wide slide, in a frame of `w`×`h` model units.
    fn ring_surface(hole: u8, page: Option<(f64, f64)>, w: f64, h: f64) -> cairo::ImageSurface {
        let mut chart = ChartData::one(ChartKind::Pie, "Response", vec![("Yes".into(), 65.0), ("No".into(), 35.0)]);
        chart.hole = hole;
        chart.no_legend = true;
        chart.transparent = true;
        let object = SlideObject::Chart { x: 0.0, y: 0.0, w, h, rotation: 0.0, chart };
        let mut deck = Deck { page_size: page, ..Deck::new() };
        deck.slides[0].objects = vec![object];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ring.pptx");
        let path = path.to_str().unwrap();
        decks_core::engine::write_pptx(path, &deck).unwrap();
        let read = decks_core::engine::read_pptx(path).unwrap();
        let (chart, frame) = read.slides[0]
            .objects
            .iter()
            .find_map(|o| match o {
                SlideObject::Chart { x, y, w, h, chart, .. } => Some((chart, (*x, *y, *w, *h))),
                _ => None,
            })
            .expect("the chart");
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 1280, 720).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.scale(1280.0 / 960.0, 1280.0 / 960.0);
            draw_chart_object(&cr, chart, frame, 960.0);
        }
        surface
    }

    /// The extent `(left, top, right, bottom)` of the ring.
    fn ring_extent(page: Option<(f64, f64)>, w: f64, h: f64) -> (usize, usize, usize, usize) {
        let mut surface = ring_surface(87, page, w, h);
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let lit: Vec<(usize, usize)> = (0..720).flat_map(|y| (0..1280).map(move |x| (x, y))).filter(|&(x, y)| data[y * stride + x * 4 + 3] > 127).collect();
        let xs = lit.iter().map(|p| p.0);
        let ys = lit.iter().map(|p| p.1);
        (xs.clone().min().unwrap(), ys.clone().min().unwrap(), xs.max().unwrap() + 1, ys.max().unwrap() + 1)
    }

    /// A pie or doughnut with nothing beside it stands centred in its frame,
    /// 0.27in less across than the frame's shorter side, whatever the chart's
    /// shape or the slide's size: LibreOffice 26.2's rings, measured at
    /// 96 DPI as 26px less on square, wide and tall frames.
    #[test]
    fn a_bare_ring_fills_its_frame_less_a_quarter_inch() {
        let near = |got: (usize, usize, usize, usize), want: (usize, usize, usize, usize)| {
            let d = |a: usize, b: usize| a.abs_diff(b) <= 1;
            assert!(d(got.0, want.0) && d(got.1, want.1) && d(got.2, want.2) && d(got.3, want.3), "got {got:?}, want {want:?}");
        };
        // Our own 10in slide: 1280px is 10in, so 0.27in is 34.7px.
        near(ring_extent(None, 360.0, 360.0), (17, 17, 463, 463));
        near(ring_extent(None, 600.0, 300.0), (217, 17, 583, 383));
        near(ring_extent(None, 300.0, 500.0), (17, 150, 383, 516));
        // A 13.33in slide is 96px to the inch here: 13px a side.
        let wide = Some((12_192_000.0, 6_858_000.0));
        near(ring_extent(wide, 360.0, 360.0), (13, 13, 467, 467));
    }

    #[test]
    fn a_bare_ring_keeps_the_hole_size_from_the_file() {
        let (left, top, right, bottom) = ring_extent(None, 360.0, 360.0);
        let (cx, cy) = ((left + right) / 2, (top + bottom) / 2);
        let radius = (right - left) / 2;
        let mut surface = ring_surface(87, None, 360.0, 360.0);
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let alpha = |fraction: usize| {
            let x = cx + radius * fraction / 100;
            data[cy * stride + x * 4 + 3]
        };
        assert_eq!(alpha(70), 0, "the 87% hole should be transparent");
        assert!(alpha(93) > 127, "the outer ring should be drawn");
    }
}
