// emf.rs — draw an Enhanced Metafile (EMF) picture.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Office files carry diagrams and logos as EMF: a Windows GDI drawing, a
// list of records (MS-EMF). Decks drew each as an `<image>` placeholder;
// the CCRM deck's project timeline is one. This plays a file's GDI records
// onto a Cairo surface: shapes, paths, text, bitmaps, transforms and
// clipping. EMF+ records (GDI+, in `EMR_COMMENT`s) are skipped: a "dual"
// file, as PowerPoint writes, draws the same picture in GDI records too.
//
// The file is untrusted: every read is bounds-checked, and records,
// points, bitmaps and handles are capped.

use gtk4::cairo::{self, Context, FillRule, Format, ImageSurface, Matrix};

/// The longest side a picture is drawn at, in pixels.
pub const MAX_SIDE: f64 = 2048.0;
/// Records played from one file.
const MAX_RECORDS: usize = 200_000;
/// Points in one path or poly record.
const MAX_POINTS: usize = 1 << 20;
/// Pixels in one embedded bitmap.
const MAX_BITMAP_PIXELS: u64 = 4096 * 4096;
/// Object handles one file may use.
const MAX_HANDLES: u32 = 65_536;
/// How far from the surface, in pixels, a point may lie. Cairo's
/// coordinates are fixed point and wrap (or crash pixman) far beyond it, so
/// a shape reaching further is not drawn, and a clip is cut to it.
const REACH: f64 = (1 << 20) as f64;

/// Whether `v` is a coordinate Cairo can draw at.
fn within_reach(v: f64) -> bool {
    v.is_finite() && v.abs() < REACH
}

/// Whether the matrix `m` keeps a unit of the picture a sane size: no more
/// than `REACH` pixels, with its offset within reach.
fn sane_matrix(m: &Matrix) -> bool {
    [m.xx(), m.yx(), m.xy(), m.yy()].iter().all(|v| v.is_finite() && v.abs() < REACH) && within_reach(m.x0()) && within_reach(m.y0())
}

/// Whether `bytes` start as an EMF file: a header record whose signature
/// is " EMF".
pub fn is_emf(bytes: &[u8]) -> bool {
    u32_at(bytes, 0) == Some(1) && u32_at(bytes, 40) == Some(0x464D_4520)
}

/// Draw the EMF `bytes` onto a new surface, its longest side `MAX_SIDE`
/// pixels, transparent where the picture draws nothing. `None` for a file
/// that is not EMF or draws an empty frame.
pub fn render(bytes: &[u8]) -> Option<ImageSurface> {
    if !is_emf(bytes) {
        return None;
    }
    let header = Header::read(bytes)?;
    let (fw, fh) = (header.frame[2] - header.frame[0], header.frame[3] - header.frame[1]);
    if !(fw > 0.0 && fh > 0.0) {
        return None;
    }
    let k = MAX_SIDE / fw.max(fh);
    let (w, h) = ((fw * k).round().max(1.0) as i32, (fh * k).round().max(1.0) as i32);
    let surface = ImageSurface::create(Format::ARgb32, w, h).ok()?;
    {
        let cr = Context::new(&surface).ok()?;
        // Device units to the surface's pixels: the frame fills it.
        let device = Matrix::new(k, 0.0, 0.0, k, -header.frame[0] * k, -header.frame[1] * k);
        let mut player = Player::new(&cr, device, header.handles);
        player.play(bytes);
    }
    surface.flush();
    Some(surface)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at.checked_add(4)?).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn i32_at(b: &[u8], at: usize) -> Option<i32> {
    u32_at(b, at).map(|v| v as i32)
}

fn i16_at(b: &[u8], at: usize) -> Option<i16> {
    b.get(at..at.checked_add(2)?).map(|s| i16::from_le_bytes([s[0], s[1]]))
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    i16_at(b, at).map(|v| v as u16)
}

fn f32_at(b: &[u8], at: usize) -> Option<f32> {
    u32_at(b, at).map(f32::from_bits).filter(|v| v.is_finite())
}

/// A COLORREF (0x00BBGGRR) as Cairo's red, green and blue.
fn colorref(v: u32) -> (f64, f64, f64) {
    (f64::from(v & 0xff) / 255.0, f64::from((v >> 8) & 0xff) / 255.0, f64::from((v >> 16) & 0xff) / 255.0)
}

/// What the header says about the picture.
struct Header {
    /// The picture's frame in device units: left, top, right, bottom.
    frame: [f64; 4],
    handles: u32,
}

