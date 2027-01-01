//! odp_lines.rs — ODF's lines, connectors, polygons and paths as shapes.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A `draw:line` or `draw:connector` gives its two ends. A connector that
//! bends says how in `svg:d`, an SVG path whose numbers are the page's
//! hundredths of a millimetre. A `draw:path`, `draw:polygon` or
//! `draw:polyline` is drawn in a `svg:viewBox` stretched over its box.
//!
//! The model has one straight line, from its box's top left to its bottom
//! right (`shape::is_line`); every other becomes a freeform. It has no line
//! ends, so an arrowhead is not kept.

use quick_xml::events::BytesStart;

use crate::engine::file_number;
use crate::engine::freeform::{FreePath, PathCmd};
use crate::engine::shape::ShapeKind;
use crate::odp::{attr_of as attr, parse_length_pt};

/// The elements this reads.
pub(crate) const ELEMENTS: [&str; 5] = ["draw:line", "draw:connector", "draw:path", "draw:polygon", "draw:polyline"];

/// A shape and its box: x, y, width and height.
type Placed = (ShapeKind, (f64, f64, f64, f64));

/// The most commands one path is read with.
const MAX_COMMANDS: usize = 100_000;

/// The shape one of [`ELEMENTS`] draws, its box in points. A path, polygon
/// or polyline fills `frame`, the element's own box.
pub(crate) fn read(e: &BytesStart, frame: (f64, f64, f64, f64)) -> Option<Placed> {
    let element = e.name();
    let element = element.as_ref();
    if matches!(element, "draw:line" | "draw:connector") {
        let end = |n: &str| attr(e, n).and_then(|v| parse_length_pt(&v));
        if let Some(bent) = attr(e, "svg:d").filter(|_| element == "draw:connector").and_then(|d| path(&d)) {
            // Hundredths of a millimetre to points.
            const PT: f64 = 72.0 / 2540.0;
            let (x, y, w, h) = bounds(&bent)?;
            return Some((shape(bent, (x, y, w, h), false), (x * PT, y * PT, w * PT, h * PT)));
        }
        let cmds = vec![PathCmd::Move(end("svg:x1")?, end("svg:y1")?), PathCmd::Line(end("svg:x2")?, end("svg:y2")?)];
        let at = bounds(&cmds)?;
        return Some((shape(cmds, at, false), at));
    }
    let view: Vec<f64> = attr(e, "svg:viewBox")?.split_whitespace().filter_map(file_number).collect();
    let &[vx, vy, vw, vh] = view.as_slice() else { return None };
    let mut cmds = match element {
        "draw:path" => path(&attr(e, "svg:d")?)?,
        _ => points(&attr(e, "draw:points")?)?,
    };
    if element == "draw:polygon" {
        cmds.push(PathCmd::Close);
    }
    let filled = matches!(cmds.last(), Some(PathCmd::Close));
    Some((shape(cmds, (vx, vy, vw, vh), filled), frame))
}

/// `cmds` in the box at (`x`, `y`), `w` by `h`: a straight line where it is
/// one the model has, else a freeform.
fn shape(cmds: Vec<PathCmd>, (x, y, w, h): (f64, f64, f64, f64), fill: bool) -> ShapeKind {
    if let (false, [PathCmd::Move(x1, y1), PathCmd::Line(x2, y2)]) = (fill, cmds.as_slice()) {
        if (x2 - x1) * (y2 - y1) >= 0.0 {
            return ShapeKind::Other("line".into());
        }
    }
    // A path of no width or height has no space to scale from.
    let (w, h) = (w.max(1e-3), h.max(1e-3));
    let at = |px: f64, py: f64| (px - x, py - y);
    let cmds = cmds
        .into_iter()
        .map(|c| match c {
            PathCmd::Move(a, b) => {
                let (a, b) = at(a, b);
                PathCmd::Move(a, b)
            }
            PathCmd::Line(a, b) => {
                let (a, b) = at(a, b);
                PathCmd::Line(a, b)
            }
            PathCmd::Cubic(a, b, c, d, px, py) => {
                let ((a, b), (c, d), (px, py)) = (at(a, b), at(c, d), at(px, py));
                PathCmd::Cubic(a, b, c, d, px, py)
            }
            PathCmd::Quad(a, b, px, py) => {
                let ((a, b), (px, py)) = (at(a, b), at(px, py));
                PathCmd::Quad(a, b, px, py)
            }
            other => other,
        })
        .collect();
    ShapeKind::Freeform(vec![FreePath { w, h, cmds, fill, stroke: true }])
}

