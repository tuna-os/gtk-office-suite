// SPDX-License-Identifier: GPL-3.0-or-later
//
// Test-only wiring, kept apart from the production phases of
// `TablesWindow::new` (#1660). Everything here is inert unless the
// `GTK_OFFICE_TEST_MODE` environment variable is set.

use super::*;

/// Registers the observation actions (`test-snapshot`). The registration
/// itself checks `GTK_OFFICE_TEST_MODE`, so a normal launch adds nothing.
pub(super) fn attach(core: &Core, grid: &Grid) {
    crate::test_instrumentation::attach(
        &core.app,
        &core.controller,
        &grid.drawing_area,
        &grid.h_adj,
        &grid.v_adj,
    );
}
