//! template_chooser.rs — New From Template: the built-in themes, each
//! previewed by the canvas's own renderer.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The suite's theme chooser (`suite_common::theme_chooser`). Each tile is
//! the theme's title slide drawn by `canvas::draw_slide` (through
//! `sidebar::render_thumbnail`) from the deck `decks_core::templates::deck`
//! builds, so what the tile shows is what Create opens.

use decks_core::templates::{deck, templates};
use gtk4 as gtk;
use gtk4::prelude::*;
use suite_common::theme_chooser::{Choice, Chooser, PREVIEW_W};

const PREVIEW_H: i32 = 126;

/// A theme's title slide.
fn preview(index: usize, name: &str) -> Option<gtk::Widget> {
    let (slides, masters) = deck(index)?;
    let preview = crate::sidebar::render_thumbnail(&slides, &masters, 0, PREVIEW_W, PREVIEW_H, Some(crate::canvas::Chrome::Preview))?;
    preview.set_can_shrink(false);
    preview.set_alternative_text(Some(name));
    Some(preview.upcast())
}

/// Show the chooser over `parent`. Create calls `choose` with the chosen
/// template's index; Cancel (or Escape) chooses nothing.
pub fn present(parent: &impl IsA<gtk::Widget>, choose: impl Fn(usize) + 'static) {
    let choices = templates()
        .iter()
        .enumerate()
        .map(|(i, t)| Choice { name: t.name.to_string(), description: t.description.to_string(), preview: preview(i, t.name) })
        .collect();
    let chooser = Chooser {
        title: &suite_common::i18n("Choose a Theme"),
        action: &suite_common::i18n("_Create"),
        choices,
        selected: 0,
        settings: None,
    };
    chooser.present(parent, choose);
}