/// The box round a path's points: its left, top, width and height.
fn bounds(cmds: &[PathCmd]) -> Option<(f64, f64, f64, f64)> {
    let mut points: Vec<(f64, f64)> = Vec::new();
    for c in cmds {
        match *c {
            PathCmd::Move(x, y) | PathCmd::Line(x, y) => points.push((x, y)),
            PathCmd::Cubic(a, b, c, d, x, y) => points.extend([(a, b), (c, d), (x, y)]),
            PathCmd::Quad(a, b, x, y) => points.extend([(a, b), (x, y)]),
            _ => {}
        }
    }
    let first = *points.first()?;
    let (lo, hi) = points.iter().fold((first, first), |(lo, hi), p| ((lo.0.min(p.0), lo.1.min(p.1)), (hi.0.max(p.0), hi.1.max(p.1))));
    Some((lo.0, lo.1, hi.0 - lo.0, hi.1 - lo.1))
}

/// `draw:points`: "x,y x,y ...".
fn points(v: &str) -> Option<Vec<PathCmd>> {
    let numbers: Vec<f64> = v.split([' ', ',', '\n', '\t']).filter(|s| !s.is_empty()).map(file_number).collect::<Option<_>>()?;
    let cmds: Vec<PathCmd> = numbers
        .as_chunks::<2>()
        .0
        .iter()
        .take(MAX_COMMANDS)
        .enumerate()
        .map(|(i, &[x, y])| if i == 0 { PathCmd::Move(x, y) } else { PathCmd::Line(x, y) })
        .collect();
    (cmds.len() > 1).then_some(cmds)
}

/// The numbers of an SVG path's data, which may run together ("0-3.5.5").
struct Numbers<'a>(&'a str);

impl Numbers<'_> {
    fn skip(&mut self) {
        self.0 = self.0.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    }

    /// The next command letter, if one is next.
    fn command(&mut self) -> Option<char> {
        self.skip();
        let c = self.0.chars().next().filter(char::is_ascii_alphabetic)?;
        self.0 = &self.0[1..];
        Some(c)
    }

    fn next(&mut self) -> Option<f64> {
        self.skip();
        let b = self.0.as_bytes();
        let (mut i, mut dot, mut exp) = (0, false, false);
        while let Some(c) = b.get(i) {
            match c {
                b'0'..=b'9' => {}
                b'+' | b'-' if i == 0 || matches!(b[i - 1], b'e' | b'E') => {}
                b'.' if !dot && !exp => dot = true,
                b'e' | b'E' if !exp && i > 0 => exp = true,
                _ => break,
            }
            i += 1;
        }
        let v = file_number(&self.0[..i])?;
        self.0 = &self.0[i..];
        Some(v)
    }
}

