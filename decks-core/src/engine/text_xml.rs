// text_xml.rs — what a pptx text body's paragraphs and runs look like,
// after everything they inherit.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// DrawingML resolves a paragraph's properties through a chain, most
// specific last (ECMA-376 Part 1, 19.3.1.36 and 21.1.2.4):
//
// 1. the master's `p:txStyles`: `titleStyle` for a title, `bodyStyle` for a
//    body, subtitle or content placeholder, `otherStyle` for anything else;
// 2. the master placeholder's `a:lstStyle`;
// 3. the layout placeholder's `a:lstStyle` (matched by idx, then type, as
//    placeholders.rs does for geometry);
// 4. the shape's own `a:lstStyle`;
// 5. the paragraph's `a:pPr`, and for a run its `a:rPr`.
//
// Each list-style level (`a:lvlNpPr`, picked by `a:pPr lvl`) carries
// alignment, margins, bullet and spacing, and `a:defRPr` for the runs.
// The python-pptx default template is the worked example: its title is
// 44 pt centred, its subtitle centred in tx1 at 75% tint, and its body
// levels are 32/28/24 pt with bullets •, – and • on hanging indents. None
// of that is written on the slide; all of it came out as 18 pt left-aligned
// plain text (render lab decks/title-layout, decks/bullets).
//
// The text box's `a:bodyPr` (vertical anchor, insets) inherits the same
// way through the placeholders.

use super::placeholders::{inherited_indices, PhKey};
use super::shape_xml::{first_color, parse_tree, Node, Theme};
use super::text_body::{Anchor, Autofit, Bullet, Insets, MarkerSize, MarkerStyle, ParaAlign, ParaStyle, Spacing, TabAlign, TabStop, TextBody};
use super::SlideScale;
use suite_common_core::document::{RunStyle, VertAlign};

/// Spacing as the file states it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RawSpacing {
    /// Hundredths of a point (`a:spcPts`).
    Points(f64),
    /// Thousandths of a percent of a line (`a:spcPct`).
    Percent(f64),
}

/// Run properties, each absent unless some level states it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RunProps {
    /// Hundredths of a point.
    sz: Option<u32>,
    b: Option<bool>,
    i: Option<bool>,
    u: Option<bool>,
    strike: Option<bool>,
    /// `RRGGBB`, lower case.
    color: Option<String>,
    /// `a:highlight`, `RRGGBB`, lower case.
    highlight: Option<String>,
    /// The Latin typeface, theme references resolved.
    latin: Option<String>,
    /// `cap`: "all", "small" or "none".
    cap: Option<String>,
    /// `baseline`: the run's shift in thousandths of a percent of its
    /// size, raised above 0 (superscript) and lowered below (subscript).
    baseline: Option<i32>,
    /// `spc`: extra room after each character, hundredths of a point.
    spc: Option<i32>,
}

impl RunProps {
    fn over(&mut self, top: &RunProps) {
        macro_rules! take { ($($f:ident),*) => { $( if top.$f.is_some() { self.$f = top.$f.clone(); } )* } }
        take!(sz, b, i, u, strike, color, highlight, latin, cap, baseline, spc);
    }

    fn of(rpr: &Node, theme: &Theme) -> RunProps {
        let flag = |k: &str| rpr.attr(k).map(|v| v == "1" || v == "true");
        RunProps {
            sz: rpr.attr("sz").and_then(|v| v.parse().ok()),
            b: flag("b"),
            i: flag("i"),
            u: rpr.attr("u").map(|v| v != "none" && !v.is_empty()),
            strike: rpr.attr("strike").map(|v| v != "noStrike" && !v.is_empty()),
            color: rpr
                .child("a:solidFill")
                .and_then(|f| first_color(f, theme, None))
                .map(|c| c.to_hex().to_lowercase()),
            highlight: rpr.child("a:highlight").and_then(|h| first_color(h, theme, None)).map(|c| c.to_hex().to_lowercase()),
            latin: rpr.child("a:latin").and_then(|l| l.attr("typeface")).and_then(|t| theme.typeface(t)),
            cap: rpr.attr("cap").map(str::to_string),
            baseline: rpr.attr("baseline").and_then(|v| v.parse().ok()),
            spc: rpr.attr("spc").and_then(|v| v.parse().ok()),
        }
    }

    /// The model's run style.
    pub(crate) fn style(&self) -> RunStyle {
        RunStyle {
            bold: self.b.unwrap_or(false),
            italic: self.i.unwrap_or(false),
            underline: self.u.unwrap_or(false),
            no_underline: self.u == Some(false),
            strikethrough: self.strike.unwrap_or(false),
            // Hundredths of a point to half-points, rounded: dividing
            // whole numbers dropped up to half a point, so a 19.84 pt run
            // (our 18 pt on an 11-inch page) read back as 19.5 pt.
            font_size_hp: self.sz.map(|s| (s as f64 / 50.0).round() as u16),
            // The file's own hundredths where they're off the half-point
            // grid: our 18 pt saved on a 28 cm ODP page is sz="1984", and
            // rounding that to 20 pt first read it back as 18.14 pt.
            font_size_cpt: self.sz.filter(|s| !s.is_multiple_of(50)),
            color: self.color.clone(),
            highlight: self.highlight.is_some(),
            highlight_color: self.highlight.clone(),
            font_family: self.latin.clone(),
            caps: self.cap.as_deref() == Some("all"),
            small_caps: self.cap.as_deref() == Some("small"),
            vert_align: match self.baseline {
                Some(b) if b > 0 => Some(VertAlign::Superscript),
                Some(b) if b < 0 => Some(VertAlign::Subscript),
                _ => None,
            },
            letter_spacing_cpt: self.spc.filter(|s| *s != 0),
            ..RunStyle::default()
        }
    }
}

/// One list-style level, or a paragraph's own `a:pPr`.
#[derive(Clone, Debug, Default, PartialEq)]
struct LevelProps {
    algn: Option<ParaAlign>,
    /// EMU.
    mar_l: Option<f64>,
    /// EMU.
    mar_r: Option<f64>,
    /// EMU.
    indent: Option<f64>,
    bullet: Option<Bullet>,
    spc_bef: Option<RawSpacing>,
    ln_spc: Option<RawSpacing>,
    spc_aft: Option<RawSpacing>,
    /// `Some(None)` is a `*Tx` element: follow the text.
    bu_font: Option<Option<String>>,
    bu_size: Option<Option<RawBuSize>>,
    bu_clr: Option<Option<String>>,
    /// EMU.
    def_tab: Option<f64>,
    /// `a:tabLst`, in order of position, `pos` still in EMU.
    tabs: Option<Vec<TabStop>>,
    run: RunProps,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RawBuSize {
    /// Thousandths of a percent.
    Pct(f64),
    /// Hundredths of a point.
    Pts(f64),
}

impl LevelProps {
    fn over(&mut self, top: &LevelProps) {
        macro_rules! take { ($($f:ident),*) => { $( if top.$f.is_some() { self.$f = top.$f.clone(); } )* } }
        take!(algn, mar_l, mar_r, indent, bullet, spc_bef, spc_aft, ln_spc, bu_font, bu_size, bu_clr, def_tab, tabs);
        self.run.over(&top.run);
    }

