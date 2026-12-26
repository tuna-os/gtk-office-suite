// Slide-master and layout decoration parsing for the PPTX reader.
// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
/// The `p:cSld/@name` of a slideMaster or slideLayout part.
///
/// This is the master's own name, and it is what the writer puts there.
/// Without it the name fell out of the part's file path — "slideLayout1"
/// for a deck we wrote, so a master called "House Style" came back under a
/// name nobody chose, and the sidebar showed it.
pub fn parse_c_sld_name(xml: &str) -> Option<String> {
    if xml.is_empty() {
        return None;
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    while let Ok(ev) = reader.read_event_into(&mut buf) {
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) if e.name().as_ref() == "p:cSld" => {
                return e
                    .attributes()
                    .filter_map(|a| a.ok())
                    .find(|a| a.key.as_ref() == "name")
                    // Normalised, not raw: a name containing `&` or `<` is
                    // escaped in the attribute, and reading the bytes back
                    // verbatim returns "R&amp;D" as the name itself.
                    .and_then(|a| {
                        a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .ok()
                            .map(|v| v.to_string())
                    })
                    .filter(|n| !n.is_empty());
            }
            Event::Eof => break,
            _ => {}
        }
    }
    None
}

/// Parse a slideMaster/slideLayout part: background color and
/// non-placeholder decoration shapes. Placeholder shapes (`p:ph` —
/// "Click to edit Master title style" and friends) are styling slots,
/// not content, and are skipped.
pub fn parse_master_shapes(xml: &str) -> (Option<String>, Vec<SlideObject>) {
    parse_master_shapes_scaled(xml, SlideScale::default())
}