impl Header {
    fn read(b: &[u8]) -> Option<Header> {
        // The frame is in hundredths of a millimetre; the reference
        // device's size in pixels and millimetres turns it into device
        // units, which the records draw in.
        let frame = [i32_at(b, 24)?, i32_at(b, 28)?, i32_at(b, 32)?, i32_at(b, 36)?];
        let handles = u32::from(u16_at(b, 56)?).min(MAX_HANDLES);
        let (dev_w, dev_h) = (f64::from(i32_at(b, 72)?), f64::from(i32_at(b, 76)?));
        let (mm_w, mm_h) = (f64::from(i32_at(b, 80)?), f64::from(i32_at(b, 84)?));
        let frame = if dev_w > 0.0 && dev_h > 0.0 && mm_w > 0.0 && mm_h > 0.0 {
            let (kx, ky) = (dev_w / (mm_w * 100.0), dev_h / (mm_h * 100.0));
            [f64::from(frame[0]) * kx, f64::from(frame[1]) * ky, f64::from(frame[2]) * kx, f64::from(frame[3]) * ky]
        } else {
            // No reference device: take the bounds, in device units.
            [f64::from(i32_at(b, 8)?), f64::from(i32_at(b, 12)?), f64::from(i32_at(b, 16)?) + 1.0, f64::from(i32_at(b, 20)?) + 1.0]
        };
        frame.iter().all(|v| v.is_finite()).then_some(Header { frame, handles })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pen {
    /// No line (`PS_NULL`).
    none: bool,
    /// In logical units; 0 is one device pixel wide.
    width: f64,
    color: (f64, f64, f64),
    /// `PS_DASH` and the like, as Cairo dashes in line widths.
    dashes: &'static [f64],
    cap: cairo::LineCap,
    join: cairo::LineJoin,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Brush {
    /// No fill (`BS_NULL`).
    none: bool,
    color: (f64, f64, f64),
}

#[derive(Clone, Debug, PartialEq)]
struct Font {
    /// Negative: the em's height; positive: the cell's (em plus internal
    /// leading); in logical units.
    height: f64,
    /// Tenths of a degree, anticlockwise.
    escapement: f64,
    bold: bool,
    italic: bool,
    family: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Object {
    Pen(Pen),
    Brush(Brush),
    Font(Font),
}

const WHITE: (f64, f64, f64) = (1.0, 1.0, 1.0);
const BLACK: (f64, f64, f64) = (0.0, 0.0, 0.0);

fn solid_pen(color: (f64, f64, f64)) -> Pen {
    Pen { none: false, width: 0.0, color, dashes: &[], cap: cairo::LineCap::Round, join: cairo::LineJoin::Round }
}

/// The stock object `index` (`0x80000000 | index` as a handle).
fn stock(index: u32) -> Option<Object> {
    let brush = |grey: f64| Object::Brush(Brush { none: false, color: (grey, grey, grey) });
    Some(match index {
        0 => brush(1.0),
        1 => brush(0.75),
        2 => brush(0.5),
        3 => brush(0.25),
        4 => brush(0.0),
        5 => Object::Brush(Brush { none: true, color: BLACK }),
        6 => Object::Pen(solid_pen(WHITE)),
        7 => Object::Pen(solid_pen(BLACK)),
        8 => Object::Pen(Pen { none: true, ..solid_pen(BLACK) }),
        10..=17 => Object::Font(Font { height: -12.0, escapement: 0.0, bold: false, italic: false, family: "Sans".into() }),
        _ => return None,
    })
}

/// A rectangle in device units: left, top, right, bottom.
type Rect = [f64; 4];

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r[0] < r[2] && r[1] < r[3]).then_some(r)
}

/// The drawing state `EMR_SAVEDC` saves.
#[derive(Clone, Debug)]
struct Dc {
    world: Matrix,
    map_mode: u32,
    window_org: (f64, f64),
    window_ext: (f64, f64),
    viewport_org: (f64, f64),
    viewport_ext: (f64, f64),
    pen: Pen,
    brush: Brush,
    font: Font,
    text_align: u32,
    text_color: (f64, f64, f64),
    bk_opaque: bool,
    bk_color: (f64, f64, f64),
    winding: bool,
    /// The clip as a union of device rectangles; `None` clips nothing.
    clip: Option<Vec<Rect>>,
    /// A path the drawing is clipped to as well, in surface pixels.
    clip_path: Option<Vec<Seg>>,
    /// The current position, in logical units.
    position: (f64, f64),
    miter_limit: f64,
}

impl Default for Dc {
    fn default() -> Self {
        Dc {
            world: Matrix::identity(),
            map_mode: 1,
            window_org: (0.0, 0.0),
            window_ext: (1.0, 1.0),
            viewport_org: (0.0, 0.0),
            viewport_ext: (1.0, 1.0),
            pen: solid_pen(BLACK),
            brush: Brush { none: false, color: WHITE },
            font: Font { height: -12.0, escapement: 0.0, bold: false, italic: false, family: "Sans".into() },
            text_align: 0,
            text_color: BLACK,
            bk_opaque: true,
            bk_color: WHITE,
            winding: false,
            clip: None,
            clip_path: None,
            position: (0.0, 0.0),
            miter_limit: 10.0,
        }
    }
}

/// One segment of a path being built, in surface pixels.
#[derive(Clone, Copy, Debug)]
enum Seg {
    Move(f64, f64),
    Line(f64, f64),
    Curve(f64, f64, f64, f64, f64, f64),
    Close,
}

struct Player<'a> {
    cr: &'a Context,
    /// Device units to the surface's pixels.
    device: Matrix,
    dc: Dc,
    saved: Vec<Dc>,
    objects: Vec<Option<Object>>,
    /// The path between `EMR_BEGINPATH` and its use, and whether one is
    /// being built.
    path: Vec<Seg>,
    in_path: bool,
}

impl<'a> Player<'a> {
    fn new(cr: &'a Context, device: Matrix, handles: u32) -> Self {
        Player { cr, device, dc: Dc::default(), saved: Vec::new(), objects: vec![None; handles.max(1) as usize], path: Vec::new(), in_path: false }
    }

    fn play(&mut self, b: &[u8]) {
        let mut at = 0usize;
        for _ in 0..MAX_RECORDS {
            let (Some(kind), Some(size)) = (u32_at(b, at), u32_at(b, at + 4)) else { break };
            let size = size as usize;
            if size < 8 || !size.is_multiple_of(4) {
                break;
            }
            let Some(rec) = at.checked_add(size).and_then(|end| b.get(at..end)) else { break };
            if kind == 14 {
                break;
            }
            // Whatever a record leaves on the context, even one cut short
            // by a bad field, goes with it.
            let _ = self.cr.save();
            let _ = self.record(kind, rec);
            let _ = self.cr.restore();
            at += size;
        }
    }

    /// Logical units to device units: the world transform, then the
    /// window-to-viewport mapping of the map mode.
    fn logical_to_device(&self) -> Matrix {
        let d = &self.dc;
        let (sx, sy) = match d.map_mode {
            // MM_ISOTROPIC and MM_ANISOTROPIC: the extents' ratio.
            7 | 8 if d.window_ext.0 != 0.0 && d.window_ext.1 != 0.0 => (d.viewport_ext.0 / d.window_ext.0, d.viewport_ext.1 / d.window_ext.1),
            // The metric and English modes, y upwards, in device pixels of
            // the reference device's resolution (taken as 96 to the inch).
            2 => (96.0 / 254.0, -96.0 / 254.0),
            3 => (96.0 / 2540.0, -96.0 / 2540.0),
            4 => (0.96, -0.96),
            5 => (0.096, -0.096),
            6 => (96.0 / 1440.0, -96.0 / 1440.0),
            _ => (1.0, 1.0),
        };
        let page = Matrix::new(sx, 0.0, 0.0, sy, d.viewport_org.0 - d.window_org.0 * sx, d.viewport_org.1 - d.window_org.1 * sy);
        Matrix::multiply(&d.world, &page)
    }

    /// Logical units to the surface's pixels.
    fn to_surface(&self) -> Matrix {
        Matrix::multiply(&self.logical_to_device(), &self.device)
    }

    fn point(&self, x: f64, y: f64) -> (f64, f64) {
        self.to_surface().transform_point(x, y)
    }

    /// How many surface pixels one logical unit is, on average.
    fn unit(&self) -> f64 {
        let m = self.to_surface();
        (m.xx() * m.yy() - m.xy() * m.yx()).abs().sqrt()
    }

