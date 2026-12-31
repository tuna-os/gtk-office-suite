// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::{Paragraph, Run};

fn para(text: &str, style: ParaStyle) -> Paragraph {
    Paragraph { style, runs: vec![Run::plain(text)] }
}

fn sample() -> Document {
    let named = |n: &str| ParaStyle { named_style: Some(n.into()), ..Default::default() };
    let mut d = Document::from_plain_text("");
    d.paragraphs = vec![
        para("Annual report", named("Title")),
        para("What we did", named("Subtitle")),
        para("Overview", ParaStyle { heading: Some(1), ..Default::default() }),
        para("Some text.", ParaStyle::default()),
        para("Said by someone", ParaStyle { block_quote: true, ..Default::default() }),
        para("An item", ParaStyle { list: ListKind::Bullet, ..Default::default() }),
        para("Spaced by hand", ParaStyle { space_after_pt: 30.0, ..Default::default() }),
    ];
    d
}

fn themed(doc: &Document, name: &str) -> Document {
    let mut d = doc.clone();
    let t = themes().iter().find(|t| t.name == name).unwrap();
    edit::apply_all(&mut d, &apply(doc, Some(t), &BaseFont::default())).unwrap();
    d
}

#[test]
fn applying_a_theme_is_undone_whole() {
    let plain = sample();
    for t in themes() {
        let mut d = plain.clone();
        let inverse = edit::apply_all(&mut d, &apply(&plain, Some(t), &BaseFont::default())).unwrap();
        assert_eq!(of(&d).map(|t| t.name), Some(t.name));
        assert_ne!(d, plain);
        assert!(apply(&d, Some(t), &BaseFont::default()).is_empty(), "{}: again changes nothing", t.name);
        edit::apply_all(&mut d, &inverse).unwrap();
        assert_eq!(d, plain, "{}", t.name);
    }
    assert!(of(&plain).is_none());
}

/// Whatever order themes are tried in, the last one is all that shows, and
/// none leaves the document as it was.
#[test]
fn a_theme_leaves_nothing_of_the_one_before() {
    let plain = sample();
    let mut d = plain.clone();
    for t in themes() {
        d = themed(&d, t.name);
        assert_eq!(d, themed(&plain, t.name), "{}", t.name);
        assert_eq!(d.paragraphs[6].style.space_after_pt, 30.0, "the author's spacing stays");
    }
    let off = apply(&d, None, &plain.base_font);
    edit::apply_all(&mut d, &off).unwrap();
    assert_eq!(d, plain);
}

#[test]
fn a_restyled_paragraph_is_dressed_for_what_it_becomes() {
    let d = themed(&sample(), "Lagoon");
    let body = &d.paragraphs[3];
    let at = edit::paragraph_start(&d, 3);
    let heading = ParaStyle { heading: Some(1), ..body.style.clone() };
    let ops = follow(&d, &[Op::SetParaStyle { at, style: heading }]).unwrap();
    let mut e = d.clone();
    edit::apply_all(&mut e, &ops).unwrap();
    assert_eq!(e.paragraphs[3].style, d.paragraphs[2].style, "a new heading is like the ones the theme dressed");
    // And back to body text.
    let back = ParaStyle { heading: None, ..e.paragraphs[3].style.clone() };
    let ops = follow(&e, &[Op::SetParaStyle { at, style: back }]).unwrap();
    edit::apply_all(&mut e, &ops).unwrap();
    assert_eq!(e, d);
    // A change that keeps the role is left alone, and so is any document
    // without a theme.
    let centred = ParaStyle { alignment: crate::Alignment::Center, ..body.style.clone() };
    assert_eq!(follow(&d, &[Op::SetParaStyle { at, style: centred }]), None);
    assert_eq!(follow(&sample(), &[Op::SetParaStyle { at, style: ParaStyle { heading: Some(1), ..Default::default() } }]), None);
}

#[test]
fn body_text_typed_after_a_heading_is_dressed_as_body_text() {
    let d = themed(&sample(), "Ember");
    let end = edit::paragraph_start(&d, 3) - 1;
    let next = |style| Op::Insert { at: end, content: vec![Paragraph::default(), Paragraph { style, runs: vec![] }] };
    let typed = next(ParaStyle { heading: None, ..d.paragraphs[2].style.clone() });
    let ops = follow(&d, &[typed]).unwrap();
    assert_eq!(ops, vec![next(d.paragraphs[3].style.clone())]);
}

/// A theme is not in any file format, yet a document reopens in it, Title
/// and spacing too, from either.
#[test]
fn a_theme_survives_both_formats() {
    let dir = tempfile::tempdir().unwrap();
    for t in themes() {
        let d = themed(&sample(), t.name);
        for ext in ["docx", "odt"] {
            let path = dir.path().join(format!("t.{ext}"));
            let path = path.to_str().unwrap();
            let read = |d: &Document| if ext == "docx" {
                crate::docx::write(d, path).unwrap();
                crate::docx::read(path).unwrap()
            } else {
                crate::odt::write(d, path).unwrap();
                crate::odt::read(path).unwrap()
            };
            let back = read(&d);
            assert_eq!(of(&back).map(|t| t.name), Some(t.name), "{ext}: {:?} {:?}", back.base_font, back.heading_styles);
            for (i, (a, b)) in d.paragraphs.iter().zip(&back.paragraphs).enumerate() {
                let what = format!("{} {ext}, paragraph {i}", t.name);
                assert_eq!((a.text(), role(&a.style)), (b.text(), role(&b.style)), "{what}");
                assert!((a.style.space_before_pt - b.style.space_before_pt).abs() < 0.03, "{what}: before");
                assert!((a.style.space_after_pt - b.style.space_after_pt).abs() < 0.03, "{what}: after");
                assert!((a.style.line_spacing - b.style.line_spacing).abs() < 0.005, "{what}: line spacing {}", b.style.line_spacing);
                let upper = |s: &ParaStyle| format!("{:?} {:?}", s.shading, s.borders).to_uppercase();
                assert_eq!(upper(&a.style), upper(&b.style), "{what}");
                assert!(!b.style.own_look || role(&b.style) == Role::Quote, "{what}");
                for r in &b.runs {
                    assert_eq!((r.style.bold, &r.style.color, r.style.font_size_hp), (false, &None, None), "{what}: the look is the theme's, not the text's");
                }
            }
            // So another theme takes it over cleanly.
            let next = themed(&back, if t.name == "Orchid" { "Lagoon" } else { "Orchid" });
            let twin = themed(&d, if t.name == "Orchid" { "Lagoon" } else { "Orchid" });
            assert_eq!(next.paragraphs[0].style.borders, twin.paragraphs[0].style.borders, "{ext}");
            assert_eq!(next.paragraphs[4].style.borders, twin.paragraphs[4].style.borders, "{ext}");
        }
    }
}

#[test]
fn a_title_is_laid_out_in_the_themes_look() {
    use crate::layout::LayoutOptions;
    let plain = LayoutOptions::default().for_document(&sample());
    assert!(plain.title_styles.is_empty());
    let d = themed(&sample(), "Midnight");
    let o = LayoutOptions::default().for_document(&d);
    assert_eq!(o.title_styles, title_styles(of(&d).unwrap()));
    assert_eq!(o.font_family, "Adwaita Sans");
}
