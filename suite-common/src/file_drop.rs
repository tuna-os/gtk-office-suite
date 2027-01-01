// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening dropped files through the application's guarded open (#1316).

use gtk4::{self as gtk, gdk, gio, glib, prelude::*};

/// Open the files dropped on `widget` the way a file manager's open does:
/// through `GApplication::open`, the path each app guards (#1316). Tables
/// and Decks open the file in a window of its own (#1422) and Letters in a
/// new tab, so a drop never replaces unsaved work, because the drop and the
/// file manager take the same path. Remote locations are staged by that
/// handler too (RFC-0003).
///
/// `claim` sees each dropped file first and returns true for one the
/// window handles itself (a picture dropped on a slide); the rest are
/// opened.
///
/// A text box takes a drop as text, before the window is asked: a file let
/// go over Tables' formula bar or Decks' speaker notes used to type its path
/// there. So a second target, in the capture phase, takes a file manager's
/// drag ahead of every widget in the window. Anything else dragged (text, a
/// link from a browser) still reaches the text box first.
///
/// In test mode, the app action `test-drop-files` (a newline-separated
/// list of paths) drops those files, through the same code a real drop
/// runs: a synthetic drag is out of reach of the GUI tests.
pub fn open_files_on_drop(
    widget: &impl IsA<gtk::Widget>,
    app: &impl IsA<gio::Application>,
    claim: impl Fn(&gio::File) -> bool + 'static,
) {
    let claim = std::rc::Rc::new(claim);
    let app_weak = app.as_ref().downgrade();
    for phase in [
        gtk::PropagationPhase::Capture,
        gtk::PropagationPhase::Bubble,
    ] {
        let claim = claim.clone();
        let app_weak = app_weak.clone();
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        target.set_propagation_phase(phase);
        if phase == gtk::PropagationPhase::Capture {
            target.connect_accept(|_, drop| {
                drop.actions().contains(gdk::DragAction::COPY)
                    && is_file_manager_drag(&drop.formats())
            });
        }
        target.connect_drop(move |_, val, _, _| {
            let (Ok(list), Some(app)) = (val.get::<gdk::FileList>(), app_weak.upgrade()) else {
                return false;
            };
            let files = list.files();
            if files.is_empty() {
                return false;
            }
            open_dropped(&app, &files, &*claim);
            true
        });
        widget.add_controller(target);
    }
    if std::env::var_os("GTK_OFFICE_TEST_MODE").is_some() {
        let act = gio::SimpleAction::new("test-drop-files", Some(glib::VariantTy::STRING));
        act.connect_activate(move |_, param| {
            let (Some(paths), Some(app)) =
                (param.and_then(|p| p.get::<String>()), app_weak.upgrade())
            else {
                return;
            };
            let files: Vec<gio::File> = paths
                .lines()
                .filter(|l| !l.is_empty())
                .map(gio::File::for_path)
                .collect();
            open_dropped(&app, &files, &*claim);
        });
        if let Some(map) = app.dynamic_cast_ref::<gio::ActionMap>() {
            map.add_action(&act);
        }
    }
}

/// Whether what is being dragged is files, as a file manager offers them:
/// through the file transfer portal, or as a URI list. A browser offers a
/// link as a URI list too, but with a title or markup beside it.
fn is_file_manager_drag(formats: &gdk::ContentFormats) -> bool {
    let has = |mime| formats.contain_mime_type(mime);
    formats.contains_type(gdk::FileList::static_type())
        || has("application/vnd.portal.filetransfer")
        || (has("text/uri-list") && !has("text/x-moz-url") && !has("text/html"))
}

fn open_dropped(app: &gio::Application, files: &[gio::File], claim: &dyn Fn(&gio::File) -> bool) {
    let rest: Vec<gio::File> = files.iter().filter(|f| !claim(f)).cloned().collect();
    if !rest.is_empty() {
        app.open(&rest, "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_managers_drag_is_told_from_a_link_or_text() {
        crate::gtk_test::run(|| {
            let drag = |mimes: &[&str]| is_file_manager_drag(&gdk::ContentFormats::new(mimes));
            assert!(
                drag(&[
                    "application/vnd.portal.filetransfer",
                    "text/uri-list",
                    "text/plain"
                ]),
                "Files"
            );
            assert!(
                drag(&["text/uri-list", "text/plain"]),
                "a file manager without the portal"
            );
            assert!(is_file_manager_drag(&gdk::ContentFormats::for_type(
                gdk::FileList::static_type()
            )));
            assert!(
                !drag(&["text/x-moz-url", "text/uri-list", "text/plain"]),
                "a Firefox link"
            );
            assert!(
                !drag(&["text/uri-list", "text/html", "text/plain"]),
                "a Chromium link"
            );
            assert!(!drag(&["text/plain"]), "text");
        });
    }

    #[test]
    fn the_window_sees_a_dropped_file_before_its_text_boxes() {
        crate::gtk_test::run(|| {
            let app = crate::gtk_test::registered_application();
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
            open_files_on_drop(&widget, &app, |_| false);
            let phases: Vec<_> = widget
                .observe_controllers()
                .iter::<glib::Object>()
                .filter_map(|c| c.ok()?.downcast::<gtk::DropTarget>().ok())
                .map(|t| t.propagation_phase())
                .collect();
            assert!(
                phases.contains(&gtk::PropagationPhase::Capture),
                "{phases:?}"
            );
            assert!(
                phases.contains(&gtk::PropagationPhase::Bubble),
                "{phases:?}"
            );
        });
    }
}
