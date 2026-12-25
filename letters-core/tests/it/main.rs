//! The ordinary letters-core integration tests, linked into one binary: each
//! file in `tests/` is otherwise a binary of its own, relinked by every change
//! to the crate (#3295). Add a new test as a module here. A test that other
//! places select by name, or that needs its own process, stays in `tests/`
//! and is listed in `tests/test_restore_checkout_mtimes.py`.

mod docx;
mod hostile_packages;
mod markdown_lossy;
mod model;
mod neutral_document;
mod package_consistency;
mod pagination;
mod property;