    /// Play one record; one it cannot read is skipped.
    fn record(&mut self, kind: u32, r: &[u8]) -> Option<()> {
        let i = |at: usize| i32_at(r, at).map(f64::from);
        let u = |at: usize| u32_at(r, at);
        match kind {
            // POLYBEZIER, POLYGON, POLYLINE, POLYBEZIERTO, POLYLINETO and
            // their 16-bit forms.
            2..=6 => self.poly(kind, r, false)?,
            85..=89 => self.poly(kind - 83, r, true)?,
            // POLYPOLYLINE, POLYPOLYGON and their 16-bit forms.
            7 | 8 => self.poly_poly(kind == 8, r, false)?,
            90 | 91 => self.poly_poly(kind == 91, r, true)?,
            9 => self.dc.window_ext = (i(8)?, i(12)?),
            10 => self.dc.window_org = (i(8)?, i(12)?),
            11 => self.dc.viewport_ext = (i(8)?, i(12)?),
            12 => self.dc.viewport_org = (i(8)?, i(12)?),
            17 => self.dc.map_mode = u(8)?,
            18 => self.dc.bk_opaque = u(8)? == 2,
            19 => self.dc.winding = u(8)? == 2,
            22 => self.dc.text_align = u(8)?,
            24 => self.dc.text_color = colorref(u(8)?),
            25 => self.dc.bk_color = colorref(u(8)?),
            27 => {
                let p = (i(8)?, i(12)?);
                self.dc.position = p;
                if self.in_path {
                    let (x, y) = self.point(p.0, p.1);
                    self.path.push(Seg::Move(x, y));
                }
            }
            30 => {
                // INTERSECTCLIPRECT: a logical rectangle.
                let m = self.logical_to_device();
                let (x0, y0) = m.transform_point(i(8)?, i(12)?);
                let (x1, y1) = m.transform_point(i(16)?, i(20)?);
                let rect = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
                self.dc.clip = Some(match self.dc.clip.take() {
                    None => vec![rect],
                    Some(rs) => rs.into_iter().filter_map(|c| intersect(c, rect)).collect(),
                });
            }
            33 => self.saved.push(self.dc.clone()),
            34 => {
                let rel = i32_at(r, 8)?;
                let n = if rel < 0 { rel.unsigned_abs() as usize } else { self.saved.len().saturating_sub(rel as usize) + 1 };
                if n >= 1 && n <= self.saved.len() {
                    let keep = self.saved.len() - n;
                    self.dc = self.saved[keep].clone();
                    self.saved.truncate(keep);
                }
            }
            35 => self.dc.world = xform(r, 8)?,
            36 => {
                let x = xform(r, 8)?;
                self.dc.world = match u(32)? {
                    1 => Matrix::identity(),
                    2 => Matrix::multiply(&x, &self.dc.world),
                    3 => Matrix::multiply(&self.dc.world, &x),
                    4 => x,
                    _ => self.dc.world,
                };
            }
            37 => self.select(u(8)?),
            38 => {
                let pen = Pen { width: i(16)?.abs(), ..pen_style(u(12)?, colorref(u(24)?)) };
                self.store(u(8)?, Object::Pen(pen));
            }
            39 => {
                let style = u(12)?;
                let brush = Brush { none: style == 1, color: colorref(u(16)?) };
                self.store(u(8)?, Object::Brush(brush));
            }
            40 => {
                if let Some(slot) = self.objects.get_mut(u(8)? as usize) {
                    *slot = None;
                }
            }
            // ELLIPSE, RECTANGLE, ROUNDRECT.
            42..=44 => self.shape(kind, r)?,
            54 => {
                let p = (i(8)?, i(12)?);
                let (x, y) = self.point(p.0, p.1);
                if self.in_path {
                    self.path.push(Seg::Line(x, y));
                } else {
                    let (x0, y0) = self.point(self.dc.position.0, self.dc.position.1);
                    self.stroke(&[Seg::Move(x0, y0), Seg::Line(x, y)]);
                }
                self.dc.position = p;
            }
            58 => self.dc.miter_limit = f64::from(u(8)?),
            59 => {
                self.path.clear();
                self.in_path = true;
            }
            60 => self.in_path = false,
            61 => {
                if self.in_path {
                    self.path.push(Seg::Close);
                }
            }
            62 => {
                let path = std::mem::take(&mut self.path);
                self.fill(&path);
            }
            63 => {
                let path = std::mem::take(&mut self.path);
                self.fill(&path);
                self.stroke(&path);
            }
            64 => {
                let path = std::mem::take(&mut self.path);
                self.stroke(&path);
            }
            // SELECTCLIPPATH: the path becomes the clip (RGN_COPY) or is
            // taken with it, as the region modes are approximated.
            67 => {
                let path = std::mem::take(&mut self.path);
                if !path.is_empty() {
                    self.dc.clip_path = Some(path);
                }
            }
            68 => {
                self.path.clear();
                self.in_path = false;
            }
            75 => self.select_clip_region(r)?,
            76 | 77 | 81 => self.bitmap(kind, r)?,
            82 => {
                let font = Font {
                    height: f64::from(i32_at(r, 12)?),
                    escapement: f64::from(i32_at(r, 20)?),
                    bold: i32_at(r, 28)? >= 600,
                    italic: *r.get(32)? != 0,
                    family: {
                        let name: Vec<u16> = (0..32).map_while(|k| u16_at(r, 40 + 2 * k).filter(|c| *c != 0)).collect();
                        String::from_utf16_lossy(&name)
                    },
                };
                self.store(u(8)?, Object::Font(font));
            }
            84 => self.text(r)?,
            95 => {
                // EXTCREATEPEN: its LOGPEN_EX after the handle and four
                // bitmap offsets. A pen with a null brush draws nothing.
                let pen = Pen { width: f64::from(u(32)?), ..pen_style(u(28)?, colorref(u(40)?)) };
                let pen = Pen { none: pen.none || u(36)? == 1, ..pen };
                self.store(u(8)?, Object::Pen(pen));
            }
            _ => {}
        }
        Some(())
    }

    fn store(&mut self, handle: u32, object: Object) {
        if let Some(slot) = self.objects.get_mut(handle as usize) {
            *slot = Some(object);
        }
    }

    fn select(&mut self, handle: u32) {
        let object = if handle & 0x8000_0000 != 0 { stock(handle & 0x7fff_ffff) } else { self.objects.get(handle as usize).cloned().flatten() };
        match object {
            Some(Object::Pen(p)) => self.dc.pen = p,
            Some(Object::Brush(b)) => self.dc.brush = b,
            Some(Object::Font(f)) => self.dc.font = f,
            None => {}
        }
    }

