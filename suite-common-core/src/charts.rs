// SPDX-License-Identifier: GPL-3.0-or-later
//! What a chart is, shared by the apps that draw one (Tables on the grid,
//! Decks on a slide): its kind, and the value axis its values get. The
//! drawing is `suite_common::charts`. Moved from tables-core, which
//! re-exports both under their old names.

/// How a chart draws its series.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ChartKind {
    Bar,
    Line,
    Pie,
    Scatter,
    Area,
}

/// A value axis from 0 that holds `max`: `(top, step)` with the step
/// 1, 2 or 5 times a power of ten and 4 to 10 intervals, as spreadsheet
/// charts choose them (0..10 by 1 for a maximum of 9).
pub fn nice_axis(max: f64) -> (f64, f64) {
    if !max.is_finite() || max <= 0.0 {
        return (1.0, 0.2);
    }
    // The top is the first tick above `max` (headroom over the tallest
    // bar) that also clears it by a twentieth, as Excel and LibreOffice
    // scale an automatic axis: 99% is 0..120% by 20%, not 0..100% by 10%
    // with the tallest bar touching the top (the staffing questionnaire
    // deck's satisfaction bars, which drew nearly the plot's width).
    let exp = (max / 10.0).log10().floor();
    // A power of ten and a whole multiple of it, read off exactly: 1.2,
    // not the 1.2000000000000002 that six steps of 0.2 add up to.
    let of = |whole: f64| if exp < 0.0 { whole / 10f64.powf(-exp) } else { whole * 10f64.powf(exp) };
    let mag = of(1.0);
    let axis = |m: f64| {
        let step = of(m);
        let ticks = ((max / step).floor() + 1.0).max((max * 1.05 / step - 1e-9).ceil());
        (of(ticks * m), step, ticks)
    };
    [1.0, 2.0, 5.0, 10.0, 20.0, 50.0]
        .into_iter()
        .map(axis)
        .find(|&(_, _, ticks)| ticks <= 10.0)
        .map_or_else(|| (axis(100.0).0, 100.0 * mag), |(top, step, _)| (top, step))
}
