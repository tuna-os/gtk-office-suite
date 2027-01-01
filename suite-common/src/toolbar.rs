//! The formatting toolbar every app's window has (docs/GNOME-GUIDELINES.md §1).

use crate::{actions, apply_touch_target, i18n};
use gtk4::prelude::*;
use gtk4::{self as gtk, gio};
use std::cell::Cell;

/// One toolbar item. Buttons name a symbolic icon, a tooltip and a fully
/// qualified action (`"app.bold"`) and activate that GioAction, so every
/// toolbar capability is automatically keyboard-reachable, palette-listable,
/// and collapsible into a real menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarItem {
    /// Does something when pressed.
    Button(&'static str, &'static str, &'static str),
    /// Shows whether its action is on: the action's boolean state.
    Toggle(&'static str, &'static str, &'static str),
    /// A line between two groups of buttons.
    Separator,
}

/// A responsive toolbar with a primary (always-visible) section and an
/// extended section that collapses into a "More" menu on narrow windows.
///
/// Layout:
///   [ Bold | Italic | Underline ]  [ Strikethrough | ... | More▾ ]
///    ← always visible →              ← collapses on narrow →
pub struct SuiteToolbar {
    pub container: gtk::Box,
    pub extended_box: gtk::Box,
    pub more_button: gtk::MenuButton,
    collapse_callback: Option<Box<dyn Fn(bool)>>,
    expanded: Cell<bool>,
}

/// Menu label for an action: registry label if present, else the tooltip
/// with any trailing accelerator hint ("Bold (<Control>b)") stripped.
fn menu_label(action: &str, tooltip: &str) -> String {
    actions::label_for(action)
        .unwrap_or_else(|| tooltip.split(" (").next().unwrap_or(tooltip).to_string())
}

/// A vertical line between two groups of toolbar buttons.
pub fn toolbar_separator() -> gtk::Separator {
    let line = gtk::Separator::new(gtk::Orientation::Vertical);
    line.set_margin_start(6);
    line.set_margin_end(6);
    line.set_margin_top(8);
    line.set_margin_bottom(8);
    line
}

/// The widget for one toolbar item: an icon named by its tooltip.
fn toolbar_widget(item: &ToolbarItem) -> gtk::Widget {
    let (b, icon, tooltip, action) = match *item {
        ToolbarItem::Separator => return toolbar_separator().upcast(),
        ToolbarItem::Button(icon, tooltip, action) => (gtk::Button::new(), icon, tooltip, action),
        ToolbarItem::Toggle(icon, tooltip, action) => (gtk::ToggleButton::new().upcast(), icon, tooltip, action),
    };
    b.set_icon_name(icon);
    b.add_css_class("flat");
    b.set_tooltip_text(Some(tooltip));
    b.set_action_name(Some(action));
    apply_touch_target(&b);
    b.upcast()
}

impl SuiteToolbar {
    /// Build a responsive toolbar from action-named items.
    pub fn new(primary: Vec<ToolbarItem>, extended: Vec<ToolbarItem>) -> Self {
        // libadwaita's toolbar style pads the bar on every side and flattens
        // its buttons. Without it the buttons sat flush against the header
        // bar above and the page below, with only side margins.
        let container = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        container.add_css_class("toolbar");

        if primary.is_empty() && extended.is_empty() {
            container.set_visible(false);
        }

        // Flat buttons in groups, a line between groups. They were `linked`,
        // which gives every button a filled background: one grey slab across
        // the window, where GNOME's toolbars are flat.
        let group = |items: &[ToolbarItem]| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            for item in items {
                row.append(&toolbar_widget(item));
            }
            row
        };

        // ---- Primary section (always visible) ----
        container.append(&group(&primary));

        // ---- Extended section + More button ----
        let extended_box = group(&extended);
        if !primary.is_empty() && !extended.is_empty() {
            // The bar's own spacing is the gap before it.
            let line = toolbar_separator();
            line.set_margin_start(0);
            extended_box.prepend(&line);
        }
        // The same actions in the overflow menu, shown when collapsed, in
        // the same groups.
        let more_menu = gio::Menu::new();
        for items in extended.split(|item| *item == ToolbarItem::Separator) {
            let section = gio::Menu::new();
            for item in items {
                if let ToolbarItem::Button(_, tooltip, action) | ToolbarItem::Toggle(_, tooltip, action) = item {
                    section.append(Some(&menu_label(action, tooltip)), Some(action));
                }
            }
            more_menu.append_section(None, &section);
        }

        let more_button = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(i18n("More"))
            .menu_model(&more_menu)
            .build();

        container.append(&extended_box);
        container.append(&more_button);

        let toolbar = SuiteToolbar {
            container,
            extended_box,
            more_button,
            collapse_callback: None,
            expanded: Cell::new(true),
        };

        toolbar.set_narrow(false);
        toolbar
    }

    /// Switch between wide and narrow layout.
    pub fn set_narrow(&self, narrow: bool) {
        self.extended_box.set_visible(!narrow);
        self.more_button.set_visible(narrow);
        if let Some(ref cb) = self.collapse_callback {
            cb(narrow);
        }
        self.expanded.set(!narrow);
    }

    /// Set a callback invoked when the toolbar collapses/expands.
    pub fn on_collapse_changed<F: Fn(bool) + 'static>(&mut self, f: F) {
        self.collapse_callback = Some(Box::new(f));
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_items_are_flat_and_toggles_follow_their_action() {
        crate::gtk_test::run(|| {
            let action = gio::SimpleAction::new_stateful("bold", None, &true.to_variant());
            let group = gio::SimpleActionGroup::new();
            group.add_action(&action);
            let b = toolbar_widget(&ToolbarItem::Toggle("format-text-bold-symbolic", "Bold", "app.bold"));
            b.insert_action_group("app", Some(&group));
            assert!(b.has_css_class("flat"));
            let b = b.downcast::<gtk::ToggleButton>().unwrap();
            assert!(b.is_active());
            action.set_state(&false.to_variant());
            assert!(!b.is_active());
        });
    }
}