    fn of(ppr: &Node, theme: &Theme) -> LevelProps {
        let num = |k: &str| ppr.attr(k).and_then(crate::engine::file_number);
        let spacing = |name: &str| {
            let s = ppr.child(name)?;
            if let Some(p) = s.child("a:spcPts") {
                return crate::engine::file_number(p.attr("val")?).map(RawSpacing::Points);
            }
            crate::engine::file_number(s.child("a:spcPct")?.attr("val")?).map(RawSpacing::Percent)
        };
        let mut bullet = None;
        let (mut bu_font, mut bu_size, mut bu_clr) = (None, None, None);
        for c in &ppr.children {
            let val = || c.attr("val").and_then(crate::engine::file_number);
            match c.name.as_str() {
                "a:buFontTx" => bu_font = Some(None),
                "a:buFont" => bu_font = Some(c.attr("typeface").and_then(|t| theme.typeface(t))),
                "a:buSzTx" => bu_size = Some(None),
                "a:buSzPct" => bu_size = Some(val().map(RawBuSize::Pct)),
                "a:buSzPts" => bu_size = Some(val().map(RawBuSize::Pts)),
                "a:buClrTx" => bu_clr = Some(None),
                "a:buClr" => bu_clr = Some(first_color(c, theme, None).map(|c| c.to_hex().to_lowercase())),
                "a:buNone" => bullet = Some(Bullet::None),
                "a:buChar" => bullet = c.attr("char").map(|ch| Bullet::Char(ch.to_string())),
                "a:buAutoNum" => {
                    bullet = Some(Bullet::AutoNum {
                        scheme: c.attr("type").unwrap_or("arabicPeriod").to_string(),
                        start: c.attr("startAt").and_then(|v| v.parse().ok()).unwrap_or(1),
                    })
                }
                _ => {}
            }
        }
        LevelProps {
            algn: ppr.attr("algn").and_then(ParaAlign::from_drawingml),
            mar_l: num("marL"),
            mar_r: num("marR"),
            indent: num("indent"),
            bullet,
            spc_bef: spacing("a:spcBef"),
            // A line spacing of 0% is no spacing Impress applies: its
            // editeng scales a line only by a proportion other than 0 and
            // 100, so the empty 24 pt paragraph at 0% over the 2022-2023
            // delegated-authorities deck's occupational groups stands a
            // whole line tall there, and the slide's last line runs off it.
            ln_spc: spacing("a:lnSpc").map(|s| match s {
                RawSpacing::Percent(0.0) => RawSpacing::Percent(100_000.0),
                other => other,
            }),
            spc_aft: spacing("a:spcAft"),
            bu_font,
            bu_size,
            bu_clr,
            def_tab: num("defTabSz").filter(|v| *v > 0.0),
            tabs: ppr.child("a:tabLst").map(tab_list),
            run: ppr.child("a:defRPr").map(|r| RunProps::of(r, theme)).unwrap_or_default(),
        }
    }
}

/// The stops of an `a:tabLst`: no more than the schema's 32.
fn tab_list(list: &Node) -> Vec<TabStop> {
    let mut stops: Vec<TabStop> = list
        .children_named("a:tab")
        .filter_map(|t| {
            let pos = t.attr("pos").and_then(crate::engine::file_number)?;
            let align = t.attr("algn").and_then(TabAlign::from_drawingml).unwrap_or_default();
            Some(TabStop { pos, align })
        })
        .take(32)
        .collect();
    stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
    stops
}

impl LevelProps {
    /// Put the resolved tab stops on `st`, scaled by `k`, and whether an
    /// `indent` was stated, which decides whether they are drawn.
    fn tabs_onto(&self, st: &mut ParaStyle, k: f64) {
        st.tab_stops = self.tabs.iter().flatten().map(|t| TabStop { pos: t.pos * k, ..*t }).collect();
        st.indent_stated = !st.tab_stops.is_empty() && self.indent.is_some();
    }
}

/// Nine levels of a list style (`a:lstStyle`, `p:titleStyle`, …).
#[derive(Clone, Debug, Default, PartialEq)]
struct ListStyle([LevelProps; 9]);

impl ListStyle {
    fn of(node: Option<&Node>, theme: &Theme) -> ListStyle {
        let mut out = ListStyle::default();
        let Some(node) = node else { return out };
        for (n, level) in out.0.iter_mut().enumerate() {
            if let Some(p) = node.child(&format!("a:lvl{}pPr", n + 1)) {
                *level = LevelProps::of(p, theme);
            }
        }
        out
    }
    fn level(&self, lvl: usize) -> &LevelProps {
        &self.0[lvl.min(8)]
    }
}

/// `a:bodyPr` as far as the canvas draws it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct BodyProps {
    anchor: Option<Anchor>,
    /// lIns, tIns, rIns, bIns in EMU.
    ins: [Option<f64>; 4],
    /// `a:normAutofit` (Some) or `a:noAutofit`/`a:spAutoFit` (None), when
    /// stated.
    autofit: Option<Option<Autofit>>,
    /// `a:spAutoFit` (true) or another fit (false), when stated.
    grows: Option<bool>,
    /// `numCol` and `spcCol` (EMU), when stated.
    num_col: Option<u8>,
    spc_col: Option<f64>,
    /// `wrap`: `Some(true)` for "none", `Some(false)` for "square".
    no_wrap: Option<bool>,
    /// `vert`, when stated and drawn (`Turn::from_drawingml`).
    turn: Option<Option<super::text_body::Turn>>,
}

impl BodyProps {
    fn of(body_pr: Option<&Node>) -> BodyProps {
        let Some(b) = body_pr else { return BodyProps::default() };
        let num = |k: &str| b.attr(k).and_then(crate::engine::file_number);
        BodyProps {
            anchor: b.attr("anchor").and_then(Anchor::from_drawingml),
            ins: [num("lIns"), num("tIns"), num("rIns"), num("bIns")],
            autofit: if let Some(n) = b.child("a:normAutofit") {
                let frac = |k: &str| n.attr(k).and_then(crate::engine::file_number).map(|v| v / 100_000.0);
                Some(Some(Autofit {
                    font_scale: frac("fontScale").unwrap_or(1.0).clamp(0.01, 1.0),
                    line_reduction: frac("lnSpcReduction").unwrap_or(0.0).clamp(0.0, 0.9),
                }))
            } else if b.child("a:noAutofit").is_some() || b.child("a:spAutoFit").is_some() {
                Some(None)
            } else {
                None
            },
            grows: if b.child("a:spAutoFit").is_some() {
                Some(true)
            } else if b.child("a:normAutofit").is_some() || b.child("a:noAutofit").is_some() {
                Some(false)
            } else {
                None
            },
            num_col: b.attr("numCol").and_then(|v| v.parse::<u8>().ok()).map(|n| n.clamp(1, 16)),
            spc_col: num("spcCol"),
            no_wrap: b.attr("wrap").map(|w| w == "none"),
            turn: b.attr("vert").and_then(super::text_body::Turn::from_drawingml),
        }
    }
    fn over(&mut self, top: &BodyProps) {
        if top.turn.is_some() {
            self.turn = top.turn;
        }
        if top.no_wrap.is_some() {
            self.no_wrap = top.no_wrap;
        }
        if top.num_col.is_some() {
            self.num_col = top.num_col;
        }
        if top.spc_col.is_some() {
            self.spc_col = top.spc_col;
        }
        if top.anchor.is_some() {
            self.anchor = top.anchor;
        }
        if top.autofit.is_some() {
            self.autofit = top.autofit;
        }
        if top.grows.is_some() {
            self.grows = top.grows;
        }
        for (a, b) in self.ins.iter_mut().zip(top.ins) {
            if b.is_some() {
                *a = b;
            }
        }
    }
}

/// A placeholder's text styling in a layout or master.
#[derive(Debug)]
struct PhText {
    key: PhKey,
    lst: ListStyle,
    body: BodyProps,
    /// The placeholder's own fill and outline, when it states them.
    paint: Option<super::shape_xml::SpStyle>,
}

fn ph_key(sp: &Node) -> Option<PhKey> {
    let ph = sp.child("p:nvSpPr")?.child("p:nvPr")?.child("p:ph")?;
    Some(PhKey {
        ty: ph.attr("type").unwrap_or("obj").to_string(),
        idx: ph.attr("idx").and_then(|v| v.parse().ok()),
    })
}

fn placeholder_texts(root: &Node, theme: &Theme, scale: f64) -> Vec<PhText> {
    let mut sps = Vec::new();
    root.find_all("p:sp", &mut sps);
    sps.into_iter()
        .filter_map(|sp| {
            let key = ph_key(sp)?;
            let tx = sp.child("p:txBody");
            Some(PhText {
                key,
                lst: ListStyle::of(tx.and_then(|t| t.child("a:lstStyle")), theme),
                body: BodyProps::of(tx.and_then(|t| t.child("a:bodyPr"))),
                paint: super::shape_xml::placeholder_paint(sp, theme, scale),
            })
        })
        .collect()
}

/// What the text on a slide can inherit: its layout's and master's
/// placeholders, and the master's text styles.
#[derive(Debug, Default)]
pub(crate) struct Inherited {
    layout: Vec<PhText>,
    master: Vec<PhText>,
    title: ListStyle,
    body: ListStyle,
    other: ListStyle,
}

impl Inherited {
    #[cfg(test)]
    pub(crate) fn read(layout_xml: &str, master_xml: &str, theme: &Theme) -> Inherited {
        Self::read_scaled(layout_xml, master_xml, theme, 1.0)
    }

    /// As `read`, with placeholder outlines scaled onto the model's slide
    /// (`scale` is the slide's EMU-to-model factor).
    pub(crate) fn read_scaled(layout_xml: &str, master_xml: &str, theme: &Theme, scale: f64) -> Inherited {
        let master = parse_tree(master_xml);
        let tx = master.find("p:txStyles");
        let style = |name: &str| ListStyle::of(tx.and_then(|t| t.child(name)), theme);
        Inherited {
            layout: placeholder_texts(&parse_tree(layout_xml), theme, scale),
            master: placeholder_texts(&master, theme, scale),
            title: style("p:titleStyle"),
            body: style("p:bodyStyle"),
            other: style("p:otherStyle"),
        }
    }