    /// The points of a poly record after its bounds: 32-bit or 16-bit.
    fn points(r: &[u8], at: usize, count: usize, short: bool) -> Option<Vec<(f64, f64)>> {
        if count > MAX_POINTS {
            return None;
        }
        (0..count)
            .map(|k| {
                if short {
                    Some((f64::from(i16_at(r, at + 4 * k)?), f64::from(i16_at(r, at + 4 * k + 2)?)))
                } else {
                    Some((f64::from(i32_at(r, at + 8 * k)?), f64::from(i32_at(r, at + 8 * k + 4)?)))
                }
            })
            .collect()
    }

    /// POLYBEZIER (2), POLYGON (3), POLYLINE (4), POLYBEZIERTO (5) and
    /// POLYLINETO (6).
    fn poly(&mut self, kind: u32, r: &[u8], short: bool) -> Option<()> {
        let count = u32_at(r, 24)? as usize;
        let logical = Self::points(r, 28, count, short)?;
        let logical_last = logical.last().copied();
        let pts: Vec<(f64, f64)> = logical.into_iter().map(|(x, y)| self.point(x, y)).collect();
        let mut segs = Vec::new();
        let curve = |segs: &mut Vec<Seg>, rest: &[(f64, f64)]| {
            for c in rest.chunks_exact(3) {
                segs.push(Seg::Curve(c[0].0, c[0].1, c[1].0, c[1].1, c[2].0, c[2].1));
            }
        };
        match kind {
            2..=4 => {
                let (&first, rest) = pts.split_first()?;
                segs.push(Seg::Move(first.0, first.1));
                if kind == 2 {
                    curve(&mut segs, rest);
                } else {
                    segs.extend(rest.iter().map(|&(x, y)| Seg::Line(x, y)));
                }
                if kind == 3 {
                    segs.push(Seg::Close);
                }
            }
            _ => {
                if !self.in_path {
                    let (x0, y0) = self.point(self.dc.position.0, self.dc.position.1);
                    segs.push(Seg::Move(x0, y0));
                }
                if kind == 5 {
                    curve(&mut segs, &pts);
                } else {
                    segs.extend(pts.iter().map(|&(x, y)| Seg::Line(x, y)));
                }
                if let Some(p) = logical_last {
                    self.dc.position = p;
                }
            }
        }
        if self.in_path {
            self.path.extend(segs);
        } else if kind == 3 {
            self.fill(&segs);
            self.stroke(&segs);
        } else {
            self.stroke(&segs);
        }
        Some(())
    }

    /// POLYPOLYLINE and POLYPOLYGON: several figures at once.
    fn poly_poly(&mut self, polygon: bool, r: &[u8], short: bool) -> Option<()> {
        let n = u32_at(r, 24)? as usize;
        let total = u32_at(r, 28)? as usize;
        if n > MAX_POINTS || total > MAX_POINTS {
            return None;
        }
        let counts: Vec<usize> = (0..n).map(|k| u32_at(r, 32 + 4 * k).map(|c| c as usize)).collect::<Option<_>>()?;
        let pts = Self::points(r, 32 + 4 * n, total, short)?;
        let mut segs = Vec::new();
        let mut at = 0usize;
        for c in counts {
            let figure = pts.get(at..at.checked_add(c)?)?;
            at += c;
            for (k, &(x, y)) in figure.iter().enumerate() {
                let (x, y) = self.point(x, y);
                segs.push(if k == 0 { Seg::Move(x, y) } else { Seg::Line(x, y) });
            }
            if polygon {
                segs.push(Seg::Close);
            }
        }
        if self.in_path {
            self.path.extend(segs);
        } else {
            if polygon {
                self.fill(&segs);
            }
            self.stroke(&segs);
        }
        Some(())
    }

    /// ELLIPSE (42), RECTANGLE (43) and ROUNDRECT (44), in their box.
    fn shape(&mut self, kind: u32, r: &[u8]) -> Option<()> {
        let v = |at: usize| i32_at(r, at).map(f64::from);
        let (l, t, rt, b) = (v(8)?, v(12)?, v(16)?, v(20)?);
        let mut segs = Vec::new();
        // Four quarter arcs, as Béziers, in logical units.
        let arc_box = |segs: &mut Vec<Seg>, player: &Self, rx: f64, ry: f64| {
            const K: f64 = 0.552_284_749_8;
            let (cx0, cx1, cy0, cy1) = (l + rx, rt - rx, t + ry, b - ry);
            let p = |x: f64, y: f64| player.point(x, y);
            let mv = p(cx1, t);
            segs.push(Seg::Move(mv.0, mv.1));
            let corner = |segs: &mut Vec<Seg>, c1: (f64, f64), c2: (f64, f64), e: (f64, f64)| {
                let (c1, c2, e) = (p(c1.0, c1.1), p(c2.0, c2.1), p(e.0, e.1));
                segs.push(Seg::Curve(c1.0, c1.1, c2.0, c2.1, e.0, e.1));
            };
            corner(segs, (cx1 + rx * K, t), (rt, cy0 - ry * K), (rt, cy0));
            let l1 = p(rt, cy1);
            segs.push(Seg::Line(l1.0, l1.1));
            corner(segs, (rt, cy1 + ry * K), (cx1 + rx * K, b), (cx1, b));
            let l2 = p(cx0, b);
            segs.push(Seg::Line(l2.0, l2.1));
            corner(segs, (cx0 - rx * K, b), (l, cy1 + ry * K), (l, cy1));
            let l3 = p(l, cy0);
            segs.push(Seg::Line(l3.0, l3.1));
            corner(segs, (l, cy0 - ry * K), (cx0 - rx * K, t), (cx0, t));
            segs.push(Seg::Close);
        };
        match kind {
            42 => arc_box(&mut segs, self, (rt - l) / 2.0, (b - t) / 2.0),
            44 => arc_box(&mut segs, self, (v(24)? / 2.0).min((rt - l) / 2.0), (v(28)? / 2.0).min((b - t) / 2.0)),
            _ => {
                let corners = [self.point(l, t), self.point(rt, t), self.point(rt, b), self.point(l, b)];
                segs.push(Seg::Move(corners[0].0, corners[0].1));
                segs.extend(corners[1..].iter().map(|&(x, y)| Seg::Line(x, y)));
                segs.push(Seg::Close);
            }
        }
        if self.in_path {
            self.path.extend(segs);
        } else {
            self.fill(&segs);
            self.stroke(&segs);
        }
        Some(())
    }

