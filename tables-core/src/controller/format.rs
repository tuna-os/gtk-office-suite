// SPDX-License-Identifier: GPL-3.0-or-later
//! Formatting the selection: the commands behind the Format inspector
//! (docs/DESIGN-UI.md, "The Format inspector"). Each is one undoable step
//! over the whole selection, merged blocks included, and a change that
//! changes nothing records no step.

use crate::sheet::{BorderStyle, CellBorder, SheetModel};
use crate::style::CellStyle;
use crate::table_style::{self, TableParts};
use suite_common_core::themes::SuiteTheme;

use super::core::WorkbookController;
use super::ops::Op;

/// Which edges of the selection a border command draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderPreset {
    /// Remove every border inside and around the selection.
    None,
    /// Every edge of every cell.
    All,
    /// Only the selection's outer edge.
    Outline,
}

impl WorkbookController {
    /// The active cell's style: what the inspector shows.
    pub fn active_style(&self) -> (CellStyle, CellBorder) {
        let state = self.state.borrow();
        let sheet = state.sheet();
        let (r, c) = (sheet.selected_row, sheet.selected_col);
        (sheet.styles[r][c].clone(), sheet.borders[r][c].clone())
    }

    /// The active sheet's default font, `(family, points)`: what a cell
    /// with no font of its own is drawn in.
    pub fn default_font(&self) -> (String, f64) {
        let state = self.state.borrow();
        let sheet = state.sheet();
        (sheet.default_font_family.clone(), sheet.default_font_size)
    }

    /// Apply `change` to the style of every selected cell, as one undo step
    /// named `description`.
    pub fn format_selection(&mut self, description: &'static str, change: impl Fn(&mut CellStyle)) {
        let (sheet, top, left, bottom, right) = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            let (top, left, bottom, right) = sheet.selection_block();
            (sheet.sheet_id, top, left, bottom, right)
        };
        if !self.authorize_format_cells(sheet, (top..=bottom).flat_map(|r| (left..=right).map(move |c| (r, c)))) {
            return;
        }
        // One SetStyle op per cell that actually changes.
        let ops: Vec<Op> = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            cells(&sheet)
                .filter_map(|(r, c)| {
                    let mut s = sheet.styles[r][c].clone();
                    change(&mut s);
                    (s != sheet.styles[r][c]).then_some(Op::SetStyle { sheet: sheet.sheet_id, row: r, col: c, style: s })
                })
                .collect()
        };
        self.apply_ops(description, ops);
    }

    /// The parts to offer for the table at the selection
    /// (`table_style::suggested`).
    pub fn suggested_table_parts(&self) -> TableParts {
        let state = self.state.borrow();
        let parts = table_style::suggested(&state.sheet(), |r, c| state.cell_input(r, c));
        parts
    }

    /// Put the table at the selection (`table_style::target`) in `theme`'s
    /// table style, or take its style off with `None`, as one undo step.
    /// `false` when there is no table there or the sheet refuses it.
    pub fn apply_table_style(&mut self, theme: Option<&SuiteTheme>, parts: TableParts) -> bool {
        let target = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            table_style::target(&sheet).map(|range| (sheet.sheet_id, range))
        };
        let Some((sheet_id, (r0, c0, r1, c1))) = target else { return false };
        let cells = || (r0..=r1).flat_map(move |r| (c0..=c1).map(move |c| (r, c)));
        if !self.authorize_format_cells(sheet_id, cells()) {
            return false;
        }
        let ops: Vec<Op> = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            cells()
                .flat_map(|(row, col)| {
                    let (style, border) = (&sheet.styles[row][col], &sheet.borders[row][col]);
                    let (s, b) = table_style::cell_look(theme, parts, row - r0, r1 - r0 + 1, style, border);
                    let style = (s != *style).then_some(Op::SetStyle { sheet: sheet_id, row, col, style: s });
                    let border = (b != *border).then_some(Op::SetBorder { sheet: sheet_id, row, col, border: b });
                    style.into_iter().chain(border)
                })
                .collect()
        };
        self.apply_ops("Table Style", ops);
        true
    }

    /// Draw (or clear) borders on the selection in `style` and `color`.
    pub fn border_selection(&mut self, preset: BorderPreset, style: BorderStyle, color: (f64, f64, f64)) {
        let (sheet, top, left, bottom, right) = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            let (top, left, bottom, right) = sheet.selection_block();
            (sheet.sheet_id, top, left, bottom, right)
        };
        if !self.authorize_format_cells(sheet, (top..=bottom).flat_map(|r| (left..=right).map(move |c| (r, c)))) {
            return;
        }
        let mut after = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            sheet.borders.clone()
        };
        let (r0, c0, r1, c1) = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            sheet.selection_block()
        };
        for (r, row) in after.iter_mut().enumerate().take(r1 + 1).skip(r0) {
            for (c, b) in row.iter_mut().enumerate().take(c1 + 1).skip(c0) {
                match preset {
                    BorderPreset::None => *b = CellBorder::none(),
                    BorderPreset::All => *b = CellBorder::outline(style.clone(), color),
                    BorderPreset::Outline => {
                        if r == r0 {
                            b.top = style.clone();
                        }
                        if r == r1 {
                            b.bottom = style.clone();
                        }
                        if c == c0 {
                            b.left = style.clone();
                        }
                        if c == c1 {
                            b.right = style.clone();
                        }
                        if !b.is_none() {
                            b.color = color;
                        }
                    }
                }
            }
        }
        let ops: Vec<Op> = {
            let state = self.state.borrow();
            let sheet = state.sheet();
            (r0..=r1)
                .flat_map(|r| (c0..=c1).map(move |c| (r, c)))
                .filter(|&(r, c)| after[r][c] != sheet.borders[r][c])
                .map(|(r, c)| Op::SetBorder { sheet: sheet.sheet_id, row: r, col: c, border: after[r][c].clone() })
                .collect()
        };
        let description = match preset {
            BorderPreset::None => "Clear Borders",
            _ => "Set Borders",
        };
        self.apply_ops(description, ops);
    }
}

