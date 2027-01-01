//! Fork-only: Lifafa offers no Check for Updates, which would ask Hylki's
//! repository (see `desktop/updates/lifafa.rs`).

use super::*;

fn label(state: State) -> Option<String> {
    Updates {
        install: Some(Install::Flatpak),
        state,
        ..Default::default()
    }
    .menu_label()
}

#[test]
fn an_idle_flatpak_has_no_menu_entry() {
    assert_eq!(label(State::Idle), None);
    assert_eq!(label(State::Checking), None);
}

/// What the portal's monitor reports is about Lifafa's own install.
#[test]
fn an_update_the_portal_reports_has_one() {
    let found = Found {
        version: None,
        bundle: None,
    };
    assert!(label(State::Available(found.clone())).is_some());
    assert!(label(State::Installing(found, 0)).is_some());
    assert!(label(State::Ready(None)).is_some());
}