    /// Lay `segs` out as Cairo's path; `false`, with nothing laid out,
    /// for a path reaching beyond `REACH`.
    fn trace(&self, segs: &[Seg]) -> bool {
        let cr = self.cr;
        cr.new_path();
        let reachable = segs.iter().all(|s| match *s {
            Seg::Move(x, y) | Seg::Line(x, y) => within_reach(x) && within_reach(y),
            Seg::Curve(a, b, c, d, e, f) => [a, b, c, d, e, f].into_iter().all(within_reach),
            Seg::Close => true,
        });
        if !reachable {
            return false;
        }
        for s in segs {
            match *s {
                Seg::Move(x, y) => cr.move_to(x, y),
                Seg::Line(x, y) => cr.line_to(x, y),
                Seg::Curve(a, b, c, d, e, f) => cr.curve_to(a, b, c, d, e, f),
                Seg::Close => cr.close_path(),
            }
        }
        true
    }

    /// Clip the surface to the state's clip, in surface pixels.
    fn apply_clip(&self) {
        let cr = self.cr;
        cr.reset_clip();
        if let Some(rects) = &self.dc.clip {
            cr.new_path();
            for rc in rects {
                let (x0, y0) = self.device.transform_point(rc[0], rc[1]);
                let (x1, y1) = self.device.transform_point(rc[2], rc[3]);
                let clamp = |v: f64| if v.is_nan() { 0.0 } else { v.clamp(-REACH, REACH) };
                let (x0, y0, x1, y1) = (clamp(x0), clamp(y0), clamp(x1), clamp(y1));
                cr.rectangle(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
            }
            cr.set_fill_rule(FillRule::Winding);
            cr.clip();
        }
        if let Some(path) = &self.dc.clip_path {
            if !self.trace(path) {
                // A clip out of reach keeps nothing.
                cr.rectangle(0.0, 0.0, 0.0, 0.0);
            }
            cr.set_fill_rule(if self.dc.winding { FillRule::Winding } else { FillRule::EvenOdd });
            cr.clip();
        }
    }

    fn fill(&self, segs: &[Seg]) {
        if self.dc.brush.none || segs.is_empty() {
            return;
        }
        let cr = self.cr;
        let _ = cr.save();
        self.apply_clip();
        if !self.trace(segs) {
            let _ = cr.restore();
            return;
        }
        let (r, g, b) = self.dc.brush.color;
        cr.set_source_rgb(r, g, b);
        cr.set_fill_rule(if self.dc.winding { FillRule::Winding } else { FillRule::EvenOdd });
        let _ = cr.fill();
        let _ = cr.restore();
    }

    fn stroke(&self, segs: &[Seg]) {
        let pen = self.dc.pen;
        if pen.none || segs.is_empty() {
            return;
        }
        let cr = self.cr;
        let _ = cr.save();
        self.apply_clip();
        if !self.trace(segs) {
            let _ = cr.restore();
            return;
        }
        let (r, g, b) = pen.color;
        cr.set_source_rgb(r, g, b);
        // A pen of no width is one device pixel wide, whatever the scale.
        let width = if pen.width <= 0.0 { self.device.xx().abs() } else { pen.width * self.unit() };
        cr.set_line_width(width.max(0.5));
        cr.set_line_cap(pen.cap);
        cr.set_line_join(pen.join);
        cr.set_miter_limit(self.dc.miter_limit.max(1.0));
        if !pen.dashes.is_empty() {
            let dashes: Vec<f64> = pen.dashes.iter().map(|d| d * width.max(1.0)).collect();
            cr.set_dash(&dashes, 0.0);
        }
        let _ = cr.stroke();
        let _ = cr.restore();
    }

    /// EXTSELECTCLIPRGN: a region of device rectangles, combined with the
    /// clip as its mode says.
    fn select_clip_region(&mut self, r: &[u8]) -> Option<()> {
        let size = u32_at(r, 8)? as usize;
        let mode = u32_at(r, 12)?;
        if mode == 5 {
            self.dc.clip_path = None;
        }
        if size < 32 {
            // No region: RGN_COPY clears the clip.
            if mode == 5 {
                self.dc.clip = None;
            }
            return Some(());
        }
        let count = (u32_at(r, 24)? as usize).min(MAX_POINTS);
        let rects: Vec<Rect> = (0..count)
            .map(|k| {
                let at = 48 + 16 * k;
                Some([f64::from(i32_at(r, at)?), f64::from(i32_at(r, at + 4)?), f64::from(i32_at(r, at + 8)?), f64::from(i32_at(r, at + 12)?)])
            })
            .collect::<Option<_>>()?;
        self.dc.clip = match (mode, self.dc.clip.take()) {
            // RGN_AND: what both keep.
            (1, Some(old)) => Some(old.iter().flat_map(|a| rects.iter().filter_map(move |b| intersect(*a, *b))).collect()),
            // RGN_OR: either.
            (2, Some(mut old)) => {
                old.extend(rects);
                Some(old)
            }
            (2, None) | (1, None) => None,
            // RGN_COPY, and the modes taken as it (XOR, DIFF).
            _ => Some(rects),
        };
        Some(())
    }

    /// BITBLT (76), STRETCHBLT (77) and STRETCHDIBITS (81): a bitmap, or
    /// a block of the brush where a blit carries none.
    fn bitmap(&mut self, kind: u32, r: &[u8]) -> Option<()> {
        let v = |at: usize| i32_at(r, at).map(f64::from);
        let (dx, dy, dw, dh, rop, sx, sy, sw, sh, off_bmi, cb_bmi, off_bits, cb_bits);
        if kind == 81 {
            (dx, dy, sx, sy, sw, sh) = (v(24)?, v(28)?, v(32)?, v(36)?, v(40)?, v(44)?);
            (off_bmi, cb_bmi, off_bits, cb_bits) = (u32_at(r, 48)?, u32_at(r, 52)?, u32_at(r, 56)?, u32_at(r, 60)?);
            rop = u32_at(r, 68)?;
            (dw, dh) = (v(72)?, v(76)?);
        } else {
            (dx, dy, dw, dh) = (v(24)?, v(28)?, v(32)?, v(36)?);
            rop = u32_at(r, 40)?;
            (sx, sy) = (v(44)?, v(48)?);
            (off_bmi, cb_bmi, off_bits, cb_bits) = (u32_at(r, 84)?, u32_at(r, 88)?, u32_at(r, 92)?, u32_at(r, 96)?);
            (sw, sh) = if kind == 77 { (v(100)?, v(104)?) } else { (dw, dh) };
        }
        let m = self.to_surface();
        let corners = [(dx, dy), (dx + dw, dy), (dx, dy + dh), (dx + dw, dy + dh)];
        if !sane_matrix(&m) || !corners.iter().all(|&(x, y)| {
            let (x, y) = m.transform_point(x, y);
            within_reach(x) && within_reach(y)
        }) {
            return None;
        }
        let cr = self.cr;
        let _ = cr.save();
        self.apply_clip();
        cr.set_matrix(self.to_surface());
        if cb_bmi == 0 {
            // No bitmap: the raster operation paints the block itself.
            let color = match rop {
                0x0000_0042 => Some(BLACK),
                0x00FF_0062 => Some(WHITE),
                0x00F0_0021 if !self.dc.brush.none => Some(self.dc.brush.color),
                _ => None,
            };
            if let Some((r0, g0, b0)) = color {
                cr.rectangle(dx, dy, dw, dh);
                cr.set_source_rgb(r0, g0, b0);
                let _ = cr.fill();
            }
            let _ = cr.restore();
            return Some(());
        }
        // The raster operations a bitmap is drawn with. SRCPAINT (OR)
        // leaves the page where the bitmap is black and SRCAND (AND) where
        // it is white: the pair draws a bitmap through a mask, as the
        // shadows PowerPoint writes are drawn. For black and white pixels
        // drawing the rest of the bitmap over the page is exact.
        let clear = match rop {
            0x00CC_0020 => None,
            0x00EE_0086 => Some([0u8, 0, 0]),
            0x0088_00C6 => Some([255u8, 255, 255]),
            _ => {
                let _ = cr.restore();
                return Some(());
            }
        };
        let bmi = r.get(off_bmi as usize..(off_bmi as usize).checked_add(cb_bmi as usize)?)?;
        let bits = r.get(off_bits as usize..(off_bits as usize).checked_add(cb_bits as usize)?)?;
        if let Some(image) = dib(bmi, bits, clear) {
            if sw != 0.0 && sh != 0.0 {
                cr.translate(dx, dy);
                cr.scale(dw / sw, dh / sh);
                cr.translate(-sx, -sy);
                cr.rectangle(sx, sy, sw, sh);
                cr.clip();
                // Padded, so a stretched bitmap's edges keep their colour.
                let pattern = cairo::SurfacePattern::create(&image);
                pattern.set_extend(cairo::Extend::Pad);
                pattern.set_filter(cairo::Filter::Good);
                let _ = cr.set_source(&pattern);
                let _ = cr.paint();
            }
        }
        let _ = cr.restore();
        Some(())
    }

    /// EXTTEXTOUTW: a string at a reference point, each character advanced
    /// by the file's own widths where it gives them.
    fn text(&mut self, r: &[u8]) -> Option<()> {
        let (rx, ry) = (f64::from(i32_at(r, 36)?), f64::from(i32_at(r, 40)?));
        let n = (u32_at(r, 44)? as usize).min(8192);
        let off = u32_at(r, 48)? as usize;
        let options = u32_at(r, 52)?;
        let off_dx = u32_at(r, 72)? as usize;
        let chars: Vec<u16> = (0..n).map(|k| u16_at(r, off + 2 * k)).collect::<Option<_>>()?;
        // Cairo refuses a NUL, which a string can hold: it draws nothing
        // and keeps its advance.
        let text = String::from_utf16_lossy(&chars).replace('\0', " ");
        // With ETO_PDY each character has an x and a y advance.
        let pdy = options & 0x2000 != 0;
        let dx: Vec<f64> = if off_dx == 0 {
            Vec::new()
        } else {
            (0..n).map(|k| i32_at(r, off_dx + if pdy { 8 * k } else { 4 * k }).map(f64::from)).collect::<Option<_>>().unwrap_or_default()
        };
        let font = self.dc.font.clone();
        let m = self.to_surface();
        let (px, py) = m.transform_point(rx, ry);
        // A glyph past a few thousand pixels is no text a picture holds,
        // and Cairo's rasteriser is not asked to draw one.
        let reach = font.height.abs() * self.unit();
        if !sane_matrix(&m) || !within_reach(px) || !within_reach(py) || !reach.is_finite() || reach >= 4096.0 {
            return None;
        }
        let cr = self.cr;
        let _ = cr.save();
        self.apply_clip();
        // Text stands upright whichever way the mapping runs.
        let flip = if m.xx() * m.yy() - m.xy() * m.yx() < 0.0 { -1.0 } else { 1.0 };
        cr.set_matrix(m);
        cr.translate(rx, ry);
        cr.scale(1.0, flip);
        cr.rotate(-font.escapement.to_radians() / 10.0);
        let family = if font.family.is_empty() { "Sans" } else { font.family.as_str() };
        cr.select_font_face(
            family,
            if font.italic { cairo::FontSlant::Italic } else { cairo::FontSlant::Normal },
            if font.bold { cairo::FontWeight::Bold } else { cairo::FontWeight::Normal },
        );
        // A positive height is the cell's: the em is about 82% of it.
        let em = if font.height < 0.0 { -font.height } else if font.height > 0.0 { font.height * 0.82 } else { 12.0 };
        cr.set_font_size(em);
        let extents = cr.font_extents().ok()?;
        let advance: f64 = if dx.len() == chars.len() { dx.iter().sum() } else { cr.text_extents(&text).map(|e| e.x_advance()).unwrap_or(0.0) };
        // TA_CENTER (6) and TA_RIGHT (2) across; TA_BASELINE (24) and
        // TA_BOTTOM (8) down, else the top.
        let x0 = match self.dc.text_align & 6 {
            6 => -advance / 2.0,
            2 => -advance,
            _ => 0.0,
        };
        let y0 = match self.dc.text_align & 24 {
            24 => 0.0,
            8 => -extents.descent(),
            _ => extents.ascent(),
        };
        if self.dc.bk_opaque && options & 0x0002 != 0 {
            // ETO_OPAQUE: the background behind the text's box.
            let (br, bg, bb) = self.dc.bk_color;
            cr.set_source_rgb(br, bg, bb);
            cr.rectangle(x0, y0 - extents.ascent(), advance, extents.ascent() + extents.descent());
            let _ = cr.fill();
        }
        let (tr, tg, tb) = self.dc.text_color;
        cr.set_source_rgb(tr, tg, tb);
        if dx.len() == chars.len() {
            let mut x = x0;
            for (ch, step) in text.chars().zip(dx.iter()) {
                cr.move_to(x, y0);
                let _ = cr.show_text(ch.encode_utf8(&mut [0u8; 4]));
                x += step;
            }
        } else {
            cr.move_to(x0, y0);
            let _ = cr.show_text(&text);
        }
        let _ = cr.restore();
        Some(())
    }
}

/// An XFORM at `at`: eM11, eM12, eM21, eM22, eDx, eDy.
fn xform(r: &[u8], at: usize) -> Option<Matrix> {
    let f = |k: usize| f32_at(r, at + 4 * k).map(f64::from);
    Some(Matrix::new(f(0)?, f(1)?, f(2)?, f(3)?, f(4)?, f(5)?))
}

/// A pen of GDI `style` (`PS_*`) in `color`, of no width.
fn pen_style(style: u32, color: (f64, f64, f64)) -> Pen {
    const DASH: &[f64] = &[3.0, 1.0];
    const DOT: &[f64] = &[1.0, 1.0];
    const DASH_DOT: &[f64] = &[3.0, 1.0, 1.0, 1.0];
    const DASH_DOT_DOT: &[f64] = &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0];
    let dashes: &'static [f64] = match style & 0xf {
        1 => DASH,
        2 => DOT,
        3 => DASH_DOT,
        4 => DASH_DOT_DOT,
        _ => &[],
    };
    let cap = match style & 0xf00 {
        0x100 => cairo::LineCap::Square,
        0x200 => cairo::LineCap::Butt,
        _ => cairo::LineCap::Round,
    };
    let join = match style & 0xf000 {
        0x1000 => cairo::LineJoin::Bevel,
        0x2000 => cairo::LineJoin::Miter,
        _ => cairo::LineJoin::Round,
    };
    Pen { none: style & 0xf == 5, width: 0.0, color, dashes, cap, join }
}