    /// The fill and outline a slide placeholder that states neither is
    /// drawn with: its layout placeholder's, else its master's.
    pub(crate) fn paint(&self, key: &PhKey) -> Option<&super::shape_xml::SpStyle> {
        let lk: Vec<&PhKey> = self.layout.iter().map(|p| &p.key).collect();
        let mk: Vec<&PhKey> = self.master.iter().map(|p| &p.key).collect();
        let (l, m) = inherited_indices(key, &lk, &mk);
        l.and_then(|i| self.layout[i].paint.as_ref()).or_else(|| m.and_then(|i| self.master[i].paint.as_ref()))
    }

    /// The list styles and body properties a shape inherits, least
    /// specific first.
    fn chain(&self, key: Option<&PhKey>) -> (Vec<&ListStyle>, BodyProps) {
        let Some(key) = key else { return (vec![&self.other], BodyProps::default()) };
        let base = match key.text_style_family() {
            "title" => &self.title,
            "body" => &self.body,
            _ => &self.other,
        };
        let lk: Vec<&PhKey> = self.layout.iter().map(|p| &p.key).collect();
        let mk: Vec<&PhKey> = self.master.iter().map(|p| &p.key).collect();
        let (l, m) = inherited_indices(key, &lk, &mk);
        let mut lists = vec![base];
        let mut body = BodyProps::default();
        for ph in [m.map(|i| &self.master[i]), l.map(|i| &self.layout[i])].into_iter().flatten() {
            lists.push(&ph.lst);
            body.over(&ph.body);
        }
        (lists, body)
    }
}

/// One `p:sp`'s text, resolved.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SpText {
    /// Every `a:p` in the text body, in order, in model units.
    pub paras: Vec<ParaStyle>,
    /// Every run (`a:r` or `a:fld`), in order, with its paragraph's
    /// defaults under its own properties.
    pub runs: Vec<RunProps>,
    pub anchor: Anchor,
    pub insets: Option<Insets>,
    pub columns: Option<super::text_body::Columns>,
    pub autofit: Option<Autofit>,
    pub no_wrap: bool,
    pub grows: bool,
    pub turn: Option<super::text_body::Turn>,
}

impl SpText {
    /// The text body for the lines a reader kept: `line_paras[k]` is the
    /// index of the `a:p` that line `k` came from.
    pub(crate) fn body_for(&self, line_paras: &[usize]) -> TextBody {
        TextBody {
            paras: line_paras.iter().map(|&p| self.paras.get(p).cloned().unwrap_or_default()).collect(),
            anchor: self.anchor,
            insets: self.insets,
            columns: self.columns,
            autofit: self.autofit,
            placeholder: None,
            // The caller (parse.rs) stamps the slide's own key after this.
            placeholder_key: None,
            frame: None,
            // The slide's scale stamps this (SlideScale::text_body).
            text_factor: Default::default(),
            no_wrap: self.no_wrap,
            grows: self.grows,
            turn: self.turn,
        }
    }
}

/// A paragraph's style from its own `a:pPr` alone, scaled onto the
/// model's slide: a table cell's paragraphs, which inherit no list
/// style (the table's style speaks only to the text's weight and colour).
/// Fields this does not read (and any a later change adds) keep their
/// defaults.
pub(crate) fn own_para_style(ppr: Option<&Node>, theme: &Theme, scale: SlideScale) -> ParaStyle {
    let props = ppr.map(|p| LevelProps::of(p, theme)).unwrap_or_default();
    let lvl = ppr.and_then(|n| n.attr("lvl")).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(8);
    let pt = 96.0 / 72.0 * scale.text_factor();
    let spacing = |s: Option<RawSpacing>| match s {
        Some(RawSpacing::Points(h)) => Spacing::Units(h / 100.0 * pt),
        Some(RawSpacing::Percent(v)) => Spacing::Lines(v / 100_000.0),
        None => Spacing::default(),
    };
    let mut st = ParaStyle {
        marker: MarkerStyle {
            font: props.bu_font.clone().flatten(),
            size: props.bu_size.flatten().map(|s| match s {
                RawBuSize::Pct(v) => MarkerSize::Relative(v / 100_000.0),
                RawBuSize::Pts(v) => MarkerSize::Points(v / 100.0 * scale.text_factor()),
            }),
            color: props.bu_clr.clone().flatten(),
        },
        ..ParaStyle::default()
    };
    st.align = props.algn.unwrap_or_default();
    st.level = lvl as u8;
    st.bullet = props.bullet.clone().unwrap_or_default();
    st.margin_left = props.mar_l.unwrap_or(0.0) * scale.x;
    st.margin_right = props.mar_r.unwrap_or(0.0) * scale.x;
    st.indent = props.indent.unwrap_or(0.0) * scale.x;
    st.space_before = spacing(props.spc_bef);
    st.space_after = spacing(props.spc_aft);
    // A cell's own line spacing: Impress draws a cell's lines at 90% a
    // tenth closer, where they were drawn at single whatever the cell said.
    st.line_spacing = props.ln_spc.map(|s| spacing(Some(s)));
    st.tab_size = props.def_tab.map(|v| v * scale.x);
    props.tabs_onto(&mut st, scale.x);
    st
}

/// A table cell's paragraph style: its own `a:pPr`, and, for a paragraph
/// with no run, the size its `a:endParaRPr` gives it. A blank line set at
/// 10 pt between a cell's 10 pt paragraphs was as tall as the table's
/// 18 pt default, and every gap in the cell doubled (#1409).
pub(crate) fn cell_para_style(p: &Node, theme: &Theme, scale: SlideScale) -> ParaStyle {
    let mut st = own_para_style(p.child("a:pPr"), theme, scale);
    if !p.children.iter().any(|c| c.name == "a:r" || c.name == "a:fld") {
        st.end_run = p.child("a:endParaRPr").map(|end| RunProps::of(end, theme).style());
    }
    st
}

/// The resolved text of every `p:sp` in a slide part, in document order.
pub(crate) fn sp_texts(slide_xml: &str, theme: &Theme, inh: &Inherited, scale: SlideScale) -> Vec<SpText> {
    let root = parse_tree(slide_xml);
    let mut sps = Vec::new();
    root.find_all("p:sp", &mut sps);
    sps.into_iter().map(|sp| resolve_sp_text(sp, theme, inh, scale)).collect()
}

