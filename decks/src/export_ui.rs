//! export_ui.rs — Export as PDF, Export Handouts and Export Slide as PNG:
//! the actions, their save dialogs, and their place in the primary menu.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Keynote's File ▸ Export To and Google Slides' Download: a section of
//! export commands in the primary menu. Handouts offer 2, 4 or 6 slides to a page
//! as a submenu (the action's parameter). What is drawn is export.rs; the
//! deck exported is the one Save would write (`DecksController::deck`).

use adw::prelude::*;
use gtk4::{self as gtk, gio, glib};
use libadwaita as adw;
use std::rc::Rc;

use decks_core::DecksController;

fn menu_section() -> gio::Menu {
    let section = gio::Menu::new();
    section.append(Some("Export as _PDF…"), Some("app.export-pdf"));
    let handouts = gio::Menu::new();
    for n in [2u32, 4, 6] {
        let item = gio::MenuItem::new(Some(&format!("{n} Slides per Page…")), None);
        item.set_action_and_target_value(Some("app.export-handouts"), Some(&n.to_variant()));
        handouts.append_item(&item);
    }
    section.append_submenu(Some("Export _Handouts"), &handouts);
    section.append(Some("Export Slide as P_NG…"), Some("app.export-png"));
    section.append(Some("Send by _Email…"), Some("app.send-by-email"));
    section.append(Some("Send as _PDF by Email…"), Some("app.send-as-pdf-by-email"));
    let chat = gio::MenuItem::new(Some("Share to _Chat…"), Some("app.share-to-chat"));
    chat.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    section.append_item(&chat);
    section
}

/// Ask where to save a `kind` export named `name`, then run `write` on the
/// local path (staged for a remote location, and uploaded after).
fn save_as(window: &adw::ApplicationWindow, title: &str, name: &str, pattern: &str, filter_name: &str, write: impl Fn(&std::path::Path) -> Result<(), String> + 'static) {
    let dialog = gtk::FileDialog::builder().title(title).initial_name(name).modal(true).build();
    let filter = gtk::FileFilter::new();
    filter.add_pattern(pattern);
    filter.set_name(Some(filter_name));
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    let win = window.clone();
    dialog.save(Some(window), None::<&gio::Cancellable>, move |result| {
        let Ok(file) = result else { return };
        let outcome = suite_common::locations::save_location(&file)
            .and_then(|path| write(&path).and_then(|_| suite_common::locations::commit_save(&path)));
        if let Err(e) = outcome {
            suite_common::show_error_dialog(Some(&win), &suite_common::i18n("Export Failed"), &e);
        }
    });
}

/// The document's name without its extension, for the dialogs.
fn stem(ctl: &DecksController) -> String {
    ctl.file_path
        .borrow()
        .as_deref()
        .and_then(|p| std::path::Path::new(p).file_stem().map(|s| s.to_string_lossy().to_string()))
        .unwrap_or_else(|| "Presentation".into())
}

pub(crate) fn register(app: &adw::Application, window: &adw::ApplicationWindow, header: &adw::HeaderBar, ctl: &Rc<DecksController>) {
    if let Some(menu) = suite_common::menus::primary_menu(header.upcast_ref()) {
        // After File, before Edit and Help, unlabelled like the others.
        menu.insert_section(1, None, &menu_section());
    }
    {
        let (ctl, win) = (ctl.clone(), window.clone());
        let act = gio::SimpleAction::new("export-pdf", None);
        act.connect_activate(move |_, _| {
            let deck = ctl.deck();
            save_as(&win, "Export as PDF", &format!("{}.pdf", stem(&ctl)), "*.pdf", "PDF Documents", move |p| {
                crate::export::export_pdf(&deck, p, None)
            });
        });
        app.add_action(&act);
    }
    // Print: the slides as Export as PDF writes them, one per page, through
    // the desktop's print dialog (#2839).
    {
        let (ctl, win) = (ctl.clone(), window.clone());
        let act = gio::SimpleAction::new("print", None);
        act.connect_activate(move |_, _| {
            let deck = ctl.deck();
            suite_common::print_file::print_pdf(&win, &stem(&ctl), move |p| crate::export::export_pdf(&deck, p, None));
        });
        app.add_action(&act);
    }
    {
        let (ctl, win) = (ctl.clone(), window.clone());
        let act = gio::SimpleAction::new("export-handouts", Some(glib::VariantTy::UINT32));
        act.connect_activate(move |_, p| {
            let n = p.and_then(|p| p.get::<u32>()).filter(|n| [2, 4, 6].contains(n)).unwrap_or(6) as usize;
            let deck = ctl.deck();
            save_as(&win, "Export Handouts", &format!("{} Handouts.pdf", stem(&ctl)), "*.pdf", "PDF Documents", move |p| {
                crate::export::export_pdf(&deck, p, Some(n))
            });
        });
        app.add_action(&act);
    }
    // Send by Email: the deck attached to a new message in the desktop's mail
    // client (Lifafa on a suite install), as Save would write it or as a PDF
    // (INTEGRATION-PLAN A1).
    {
        let act = gio::SimpleAction::new("send-by-email", None);
        act.connect_activate(send_by_email(ctl, window, "pptx", false));
        app.add_action(&act);
    }
    {
        let act = gio::SimpleAction::new("send-as-pdf-by-email", None);
        act.connect_activate(send_by_email(ctl, window, "pdf", true));
        app.add_action(&act);
    }
    // Share to Chat: a copy of the deck, as Save would write it, offered to
    // a room chosen in Mandelbrot, which asks before it sends (A3, #3279).
    {
        let act = gio::SimpleAction::new("share-to-chat", None);
        act.connect_activate(share_to_chat(ctl, window));
        suite_common::chat_share::enable_while_running(&act);
        app.add_action(&act);
        suite_common::actions::register_labels(&[("app.share-to-chat", &suite_common::i18n("Share to Chat…"))]);
    }
    {
        let (ctl, win) = (ctl.clone(), window.clone());
        let act = gio::SimpleAction::new("export-png", None);
        act.connect_activate(move |_, _| {
            let deck = ctl.deck();
            let index = ctl.selected_slide_index().unwrap_or(0);
            let name = format!("{} Slide {}.png", stem(&ctl), index + 1);
            save_as(&win, "Export Slide as PNG", &name, "*.png", "PNG Images", move |p| {
                crate::export::export_png(&deck, index, 1920, p)
            });
        });
        app.add_action(&act);
    }
}

