// SPDX-License-Identifier: GPL-3.0-or-later
//
// Autosave: periodic crash-recovery snapshot.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// Snapshots write to a state-dir slot, never to the document's own path: this
/// is not a save (it must not call mark_clean), it only survives a crash so
/// the next launch can offer recovery. `autosave-now` runs one tick at once.
pub(super) fn autosave_now_action(
    core: &Core,
    autosave_notices: &std::rc::Rc<suite_common::autosave_notice::AutosaveNotifier>,
) {
    let app = &core.app;
    let autosave_notices = autosave_notices.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let current_path = core.current_path.clone();
    let autosave_slot = core.autosave_slot.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let slot = autosave_slot.clone();
    let notices = autosave_notices.clone();
    let path_state = current_path.clone();
    let act = gtk4::gio::SimpleAction::new("autosave-now", None);
    act.connect_activate(move |_, _| {
        if !ctl.borrow().is_dirty() {
            return;
        }
        if let Ok(bytes) = autosave_bytes(&s.borrow()) {
            let meta = suite_common::autosave::SnapshotMeta {
                original_path: path_state.borrow().clone(),
                kind: "xlsx".to_string(),
            };
            notices.record(slot.write(&bytes, &meta));
        }
    });
    app.add_action(&act);
}

/// Periodic crash-recovery snapshot, when auto-save is enabled.
pub(super) fn periodic_snapshot(
    core: &Core,
    autosave_notices: &std::rc::Rc<suite_common::autosave_notice::AutosaveNotifier>,
) {
    let autosave_notices = autosave_notices.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let current_path = core.current_path.clone();
    let settings = core.settings.clone();
    let autosave_slot = core.autosave_slot.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let slot = autosave_slot.clone();
    let notices = autosave_notices.clone();
    let path_state = current_path.clone();
    let interval = settings.int("auto-save-interval").max(10) as u32;
    let enabled = settings.boolean("auto-save");
    if enabled {
        glib::source::timeout_add_seconds_local(interval, move || {
            if ctl.borrow().is_dirty() {
                if let Ok(bytes) = autosave_bytes(&s.borrow()) {
                    let meta = suite_common::autosave::SnapshotMeta {
                        original_path: path_state.borrow().clone(),
                        kind: "xlsx".to_string(),
                    };
                    notices.record(slot.write(&bytes, &meta));
                }
            }
            glib::ControlFlow::Continue
        });
    }
}

/// Registers the autosave action and the periodic snapshot.
pub(super) fn register(
    core: &Core,
    autosave_notices: &std::rc::Rc<suite_common::autosave_notice::AutosaveNotifier>,
) {
    autosave_now_action(core, autosave_notices);
    periodic_snapshot(core, autosave_notices);
}
