//! theme_chooser.rs — the suite's theme chooser: a grid of previews, one
//! chosen at a time. Decks chooses a new deck's theme in it, Letters the
//! open document's and Tables a table's style.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! docs/DESIGN-UI.md, "Templates that look finished" (Keynote's theme
//! chooser): an action dialog whose tiles are a group of toggle buttons, a
//! choice among a few, reachable by keyboard and by assistive technology.
//! Each app draws its own previews with its own renderer, so what a tile
//! shows is what choosing it does.

use std::rc::Rc;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

/// The width every preview is drawn at.
pub const PREVIEW_W: i32 = 224;

/// One theme on offer.
pub struct Choice {
    pub name: String,
    pub description: String,
    pub preview: Option<gtk::Widget>,
}

/// A chooser: its title, its button (a verb, with a mnemonic), the themes,
/// the one chosen at first, and settings shown under them, if any.
pub struct Chooser<'a> {
    pub title: &'a str,
    pub action: &'a str,
    pub choices: Vec<Choice>,
    pub selected: usize,
    pub settings: Option<&'a gtk::Widget>,
}

/// A preview of `height`, drawn by `draw` at any size, for apps whose
/// previews are Cairo drawings.
pub fn drawn_preview(height: i32, draw: impl Fn(&gtk::cairo::Context, i32, i32) + 'static) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(PREVIEW_W).content_height(height).build();
    area.set_draw_func(move |_, cr, w, h| draw(cr, w, h));
    area
}

/// A theme's tile: its preview over its name.
fn tile(choice: &Choice) -> gtk::ToggleButton {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
    if let Some(preview) = &choice.preview {
        preview.add_css_class("card");
        preview.set_halign(gtk::Align::Center);
        preview.set_overflow(gtk::Overflow::Hidden);
        body.append(preview);
    }
    body.append(&gtk::Label::new(Some(&choice.name)));
    let button = gtk::ToggleButton::builder().child(&body).tooltip_text(&choice.description).build();
    button.add_css_class("flat");
    button.update_property(&[gtk::accessible::Property::Label(&choice.name), gtk::accessible::Property::Description(&choice.description)]);
    button
}

impl Chooser<'_> {
    /// Show the chooser over `parent`. Its button calls `choose` with the
    /// chosen theme's index; Cancel (or Escape) chooses nothing.
    pub fn present(self, parent: &impl IsA<gtk::Widget>, choose: impl Fn(usize) + 'static) -> adw::Dialog {
        let grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .row_spacing(18)
            .column_spacing(18)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .valign(gtk::Align::Start)
            .build();
        let mut tiles: Vec<gtk::ToggleButton> = Vec::new();
        for choice in &self.choices {
            let button = tile(choice);
            if let Some(first) = tiles.first() {
                button.set_group(Some(first));
            }
            grid.append(&button);
            tiles.push(button);
        }
        let selected = self.selected.min(tiles.len().saturating_sub(1));
        if let Some(button) = tiles.get(selected) {
            button.set_active(true);
        }
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(560)
            .vexpand(true)
            .child(&grid)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&scrolled);
        if let Some(settings) = self.settings {
            content.append(settings);
        }
        let crate::dialogs::ActionDialog { dialog, action } = crate::dialogs::action_dialog(self.title, self.action, 860, &content);
        let first = tiles.get(selected).cloned();
        {
            let dialog = dialog.clone();
            let tiles = Rc::new(tiles);
            action.connect_clicked(move |_| {
                let chosen = tiles.iter().position(|t| t.is_active()).unwrap_or(0);
                dialog.close();
                choose(chosen);
            });
        }
        dialog.present(Some(parent));
        if let Some(tile) = first {
            tile.grab_focus();
        }
        dialog
    }
}