/// The handler for Share to Chat: write the deck to a private copy and hand
/// that to Mandelbrot.
fn share_to_chat(ctl: &Rc<DecksController>, window: &adw::ApplicationWindow) -> impl Fn(&gio::SimpleAction, Option<&glib::Variant>) + 'static {
    let (ctl, win) = (ctl.clone(), window.clone());
    move |_, _| {
        let failed = |win: &adw::ApplicationWindow, e: &str| {
            suite_common::show_error_dialog(Some(win), &suite_common::i18n("Could Not Share to Chat"), e);
        };
        let name = suite_common::mail::attachment_name(&stem(&ctl), "pptx");
        let written = suite_common::chat_share::staging_dir().map_err(|e| e.to_string()).and_then(|dir| {
            let path = dir.join(&name);
            decks_core::write_deck_with_context(&path.to_string_lossy(), &ctl.deck(), &ctl.carried_for_save()).map(|()| path)
        });
        match written {
            Ok(path) => {
                let win = win.clone();
                suite_common::chat_share::share_file(path, None, move |result| {
                    if let Err(e) = result {
                        failed(&win, &e);
                    }
                });
            }
            Err(e) => failed(&win, &e),
        }
    }
}

/// The handler for a Send by Email action: write the deck as `extension` (its
/// own format, or the PDF export when `pdf`) to a temporary file and hand the
/// mail client a draft with it attached.
fn send_by_email(
    ctl: &Rc<DecksController>,
    window: &adw::ApplicationWindow,
    extension: &'static str,
    pdf: bool,
) -> impl Fn(&gio::SimpleAction, Option<&glib::Variant>) + 'static {
    let (ctl, win) = (ctl.clone(), window.clone());
    move |_, _| {
        let name = suite_common::mail::attachment_name(&stem(&ctl), extension);
        let written = suite_common::mail::staging_dir().map_err(|e| e.to_string()).and_then(|dir| {
            let path = dir.join(&name);
            let result = if pdf {
                crate::export::export_pdf(&ctl.deck(), &path, None)
            } else {
                decks_core::write_deck_with_context(&path.to_string_lossy(), &ctl.deck(), &ctl.carried_for_save())
            };
            result.map(|()| path)
        });
        match written {
            Ok(path) => {
                let draft = suite_common::mail::MailDraft::for_document("Decks", &name, path);
                let parent = win.clone();
                suite_common::mail::compose(&win, draft, move |result| {
                    if let Err(e) = result {
                        suite_common::show_error_dialog(Some(&parent), &suite_common::i18n("Could Not Send by Email"), &e);
                    }
                });
            }
            Err(e) => suite_common::show_error_dialog(Some(&win), &suite_common::i18n("Could Not Send by Email"), &e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action_of(m: &gio::MenuModel, i: i32) -> Option<(String, Option<u32>)> {
        let action = m.item_attribute_value(i, "action", Some(glib::VariantTy::STRING))?.get::<String>()?;
        let target = m.item_attribute_value(i, "target", None).and_then(|v| v.get::<u32>());
        Some((action, target))
    }

    #[test]
    fn the_export_section_offers_pdf_handouts_png_email_and_chat() {
        let section = menu_section();
        let m: &gio::MenuModel = section.upcast_ref();
        assert_eq!(m.n_items(), 6);
        assert_eq!(action_of(m, 0), Some(("app.export-pdf".into(), None)));
        assert_eq!(action_of(m, 2), Some(("app.export-png".into(), None)));
        assert_eq!(action_of(m, 3), Some(("app.send-by-email".into(), None)));
        assert_eq!(action_of(m, 4), Some(("app.send-as-pdf-by-email".into(), None)));
        assert_eq!(action_of(m, 5), Some(("app.share-to-chat".into(), None)));
        assert_eq!(
            m.item_attribute_value(5, "hidden-when", None).and_then(|v| v.get::<String>()).as_deref(),
            Some("action-disabled"),
            "Share to Chat is not offered while Mandelbrot is not running"
        );
        let handouts = m.item_link(1, "submenu").expect("a handouts submenu");
        let targets: Vec<Option<(String, Option<u32>)>> = (0..handouts.n_items()).map(|i| action_of(&handouts, i)).collect();
        assert_eq!(
            targets,
            [2, 4, 6].iter().map(|n| Some(("app.export-handouts".to_string(), Some(*n)))).collect::<Vec<_>>()
        );
    }
}
