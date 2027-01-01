// odp_impress_deck.rs: a deck made in Impress says next to nothing on its
// slides. What its text looks like, what its shapes hold and what lies
// behind them come from styles, most of them the master's.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::Write;

use decks_core::engine::shape::ShapeKind;
use decks_core::engine::text_body::{Anchor, Bullet, ParaAlign};
use decks_core::engine::{MasterSlide, Slide, SlideObject};
use decks_core::layouts::{background_paint, Placeholder};
use decks_core::Deck;
use suite_common_core::document::{Run, RunStyle, VertAlign};

const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0""#;

/// The chunks of a 2 x 1 PNG of 72 pixels to the inch, checksums left
/// blank: nothing here decodes it.
fn png() -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let chunks: [(&[u8], &[u8]); 4] = [
        (b"IHDR", &[0, 0, 0, 2, 0, 0, 0, 1, 8, 2, 0, 0, 0]),
        // 2835 pixels a metre.
        (b"pHYs", &[0, 0, 11, 19, 0, 0, 11, 19, 1]),
        (b"IDAT", &[]),
        (b"IEND", &[]),
    ];
    for (name, data) in chunks {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(name);
        out.extend(data);
        out.extend([0; 4]);
    }
    out
}

/// Reads a deck of these styles and slides, on a page of 960 x 540 pt to
/// within a hundredth.
fn deck(named: &str, master_auto: &str, master: &str, auto: &str, pages: &str) -> Deck {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("in.odp");
    let styles = format!(
        r#"<office:document-styles {NS}><office:styles>{named}</office:styles><office:automatic-styles>{master_auto}<style:page-layout style:name="PM1"><style:page-layout-properties fo:page-width="33.867cm" fo:page-height="19.05cm"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="Default" style:page-layout-name="PM1" draw:style-name="Mdp1">{master}</style:master-page></office:master-styles></office:document-styles>"#
    );
    let content = format!(
        r#"<office:document-content {NS}><office:font-face-decls><style:font-face style:name="Carlito1" svg:font-family="Carlito"/></office:font-face-decls><office:automatic-styles>{auto}</office:automatic-styles><office:body><office:presentation>{pages}</office:presentation></office:body></office:document-content>"#
    );
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    let parts = [("styles.xml", styles.into_bytes()), ("content.xml", content.into_bytes()), ("Pictures/blue.png", png())];
    for (name, body) in parts {
        zip.start_file(name, options).unwrap();
        zip.write_all(&body).unwrap();
    }
    zip.finish().unwrap();
    decks_core::odp::read(path.to_str().unwrap()).unwrap()
}

/// `deck` saved by Decks and opened again.
fn reopened(deck: &Deck) -> Deck {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.odp");
    decks_core::odp::write(deck, path.to_str().unwrap()).unwrap();
    decks_core::odp::read(path.to_str().unwrap()).unwrap()
}

