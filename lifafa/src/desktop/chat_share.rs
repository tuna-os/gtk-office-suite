//! **Share to Chat…** for a received attachment (#3279). Fork-only code.
//!
//! A copy of the attachment goes to Mandelbrot through
//! `suite_common::chat_share`, which grants it that one file through the
//! Documents portal. Mandelbrot asks for the room, and nothing is sent before
//! the person confirms there.
//!
//! The attachment may come from an encrypted message, so the copy is written
//! only to storage that ends with the session, never to the cache on disk.

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::i18n::i18n;
use crate::models::Attachment;
use crate::ui::context_menu::MenuEntry;
use gtk::gio;
use gtk::prelude::*;
use suite_common::chat_share;

/// Hand the file at a path to Mandelbrot, and say how that went.
type HandOver = fn(PathBuf, Box<dyn FnOnce(Result<(), String>)>);

/// What sharing needs from the desktop session. The tests put their own here.
#[derive(Clone)]
struct Session {
    /// Keep the action enabled while Mandelbrot is on the bus.
    watch: fn(&gio::SimpleAction),
    /// Where the copies go, `None` without a runtime directory.
    base: Option<PathBuf>,
    hand_over: HandOver,
}

thread_local! {
    static SESSION: RefCell<Session> = RefCell::new(Session {
        watch: chat_share::enable_while_running,
        base: session_base(
            std::env::var("FLATPAK_ID").ok().as_deref(),
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).as_deref(),
        ),
        hand_over: |path, done| chat_share::share_file(path, None, done),
    });

    /// Enabled while Mandelbrot is on the session bus.
    static OFFERED: OnceCell<gio::SimpleAction> = const { OnceCell::new() };
}

fn offered() -> gio::SimpleAction {
    OFFERED.with(|cell| {
        cell.get_or_init(|| {
            let action = gio::SimpleAction::new("share-attachment-to-chat", None);
            action.set_enabled(false);
            let watch = SESSION.with(|session| session.borrow().watch);
            watch(&action);
            action
        })
        .clone()
    })
}

/// Start watching for Mandelbrot. The answer comes later, so this is asked
/// for before the first menu opens.
pub(crate) fn watch() {
    offered();
}

/// The attachment menu's "Share to Chat…", or `None` while Mandelbrot is not
/// running.
pub(crate) fn menu_entry(att: &Attachment, window: Option<gtk::Window>) -> Option<MenuEntry> {
    if !offered().is_enabled() {
        return None;
    }
    let (name, data) = (att.name.clone(), att.data.clone());
    Some(
        MenuEntry::new(i18n("Share to Chat…"), move || {
            share(&name, &data, window.clone())
        })
        .icon("mail-send-symbolic"),
    )
}

/// Offer a copy of the attachment to the room chosen in Mandelbrot.
fn share(name: &str, data: &[u8], window: Option<gtk::Window>) {
    let failed = move |e: String| {
        crate::ui::dialog::alert(window.as_ref(), &i18n("Could Not Share to Chat"), &e);
    };
    let session = SESSION.with(|session| session.borrow().clone());
    match write_copy(session.base.as_deref(), name, data) {
        Ok(path) => {
            let copy = path.clone();
            (session.hand_over)(
                path,
                Box::new(move |result| {
                    if let Err(e) = result {
                        // Nobody is going to read it.
                        remove_copy(&copy);
                        failed(e);
                    }
                }),
            );
        }
        Err(e) => failed(e),
    }
}

/// The directory the copies go in: under the runtime directory, which is
/// memory that is emptied when the session ends. A Flatpak's own part of it
/// is where the Documents portal can see its files. It is a sibling of the
/// directory opened attachments are staged in, which is cleared when Lifafa
/// starts, while Mandelbrot may still be waiting to read a copy.
fn session_base(flatpak_id: Option<&str>, runtime_dir: Option<&Path>) -> Option<PathBuf> {
    let runtime_dir = runtime_dir.filter(|dir| dir.is_absolute())?;
    let own = match flatpak_id {
        Some(app_id) => runtime_dir.join("app").join(app_id),
        None => runtime_dir.to_path_buf(),
    };
    Some(own.join("hylki-chat-share"))
}

/// How long a copy is kept, when the session lasts that long.
const KEEP_COPIES: Duration = Duration::from_secs(24 * 60 * 60);

