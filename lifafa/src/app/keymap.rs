//! The window's own actions run from the keyboard, whether by the key held
//! with Ctrl they came with or by a single one given to them in Settings.

use adw::prelude::*;
use relm4::prelude::*;

use crate::i18n::i18n;
use crate::ui::keymap::{keys_tooltip, Command, Shortcut};

<<<<<<< ours
/// The Ctrl shortcuts that work whether or not single-key ones are on (#328).
pub(super) fn ctrl_shortcut_for(key: gtk::gdk::Key, shift: bool) -> Option<AppMsg> {
    use gtk::gdk::Key;
    match key {
        Key::n | Key::N if !shift => Some(AppMsg::Shortcut(Shortcut::Compose)),
        Key::n | Key::N => Some(AppMsg::NewFromTemplate),
        Key::r | Key::R if !shift => Some(AppMsg::Shortcut(Shortcut::Reply)),
        Key::r | Key::R => Some(AppMsg::Shortcut(Shortcut::ReplyAll)),
        Key::u | Key::U if !shift => Some(AppMsg::ViewSource),
        // C1: Ctrl+, opens Preferences in every suite app (Letters, Tables,
        // Decks and Mandelbrot already bind it).
        Key::comma if !shift => Some(AppMsg::OpenPreferences),
        // No mail app has a key for it; T for text. The composer's own
        // Ctrl+Shift+T (To) is out of reach here.
        Key::t | Key::T if shift => Some(AppMsg::TogglePlainText),
        _ => None,
=======
use super::filter_run::FilterScope;
use super::read_history::HistoryStep;
use super::{AppModel, AppMsg, AppModelWidgets};

/// The tooltips of the buttons that have a key.
pub(super) fn name_keys(widgets: &AppModelWidgets) {
    if let Some(button) = widgets.lh_search.child() {
        keys_tooltip(
            &button,
            Shortcut::Search,
            i18n("Search messages (Ctrl+F)"),
            i18n("Search Messages"),
        );
    }
    if let Some(button) = widgets.lh_recent.child() {
        keys_tooltip(
            &button,
            Shortcut::RecentlyRead,
            i18n("Recently Read (Ctrl+H)"),
            i18n("Recently Read"),
        );
    }
    if let Some(button) = widgets.tb_find.child() {
        keys_tooltip(
            &button,
            Shortcut::Search,
            i18n("Find in message (Ctrl+F)"),
            i18n("Find in Message"),
        );
>>>>>>> theirs
    }
    if let Some(button) = widgets.tb_print.child() {
        keys_tooltip(
            &button,
            Shortcut::Run(Command::PrintPreview),
            i18n("Print Preview (Ctrl+Shift+P)"),
            i18n("Print Preview"),
        );
    }
    keys_tooltip(
        &widgets.tasks_btn,
        Shortcut::Run(Command::TaskPanel),
        i18n("Task Panel (Ctrl+Shift+O)"),
        i18n("Task Panel"),
    );
    keys_tooltip(
        &widgets.day_btn,
        Shortcut::Run(Command::DayPanel),
        i18n("Day Panel (Ctrl+Shift+D)"),
        i18n("Day Panel"),
    );
}

<<<<<<< ours
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_shortcuts_follow_other_mail_apps() {
        use gtk::gdk::Key;
        // #328. Shift arrives as the capital, and Caps Lock alone as well.
        assert!(matches!(
            ctrl_shortcut_for(Key::n, false),
            Some(AppMsg::Shortcut(Shortcut::Compose))
        ));
        assert!(matches!(
            ctrl_shortcut_for(Key::r, false),
            Some(AppMsg::Shortcut(Shortcut::Reply))
        ));
        assert!(matches!(
            ctrl_shortcut_for(Key::R, false),
            Some(AppMsg::Shortcut(Shortcut::Reply))
        ));
        assert!(matches!(
            ctrl_shortcut_for(Key::R, true),
            Some(AppMsg::Shortcut(Shortcut::ReplyAll))
        ));
        assert!(matches!(
            ctrl_shortcut_for(Key::u, false),
            Some(AppMsg::ViewSource)
        ));
        assert!(matches!(
            ctrl_shortcut_for(Key::N, true),
            Some(AppMsg::NewFromTemplate)
        ));
        assert!(matches!(
            ctrl_shortcut_for(Key::comma, false),
            Some(AppMsg::OpenPreferences)
        ));
        assert!(matches!(
            ctrl_shortcut_for(Key::T, true),
            Some(AppMsg::TogglePlainText)
        ));
        // Taken elsewhere, or not ours.
        assert!(ctrl_shortcut_for(Key::U, true).is_none());
        assert!(ctrl_shortcut_for(Key::f, false).is_none());
        assert!(ctrl_shortcut_for(Key::t, false).is_none());
=======
impl AppModel {
    pub(super) fn run_command(&self, command: Command, sender: &ComponentSender<Self>) {
        // Those the menus have too go through the menus' actions, which
        // keep the check marks and know when they are greyed out.
        let action = |name: &str| {
            let window = self.window.upcast_ref::<gtk::Widget>();
            let (name, target) = match name.split_once("::") {
                Some((name, target)) => (name, Some(target.to_variant())),
                None => (name, None),
            };
            if let Err(e) = window.activate_action(name, target.as_ref()) {
                tracing::warn!("keys: {name}: {e}");
            }
        };
        let msg = match command {
            Command::GoBack => AppMsg::History(HistoryStep::BackKey),
            Command::GoForward => AppMsg::History(HistoryStep::Forward),
            Command::SwitchBack => AppMsg::History(HistoryStep::Flip),
            Command::ViewSource => AppMsg::ViewSource,
            Command::PlainText => AppMsg::TogglePlainText,
            Command::RemoteContent => AppMsg::LoadRemoteContent,
            Command::ApplyFilters => AppMsg::ApplyFilters(FilterScope::OnShow),
            Command::Print => AppMsg::PrintMessage,
            Command::PrintPreview => AppMsg::PrintPreview,
            Command::NewFromTemplate => AppMsg::NewFromTemplate,
            Command::Palette(actions) => AppMsg::CommandPalette(actions),
            Command::Settings => AppMsg::OpenSettings,
            Command::OpenFile => AppMsg::PickMessageFile,
            Command::Grouping => AppMsg::ToggleThreading,
            Command::Sidebar => AppMsg::ToggleSidebar,
            Command::Console => AppMsg::OpenConsole,
            Command::DayPanel => AppMsg::ToggleDayPanel,
            Command::TaskPanel => AppMsg::ToggleTaskPanel,
            Command::Zoom(step) => AppMsg::ZoomKey(step),
            Command::StatusBar => AppMsg::ToggleNotifications,
            Command::Accounts => return action("app.show-accounts"),
            Command::ComposeButton => return action("app.compose-button"),
            Command::ClassicLayout => return action("app.classic-layout"),
            Command::FocusMode => return action("app.focus-mode"),
            Command::Fullscreen => return action("win.fullscreen"),
            Command::Pane(pane) => return action(&format!("app.reading-pane::{}", pane.key())),
        };
        sender.input(msg);
>>>>>>> theirs
    }
}
