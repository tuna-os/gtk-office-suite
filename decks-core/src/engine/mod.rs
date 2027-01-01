#![allow(deprecated)] // quick_xml 0.38 API surface used by the pptx reader/writer

//! engine — pptx deck read/write and the deck presentation data model.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Split by concern (issue #247):
//! - `model.rs` — [`Deck`], [`Slide`], [`MasterSlide`], [`SlideObject`]
//! - `parse.rs` — [`read_pptx`], [`parse_master_shapes`], xml helpers
//!   - `parse/geometry.rs` — slide-space and group coordinate helpers
//!   - `parse/layout.rs` — layout and theme relationship parsing
//!   - `parse/master.rs` — master decoration parsing
//!   - `parse/pictures.rs` — image relationship and extraction helpers
//!   - `parse/transitions.rs` — slide transition parsing
//! - `write.rs` — [`write_pptx`], [`write_pptx_bytes`], shape writers
//! - `notes.rs` — speaker-notes XML + text extraction
//! - `placeholders.rs` — layout/master geometry a slide placeholder inherits
//! - `shape.rs` — preset shapes: geometry kind, fill and outline
//! - `table.rs` — tables: grid, cells and the default table style
//! - `line_breaks.rs` — where Impress breaks lines and Pango would not
//! - `text_body.rs` — paragraph styles, anchor and insets of a text box
//! - `text_xml.rs` — the pptx text styles a paragraph inherits
//! - `theme.rs` — deck themes and colour references (DCK-006)
//! - `resolver.rs` — the one object → layout → master → theme → fallback
//!   precedence resolver (DCK-006)

mod diagram;
pub mod line_breaks;
mod model;
mod notes;
mod parse;
mod placeholders;
pub mod freeform;
pub mod shape;
pub mod symbol_font;
pub mod table;
pub mod resolver;
pub mod theme;
pub mod chart;
mod shape_xml;
pub mod text_body;
mod text_xml;
mod timing;
mod write;

pub use model::{BackgroundPaint, BackgroundPicture, Crop, Deck, FillRect, MasterSlide, PictureTile, SkippedSlide, Slide, SlideObject, Transition, LINE_BREAK, MODEL_UNITS_PER_INCH, shown_slides, slide_page_size_pt};
pub use text_body::{fit_like_impress, shrink_font_to_fit, Anchor, Autofit, Bullet, Columns, Insets, MarkerSize, MarkerStyle, ParaAlign, ParaGeometry, ParaStyle, Spacing, TabAlign, TabStop, TextBody, Turn};
// `SlideObject::TextBox` carries `Vec<Run>`, so `Run`/`RunStyle` are already
// part of this crate's public surface; re-exported so a consumer can name
// the type it is handed without depending on letters-core directly.
pub use suite_common_core::document::{LinkPaint, Run, RunStyle, VertAlign};
pub use parse::{parse_master_shapes, parse_master_shapes_scaled, parse_slide_size, read_pptx, SlideScale};
pub use resolver::PrecedenceResolver;
pub use write::{write_pptx, write_pptx_bytes};

// odp.rs and the shape parsers share these quick_xml helpers.
pub(crate) use parse::{resolve_general_ref, unescape_text};

/// A number as a file writes it, for a field the model keeps as `f64`.
///
/// `None` for `inf`, `NaN` and anything past 1e15. Cairo refuses a
/// transform by `inf` or `NaN`; every later call on that context is then
/// an error, and the canvas unwraps those. The bound keeps the sums and
/// products of what is left finite. No unit read here comes near it: the
/// widest, an EMU coordinate, stops at about 2.7e13.
pub(crate) fn file_number(v: &str) -> Option<f64> {
    v.parse::<f64>().ok().filter(|n| n.abs() <= 1e15)
}
