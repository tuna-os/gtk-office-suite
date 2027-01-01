//! Stand-in for the deprecated `serde_yaml` (#1549).
//!
//! Typst's `typst-library` and `hayagriva` depend on `serde_yaml` 0.9, whose
//! parser, `unsafe-libyaml`, is unmaintained (RUSTSEC-2024-0449). The YAML
//! project maintains `yaml_serde`, a continuation of `serde_yaml` with the same
//! API, so this crate only re-exports it. See docs/DEPENDENCIES.md for how to
//! remove it.

pub use yaml_serde::*;