fn page(style: &str, body: &str) -> String {
    format!(r#"<draw:page draw:style-name="{style}" draw:master-page-name="Default">{body}</draw:page>"#)
}

const AT: &str = r#"svg:x="100pt" svg:y="50pt" svg:width="400pt" svg:height="200pt""#;

fn style(name: &str, family: &str, parent: &str, props: &str) -> String {
    let parent = if parent.is_empty() { String::new() } else { format!(r#" style:parent-style-name="{parent}""#) };
    format!(r#"<style:style style:name="{name}" style:family="{family}"{parent}>{props}</style:style>"#)
}

fn text_box(o: &SlideObject) -> (&str, &[Run], &decks_core::engine::TextBody) {
    let SlideObject::TextBox { text, runs, body, .. } = o else { panic!("{o:?}") };
    assert_eq!(runs.iter().map(|r| r.text.as_str()).collect::<String>(), *text, "the runs are the text");
    (text, runs, body)
}

/// The first run of `text`.
fn look<'a>(o: &'a SlideObject, text: &str) -> &'a RunStyle {
    &text_box(o).1.iter().find(|r| r.text.trim_end() == text).unwrap_or_else(|| panic!("no {text:?} in {o:?}")).style
}

/// A title and an outline: `Default-title`, and one style a level.
fn placeholders() -> Deck {
    let level = |n: u8, before: u8| {
        format!(r#"<text:list-level-style-bullet text:level="{n}" text:bullet-char="●"><style:list-level-properties text:space-before="{before}pt" text:min-label-width="20pt"/><style:text-properties fo:font-size="45%"/></text:list-level-style-bullet>"#)
    };
    let named = [
        r#"<style:default-style style:family="graphic"><style:text-properties style:font-name="Liberation Serif" fo:font-size="24pt"/></style:default-style>"#.to_string(),
        style("Default-title", "presentation", "", r##"<style:graphic-properties draw:fill="none" draw:stroke="none" draw:textarea-vertical-align="middle"/><style:paragraph-properties fo:text-align="center"/><style:text-properties fo:font-size="44pt" fo:font-family="Carlito" fo:color="#112233"/>"##),
        style("Default-outline1", "presentation", "", r#"<style:graphic-properties draw:fill="none" draw:stroke="none" style:shrink-to-fit="true"/><style:paragraph-properties fo:margin-top="10pt"/><style:text-properties fo:font-size="32pt" fo:font-weight="bold"/>"#),
        style("Default-outline2", "presentation", "Default-outline1", r#"<style:paragraph-properties fo:margin-top="8pt"/><style:text-properties fo:font-size="28pt"/>"#),
    ]
    .concat();
    let auto = [
        style("pr1", "presentation", "Default-title", r#"<style:graphic-properties fo:min-height="1cm"/>"#),
        style("pr2", "presentation", "Default-outline1", ""),
        style("T1", "text", "", r#"<style:text-properties fo:font-weight="normal"/>"#),
        format!(r#"<text:list-style style:name="L2">{}{}</text:list-style>"#, level(1, 10), level(2, 40)),
    ]
    .concat();
    let body = format!(
        r#"<draw:frame presentation:style-name="pr1" presentation:class="title" {AT}><draw:text-box><text:p>The title</text:p></draw:text-box></draw:frame><draw:frame presentation:style-name="pr2" presentation:class="outline" {AT}><draw:text-box><text:list text:style-name="L2"><text:list-item><text:p>First</text:p><text:list><text:list-item><text:p>Second <text:span text:style-name="T1">light</text:span></text:p></text:list-item></text:list></text:list-item></text:list></draw:text-box></draw:frame>"#
    );
    deck(&named, "", "", &auto, &page("dp1", &body))
}

#[test]
fn a_placeholder_takes_its_look_from_the_masters_styles() {
    let deck = placeholders();
    for deck in [&deck, &reopened(&deck)] {
        let [title, outline] = deck.slides[0].objects.as_slice() else { panic!("{:?}", deck.slides[0].objects) };
        let run = look(title, "The title");
        // 44 pt on a page of 960 pt is 33 on the model's of 720.
        assert_eq!((run.size_pt(), run.font_family.as_deref(), run.color.as_deref()), (Some(33.0), Some("Carlito"), Some("112233")));
        let body = text_box(title).2;
        assert_eq!((body.para(0).align, body.anchor, body.placeholder), (ParaAlign::Center, Anchor::Middle, Some(Placeholder::Title)));

        let (first, second) = (look(outline, "First"), look(outline, "Second"));
        assert_eq!((first.size_pt(), second.size_pt()), (Some(24.0), Some(21.0)), "each level its own style");
        assert!(first.bold && second.bold && !look(outline, "light").bold);
        let body = text_box(outline).2;
        assert!(body.autofit.is_some(), "it shrinks its text");
        assert_eq!((body.para(1).level, body.para(1).bullet.clone()), (1, Bullet::Char("●".into())));
        assert_eq!((body.para(0).margin_left.round(), body.para(1).margin_left.round(), body.para(1).indent.round()), (30.0, 60.0, -20.0));
        assert!(body.para(0).font_line, "lines as tall as the font, Impress's own way");
    }
}

/// Shapes that hold text, a painted text box and every kind of line.
#[test]
fn shapes_keep_their_text_and_lines_are_drawn() {
    let auto = [
        style("gr1", "graphic", "standard", r#"<style:graphic-properties draw:textarea-vertical-align="middle" draw:textarea-horizontal-align="center" fo:padding="10pt"/>"#),
        style("gr2", "graphic", "", r##"<style:graphic-properties draw:fill="solid" draw:fill-color="#ffe08a" draw:stroke="none"/>"##),
        style("gr3", "graphic", "", ""),
        style("P9", "paragraph", "", r#"<style:paragraph-properties fo:text-align="end" style:font-independent-line-spacing="true"/>"#),
    ]
    .concat();
    let named = style("standard", "graphic", "", r##"<style:graphic-properties draw:fill="solid" draw:fill-color="#729fcf" draw:stroke="solid" svg:stroke-width="0cm" svg:stroke-color="#3465a4"/>"##);
    let body = format!(
        r#"<draw:rect draw:style-name="gr1" {AT}><text:p>In a box</text:p></draw:rect>
        <draw:ellipse draw:style-name="gr1" draw:text-style-name="P9" {AT}><text:p>In an ellipse</text:p></draw:ellipse>
        <draw:rect draw:style-name="gr1" {AT}><text:p/></draw:rect>
        <draw:frame draw:style-name="gr2" {AT}><draw:text-box><text:p>Filled</text:p></draw:text-box></draw:frame>
        <draw:frame draw:style-name="gr3" {AT}><draw:text-box><text:p>Bare</text:p></draw:text-box></draw:frame>
        <draw:line draw:style-name="gr1" svg:x1="10pt" svg:y1="20pt" svg:x2="110pt" svg:y2="70pt"><text:p/></draw:line>
        <draw:connector draw:style-name="gr1" svg:x1="0cm" svg:y1="0cm" svg:x2="2cm" svg:y2="1cm" svg:d="M0 0h1000v1000h1000"/>
        <draw:polygon draw:style-name="gr1" {AT} svg:viewBox="0 0 100 50" draw:points="0,50 50,0 100,50"/>"#
    );
    let deck = deck(&named, "", "", &auto, &page("dp1", &body));
    for deck in [&deck, &reopened(&deck)] {
        let o = &deck.slides[0].objects;
        assert_eq!(o.len(), 8, "{o:#?}");
        let (text, _, body) = text_box(&o[0]);
        assert_eq!((text, body.anchor, body.para(0).align), ("In a box", Anchor::Middle, ParaAlign::Center));
        assert_eq!(body.insets.map(|i| (i.left.round(), i.bottom.round())), Some((10.0, 10.0)));
        let frame = body.frame.as_ref().expect("the box itself");
        assert_eq!(frame.kind, ShapeKind::Rect);
        assert_eq!(frame.style.fill.map(|c| c.to_hex()).as_deref(), Some("729FCF"));
        assert!(frame.style.stroke.is_some_and(|s| s.width > 0.0), "a hairline is still a line");
        // Of the shape's own paragraph style, the line spacing alone.
        let ellipse = text_box(&o[1]).2.para(0);
        assert_eq!((ellipse.align, ellipse.font_line, body.para(0).font_line), (ParaAlign::Center, false, true));
        assert_eq!(text_box(&o[1]).2.frame.as_ref().map(|f| &f.kind), Some(&ShapeKind::Ellipse));
        assert!(matches!(&o[2], SlideObject::Shape { kind: ShapeKind::Rect, .. }));
        assert!(text_box(&o[3]).2.frame.as_ref().is_some_and(|f| f.style.fill.is_some()));
        assert!(text_box(&o[4]).2.frame.is_none());
        let SlideObject::Shape { kind: ShapeKind::Other(line), x, y, w, h, style, .. } = &o[5] else { panic!("{:?}", o[5]) };
        assert_eq!((line.as_str(), [*x, *y, *w, *h].map(f64::round), style.fill), ("line", [10.0, 20.0, 100.0, 50.0], None));
        for (o, fills) in [(&o[6], false), (&o[7], true)] {
            let SlideObject::Shape { kind: ShapeKind::Freeform(paths), style, .. } = o else { panic!("{o:?}") };
            assert_eq!((paths[0].fill, style.fill.is_some()), (fills, fills));
        }
    }
}

/// What a run can say, tabs and spaces, and a blank line at the top.
#[test]
fn a_runs_whole_look_and_its_spaces_survive_a_save() {
    let auto = [
        style("gr1", "graphic", "", ""),
        style("T1", "text", "", r##"<style:text-properties style:font-name="Carlito1" fo:background-color="#ffff00" fo:text-transform="uppercase" fo:letter-spacing="2pt" style:text-position="super 58%"/>"##),
        style("T2", "text", "", r#"<style:text-properties fo:font-variant="small-caps" style:text-position="-33% 58%" style:text-line-through-style="solid"/>"#),
    ]
    .concat();
    let body = format!(
        r#"<draw:frame draw:style-name="gr1" {AT}><draw:text-box><text:p/><text:p><text:span text:style-name="T1">loud</text:span><text:tab/>a<text:s text:c="3"/>b<text:span text:style-name="T2">low</text:span></text:p></draw:text-box></draw:frame>"#
    );
    let deck = deck("", "", "", &auto, &page("dp1", &body));
    for deck in [&deck, &reopened(&deck)] {
        let o = &deck.slides[0].objects[0];
        assert_eq!(text_box(o).0, "\nloud\ta   blow");
        assert_eq!(text_box(o).2.paras.len(), 2);
        let loud = look(o, "loud");
        assert!(loud.highlight && loud.caps && !loud.small_caps);
        // LibreOffice numbers a face it declares twice.
        assert_eq!(loud.font_family.as_deref(), Some("Carlito"));
        assert_eq!((loud.highlight_color.as_deref(), loud.vert_align, loud.letter_spacing_cpt), (Some("ffff00"), Some(VertAlign::Superscript), Some(150)));
        let low = look(o, "low");
        assert!(low.small_caps && low.strikethrough && !low.highlight);
        assert_eq!(low.vert_align, Some(VertAlign::Subscript));
    }
}

fn paint(deck: &Deck, i: usize) -> (String, bool, Option<decks_core::engine::BackgroundPicture>) {
    let s: &Slide = &deck.slides[i];
    let master: Option<&MasterSlide> = deck.master_of(s);
    let (gradient, picture) = background_paint(s, master);
    (s.background.clone(), gradient.is_some(), picture.cloned())
}

/// Slides over a master filled with a gradient: one inheriting it, one with
/// a colour, one with a tiled picture seen through, one that hides it and
/// the master's objects.
#[test]
fn backgrounds_are_the_masters_until_a_slide_states_its_own() {
    let named = r##"<draw:gradient draw:name="G1" draw:style="axial" draw:start-color="#ff0000" draw:end-color="#0000ff" draw:angle="0deg"/><draw:fill-image draw:name="I1" xlink:href="Pictures/blue.png"/>"##;
    let dp = |name: &str, props: &str| style(name, "drawing-page", "", &format!("<style:drawing-page-properties {props}/>"));
    let master_auto = dp("Mdp1", r#"draw:fill="gradient" draw:fill-gradient-name="G1""#);
    let auto = [
        dp("dp1", r#"presentation:background-visible="true""#),
        dp("dp2", r##"draw:fill="solid" draw:fill-color="#00FF00""##),
        dp("dp3", r#"draw:fill="bitmap" draw:fill-image-name="I1" style:repeat="repeat" draw:fill-image-width="96pt" draw:fill-image-height="25%" draw:fill-image-ref-point="top-left" draw:opacity="46%""#),
        dp("dp4", r#"presentation:background-visible="false" presentation:background-objects-visible="false""#),
    ]
    .concat();
    let pages: String = ["dp1", "dp2", "dp3", "dp4"].map(|n| page(n, "")).concat();
    let deck = deck(named, &master_auto, &format!("<draw:rect {AT}/>"), &auto, &pages);
    for deck in [&deck, &reopened(&deck)] {
        let g = deck.masters[0].background_paint.gradient.as_ref().expect("the master's gradient");
        let stops: Vec<(f64, String)> = g.stops.iter().map(|s| (s.pos, s.color.to_hex())).collect();
        assert_eq!(stops, [(0.0, "0000FF".into()), (0.5, "FF0000".into()), (1.0, "0000FF".into())], "from the middle out");
        assert_eq!(paint(deck, 0), (String::new(), true, None));
        assert_eq!(paint(deck, 1), ("#00ff00".into(), false, None));
        let (color, gradient, picture) = paint(deck, 2);
        let picture = picture.expect("the tiled picture");
        assert_eq!((color.as_str(), gradient, picture.alpha), ("#ffffff", false, Some(0.46)));
        assert_eq!(picture.tile.map(|t| (t.x, t.y, t.w.round(), t.h.round())), Some((0.0, 0.0, 96.0, 135.0)));
        assert_eq!(paint(deck, 3), ("#ffffff".into(), false, None));
        let hides: Vec<bool> = deck.slides.iter().map(|s| s.fields.hide_master_objects).collect();
        assert_eq!(hides, [false, false, false, true]);
    }
}

/// A crop is lengths of the picture at the size its own density gives it:
/// here 2 pt by 1.
#[test]
fn a_crop_is_measured_at_the_pictures_own_density() {
    let auto = style("gr1", "graphic", "", r#"<style:graphic-properties fo:clip="rect(0pt, 1pt, 0.25pt, 0pt)"/>"#);
    let body = format!(r#"<draw:frame draw:style-name="gr1" {AT}><draw:image xlink:href="./Pictures/blue.png"/></draw:frame>"#);
    let deck = deck("", "", "", &auto, &page("dp1", &body));
    for deck in [&deck, &reopened(&deck)] {
        let SlideObject::Image { crop, .. } = &deck.slides[0].objects[0] else { panic!("{:?}", deck.slides[0].objects) };
        assert!((crop.right - 0.5).abs() < 1e-3 && (crop.bottom - 0.25).abs() < 1e-3, "{crop:?}");
        assert_eq!((crop.left, crop.top), (0.0, 0.0));
    }
}