/// A device-independent bitmap: its BITMAPINFO and bits, as a surface.
/// Uncompressed 1, 4, 8, 16, 24 and 32 bits a pixel; `None` for others.
/// Pixels of the colour `clear` are left transparent.
fn dib(bmi: &[u8], bits: &[u8], clear: Option<[u8; 3]>) -> Option<ImageSurface> {
    let header = u32_at(bmi, 0)? as usize;
    if header < 40 {
        return None;
    }
    let w = i32_at(bmi, 4)?;
    let h = i32_at(bmi, 8)?;
    let bpp = u16_at(bmi, 14)?;
    let compression = u32_at(bmi, 16)?;
    let used = u32_at(bmi, 32)? as usize;
    let top_down = h < 0;
    let (w, h) = (w.unsigned_abs() as usize, h.unsigned_abs() as usize);
    if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_BITMAP_PIXELS {
        return None;
    }
    // BI_RGB, or BI_BITFIELDS with its masks after the header.
    let masks = if compression == 3 {
        let at = if header >= 52 { 40 } else { header };
        Some([u32_at(bmi, at)?, u32_at(bmi, at + 4)?, u32_at(bmi, at + 8)?])
    } else if compression == 0 {
        None
    } else {
        return None;
    };
    let palette_len = if bpp <= 8 { if used == 0 { 1usize << bpp } else { used.min(256) } } else { 0 };
    let palette: Vec<[u8; 3]> = (0..palette_len)
        .map(|k| bmi.get(header + 4 * k..header + 4 * k + 3).map(|p| [p[2], p[1], p[0]]))
        .collect::<Option<_>>()
        .unwrap_or_default();
    let stride = (w * usize::from(bpp)).div_ceil(32) * 4;
    if bits.len() < stride.checked_mul(h)? {
        return None;
    }
    let mut surface = ImageSurface::create(Format::ARgb32, w as i32, h as i32).ok()?;
    let out_stride = surface.stride() as usize;
    {
        let mut data = surface.data().ok()?;
        let shift = |mask: u32, v: u32| -> u8 {
            if mask == 0 {
                return 0;
            }
            let t = mask.trailing_zeros();
            let max = mask >> t;
            (((v & mask) >> t) * 255 / max.max(1)) as u8
        };
        for row in 0..h {
            let src = &bits[(if top_down { row } else { h - 1 - row }) * stride..][..stride];
            for x in 0..w {
                let (r, g, b, a) = match bpp {
                    1 | 4 | 8 => {
                        let per = 8 / usize::from(bpp);
                        let byte = src[x / per];
                        let shift_bits = (per - 1 - x % per) * usize::from(bpp);
                        let index = usize::from((byte >> shift_bits) & ((1u16 << bpp) - 1) as u8);
                        let [r, g, b] = palette.get(index).copied().unwrap_or([0, 0, 0]);
                        (r, g, b, 255)
                    }
                    16 => {
                        let v = u32::from(u16::from_le_bytes([src[2 * x], src[2 * x + 1]]));
                        let [mr, mg, mb] = masks.unwrap_or([0x7c00, 0x03e0, 0x001f]);
                        (shift(mr, v), shift(mg, v), shift(mb, v), 255)
                    }
                    24 => (src[3 * x + 2], src[3 * x + 1], src[3 * x], 255),
                    32 => {
                        let v = u32::from_le_bytes([src[4 * x], src[4 * x + 1], src[4 * x + 2], src[4 * x + 3]]);
                        match masks {
                            Some([mr, mg, mb]) => (shift(mr, v), shift(mg, v), shift(mb, v), 255),
                            // GDI ignores the fourth byte of BI_RGB.
                            None => (src[4 * x + 2], src[4 * x + 1], src[4 * x], 255),
                        }
                    }
                    _ => return None,
                };
                let o = row * out_stride + 4 * x;
                if clear != Some([r, g, b]) {
                    data[o..o + 4].copy_from_slice(&[b, g, r, a]);
                }
            }
        }
    }
    surface.mark_dirty();
    Some(surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One record: its type, size and `body`.
    fn rec(kind: u32, body: &[u8]) -> Vec<u8> {
        let mut v = kind.to_le_bytes().to_vec();
        v.extend(((body.len() + 8) as u32).to_le_bytes());
        v.extend(body);
        v
    }

    fn words(vals: &[i32]) -> Vec<u8> {
        vals.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// A header for a frame 100 by 50 device pixels (a 96-dpi device).
    fn header() -> Vec<u8> {
        let mut body = vec![0u8; 80];
        // Bounds, then the frame in hundredths of a millimetre.
        body[0..16].copy_from_slice(&words(&[0, 0, 99, 49]));
        body[16..32].copy_from_slice(&words(&[0, 0, 2646, 1323]));
        body[32..36].copy_from_slice(&0x464D_4520u32.to_le_bytes());
        body[36..40].copy_from_slice(&0x10000u32.to_le_bytes());
        body[48..50].copy_from_slice(&4u16.to_le_bytes());
        // The reference device: 960 by 480 pixels, 254 by 127 mm.
        body[64..80].copy_from_slice(&words(&[960, 480, 254, 127]));
        rec(1, &body)
    }

    fn pixel(s: &mut ImageSurface, x: f64, y: f64, k: f64) -> [u8; 4] {
        let stride = s.stride() as usize;
        let data = s.data().unwrap();
        let o = (y * k) as usize * stride + 4 * (x * k) as usize;
        [data[o + 2], data[o + 1], data[o], data[o + 3]]
    }

    #[test]
    fn a_file_is_known_by_its_header() {
        let mut f = header();
        f.extend(rec(14, &[0; 12]));
        assert!(is_emf(&f));
        assert!(!is_emf(b"\x89PNG\r\n\x1a\n"));
        assert!(render(b"not a metafile").is_none());
    }

    /// A red brush fills a rectangle; the pen outlines it; nothing is drawn
    /// outside it. The frame fills the surface at `MAX_SIDE` across.
    #[test]
    fn a_rectangle_is_filled_with_the_brush() {
        let mut f = header();
        f.extend(rec(39, &words(&[1, 0, 0x0000_00ff, 0])));
        f.extend(rec(37, &words(&[1])));
        f.extend(rec(37, &words(&[0x8000_0008u32 as i32])));
        f.extend(rec(43, &words(&[10, 10, 60, 40])));
        f.extend(rec(14, &[0; 12]));
        let mut s = render(&f).expect("drawn");
        assert_eq!((s.width(), s.height()), (2048, 1024));
        let k = 2048.0 / 100.0;
        assert_eq!(pixel(&mut s, 30.0, 25.0, k), [255, 0, 0, 255]);
        assert_eq!(pixel(&mut s, 80.0, 25.0, k)[3], 0, "outside the rectangle");
    }

    /// The window-to-viewport mapping places the drawing: a window of 200
    /// units shown in a viewport of 100 pixels halves it.
    #[test]
    fn the_map_mode_scales_the_drawing() {
        let mut f = header();
        f.extend(rec(17, &words(&[8])));
        f.extend(rec(9, &words(&[200, 100])));
        f.extend(rec(11, &words(&[100, 50])));
        f.extend(rec(37, &words(&[0x8000_0004u32 as i32])));
        f.extend(rec(43, &words(&[100, 0, 200, 100])));
        f.extend(rec(14, &[0; 12]));
        let mut s = render(&f).expect("drawn");
        let k = 2048.0 / 100.0;
        assert_eq!(pixel(&mut s, 75.0, 25.0, k)[3], 255, "the right half is black");
        assert_eq!(pixel(&mut s, 25.0, 25.0, k)[3], 0, "the left half is clear");
    }

    /// A clip region keeps a fill inside it.
    #[test]
    fn a_clip_region_bounds_a_fill() {
        let mut f = header();
        let mut region = words(&[32, 1, 1, 16, 0, 0, 50, 50]);
        region.extend(words(&[0, 0, 50, 50]));
        let mut body = words(&[region.len() as i32, 5]);
        body.extend(region);
        f.extend(rec(75, &body));
        f.extend(rec(37, &words(&[0x8000_0004u32 as i32])));
        f.extend(rec(43, &words(&[0, 0, 100, 50])));
        f.extend(rec(14, &[0; 12]));
        let mut s = render(&f).expect("drawn");
        let k = 2048.0 / 100.0;
        assert_eq!(pixel(&mut s, 25.0, 25.0, k)[3], 255);
        assert_eq!(pixel(&mut s, 75.0, 25.0, k)[3], 0, "clipped away");
    }

    /// A 24-bit bitmap is stretched over its destination, bottom row
    /// first as DIBs store it.
    #[test]
    fn a_bitmap_is_stretched_over_its_destination() {
        let mut f = header();
        let mut bmi = words(&[40, 2, 2]);
        bmi.extend(1u16.to_le_bytes());
        bmi.extend(24u16.to_le_bytes());
        bmi.extend(words(&[0, 0, 0, 0, 0, 0]));
        // Rows of 2 pixels padded to 8 bytes: the bottom row blue, the top
        // row green.
        let bits = [255u8, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 0];
        let head = 8 + 72;
        let mut body = words(&[0, 0, 0, 0, 0, 0, 0, 0, 2, 2]);
        body.extend(words(&[head as i32, bmi.len() as i32, (head + bmi.len()) as i32, bits.len() as i32, 0, 0x00CC_0020, 100, 50]));
        body.extend(&bmi);
        body.extend(bits);
        f.extend(rec(81, &body));
        f.extend(rec(14, &[0; 12]));
        let mut s = render(&f).expect("drawn");
        let k = 2048.0 / 100.0;
        assert_eq!(pixel(&mut s, 50.0, 10.0, k), [0, 255, 0, 255], "the top row");
        assert_eq!(pixel(&mut s, 50.0, 40.0, k), [0, 0, 255, 255], "the bottom row");
    }

    /// Files with bytes changed at random are played without a panic.
    #[test]
    fn a_mangled_file_never_panics() {
        let mut f = header();
        f.extend(rec(39, &words(&[1, 0, 0x0000_00ff, 0])));
        f.extend(rec(37, &words(&[1])));
        f.extend(rec(33, &[]));
        f.extend(rec(36, &words(&[0x3f80_0000, 0, 0, 0x3f80_0000, 0, 0, 2])));
        f.extend(rec(43, &words(&[10, 10, 60, 40])));
        f.extend(rec(86, &words(&[0, 0, 0, 0, 3, 0x0005_0005, 0x0020_0005, 0x0020_0020])));
        f.extend(rec(84, &words(&[0, 0, 0, 0, 1, 0, 0, 10, 20, 2, 76, 0, 0, 0, 0, 0, 0, 0x0041_0041])));
        f.extend(rec(34, &words(&[-1])));
        f.extend(rec(14, &[0; 12]));
        let mut seed = 0x2545_f491_u32;
        for _ in 0..200 {
            let mut m = f.clone();
            for _ in 0..4 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // The header's first 44 bytes stay, so each is played.
                let at = 44 + seed as usize % (m.len() - 44);
                m[at] = (seed >> 24) as u8;
            }
            let _ = render(&m);
        }
    }

    /// Records past the end of the file, or shorter than a record can be,
    /// stop the playing without a panic.
    #[test]
    fn a_truncated_file_is_drawn_as_far_as_it_goes() {
        let mut f = header();
        f.extend(rec(37, &words(&[0x8000_0004u32 as i32])));
        f.extend(rec(43, &words(&[0, 0, 50, 50])));
        let mut cut = f.clone();
        cut.extend(43u32.to_le_bytes());
        cut.extend(1000u32.to_le_bytes());
        assert!(render(&cut).is_some());
        let mut bad = f;
        bad.extend(rec(86, &words(&[0, 0, 0, 0, i32::MAX])));
        assert!(render(&bad).is_some());
    }
}