/// As `parse_master_shapes`, against the slide size the package declares.
pub fn parse_master_shapes_scaled(
    xml: &str,
    scale: SlideScale,
) -> (Option<String>, Vec<SlideObject>) {
    master_shapes(xml, scale, &Theme::default(), &mut |_| None)
}
/// A master's or layout's background and decorations. A shape without text
/// is read with its preset and paint (fill, gradient, outline, resolved
/// against `theme`), as on a slide: they used to come back as plain
/// rectangles and circles, so a themed master lost its decorations on
/// every save and reopen.
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
pub(super) fn master_shapes(
    xml: &str,
    scale: SlideScale,
    theme: &Theme,
    pictures: &mut dyn FnMut(&str) -> Option<String>,
) -> (Option<String>, Vec<SlideObject>) {
    if xml.is_empty() {
        return (None, Vec::new());
    }
    let mut reader = Reader::from_str(xml);
    // Untrimmed for the same reason as the slide walker above.
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut background: Option<String> = None;
    let mut shapes = Vec::new();
    let mut in_bg = false;
    let mut in_text = false;
    let mut in_rpr = false;
    let mut in_solid_fill = false;
    // The groups the walker is inside: a layout's logo is often a group
    // whose children are placed in its own child space (`a:chOff`).
    let mut groups: Vec<GroupFrame> = Vec::new();
    let mut in_grp_pr = false;
    // (x, y, w, h, prst, has_ph, text)
    struct Pending {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        prst: Option<String>,
        has_ph: bool,
        runs: Vec<Run>,
        pending_breaks: usize,
        cur_style: RunStyle,
        /// Which `p:sp` of the part this is, in document order: its index
        /// into `sp_styles`.
        sp_index: usize,
        /// A picture (`p:pic`) rather than a shape, and its image's
        /// relationship.
        picture: bool,
        embed: Option<String>,
        /// A connector (`p:cxnSp`); `sp_index` is then its index into
        /// `cxn_paints`.
        connector: bool,
        /// Clockwise degrees (`a:xfrm rot`).
        rotation: f64,
        /// Its size in its own EMU, before groups and scale: the space a
        /// custom geometry's unsized path is drawn in.
        raw: (f64, f64),
        /// Hidden (`p:cNvPr hidden="1"`): PowerPoint and Impress do not
        /// draw it (think-cell's data store on a master, drawn here as a
        /// broken picture at the slide's corner).
        hidden: bool,
        /// A picture's `a:srcRect`: what it shows of its image.
        crop: crate::engine::Crop,
        /// Run index in the shape's resolved text, for properties that this
        /// streaming walker does not otherwise resolve (such as highlight).
        runs_seen: usize,
        cur_run: Option<usize>,
    }
    let paints = sp_styles(xml, theme, scale.x);
    // Each p:sp's own paths (`a:custGeom`): a logo's mark drawn as itself,
    // not as the rectangle its frame is.
    let geometries = super::super::shape_xml::sp_geometries(xml);
    let cxn_paints = cxn_styles(xml, theme, scale.x);
    // Each p:sp's text body (alignment, insets, anchor, spacing) resolved
    // as on a slide, under the part's own `p:otherStyle` where it has one:
    // a master's or layout's text box kept only its runs, so a
    // right-aligned classification label ("PROTECTED B") was drawn from
    // its box's left edge, clear of the white patch a slide puts over it.
    let inherited = crate::engine::text_xml::Inherited::read_scaled("", xml, theme, scale.x);
    let texts = crate::engine::text_xml::sp_texts(xml, theme, &inherited, scale);
    let mut sp_count = 0usize;
    let mut cxn_count = 0usize;
    impl Pending {
        fn push_run(&mut self, mut text: String) {
            // Leading blank paragraphs keep their lines, as on a slide.
            if self.runs.is_empty() {
                text.insert_str(0, &"\n".repeat(self.pending_breaks));
            }
            close_paragraphs(&mut self.runs, self.pending_breaks);
            self.pending_breaks = 0;
            self.runs.push(Run { text, style: self.cur_style.clone() });
        }
    }
    // A finished shape's frame, through the groups it sits in, in model
    // units.
    fn placed(mut p: Pending, groups: &[GroupFrame], scale: SlideScale) -> Pending {
        p.raw = (p.w, p.h);
        let ((x, y, w, h), rotation) = in_groups(groups, (p.x, p.y, p.w, p.h), p.rotation);
        (p.x, p.y, p.w, p.h, p.rotation) = (x * scale.x, y * scale.y, w * scale.x, h * scale.y, rotation);
        p
    }
    let mut cur: Option<Pending> = None;
    while let Ok(ev) = reader.read_event_into(&mut buf) {
        match ev {
            // `<a:p/>` arrives as one Empty event rather than Start+End, so
            // the End arm below never sees it — and an empty paragraph is
            // exactly the blank line that must not be swallowed.
            Event::Empty(ref e) if e.name().as_ref() == "a:p" => {
                if let Some(p) = cur.as_mut() {
                    p.pending_breaks += 1;
                }
            }
            Event::Start(ref e) | Event::Empty(ref e) => match e.name().as_ref() {
                "p:bg" if matches!(ev, Event::Start(_)) => in_bg = true,
                "p:grpSp" => groups.push(GroupFrame::default()),
                "p:grpSpPr" if cur.is_none() && matches!(ev, Event::Start(_)) => in_grp_pr = true,
                "a:xfrm" | "a:off" | "a:ext" | "a:chOff" | "a:chExt" if in_grp_pr => {
                    if let Some(g) = groups.last_mut() {
                        g.note(e);
                    }
                }
                "a:xfrm" => {
                    if let Some(p) = cur.as_mut() {
                        p.rotation = parse_rotation(e).unwrap_or(0.0);
                    }
                }
                // A line break inside the paragraph, as on a slide.
                "a:br" => {
                    if let Some(p) = cur.as_mut() {
                        if p.pending_breaks == 0 && !p.runs.is_empty() {
                            if let Some(r) = p.runs.last_mut() {
                                r.text.push(super::LINE_BREAK);
                            }
                        } else {
                            p.push_run(super::LINE_BREAK.to_string());
                        }
                    }
                }
                "p:sp" => {
                    cur = Some(Pending {
                        x: 0.0,
                        y: 0.0,
                        w: 0.0,
                        h: 0.0,
                        prst: None,
                        has_ph: false,
                        runs: Vec::new(),
                        pending_breaks: 0,
                        cur_style: RunStyle::default(),
                        sp_index: sp_count,
                        picture: false,
                        embed: None,
                        connector: false,
                        rotation: 0.0,
                        raw: (0.0, 0.0),
                        hidden: false,
                        crop: Default::default(),
                        runs_seen: 0,
                        cur_run: None,
                    });
                    sp_count += 1;
                }
                // A connector: a master's rule under the title (#1397 on
                // slides). It used to be skipped here, so every slide on
                // such a master lost its rule.
                "p:cxnSp" => {
                    cur = Some(Pending {
                        x: 0.0,
                        y: 0.0,
                        w: 0.0,
                        h: 0.0,
                        prst: None,
                        has_ph: false,
                        runs: Vec::new(),
                        pending_breaks: 0,
                        cur_style: RunStyle::default(),
                        sp_index: cxn_count,
                        picture: false,
                        embed: None,
                        connector: true,
                        rotation: 0.0,
                        raw: (0.0, 0.0),
                        hidden: false,
                        crop: Default::default(),
                        runs_seen: 0,
                        cur_run: None,
                    });
                    cxn_count += 1;
                }
                "p:pic" => {
                    cur = Some(Pending {
                        x: 0.0,
                        y: 0.0,
                        w: 0.0,
                        h: 0.0,
                        prst: None,
                        has_ph: false,
                        runs: Vec::new(),
                        pending_breaks: 0,
                        cur_style: RunStyle::default(),
                        sp_index: usize::MAX,
                        picture: true,
                        embed: None,
                        connector: false,
                        rotation: 0.0,
                        raw: (0.0, 0.0),
                        hidden: false,
                        crop: Default::default(),
                        runs_seen: 0,
                        cur_run: None,
                    });
                }
                "a:srcRect" => {
                    if let Some(p) = cur.as_mut().filter(|p| p.picture) {
                        p.crop = super::pictures::parse_src_rect(e);
                    }
                }
                "a:blip" => {
                    if let Some(p) = cur.as_mut().filter(|p| p.picture) {
                        p.embed = parse_blip_embed(e);
                    }
                }
                // An SVG-only picture (`asvg:svgBlip`), unless the blip
                // named a PNG fallback.
                n if n.ends_with(":svgBlip") => {
                    if let Some(p) = cur.as_mut().filter(|p| p.picture && p.embed.is_none()) {
                        p.embed = parse_blip_embed(e);
                    }
                }
                "p:ph" => {
                    if let Some(p) = cur.as_mut() {
                        p.has_ph = true;
                    }
                }
                "p:cNvPr" => {
                    if let Some(p) = cur.as_mut() {
                        p.hidden |= e.try_get_attribute("hidden").ok().flatten().is_some_and(|a| matches!(a.value.as_ref(), "1" | "true"));
                    }
                }
                "a:off" => {
                    if let Some(p) = cur.as_mut() {
                        let (x, y) = parse_coords(e, "x", "y");
                        if let Some(x) = x {
                            p.x = x;
                        }
                        if let Some(y) = y {
                            p.y = y;
                        }
                    }
                }
                "a:ext" => {
                    if let Some(p) = cur.as_mut() {
                        let (w, h) = parse_coords(e, "cx", "cy");
                        if let Some(w) = w {
                            p.w = w;
                        }
                        if let Some(h) = h {
                            p.h = h;
                        }
                    }
                }
                "a:prstGeom" => {
                    if let Some(p) = cur.as_mut() {
                        p.prst = parse_prst_geom(e);
                    }
                }
                "a:t" if matches!(ev, Event::Start(_)) => in_text = true,
                "a:r" | "a:fld" => {
                    if let Some(p) = cur.as_mut() {
                        p.cur_run = Some(p.runs_seen);
                        p.runs_seen += 1;
                        if !p.connector && !p.picture {
                            let style = p
                                .cur_run
                                .and_then(|i| {
                                    texts.get(p.sp_index).and_then(|text| text.runs.get(i))
                                })
                                .map(|props| props.style());
                            p.cur_style.highlight =
                                style.as_ref().is_some_and(|style| style.highlight);
                            p.cur_style.highlight_color =
                                style.and_then(|style| style.highlight_color);
                        }
                    }
                }
                "a:rPr" => {
                    if let Some(p) = cur.as_mut() {
                        p.cur_style = parse_run_style(e);
                        if let Some(style) = p
                            .cur_run
                            .and_then(|i| texts.get(p.sp_index).and_then(|text| text.runs.get(i)))
                            .map(|props| props.style())
                        {
                            p.cur_style.highlight = style.highlight;
                            p.cur_style.highlight_color = style.highlight_color;
                        }
                    }
                    if matches!(ev, Event::Start(_)) {
                        in_rpr = true;
                    }
                }
                "a:solidFill" => {
                    if matches!(ev, Event::Start(_)) {
                        in_solid_fill = true;
                    }
                }
                // The run's own typeface, theme references resolved, as a
                // slide's run takes it: without it a master's Calibri label
                // was set in the deck's body font (#1393).
                "a:latin" if in_rpr => {
                    if let Some(p) = cur.as_mut() {
                        if let Some(t) = e.attributes().filter_map(|a| a.ok()).find(|a| a.key.as_ref() == "typeface") {
                            p.cur_style.font_family = theme.typeface(&t.value);
                        }
                    }
                }
                "a:srgbClr" if in_rpr && in_solid_fill => {
                    if let Some(p) = cur.as_mut() {
                        if let Some(val) = e
                            .attributes()
                            .filter_map(|a| a.ok())
                            .find(|a| a.key.as_ref() == "val")
                        {
                            // Lowercase and without the '#', matching the
                            // slide walker and `RunStyle`'s documented form.
                            p.cur_style.color = Some(val.value.to_lowercase());
                        }
                    }
                }
                // A theme colour on a run (`accent2`: the CNSC logo's
                // orange), resolved against the part's theme.
                "a:schemeClr" if in_rpr && in_solid_fill => {
                    if let Some(p) = cur.as_mut() {
                        if let Some(val) = e.attributes().filter_map(|a| a.ok()).find(|a| a.key.as_ref() == "val") {
                            if let Some(color) = theme.slot(&val.value.to_lowercase()) {
                                p.cur_style.color = Some(color.to_hex().to_lowercase());
                            }
                        }
                    }
                }
                "a:srgbClr" if in_bg => {
                    if let Some(val) = e
                        .attributes()
                        .filter_map(|a| a.ok())
                        .find(|a| a.key.as_ref() == "val")
                    {
                        background =
                            Some(format!("#{}", val.value.to_lowercase()));
                    }
                }
                // A theme-slot background, resolved against the part's
                // own master's theme (the caller passes it remapped).
                "a:schemeClr" if in_bg => {
                    if let Some(val) = e
                        .attributes()
                        .filter_map(|a| a.ok())
                        .find(|a| a.key.as_ref() == "val")
                    {
                        if let Some(color) = theme.slot(&val.value.to_lowercase()) {
                            background = Some(format!("#{}", color.to_hex()));
                        }
                    }
                }
                _ => {}
            },
            Event::End(ref e) => match e.name().as_ref() {
                "p:grpSpPr" => in_grp_pr = false,
                "p:grpSp" => {
                    groups.pop();
                }
                "p:pic" => {
                    // A master's or layout's picture (a logo, a band of
                    // colour), where it stands among its shapes.
                    if let Some(p) = cur.take().filter(|p| !p.hidden).map(|p| placed(p, &groups, scale)) {
                        if let Some(path) = p.embed.as_deref().filter(|_| !p.has_ph && p.w > 0.0 && p.h > 0.0).and_then(&mut *pictures) {
                            shapes.push(SlideObject::Image { path, x: p.x, y: p.y, w: p.w, h: p.h, rotation: p.rotation, crop: p.crop });
                        }
                    }
                }
                "p:cxnSp" => {
                    if let Some(p) = cur.take().filter(|p| !p.hidden).map(|p| placed(p, &groups, scale)).filter(|p| p.connector && (p.w > 0.0 || p.h > 0.0)) {
                        let paint = cxn_paints.get(p.sp_index).cloned().unwrap_or_default();
                        // A connector with a flat box (a bent or curved one
                        // whose ends are level) is a straight segment: drawn
                        // as a line, not as a zero-height shape of its preset.
                        let mut kind = ShapeKind::from_prst(p.prst.as_deref().unwrap_or("line"));
                        if (p.w == 0.0 || p.h == 0.0) && !crate::engine::shape::is_line(&kind) {
                            kind = ShapeKind::from_prst("line");
                        }
                        shapes.push(SlideObject::Shape { kind, x: p.x, y: p.y, w: p.w, h: p.h, rotation: p.rotation, style: paint.style });
                    }
                }
                "p:bg" => in_bg = false,
                "a:t" => in_text = false,
                "a:rPr" => in_rpr = false,
                "a:solidFill" => in_solid_fill = false,
                "a:r" | "a:fld" => {
                    if let Some(p) = cur.as_mut() {
                        p.cur_run = None;
                    }
                }
                "a:p" => {
                    if let Some(p) = cur.as_mut() {
                        p.pending_breaks += 1;
                    }
                }
                "p:sp" => {
                    if let Some(p) = cur.take().filter(|p| !p.hidden).map(|p| placed(p, &groups, scale)) {
                        // A line has no height (or width) of its own.
                        let line = crate::engine::shape::is_line(&ShapeKind::from_prst(p.prst.as_deref().unwrap_or("rect")));
                        let sized = if line { p.w > 0.0 || p.h > 0.0 } else { p.w > 0.0 && p.h > 0.0 };
                        if !p.has_ph && sized {
                            let text = text_of(&p.runs);
                            let has_text = !text.trim().is_empty();
                            if has_text {
                                // One line of the text per `a:p`, in order.
                                let lines: Vec<usize> = (0..text.split('\n').count()).collect();
                                let body = texts.get(p.sp_index).map(|t| t.body_for(&lines)).unwrap_or_default();
                                // Sizes onto the model's slide, as a slide's
                                // text box takes them: a 13.33-inch deck's
                                // master slide number at 16 pt was drawn a
                                // third larger than the slide's own 16 pt
                                // footer beside it.
                                shapes.push(SlideObject::TextBox {
                                    text,
                                    x: p.x,
                                    y: p.y,
                                    w: p.w,
                                    h: p.h,
                                    rotation: p.rotation,
                                    runs: scale.text_runs(&p.runs),
                                    body: scale.text_body(body),
                                });
                            } else {
                                let paint = paints.get(p.sp_index).cloned().unwrap_or_default();
                                let mut kind = match geometries.get(p.sp_index).cloned().flatten() {
                                    Some(mut paths) => {
                                        for path in &mut paths {
                                            if path.w <= 0.0 || path.h <= 0.0 {
                                                (path.w, path.h) = (p.raw.0.max(1.0), p.raw.1.max(1.0));
                                            }
                                        }
                                        ShapeKind::Freeform(paths)
                                    }
                                    None => ShapeKind::from_prst(p.prst.as_deref().unwrap_or("rect")),
                                };
                                if let (ShapeKind::RoundRect { radius }, Some(adj)) = (&mut kind, paint.round_adj) {
                                    *radius = adj.clamp(0.0, 0.5);
                                }
                                shapes.push(SlideObject::Shape {
                                    kind,
                                    x: p.x,
                                    y: p.y,
                                    w: p.w,
                                    h: p.h,
                                    rotation: p.rotation,
                                    style: paint.style,
                                });
                            }
                        }
                    }
                }
                _ => {}
            },
            Event::Text(ref t) => {
                if in_text {
                    if let Some(p) = cur.as_mut() {
                        p.push_run(unescape_text(t));
                    }
                }
            }
            Event::GeneralRef(ref r) => {
                if in_text {
                    if let Some(p) = cur.as_mut() {
                        p.push_run(resolve_general_ref(r));
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    (background, shapes)
}