/// Every cell of the selection block, merged blocks grown to their whole
/// extent.
fn cells(sheet: &SheetModel) -> impl Iterator<Item = (usize, usize)> {
    let (r0, c0, r1, c1) = sheet.selection_block();
    (r0..=r1).flat_map(move |r| (c0..=c1).map(move |c| (r, c)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{HAlign, Rgb};

    fn select(controller: &WorkbookController, r0: usize, c0: usize, r1: usize, c1: usize) {
        let state = controller.state.borrow();
        let mut sheet = state.sheet_mut();
        (sheet.selected_row, sheet.selected_col, sheet.sel_end_row, sheet.sel_end_col) = (r0, c0, r1, c1);
    }

    #[test]
    fn formatting_a_range_is_one_undo_step() {
        let mut controller = WorkbookController::new(4, 4).unwrap();
        select(&controller, 0, 0, 1, 2);
        controller.format_selection("Bold", |s| s.bold = true);
        {
            let state = controller.state.borrow();
            let sheet = state.sheet();
            #[allow(clippy::needless_range_loop)]
            for r in 0..=1 {
                #[allow(clippy::needless_range_loop)]
                for c in 0..=2 {
                    assert!(sheet.styles[r][c].bold, "({r},{c})");
                }
            }
            assert!(!sheet.styles[2][0].bold, "outside the selection");
        }
        assert_eq!(controller.undo_description(), Some("Bold"));
        assert!(controller.undo());
        assert!(!controller.state.borrow().sheet().styles[0][0].bold);
        assert!(!controller.can_undo(), "one step, not one per cell");
    }

    #[test]
    fn a_change_that_changes_nothing_records_nothing() {
        let mut controller = WorkbookController::new(2, 2).unwrap();
        controller.format_selection("Align Left", |s| s.h_align = HAlign::General);
        assert!(!controller.can_undo());
        assert!(!controller.is_dirty());
    }

    #[test]
    fn the_active_style_is_what_the_inspector_shows() {
        let mut controller = WorkbookController::new(2, 2).unwrap();
        controller.format_selection("Fill Colour", |s| s.fill = Some(Rgb(0xC6, 0xEF, 0xCE)));
        assert_eq!(controller.active_style().0.fill, Some(Rgb(0xC6, 0xEF, 0xCE)));
    }

    #[test]
    fn a_merged_block_is_formatted_whole() {
        let mut controller = WorkbookController::new(4, 4).unwrap();
        controller.mutate_sheet("Merge", |s| s.merges.push((0, 0, 2, 2)));
        select(&controller, 0, 0, 0, 0);
        controller.format_selection("Italic", |s| s.italic = true);
        assert!(controller.state.borrow().sheet().styles[1][1].italic);
    }

    #[test]
    fn outline_borders_only_the_outer_edge() {
        let mut controller = WorkbookController::new(4, 4).unwrap();
        select(&controller, 0, 0, 1, 1);
        controller.border_selection(BorderPreset::Outline, BorderStyle::Thick, (0.0, 0.0, 0.0));
        {
            let state = controller.state.borrow();
            let b = &state.sheet().borders;
            assert_eq!((&b[0][0].top, &b[0][0].left), (&BorderStyle::Thick, &BorderStyle::Thick));
            assert_eq!((&b[0][0].bottom, &b[0][0].right), (&BorderStyle::None, &BorderStyle::None));
            assert_eq!((&b[1][1].bottom, &b[1][1].right), (&BorderStyle::Thick, &BorderStyle::Thick));
            assert!(b[2][2].is_none());
        }
        controller.border_selection(BorderPreset::None, BorderStyle::None, (0.0, 0.0, 0.0));
        assert!(controller.state.borrow().sheet().borders[0][0].is_none());
        assert_eq!(controller.undo_description(), Some("Clear Borders"));
    }
}