/// Write the attachment into a new private directory under `base`.
fn write_copy(base: Option<&Path>, name: &str, data: &[u8]) -> Result<PathBuf, String> {
    let base = base.ok_or("there is no session runtime directory")?;
    let dir =
        suite_common_core::chat_share::staging_dir(base, KEEP_COPIES).map_err(|e| e.to_string())?;
    let path = dir.join(safe_file_name(name));
    if let Err(e) = std::fs::write(&path, data) {
        remove_copy(&path);
        return Err(e.to_string());
    }
    Ok(path)
}

/// Delete a copy, with the directory made for it.
fn remove_copy(path: &Path) {
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::remove_dir_all(dir) {
            tracing::warn!("could not remove a shared copy: {e}");
        }
    }
}

/// The most bytes a file name keeps, under the 255 a file system takes.
const NAME_BYTES: usize = 200;

/// The sender's name for an attachment as one file name that can be created.
/// Path separators and control characters become `_`, and a name that is too
/// long is cut before its extension, which tells the type of the file.
fn safe_file_name(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if matches!(name.as_str(), "" | "." | "..") {
        return "attachment".to_string();
    }
    if name.len() <= NAME_BYTES {
        return name;
    }
    let extension = name
        .rfind('.')
        .map(|dot| &name[dot..])
        .filter(|extension| extension.len() <= 20)
        .unwrap_or("");
    let mut end = NAME_BYTES - extension.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &name[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_name_is_kept() {
        for name in [
            "report.pdf",
            "Q3 plan (final).pptx",
            "Überblick.odt",
            ".profile",
        ] {
            assert_eq!(safe_file_name(name), name);
        }
    }

    #[test]
    fn a_name_cannot_lead_out_of_its_directory() {
        assert_eq!(safe_file_name("../../etc/passwd"), ".._.._etc_passwd");
        assert_eq!(safe_file_name("/etc/passwd"), "_etc_passwd");
        assert_eq!(safe_file_name("a\\b.txt"), "a_b.txt");
        assert_eq!(safe_file_name("a\0b\nc\u{7f}.txt"), "a_b_c_.txt");
    }

    #[test]
    fn a_name_that_is_no_file_gets_one() {
        for name in ["", ".", "..", "   "] {
            assert_eq!(safe_file_name(name), "attachment", "{name:?}");
        }
    }

    #[test]
    fn a_long_name_is_cut_but_keeps_its_extension() {
        let dir = suite_common_core::mail::staging_dir().unwrap();
        for name in [
            format!("{}.pdf", "a".repeat(400)),
            format!("{}.pdf", "é".repeat(400)),
        ] {
            let safe = safe_file_name(&name);
            assert!(safe.len() <= 200 && safe.ends_with(".pdf"), "{safe}");
            std::fs::write(dir.join(safe), b"x").unwrap();
        }
        // An "extension" too long to keep is cut like the rest.
        let safe = safe_file_name(&format!("a.{}", "b".repeat(400)));
        assert_eq!(safe.len(), 200);
        std::fs::write(dir.join(safe), b"x").unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_copy_goes_to_storage_that_ends_with_the_session() {
        let runtime = Path::new("/run/user/1000");
        assert_eq!(
            session_base(Some("co.hyprlab.Hylki"), Some(runtime)),
            Some(runtime.join("app/co.hyprlab.Hylki/hylki-chat-share"))
        );
        assert_eq!(
            session_base(None, Some(runtime)),
            Some(runtime.join("hylki-chat-share"))
        );
        // Without a runtime directory nothing is written: every other place
        // outlives the session.
        assert_eq!(session_base(None, None), None);
        assert_eq!(session_base(None, Some(Path::new(""))), None);
        assert!(write_copy(None, "a.pdf", b"x").is_err());
    }

    thread_local! {
        static WATCHED: RefCell<Option<gio::SimpleAction>> = const { RefCell::new(None) };
        static HANDED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    fn until(what: &str, ready: impl Fn() -> bool) {
        let context = gtk::glib::MainContext::default();
        let start = std::time::Instant::now();
        while !ready() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "waited for {what}"
            );
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut all = vec![widget.clone()];
        let mut child = widget.first_child();
        while let Some(c) = child {
            all.extend(descendants(&c));
            child = c.next_sibling();
        }
        all
    }

    /// The button of the open menu that reads `label`.
    fn menu_button(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        descendants(root)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .find(|button| {
                descendants(button.upcast_ref()).iter().any(|w| {
                    w.downcast_ref::<gtk::Label>()
                        .is_some_and(|l| l.label() == label)
                })
            })
    }

    /// The drawer's own right-click menu, with the session stood in for.
    #[test]
    #[allow(deprecated)] // adw::MessageDialog, as ui::dialog makes
    fn the_drawer_menu_shares_a_copy_while_mandelbrot_runs() {
        suite_common::gtk_test::run(|| {
            use crate::relm::prelude::*;
            use crate::ui::attachment_drawer::{
                AttachmentDrawer, AttachmentDrawerInput, DrawerInit,
            };
            use adw::prelude::MessageDialogExt;

            adw::init().unwrap();
            let base = suite_common_core::mail::staging_dir().unwrap();
            SESSION.with(|session| {
                *session.borrow_mut() = Session {
                    watch: |action| WATCHED.with(|w| *w.borrow_mut() = Some(action.clone())),
                    base: Some(base.join("copies")),
                    hand_over: |path, done| {
                        let refuse = path.ends_with("refused.txt");
                        HANDED.with(|h| h.borrow_mut().push(path));
                        done(if refuse {
                            Err("no answer".to_string())
                        } else {
                            Ok(())
                        });
                    },
                };
            });
            let drawer = AttachmentDrawer::builder()
                .launch(DrawerInit {
                    state: crate::config::DrawerState {
                        height: 200,
                        collapsed: false,
                        thumb: 96,
                        list_view: false,
                        sort_desc: false,
                    },
                    reader: gtk::Box::default().upcast(),
                })
                .detach();
            let action = WATCHED
                .with(|w| w.borrow().clone())
                .expect("the drawer starts watching for Mandelbrot before any menu");
            let window = gtk::Window::builder()
                .default_width(600)
                .default_height(500)
                .child(drawer.widget())
                .build();
            window.present();
            let file = |name: &str, data: &[u8]| Attachment {
                name: name.to_string(),
                data: data.into(),
            };
            drawer.emit(AttachmentDrawerInput::SetItems(vec![
                file("../plan.txt", b"the plan"),
                file("refused.txt", b"secret"),
            ]));
            let root: gtk::Widget = window.clone().upcast();
            let open_menu = |index| {
                drawer.emit(AttachmentDrawerInput::ContextMenu {
                    index,
                    x: 1.0,
                    y: 1.0,
                });
                until("the menu", || menu_button(&root, "Download…").is_some());
            };
            let close_menu = || {
                for popover in descendants(&root)
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Popover>().ok())
                    .filter(|p| p.has_css_class("menu"))
                {
                    popover.popdown();
                    if popover.parent().is_some() {
                        popover.unparent();
                    }
                }
            };

            open_menu(0);
            assert!(menu_button(&root, "Share to Chat…").is_none());
            close_menu();

            action.set_enabled(true);
            open_menu(0);
            menu_button(&root, "Share to Chat…")
                .expect("offered while Mandelbrot runs")
                .emit_clicked();
            until("the hand-over", || HANDED.with(|h| h.borrow().len() == 1));
            let copy = HANDED.with(|h| h.borrow()[0].clone());
            assert!(copy.starts_with(base.join("copies")), "{copy:?}");
            assert_eq!(copy.file_name().unwrap(), ".._plan.txt");
            assert_eq!(std::fs::read(&copy).unwrap(), b"the plan");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let dir = copy.parent().unwrap();
                let mode = std::fs::metadata(dir).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o700, "{dir:?}");
            }
            close_menu();

            open_menu(1);
            menu_button(&root, "Share to Chat…").unwrap().emit_clicked();
            until("the hand-over", || HANDED.with(|h| h.borrow().len() == 2));
            let refused = HANDED.with(|h| h.borrow()[1].clone());
            assert!(!refused.parent().unwrap().exists(), "the copy is removed");
            assert!(copy.exists(), "the earlier copy is still to be read");
            let error = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<adw::MessageDialog>().ok())
                .find(|d| d.heading().as_deref() == Some("Could Not Share to Chat"))
                .expect("the failure is shown");
            assert_eq!(error.body(), "no answer");
            error.destroy();
            close_menu();
            window.destroy();
            std::fs::remove_dir_all(&base).unwrap();
        });
    }
}