fn resolve_sp_text(sp: &Node, theme: &Theme, inh: &Inherited, scale: SlideScale) -> SpText {
    let key = ph_key(sp);
    let (mut lists, mut body) = inh.chain(key.as_ref());
    let tx = sp.child("p:txBody");
    let own = ListStyle::of(tx.and_then(|t| t.child("a:lstStyle")), theme);
    lists.push(&own);
    body.over(&BodyProps::of(tx.and_then(|t| t.child("a:bodyPr"))));

    let emu = |v: f64| v * scale.x;
    let mut out = SpText {
        anchor: body.anchor.unwrap_or_default(),
        // A plain `a:normAutofit` (the slide's, or inherited) says "shrink
        // if needed": the canvas measures the fit, so a box whose text
        // overflows shrinks as PowerPoint and Impress shrink it, whether or
        // not the last editor recorded a scale (the CNSC deck's closing
        // slide ran past its box at full size).
        autofit: body.autofit.flatten(),
        // Every box gets DrawingML's insets, 0.1" across and 0.05" down
        // where unstated, as PowerPoint and Impress inset every text body:
        // placeholders, shapes and text boxes alike (a text box at the
        // canvas's old 4 px sat 5 px left of Impress, #1392), resolved on
        // the file's own slide (a 13.33" slide's inch is 72 model units).
        // They are `None` when they come to exactly what `None` draws
        // (`Insets::DRAWINGML`), which is also what the writer states for
        // `None` on a deck of any size: a box saves and reopens as itself.
        insets: {
            let d = [91440.0, 45720.0, 91440.0, 45720.0];
            let i = |n: usize| body.ins[n].unwrap_or(d[n]);
            let ins = Insets { left: emu(i(0)), top: i(1) * scale.y, right: emu(i(2)), bottom: i(3) * scale.y };
            (!ins.is_drawingml()).then_some(ins)
        },
        columns: body.num_col.filter(|n| *n > 1).map(|count| super::text_body::Columns { count, gap: emu(body.spc_col.unwrap_or(0.0)) }),
        no_wrap: body.no_wrap.unwrap_or(false),
        grows: body.grows.unwrap_or(false),
        turn: body.turn.flatten(),
        ..SpText::default()
    };
    let Some(tx) = tx else { return out };
    // The shape style's font reference (`p:style/a:fontRef`): its colour
    // and its theme font, over the master's text styles and under the
    // shape's own. A white-on-accent oval states its white only there,
    // and the master's tx1 would turn its text dark.
    let font_ref = sp.child("p:style").and_then(|s| s.child("a:fontRef")).map(|f| RunProps {
        color: first_color(f, theme, None).map(|c| c.to_hex().to_lowercase()),
        latin: match f.attr("idx") {
            Some("major") => theme.typeface("+mj-lt"),
            Some("minor") => theme.typeface("+mn-lt"),
            _ => None,
        },
        ..RunProps::default()
    });
    let pt = 96.0 / 72.0 * scale.text_factor();
    for p in tx.children_named("a:p") {
        let ppr = p.child("a:pPr");
        let lvl = ppr.and_then(|n| n.attr("lvl")).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(8);
        let mut props = LevelProps::default();
        let (own, inherited) = lists.split_last().expect("the shape's own list style");
        for l in inherited {
            props.over(l.level(lvl));
        }
        if let Some(f) = &font_ref {
            props.run.over(f);
        }
        props.over(own.level(lvl));
        if let Some(ppr) = ppr {
            props.over(&LevelProps::of(ppr, theme));
        }
        let spacing = |s: Option<RawSpacing>| match s {
            Some(RawSpacing::Points(h)) => Spacing::Units(h / 100.0 * pt),
            Some(RawSpacing::Percent(v)) => Spacing::Lines(v / 100_000.0),
            None => Spacing::default(),
        };
        out.paras.push(ParaStyle {
            align: props.algn.unwrap_or_default(),
            level: lvl as u8,
            bullet: props.bullet.clone().unwrap_or_default(),
            margin_left: emu(props.mar_l.unwrap_or(0.0)),
            margin_right: emu(props.mar_r.unwrap_or(0.0)),
            indent: emu(props.indent.unwrap_or(0.0)),
            space_before: spacing(props.spc_bef),
            // Kept as stated, 100% included: a paragraph's 100% overrides
            // a master's 90% and must say so when it is saved.
            line_spacing: props.ln_spc.map(|s| spacing(Some(s))),
            space_after: spacing(props.spc_aft),
            marker: MarkerStyle {
                font: props.bu_font.clone().flatten(),
                size: props.bu_size.flatten().map(|s| match s {
                    RawBuSize::Pct(v) => MarkerSize::Relative(v / 100_000.0),
                    RawBuSize::Pts(v) => MarkerSize::Points(v / 100.0 * scale.text_factor()),
                }),
                color: props.bu_clr.clone().flatten(),
            },
            // A paragraph with no text is as tall as its end mark: the
            // level's run properties under its own `a:endParaRPr`. So is
            // the empty line a closing `a:br` opens, in PowerPoint and
            // Impress alike: the staffing questionnaire deck's "micro/small
            // organizations" breaks to a 10 pt end mark, a line 10 pt tall
            // where the break's own 20 pt stood the next bullet 16 px low.
            // That line's end mark is over the break's own run, not the
            // level's: the public opinion dashboard's title breaks at 24 pt
            // to an end mark of no size, and Impress sets its last line at
            // 24 pt, not the title's 44.
            end_run: {
                let last = p.children.iter().rev().find(|c| matches!(c.name.as_str(), "a:r" | "a:fld" | "a:br"));
                let end = p.child("a:endParaRPr");
                match last {
                    None => Some(None),
                    // A break with no look of its own is the run before it.
                    Some(br) if br.name == "a:br" && end.is_some() => Some(br.child("a:rPr").or_else(|| {
                        p.children.iter().rev().find(|c| c.name == "a:r" || c.name == "a:fld").and_then(|r| r.child("a:rPr"))
                    })),
                    Some(_) => None,
                }
                .map(|own| {
                    let mut run = props.run.clone();
                    for rpr in own.into_iter().chain(end) {
                        run.over(&RunProps::of(rpr, theme));
                    }
                    run.style()
                })
            },
            tab_size: props.def_tab.map(emu),
            ..ParaStyle::default()
        });
        if let Some(st) = out.paras.last_mut() {
            props.tabs_onto(st, scale.x);
        }
        for r in p.children.iter().filter(|c| c.name == "a:r" || c.name == "a:fld") {
            let mut run = props.run.clone();
            if let Some(rpr) = r.child("a:rPr") {
                run.over(&RunProps::of(rpr, theme));
            }
            out.runs.push(run);
        }
    }
    out
}

/// A text shape of a chart's own drawing (`c:userShapes`, a
/// `cdr:relSizeAnchor`): where it sits as shares of the chart's frame
/// (left, top, right, bottom), and its text, runs and body resolved as a
/// slide text box's.
pub(crate) struct ChartUserText {
    pub frame: (f64, f64, f64, f64),
    pub text: String,
    pub runs: Vec<suite_common_core::document::Run>,
    pub body: TextBody,
}