/// An SVG path's data as commands. `None` for one with an arc, which
/// LibreOffice never writes, or that doesn't read.
fn path(d: &str) -> Option<Vec<PathCmd>> {
    let mut n = Numbers(d);
    let mut out: Vec<PathCmd> = Vec::new();
    let (mut at, mut start) = ((0.0, 0.0), (0.0, 0.0));
    // The last control point, which S and T mirror.
    let mut control: Option<(char, (f64, f64))> = None;
    let mut cmd = n.command()?;
    loop {
        let base = if cmd.is_ascii_lowercase() { at } else { (0.0, 0.0) };
        let mirrored = |kind: char, control: Option<(char, (f64, f64))>| match control {
            Some((k, (x, y))) if k == kind => (2.0 * at.0 - x, 2.0 * at.1 - y),
            _ => at,
        };
        let mut point = || Some((base.0 + n.next()?, base.1 + n.next()?));
        let mut bend = None;
        match cmd.to_ascii_uppercase() {
            'M' => {
                at = point()?;
                start = at;
                out.push(PathCmd::Move(at.0, at.1));
                // More pairs after a move are lines.
                cmd = if cmd == 'm' { 'l' } else { 'L' };
            }
            'L' => {
                at = point()?;
                out.push(PathCmd::Line(at.0, at.1));
            }
            'H' => {
                at.0 = base.0 + n.next()?;
                out.push(PathCmd::Line(at.0, at.1));
            }
            'V' => {
                at.1 = base.1 + n.next()?;
                out.push(PathCmd::Line(at.0, at.1));
            }
            c @ ('C' | 'S') => {
                let a = if c == 'C' { point()? } else { mirrored('C', control) };
                let (b, end) = (point()?, point()?);
                out.push(PathCmd::Cubic(a.0, a.1, b.0, b.1, end.0, end.1));
                (bend, at) = (Some(('C', b)), end);
            }
            c @ ('Q' | 'T') => {
                let a = if c == 'Q' { point()? } else { mirrored('Q', control) };
                let end = point()?;
                out.push(PathCmd::Quad(a.0, a.1, end.0, end.1));
                (bend, at) = (Some(('Q', a)), end);
            }
            'Z' => {
                out.push(PathCmd::Close);
                at = start;
            }
            _ => return None,
        }
        control = bend;
        if out.len() > MAX_COMMANDS {
            return None;
        }
        match n.command() {
            Some(c) => cmd = c,
            None if n.0.is_empty() => break,
            None if cmd.eq_ignore_ascii_case(&'Z') => return None,
            None => {}
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use PathCmd::{Close, Cubic, Line, Move, Quad};

    fn element(xml: &str) -> BytesStart<'static> {
        let mut reader = quick_xml::Reader::from_str(xml);
        match reader.read_event().unwrap() {
            quick_xml::events::Event::Empty(e) => e.into_owned(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn path_data_reads_absolute_relative_and_run_together_numbers() {
        assert_eq!(path("M2963 5080h5927").unwrap(), [Move(2963.0, 5080.0), Line(8890.0, 5080.0)]);
        assert_eq!(path("m1 1 2-3.5.5 1v4z").unwrap(), [Move(1.0, 1.0), Line(3.0, -2.5), Line(3.5, -1.5), Line(3.5, 2.5), Close]);
        assert_eq!(path("M0 0C1 1 2 1 3 0s2-1 3 0").unwrap()[2], Cubic(4.0, -1.0, 5.0, -1.0, 6.0, 0.0), "S mirrors the last control point");
        assert_eq!(path("M0 0Q1 1 2 0T4 0").unwrap()[2], Quad(3.0, -1.0, 4.0, 0.0));
        for bad in ["", "M", "M1", "M0 0A1 1 0 0 0 2 2", "Z1", "M0 0L nope"] {
            assert_eq!(path(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_line_is_the_models_own_where_it_runs_down_to_the_right() {
        let at = |x1, y1, x2, y2| {
            let e = element(&format!("<draw:line svg:x1=\"{x1}pt\" svg:y1=\"{y1}pt\" svg:x2=\"{x2}pt\" svg:y2=\"{y2}pt\"/>"));
            read(&e, Default::default()).unwrap()
        };
        assert_eq!(at(10, 10, 50, 30), (ShapeKind::Other("line".into()), (10.0, 10.0, 40.0, 20.0)));
        assert_eq!(at(50, 30, 10, 10).0, ShapeKind::Other("line".into()), "drawn from its other end");
        let (rising, frame) = at(10, 30, 50, 10);
        assert_eq!(frame, (10.0, 10.0, 40.0, 20.0));
        let ShapeKind::Freeform(paths) = rising else { panic!("{rising:?}") };
        assert_eq!(paths[0].cmds, [Move(0.0, 20.0), Line(40.0, 0.0)]);
        assert!(!paths[0].fill);
    }

    #[test]
    fn a_bent_connector_follows_its_path_and_a_polygon_its_view_box() {
        let e = element("<draw:connector svg:x1=\"0cm\" svg:y1=\"0cm\" svg:x2=\"2cm\" svg:y2=\"1cm\" svg:d=\"M0 0h1000v1000h1000\"/>");
        let (kind, (x, y, w, h)) = read(&e, Default::default()).unwrap();
        assert!((x, y) == (0.0, 0.0) && (w - 2.0 / 2.54 * 72.0).abs() < 1e-9 && (h - 72.0 / 2.54).abs() < 1e-9);
        let ShapeKind::Freeform(paths) = kind else { panic!("{kind:?}") };
        assert_eq!(paths[0].cmds.len(), 4);
        let e = element("<draw:polygon svg:viewBox=\"0 0 100 50\" draw:points=\"0,50 50,0 100,50\"/>");
        let (kind, frame) = read(&e, (5.0, 6.0, 7.0, 8.0)).unwrap();
        assert_eq!(frame, (5.0, 6.0, 7.0, 8.0));
        let ShapeKind::Freeform(paths) = kind else { panic!("{kind:?}") };
        assert_eq!((paths[0].w, paths[0].h, paths[0].fill), (100.0, 50.0, true));
        assert_eq!(paths[0].cmds.last(), Some(&Close));
    }
}
