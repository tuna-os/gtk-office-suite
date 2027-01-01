// SPDX-License-Identifier: GPL-3.0-or-later
//
// Grid scrolling with the wheel and the touchpad. The grid draws itself and
// is not in a `ScrolledWindow`, so nothing else turns these into scrolling.

use super::*;

/// Scroll the grid by wheel notches or touchpad pixels; Shift turns a wheel
/// sideways, as in GTK's own scrolling.
pub(super) fn connect(core: &Core, grid: &Grid) {
    let state = core.state.clone();
    let (h, v) = (grid.h_adj.clone(), grid.v_adj.clone());
    let wheel = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    wheel.connect_scroll(move |wheel, mut dx, mut dy| {
        let mods = wheel.current_event_state();
        if mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        if mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK) {
            (dx, dy) = (dy, dx);
        }
        let Some(area) = wheel.widget() else { return glib::Propagation::Proceed };
        let view = (area.width() as f64, area.height() as f64);
        let end = tables_core::sheet::max_scroll(view, &state.borrow().sheet());
        let notches = wheel.unit() == gtk4::gdk::ScrollUnit::Wheel;
        for (adj, delta, size, end) in [(&h, dx, view.0, end.0), (&v, dy, view.1, end.1)] {
            if delta == 0.0 {
                continue;
            }
            // A notch is GtkScrolledWindow's: two thirds of the view, as a power.
            let step = if notches { size.powf(2.0 / 3.0) } else { 1.0 };
            // A view already past the end (a far cell opened there) isn't pulled back.
            let value = (adj.value() + delta * step).clamp(0.0, end.max(adj.value()));
            // The scroll range starts as a guess; scrolling past it widens it.
            if value > adj.upper() - adj.page_size() {
                adj.set_upper(value + adj.page_size());
            }
            adj.set_value(value);
        }
        glib::Propagation::Stop
    });
    grid.drawing_area.add_controller(wheel);
}