/// The text shapes of a chart drawing part: the labels a chart's author
/// laid over it, which PowerPoint and Impress draw with the chart (a
/// doughnut's "5.25%" in its hole, a key beside it).
pub(crate) fn chart_user_texts(drawing_xml: &str, theme: &Theme, scale: SlideScale) -> Vec<ChartUserText> {
    use suite_common_core::document::Run;
    // The chart drawing's shapes are a slide's under another prefix; its
    // anchors' shares (`cdr:x`, `cdr:y`) keep theirs, whose text the tree
    // keeps.
    let mut xml = drawing_xml.to_string();
    for tag in ["relSizeAnchor", "from", "to", "sp", "nvSpPr", "cNvPr", "cNvSpPr", "spPr", "txBody", "style"] {
        xml = xml.replace(&format!("<cdr:{tag}"), &format!("<p:{tag}")).replace(&format!("</cdr:{tag}>"), &format!("</p:{tag}>"));
    }
    let root = parse_tree(&xml);
    let mut anchors = Vec::new();
    root.find_all("p:relSizeAnchor", &mut anchors);
    let inh = Inherited::default();
    let mut out = Vec::new();
    for a in anchors {
        let share = |end: &str, axis: &str| a.child(end).and_then(|e| e.child(axis)).and_then(|n| crate::engine::file_number(n.text.trim())).map(|v| v.clamp(0.0, 1.0));
        let (Some(x0), Some(y0), Some(x1), Some(y1)) = (share("p:from", "cdr:x"), share("p:from", "cdr:y"), share("p:to", "cdr:x"), share("p:to", "cdr:y")) else { continue };
        let Some(sp) = a.find("p:sp") else { continue };
        let Some(tx) = sp.child("p:txBody") else { continue };
        let resolved = resolve_sp_text(sp, theme, &inh, scale);
        let mut runs: Vec<Run> = Vec::new();
        let mut k = 0usize;
        let paras: Vec<&Node> = tx.children_named("a:p").collect();
        for (i, p) in paras.iter().enumerate() {
            if i > 0 {
                match runs.last_mut() {
                    Some(r) => r.text.push('\n'),
                    None => runs.push(Run { text: "\n".into(), style: RunStyle::default() }),
                }
            }
            for c in &p.children {
                match c.name.as_str() {
                    "a:r" | "a:fld" => {
                        let text: String = c.child("a:t").map(|t| t.text.clone()).unwrap_or_default();
                        let style = resolved.runs.get(k).map(RunProps::style).unwrap_or_default();
                        k += 1;
                        runs.push(Run { text, style });
                    }
                    "a:br" => match runs.last_mut() {
                        Some(r) => r.text.push(super::LINE_BREAK),
                        None => runs.push(Run { text: super::LINE_BREAK.to_string(), style: RunStyle::default() }),
                    },
                    _ => {}
                }
            }
        }
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        if text.trim().is_empty() {
            continue;
        }
        let lines: Vec<usize> = (0..paras.len()).collect();
        out.push(ChartUserText { frame: (x0, y0, x1, y1), text, runs, body: resolved.body_for(&lines) });
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_size_rounds_to_the_nearest_half_point() {
        let t = Theme::default();
        let size = |sz: &str| {
            let root = parse_tree(&format!(r#"<a:rPr sz="{sz}"/>"#));
            RunProps::of(&root.children[0], &t).style().font_size_hp
        };
        assert_eq!(size("1984"), Some(40), "19.84 pt is 20 pt to the half point, not 19.5");
        assert_eq!(size("1800"), Some(36));
        assert_eq!(size("1824"), Some(36), "18.24 pt");
        assert_eq!(size("1826"), Some(37), "18.26 pt");
    }

    /// The python-pptx default template's master, trimmed to what matters.
    const MASTER: &str = r#"<p:sldMaster xmlns:a="a" xmlns:p="p"><p:cSld><p:spTree>
        <p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/>
          <p:txBody><a:bodyPr lIns="91440" tIns="45720" rIns="91440" bIns="45720" anchor="ctr"/><a:lstStyle/><a:p/></p:txBody></p:sp>
        <p:sp><p:nvSpPr><p:cNvPr id="3" name="b"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/>
          <p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp>
        </p:spTree></p:cSld>
        <p:txStyles>
          <p:titleStyle><a:lvl1pPr algn="ctr"><a:spcBef><a:spcPct val="0"/></a:spcBef><a:buNone/>
            <a:defRPr sz="4400"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill></a:defRPr></a:lvl1pPr></p:titleStyle>
          <p:bodyStyle>
            <a:lvl1pPr marL="342900" indent="-342900" algn="l"><a:spcBef><a:spcPct val="20000"/></a:spcBef><a:buChar char="•"/><a:defRPr sz="3200"/></a:lvl1pPr>
            <a:lvl2pPr marL="742950" indent="-285750" algn="l"><a:spcBef><a:spcPct val="20000"/></a:spcBef><a:buChar char="–"/><a:defRPr sz="2800"/></a:lvl2pPr>
          </p:bodyStyle>
          <p:otherStyle><a:lvl1pPr marL="0" algn="l"><a:defRPr sz="1800"/></a:lvl1pPr></p:otherStyle>
        </p:txStyles></p:sldMaster>"#;

    const LAYOUT: &str = r#"<p:sldLayout xmlns:a="a" xmlns:p="p"><p:cSld><p:spTree>
        <p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/><p:cNvSpPr/><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:spPr/>
          <p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp>
        <p:sp><p:nvSpPr><p:cNvPr id="3" name="s"/><p:cNvSpPr/><p:nvPr><p:ph type="subTitle" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/>
          <p:txBody><a:bodyPr/><a:lstStyle><a:lvl1pPr marL="0" indent="0" algn="ctr"><a:buNone/>
            <a:defRPr><a:solidFill><a:schemeClr val="tx1"><a:tint val="75000"/></a:schemeClr></a:solidFill></a:defRPr></a:lvl1pPr></a:lstStyle><a:p/></p:txBody></p:sp>
        <p:sp><p:nvSpPr><p:cNvPr id="4" name="c"/><p:cNvSpPr/><p:nvPr><p:ph idx="2"/></p:nvPr></p:nvSpPr><p:spPr/>
          <p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp>
        </p:spTree></p:cSld></p:sldLayout>"#;

    fn slide(shapes: &str) -> String {
        format!(r#"<p:sld xmlns:a="a" xmlns:p="p"><p:cSld><p:spTree>{shapes}</p:spTree></p:cSld></p:sld>"#)
    }

    fn sp(ph: &str, body: &str) -> String {
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="9" name="x"/><p:cNvSpPr txBox="1"/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>{body}</p:txBody></p:sp>"#
        )
    }

    fn resolve(shapes: &str) -> Vec<SpText> {
        let theme = Theme::default();
        let inh = Inherited::read(LAYOUT, MASTER, &theme);
        sp_texts(&slide(shapes), &theme, &inh, SlideScale::default())
    }

    #[test]
    fn a_centred_title_takes_the_masters_title_style_and_anchor() {
        let got = resolve(&sp(r#"<p:ph type="ctrTitle"/>"#, "<a:p><a:r><a:t>Hi</a:t></a:r></a:p>"));
        assert_eq!(got[0].paras[0].align, ParaAlign::Center);
        assert_eq!(got[0].paras[0].bullet, Bullet::None);
        assert_eq!(got[0].runs[0].style().font_size_hp, Some(88), "44 pt");
        assert_eq!(got[0].runs[0].style().color.as_deref(), Some("000000"));
        assert_eq!(got[0].anchor, Anchor::Middle, "from the master title's bodyPr");
        // The master title's stated insets are DrawingML's defaults, which
        // `None` draws.
        assert_eq!(got[0].insets, None);
    }

    /// `marR` keeps the lines clear of the box's right edge, a slide
    /// paragraph's and a table cell's alike, scaled onto the model slide.
    #[test]
    fn a_paragraphs_right_margin_is_read() {
        let got = resolve(&sp("", r#"<a:p><a:pPr marR="457200" algn="r"/><a:r><a:t>0%</a:t></a:r></a:p>"#));
        assert_eq!(got[0].paras[0].margin_right, 48.0, "half an inch on the model slide");
        let cell = parse_tree(r#"<a:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:pPr marR="228600"/><a:r><a:t>1</a:t></a:r></a:p>"#);
        let p = if cell.name == "a:p" { &cell } else { cell.child("a:p").expect("a paragraph") };
        assert_eq!(cell_para_style(p, &Theme::default(), SlideScale::default()).margin_right, 24.0);
    }

    /// A table cell's paragraph keeps its own line spacing: Impress draws
    /// a cell's lines at 90% a tenth closer, where the reader dropped it
    /// and every cell was drawn at single.
    #[test]
    fn a_cells_line_spacing_is_read() {
        let cell = |ln: &str| {
            let xml = format!(r#"<a:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:pPr><a:lnSpc>{ln}</a:lnSpc></a:pPr><a:r><a:t>1</a:t></a:r></a:p>"#);
            let tree = parse_tree(&xml);
            let p = if tree.name == "a:p" { &tree } else { tree.child("a:p").expect("a paragraph") };
            cell_para_style(p, &Theme::default(), SlideScale::default()).line_spacing
        };
        assert_eq!(cell(r#"<a:spcPct val="90000"/>"#), Some(Spacing::Lines(0.9)));
        // 0% is single spacing, as Impress draws it.
        assert_eq!(cell(r#"<a:spcPct val="0"/>"#), Some(Spacing::Lines(1.0)));
        assert!(matches!(cell(r#"<a:spcPts val="1500"/>"#), Some(Spacing::Units(u)) if (u - 20.0).abs() < 1e-9), "15 pt is 20 px");
    }

    /// `defTabSz` sets where a tab goes: a paragraph's own, else its list
    /// level's, scaled onto the model slide; unstated it is `None`.
    #[test]
    fn a_paragraphs_tab_interval_is_read_and_inherited() {
        let got = resolve(&format!(
            "{}{}",
            sp("", r#"<a:p><a:pPr defTabSz="457200"/><a:r><a:t>5.1	Plan</a:t></a:r></a:p><a:p><a:r><a:t>none</a:t></a:r></a:p>"#),
            sp("", "").replace(
                "<a:lstStyle/>",
                r#"<a:lstStyle><a:lvl1pPr defTabSz="228600"/></a:lstStyle><a:p><a:r><a:t>listed</a:t></a:r></a:p>"#
            )
        ));
        assert_eq!(got[0].paras[0].tab_size, Some(48.0), "half an inch on the model slide");
        assert_eq!(got[0].paras[1].tab_size, None);
        assert_eq!(got[1].paras[0].tab_size, Some(24.0), "from the box's own list style");
    }

    /// `a:tabLst` is read in order of position, scaled onto the model
    /// slide, a paragraph's own over its list level's; a table cell's too.
    #[test]
    fn explicit_tab_stops_are_read_and_inherited() {
        let own = r#"<a:p><a:pPr marL="12700"><a:tabLst><a:tab pos="1828800" algn="r"/><a:tab pos="914400"/><a:tab pos="2743200" algn="dec"/><a:tab pos="457200" algn="ctr"/></a:tabLst></a:pPr><a:r><a:t>a</a:t></a:r></a:p>"#;
        let listed = r#"<a:lstStyle><a:lvl1pPr><a:tabLst><a:tab pos="914400" algn="l"/></a:tabLst></a:lvl1pPr></a:lstStyle><a:p><a:r><a:t>listed</a:t></a:r></a:p><a:p><a:pPr><a:tabLst/></a:pPr><a:r><a:t>emptied</a:t></a:r></a:p>"#;
        let got = resolve(&format!("{}{}", sp("", own), sp("", "").replace("<a:lstStyle/>", listed)));
        let stop = |pos, align| TabStop { pos, align };
        let p = &got[0].paras[0];
        assert_eq!(p.tab_stops, [stop(48.0, TabAlign::Center), stop(96.0, TabAlign::Left), stop(192.0, TabAlign::Right), stop(288.0, TabAlign::Decimal)]);
        assert!(p.draws_tab_stops());
        assert_eq!(got[1].paras[0].tab_stops, [stop(96.0, TabAlign::Left)]);
        assert!(got[1].paras[1].tab_stops.is_empty(), "an empty list of its own");
        let tree = parse_tree(&format!(r#"<a:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">{}"#, &own["<a:p>".len()..]));
        let cell = if tree.name == "a:p" { &tree } else { tree.child("a:p").expect("a paragraph") };
        assert_eq!(cell_para_style(cell, &Theme::default(), SlideScale::default()).tab_stops, p.tab_stops);
    }

    /// Impress draws none of a paragraph's tab stops where any level states
    /// an `indent`, even 0 (#2992, measured on LibreOffice 24.2 and 26.2).
    #[test]
    fn a_stated_indent_leaves_the_tab_stops_undrawn() {
        let tabs = r#"<a:tabLst><a:tab pos="914400"/></a:tabLst>"#;
        let own = format!(r#"<a:p><a:pPr indent="0">{tabs}</a:pPr><a:r><a:t>a</a:t></a:r></a:p>"#);
        let listed = format!(r#"<a:lstStyle><a:lvl1pPr indent="0"/></a:lstStyle><a:p><a:pPr>{tabs}</a:pPr><a:r><a:t>a</a:t></a:r></a:p>"#);
        let got = resolve(&format!("{}{}", sp("", &own), sp("", "").replace("<a:lstStyle/>", &listed)));
        for text in &got {
            let p = &text.paras[0];
            assert!(!p.draws_tab_stops() && p.tab_stops.len() == 1, "kept to be saved: {p:?}");
        }
        let plain = resolve(&sp("", r#"<a:p><a:pPr indent="0"/><a:r><a:t>a</a:t></a:r></a:p>"#));
        assert!(!plain[0].paras[0].indent_stated, "only tab stops need it");
    }

    /// With a bullet or number, stated on the paragraph or inherited, the
    /// stops are drawn whatever the `indent`; `buNone` takes that away.
    #[test]
    fn a_marker_keeps_the_tab_stops_drawn() {
        let tabs = r#"<a:tabLst><a:tab pos="914400"/></a:tabLst>"#;
        let para = |attrs: &str, bu: &str| format!(r#"<a:p><a:pPr {attrs}>{bu}{tabs}</a:pPr><a:r><a:t>a</a:t></a:r></a:p>"#);
        let attrs = r#"marL="342900" indent="-342900""#;
        let own = [para(attrs, r#"<a:buChar char="-"/>"#), para(attrs, "<a:buAutoNum type=\"arabicPeriod\"/>"), para(r#"indent="0""#, r#"<a:buChar char="-"/>"#)].concat();
        let list = format!(r#"<a:lstStyle><a:lvl1pPr {attrs}><a:buChar char="-"/></a:lvl1pPr></a:lstStyle>{}{}"#, para("", ""), para("", "<a:buNone/>"));
        let got = resolve(&format!("{}{}", sp("", &own), sp("", "").replace("<a:lstStyle/>", &list)));
        let drawn: Vec<bool> = got.iter().flat_map(|t| &t.paras).map(ParaStyle::draws_tab_stops).collect();
        assert_eq!(drawn, [true, true, true, true, false]);
    }

    /// A file may state any interval. It is read as written, and the one a
    /// renderer sets its stops by is never shorter than `ParaStyle::MIN_TAB`.
    #[test]
    fn a_ten_emu_tab_interval_is_read_but_not_drawn_that_short() {
        let got = resolve(&sp("", r#"<a:p><a:pPr defTabSz="10"/><a:r><a:t>a	b</a:t></a:r></a:p>"#));
        let p = &got[0].paras[0];
        assert!(p.tab_size.is_some_and(|size| size > 0.0 && size < 0.01), "{:?}", p.tab_size);
        assert_eq!(p.tab_interval(), ParaStyle::MIN_TAB);
    }

    /// A file may state any indent as well. It is read as written, and
    /// the stops a renderer sets for the paragraph are no closer than its
    /// first line can cross `ParaGeometry::MAX_TAB_STOPS` of.
    #[test]
    fn an_indent_past_any_slide_is_read_but_does_not_multiply_the_tab_stops() {
        let got = resolve(&sp(
            "",
            r#"<a:p><a:pPr indent="99999999999" defTabSz="10"><a:buNone/></a:pPr><a:r><a:t>	b</a:t></a:r></a:p>"#,
        ));
        let p = &got[0].paras[0];
        // 99999999999 EMU on the ten-inch slide: about 10.5 million units.
        assert!(p.indent > 1.0e7, "{}", p.indent);
        let g = p.geometry(600.0, 1.0, false);
        let tab = g.tab_interval(p.tab_interval(), g.first_indent);
        assert!((g.text_width + g.first_indent) / tab <= crate::engine::text_body::ParaGeometry::MAX_TAB_STOPS, "{tab}");
    }

    #[test]
    fn a_subtitle_is_centred_grey_body_text_without_a_bullet() {
        let got = resolve(&sp(r#"<p:ph type="subTitle" idx="1"/>"#, "<a:p><a:r><a:t>Sub</a:t></a:r></a:p>"));
        let p = &got[0].paras[0];
        assert_eq!((p.align, &p.bullet, p.margin_left, p.indent), (ParaAlign::Center, &Bullet::None, 0.0, 0.0));
        let st = got[0].runs[0].style();
        assert_eq!(st.font_size_hp, Some(64), "32 pt from the body style");
        // tx1 (black) at a 75% tint, in linear light: a mid grey.
        let c = st.color.expect("a colour");
        assert!(c != "000000" && c[..2] == c[2..4], "{c}");
        assert_eq!(got[0].anchor, Anchor::Top);
    }

    #[test]
    fn body_levels_take_their_bullets_indents_and_sizes() {
        let got = resolve(&sp(
            r#"<p:ph idx="2"/>"#,
            r#"<a:p><a:r><a:t>One</a:t></a:r></a:p><a:p><a:pPr lvl="1"/><a:r><a:t>Two</a:t></a:r></a:p>"#,
        ));
        let (a, b) = (&got[0].paras[0], &got[0].paras[1]);
        assert_eq!((a.level, &a.bullet), (0, &Bullet::Char("•".into())));
        assert_eq!((b.level, &b.bullet), (1, &Bullet::Char("–".into())));
        // 342900 EMU = 0.375in = 36 model units.
        assert!((a.margin_left - 36.0).abs() < 1e-9 && (a.indent + 36.0).abs() < 1e-9);
        assert_eq!(a.space_before, Spacing::Lines(0.2));
        assert_eq!(got[0].runs[0].style().font_size_hp, Some(64));
        assert_eq!(got[0].runs[1].style().font_size_hp, Some(56));
    }

    #[test]
    fn the_slide_overrides_what_it_inherits() {
        let got = resolve(&sp(
            r#"<p:ph idx="2"/>"#,
            r#"<a:p><a:pPr algn="r"><a:buNone/></a:pPr><a:r><a:rPr sz="1000" b="1"><a:solidFill><a:srgbClr val="C80000"/></a:solidFill></a:rPr><a:t>x</a:t></a:r><a:r><a:t>y</a:t></a:r></a:p>"#,
        ));
        assert_eq!(got[0].paras[0].align, ParaAlign::Right);
        assert_eq!(got[0].paras[0].bullet, Bullet::None);
        let (x, y) = (got[0].runs[0].style(), got[0].runs[1].style());
        assert_eq!((x.font_size_hp, x.bold, x.color.as_deref()), (Some(20), true, Some("c80000")));
        assert_eq!((y.font_size_hp, y.bold), (Some(64), false), "the next run is back to the level's defaults");
    }

    #[test]
    fn a_highlight_colours_its_own_run_only() {
        let got = resolve(&sp(
            "",
            r#"<a:p><a:r><a:t>a </a:t></a:r><a:r><a:rPr><a:highlight><a:srgbClr val="B2E0F1"/></a:highlight></a:rPr><a:t>b</a:t></a:r><a:r><a:t> c</a:t></a:r></a:p>"#,
        ));
        let looks: Vec<_> = got[0].runs.iter().map(|r| (r.style().highlight, r.style().highlight_color)).collect();
        assert_eq!(looks, [(false, None), (true, Some("b2e0f1".into())), (false, None)]);
        assert_eq!(got[0].runs[1].style().color, got[0].runs[0].style().color, "the text colour is unchanged");
    }

    /// Office's themes set body text at 90% (`a:lnSpc`), which every
    /// placeholder inherits; a paragraph's own wins.
    #[test]
    fn line_spacing_is_inherited_and_overridden() {
        let theme = Theme::default();
        let master = MASTER.replace(
            r#"<a:lvl1pPr marL="342900" indent="-342900" algn="l">"#,
            r#"<a:lvl1pPr marL="342900" indent="-342900" algn="l"><a:lnSpc><a:spcPct val="90000"/></a:lnSpc>"#,
        );
        let inh = Inherited::read(LAYOUT, &master, &theme);
        let got = sp_texts(
            &slide(&sp(r#"<p:ph idx="2"/>"#, r#"<a:p><a:r><a:t>a</a:t></a:r></a:p><a:p><a:pPr><a:lnSpc><a:spcPts val="3000"/></a:lnSpc></a:pPr><a:r><a:t>b</a:t></a:r></a:p>"#)),
            &theme,
            &inh,
            SlideScale::default(),
        );
        assert_eq!(got[0].paras[0].line_spacing, Some(Spacing::Lines(0.9)));
        assert!(matches!(got[0].paras[1].line_spacing, Some(Spacing::Units(u)) if u > 0.0), "{:?}", got[0].paras[1]);
    }

    #[test]
    fn a_plain_text_box_takes_the_other_style_and_drawingmls_insets() {
        let got = resolve(&sp("", "<a:p><a:r><a:t>t</a:t></a:r></a:p>"));
        assert_eq!(got[0].paras[0], ParaStyle::default());
        assert_eq!(got[0].runs[0].style().font_size_hp, Some(36));
        // On a ten-inch slide, DrawingML's defaults are what `None` draws,
        // for a text box and a shape alike (#1392).
        assert_eq!(got[0].insets, None);
        let shape = sp("", "<a:p><a:r><a:t>t</a:t></a:r></a:p>").replace(r#"<p:cNvSpPr txBox="1"/>"#, "<p:cNvSpPr/>");
        assert_eq!(resolve(&shape)[0].insets, None);
        // A 13.33-inch slide's inch is 72 model units: its defaults are kept.
        let theme = Theme::default();
        let inh = Inherited::read(LAYOUT, MASTER, &theme);
        let wide = sp_texts(&slide(&sp("", "<a:p><a:r><a:t>t</a:t></a:r></a:p>")), &theme, &inh, SlideScale::from_emu(12192000.0, 6858000.0));
        let i = wide[0].insets.expect("a wide slide's defaults");
        assert!((i.left - 7.2).abs() < 1e-9 && (i.top - 3.6).abs() < 1e-9, "{i:?}");
        // Stated insets that come to the defaults are the defaults.
        let stated = sp("", "<a:p><a:r><a:t>t</a:t></a:r></a:p>")
            .replace("<a:bodyPr/>", r#"<a:bodyPr lIns="91440" tIns="45720" rIns="91440" bIns="45720"/>"#);
        assert_eq!(resolve(&stated)[0].insets, None);
        // One stated inset brings the rest at their defaults.
        let one = sp("", "<a:p><a:r><a:t>t</a:t></a:r></a:p>").replace("<a:bodyPr/>", r#"<a:bodyPr lIns="0"/>"#);
        assert_eq!(resolve(&one)[0].insets, Some(Insets { left: 0.0, top: 4.8, right: 9.6, bottom: 4.8 }));
    }

    #[test]
    fn a_slide_placeholder_takes_its_layout_placeholders_fill() {
        let layout = r#"<p:sldLayout xmlns:a="a" xmlns:p="p"><p:cSld><p:spTree>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Side"/><p:cNvSpPr/><p:nvPr><p:ph type="body" sz="quarter" idx="14"/></p:nvPr></p:nvSpPr><p:spPr><a:solidFill><a:srgbClr val="2E5E2E"/></a:solidFill></p:spPr></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="3" name="Plain"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="13"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>
</p:spTree></p:cSld></p:sldLayout>"#;
        let theme = Theme::default();
        let inh = Inherited::read(layout, MASTER, &theme);
        let side = inh.paint(&PhKey { ty: "body".into(), idx: Some(14) }).map(|p| p.style.fill);
        assert_eq!(side, Some(Some(super::super::shape::Color(0x2E, 0x5E, 0x2E))));
        assert!(inh.paint(&PhKey { ty: "body".into(), idx: Some(13) }).is_none(), "a placeholder that states no paint gives none");
    }

    #[test]
    fn lines_map_to_the_paragraphs_they_came_from() {
        let got = resolve(&sp(
            r#"<p:ph idx="2"/>"#,
            r#"<a:p/><a:p><a:r><a:t>a</a:t></a:r></a:p><a:p><a:pPr lvl="1"/><a:r><a:t>b</a:t></a:r></a:p>"#,
        ));
        // The reader drops the leading empty paragraph: lines are paras 1, 2.
        let body = got[0].body_for(&[1, 2]);
        assert_eq!(body.paras.iter().map(|p| p.level).collect::<Vec<_>>(), [0, 1]);
    }

    #[test]
    fn an_empty_paragraph_is_as_tall_as_its_end_mark() {
        let got = resolve(&sp(
            "",
            r#"<a:p><a:r><a:rPr sz="2000"/><a:t>a</a:t></a:r></a:p><a:p><a:endParaRPr sz="800"/></a:p><a:p/><a:p><a:r><a:t>b</a:t></a:r></a:p>"#,
        ));
        let ends: Vec<_> = got[0].paras.iter().map(|p| p.end_run.as_ref().map(|r| r.font_size_hp)).collect();
        // A paragraph with text has no end look of its own; an empty one
        // takes its endParaRPr, or the level's size when it states none.
        assert_eq!(ends[0], None);
        assert_eq!(ends[1], Some(Some(16)));
        assert!(ends[2].is_some(), "an empty paragraph with no endParaRPr still follows its level");
        assert_ne!(ends[2], Some(Some(40)), "not the run before it");
        assert_eq!(ends[3], None);
    }

    /// The empty line a closing break opens is set in the end mark, as
    /// PowerPoint and Impress draw it; a closing break with no end mark
    /// keeps its own run's size.
    #[test]
    fn a_closing_breaks_line_takes_the_end_mark() {
        let got = resolve(&sp(
            "",
            r#"<a:p><a:r><a:rPr sz="2000"/><a:t>a</a:t></a:r><a:br><a:rPr sz="2000"/></a:br><a:endParaRPr sz="1000"/></a:p><a:p><a:r><a:rPr sz="2000"/><a:t>b</a:t></a:r><a:br><a:rPr sz="2000"/></a:br></a:p><a:p><a:r><a:rPr sz="2000"/><a:t>c</a:t></a:r><a:br/><a:r><a:t>d</a:t></a:r><a:endParaRPr sz="1000"/></a:p>"#,
        ));
        let ends: Vec<_> = got[0].paras.iter().map(|p| p.end_run.as_ref().map(|r| r.font_size_hp)).collect();
        assert_eq!(ends, [Some(Some(20)), None, None], "closing break with an end mark, without one, and a break inside");
        // An end mark that states no size keeps the break's.
        let got = resolve(&sp("", r#"<a:p><a:r><a:rPr sz="2400"/><a:t>a</a:t></a:r><a:br><a:rPr sz="2400"/></a:br><a:endParaRPr lang="en-CA"/></a:p>"#));
        assert_eq!(got[0].paras[0].end_run.as_ref().map(|r| r.font_size_hp), Some(Some(48)));
        // A break with no look of its own takes the run's before it.
        let got = resolve(&sp("", r#"<a:p><a:r><a:rPr sz="4400"/><a:t>a</a:t></a:r><a:br/><a:endParaRPr lang="en-CA"/></a:p>"#));
        assert_eq!(got[0].paras[0].end_run.as_ref().map(|r| r.font_size_hp), Some(Some(88)));
    }

    #[test]
    fn a_content_box_the_layout_has_no_slot_for_takes_the_masters_body_not_the_subtitle() {
        // LAYOUT is python-pptx's Title Slide plus a content slot at idx 2;
        // idx 13 is on neither. The body style's bullets apply, not the
        // subtitle's centred, bullet-less level.
        let layout = LAYOUT.replace(r#"<p:ph idx="2"/>"#, r#"<p:ph type="dt" idx="10"/>"#);
        let theme = Theme::default();
        let inh = Inherited::read(&layout, MASTER, &theme);
        let got = sp_texts(&slide(&sp(r#"<p:ph idx="13"/>"#, "<a:p><a:r><a:t>a</a:t></a:r></a:p>")), &theme, &inh, SlideScale::default());
        assert_eq!(got[0].paras[0].bullet, Bullet::Char("•".into()));
        assert_eq!(got[0].paras[0].align, ParaAlign::Left);
    }

    #[test]
    fn a_shrunk_body_keeps_its_scale_and_a_plain_autofit_still_shrinks() {
        let body = |pr: &str| {
            format!(r#"<p:sp><p:nvSpPr><p:cNvPr id="9" name="x"/><p:cNvSpPr/><p:nvPr><p:ph idx="2"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody>{pr}<a:lstStyle/><a:p><a:r><a:t>a</a:t></a:r></a:p></p:txBody></p:sp>"#)
        };
        let got = resolve(&(body(r#"<a:bodyPr><a:normAutofit fontScale="62500" lnSpcReduction="20000"/></a:bodyPr>"#)
            + &body(r#"<a:bodyPr><a:normAutofit/></a:bodyPr>"#)));
        assert_eq!(got[0].autofit, Some(Autofit { font_scale: 0.625, line_reduction: 0.2 }));
        assert_eq!(got[1].autofit, Some(Autofit { font_scale: 1.0, line_reduction: 0.0 }), "measured on the canvas, shrunk only on overflow");
        // The sizes themselves are the author's.
        assert_eq!(got[0].runs[0].style().font_size_hp, Some(64));
    }

    #[test]
    fn a_bullet_takes_its_own_font_size_and_colour_and_tx_follows_the_text() {
        let master = MASTER.replace(
            r#"<a:buChar char="•"/><a:defRPr sz="3200"/>"#,
            r#"<a:buClr><a:srgbClr val="C00000"/></a:buClr><a:buSzPct val="75000"/><a:buFont typeface="Arial"/><a:buChar char="•"/><a:defRPr sz="3200"/>"#,
        );
        let theme = Theme::default();
        let inh = Inherited::read(LAYOUT, &master, &theme);
        let got = sp_texts(
            &slide(&sp(
                r#"<p:ph idx="2"/>"#,
                r#"<a:p><a:r><a:t>a</a:t></a:r></a:p><a:p><a:pPr><a:buFontTx/><a:buSzPts val="1200"/></a:pPr><a:r><a:t>b</a:t></a:r></a:p>"#,
            )),
            &theme,
            &inh,
            SlideScale::default(),
        );
        let m = &got[0].paras[0].marker;
        assert_eq!((m.font.as_deref(), m.size, m.color.as_deref()), (Some("Arial"), Some(MarkerSize::Relative(0.75)), Some("c00000")));
        let m = &got[0].paras[1].marker;
        assert_eq!((m.font.as_deref(), m.size), (None, Some(MarkerSize::Points(12.0))));
        assert_eq!(m.color.as_deref(), Some("c00000"), "the colour is still inherited");
    }

    /// A white-on-accent oval states its white only in its style's
    /// `a:fontRef`: that sits over the master's text colour, under the
    /// run's own (the pay-centre innovation deck's call-outs).
    #[test]
    fn a_shape_styles_font_reference_colours_its_text() {
        let theme = super::super::shape_xml::theme(
            r#"<a:theme xmlns:a="a"><a:themeElements><a:fontScheme name="x">
               <a:majorFont><a:latin typeface="Heading Face"/></a:majorFont>
               <a:minorFont><a:latin typeface="Body Face"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#,
        );
        let master = MASTER.replace(
            r#"<a:defRPr sz="1800"/>"#,
            r#"<a:defRPr sz="1800"><a:solidFill><a:srgbClr val="111111"/></a:solidFill></a:defRPr>"#,
        );
        let inh = Inherited::read(LAYOUT, &master, &theme);
        let styled = r#"<p:sp><p:nvSpPr><p:cNvPr id="9" name="o"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/>
            <p:style><a:lnRef idx="2"><a:srgbClr val="000000"/></a:lnRef><a:fillRef idx="1"><a:srgbClr val="000000"/></a:fillRef>
            <a:effectRef idx="0"><a:srgbClr val="000000"/></a:effectRef><a:fontRef idx="major"><a:srgbClr val="FFFFFF"/></a:fontRef></p:style>
            <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>a</a:t></a:r><a:r><a:rPr><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></a:rPr><a:t>b</a:t></a:r></a:p></p:txBody></p:sp>"#;
        let got = sp_texts(&slide(&(styled.to_string() + &sp("", "<a:p><a:r><a:t>c</a:t></a:r></a:p>"))), &theme, &inh, SlideScale::default());
        assert_eq!(got[0].runs[0].style().color.as_deref(), Some("ffffff"), "the style's, over the master's");
        assert_eq!(got[0].runs[0].style().font_family.as_deref(), Some("Heading Face"), "idx=major is the heading face");
        assert_eq!(got[0].runs[1].style().color.as_deref(), Some("00ff00"), "the run's own wins");
        assert_eq!(got[1].runs[0].style().color.as_deref(), Some("111111"), "a box with no style keeps the master's");
    }

    #[test]
    fn theme_font_references_resolve_to_the_themes_faces() {
        let theme = super::super::shape_xml::theme(
            r#"<a:theme xmlns:a="a"><a:themeElements><a:fontScheme name="x">
               <a:majorFont><a:latin typeface="Heading Face"/><a:ea typeface=""/></a:majorFont>
               <a:minorFont><a:latin typeface="Body Face"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#,
        );
        let master = MASTER.replace(
            r#"<a:defRPr sz="4400">"#,
            r#"<a:defRPr sz="4400"><a:latin typeface="+mj-lt"/>"#,
        ).replace(
            r#"<a:defRPr sz="3200"/>"#,
            r#"<a:defRPr sz="3200"><a:latin typeface="+mn-lt"/></a:defRPr>"#,
        );
        let inh = Inherited::read(LAYOUT, &master, &theme);
        let got = sp_texts(
            &slide(&(sp(r#"<p:ph type="title"/>"#, "<a:p><a:r><a:t>T</a:t></a:r></a:p>")
                + &sp(r#"<p:ph idx="2"/>"#, r#"<a:p><a:r><a:t>a</a:t></a:r><a:r><a:rPr><a:latin typeface="Own Face"/></a:rPr><a:t>b</a:t></a:r></a:p>"#))),
            &theme,
            &inh,
            SlideScale::default(),
        );
        assert_eq!(got[0].runs[0].style().font_family.as_deref(), Some("Heading Face"));
        assert_eq!(got[1].runs[0].style().font_family.as_deref(), Some("Body Face"));
        assert_eq!(got[1].runs[1].style().font_family.as_deref(), Some("Own Face"));
        // A reference the theme can't answer is no font, not "+mj-lt".
        assert_eq!(Theme::default().typeface("+mj-lt"), None);
        assert_eq!(Theme::default().typeface("+mn-ea"), None);
    }

    #[test]
    fn sizes_scale_onto_the_models_slide() {
        let theme = Theme::default();
        let inh = Inherited::read(LAYOUT, MASTER, &theme);
        let wide = SlideScale::from_emu(12_192_000.0, 6_858_000.0);
        let got = sp_texts(&slide(&sp(r#"<p:ph idx="2"/>"#, r#"<a:p><a:pPr><a:spcBef><a:spcPts val="1200"/></a:spcBef></a:pPr><a:r><a:t>a</a:t></a:r></a:p>"#)), &theme, &inh, wide);
        // 12 pt of space on a 13.33in slide is 9 pt on the model's: 12 units.
        assert_eq!(got[0].paras[0].space_before, Spacing::Units(12.0));
        // 342900 EMU on the wide slide is 0.375 * 0.75 in = 27 units.
        assert!((got[0].paras[0].margin_left - 27.0).abs() < 1e-9);
    }

    /// The slide-2 caption boxes of the overpayment dashboard (#1407), as
    /// `decks/small-caption-text` rebuilds them: small fractional type,
    /// tenth-of-a-point space before, three centred columns, a hanging
    /// bullet with no `a:buFont`.
    #[test]
    fn small_caption_boxes_keep_their_size_spacing_columns_insets_and_bullet() {
        let body = r#"<a:p><a:pPr marL="100556" indent="-93622"><a:spcBef><a:spcPts val="60"/></a:spcBef><a:buChar char="•"/></a:pPr><a:r><a:rPr sz="656"/><a:t>x</a:t></a:r></a:p>"#;
        let shape = sp("", body).replace(
            "<a:bodyPr/>",
            r#"<a:bodyPr lIns="49932" rIns="49932" tIns="24966" bIns="24966" numCol="3" anchor="ctr"/>"#,
        );
        let got = resolve(&shape);
        let t = &got[0];
        assert_eq!(t.columns.map(|c| c.count), Some(3));
        assert_eq!(t.anchor, Anchor::Middle);
        let i = t.insets.expect("stated insets differ from the defaults");
        let (x, y) = (49932.0 / 9525.0, 24966.0 / 9525.0);
        assert!(
            (i.left - x).abs() < 1e-9 && (i.right - x).abs() < 1e-9,
            "{i:?}"
        );
        assert!(
            (i.top - y).abs() < 1e-9 && (i.bottom - y).abs() < 1e-9,
            "{i:?}"
        );
        // 6.56 pt is 6.5 pt to the half point: not 6 and not 7.
        assert_eq!(t.runs[0].style().font_size_hp, Some(13));
        let p = &t.paras[0];
        // 0.6 pt at 96 dpi is 0.8 units, scaled as the 15 pt case is.
        assert!(
            matches!(p.space_before, Spacing::Units(u) if (u - 0.8).abs() < 1e-9),
            "{:?}",
            p.space_before
        );
        assert_eq!(p.bullet, Bullet::Char("•".into()));
        assert!(
            (p.margin_left - 100556.0 / 9525.0).abs() < 1e-9,
            "{}",
            p.margin_left
        );
        assert!((p.indent + 93622.0 / 9525.0).abs() < 1e-9, "{}", p.indent);

        // A zero left inset is kept, the rest at their defaults.
        let zero = sp("", "<a:p><a:r><a:t>t</a:t></a:r></a:p>")
            .replace("<a:bodyPr/>", r#"<a:bodyPr lIns="0"/>"#);
        let i = resolve(&zero)[0]
            .insets
            .expect("a zero inset is not the default");
        assert_eq!((i.left, i.top, i.right, i.bottom), (0.0, 4.8, 9.6, 4.8));
    }
}
