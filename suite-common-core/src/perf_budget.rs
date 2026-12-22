//! Elapsed-time budgets for the tests that hold one (#3216).
//!
//! `.config/nextest.toml` runs those tests with no other test beside them,
//! which is all a test runner can do: a CI node is shared, and its other pods
//! still take cores and disk from whatever is being timed. So a CI run gets
//! headroom, and a local run keeps the budget as written.
//!
//! CI is recognised by nextest's `ci` profile rather than by a variable the
//! pipeline sets. The pipeline definition that runs is not always the one in
//! the checkout being tested, and the budgets must not depend on which it is.

use std::time::Duration;

/// How much longer than its budget a timed operation may take in CI.
const CI_SCALE: f64 = 3.0;

/// Split out from the environment read so the policy can be asserted without
/// writing process-global variables. `value` is `PERF_BUDGET_SCALE`, which
/// decides when it is set; `profile` is `NEXTEST_PROFILE`.
fn scale(value: Option<&str>, profile: Option<&str>) -> f64 {
    match value {
        Some(value) => value.trim().parse().ok().filter(|s: &f64| s.is_finite() && *s >= 1.0).unwrap_or(1.0),
        None if profile == Some("ci") => CI_SCALE,
        None => 1.0,
    }
}

/// `budget`, or [`CI_SCALE`] times it under nextest's `ci` profile.
///
/// `PERF_BUDGET_SCALE` overrides the factor: 1 checks the strict budgets
/// under the `ci` profile. Anything unparsable or below 1 means 1, so the
/// factor can only loosen a budget.
pub fn scaled(budget: Duration) -> Duration {
    let var = |name| std::env::var(name).ok();
    budget.mul_f64(scale(var("PERF_BUDGET_SCALE").as_deref(), var("NEXTEST_PROFILE").as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_ci_profile_gets_headroom_by_itself() {
        assert_eq!(scale(None, Some("ci")), CI_SCALE);
        for profile in [None, Some("default"), Some("collab")] {
            assert_eq!(scale(None, profile), 1.0, "{profile:?}");
        }
    }

    #[test]
    fn a_set_scale_decides_and_only_ever_loosens() {
        for profile in [None, Some("ci")] {
            assert_eq!(scale(Some(" 5 "), profile), 5.0);
            for value in ["", "fast", "0.1", "-3", "NaN", "inf", "1"] {
                assert_eq!(scale(Some(value), profile), 1.0, "{value:?}");
            }
        }
    }

    /// The variable the policy reads is one the runner really sets.
    #[test]
    fn nextest_names_its_profile_to_the_test() {
        if std::env::var_os("NEXTEST").is_some() {
            assert!(std::env::var_os("NEXTEST_PROFILE").is_some());
        }
    }
}
