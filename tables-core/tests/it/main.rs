//! The ordinary tables-core integration tests, linked into one binary: each
//! file in `tests/` is otherwise a binary of its own, relinked by every change
//! to the crate (#3295). Add a new test as a module here. A test that other
//! places select by name, or that needs its own process, stays in `tests/`
//! and is listed in `tests/test_restore_checkout_mtimes.py`.

mod chart_loss_fixture;
mod chart_plot;
mod determinism;
mod digit_measurer;
mod dynamic_arrays;
mod hyperlink_overflow;
mod misnamed_files;
mod package_consistency;
mod pivot_and_protection_tests;
mod property;
mod save_capability;
mod snapshot_fidelity;
mod xlsx_loss_budget;
mod xlsx_typed_save;

// Shared with `soffice_oracle`, a binary of its own.
#[path = "../support/mod.rs"]
mod support;
