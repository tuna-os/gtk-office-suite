//! Settings → Sidebar: its layout, the folders, the unified rows, the
//! sections, the footer and the icon rail.

use adw::prelude::*;

use super::super::{PrefInput, PrefOutput, Preferences, ViewSender};
use crate::i18n::i18n;

/// The page, and the rows on it that the window reaches later.
#[derive(Debug)]
pub(in crate::ui::preferences) struct SidebarPage {
    pub(in crate::ui::preferences) page: adw::PreferencesPage,
    pub(in crate::ui::preferences) start_view_row: adw::ComboRow,
    pub(in crate::ui::preferences) show_accounts_row: adw::SwitchRow,
    pub(in crate::ui::preferences) compose_button_row: adw::SwitchRow,
    pub(in crate::ui::preferences) refresh_place_row: adw::ComboRow,
    pub(in crate::ui::preferences) rail_hold_lists_row: adw::SwitchRow,
    pub(in crate::ui::preferences) account_rail_row: adw::SwitchRow,
    /// Its placements are the old layout's: greyed, and saying so, while
    /// the account rail is on.
    pub(in crate::ui::preferences) folder_sort_row: adw::ComboRow,
    pub(in crate::ui::preferences) chevron_side_row: adw::ComboRow,
    pub(in crate::ui::preferences) account_click_row: adw::SwitchRow,
    pub(in crate::ui::preferences) show_attachments_row: adw::SwitchRow,
    pub(in crate::ui::preferences) show_calendar_row: adw::SwitchRow,
    pub(in crate::ui::preferences) show_contacts_row: adw::SwitchRow,
    pub(in crate::ui::preferences) sidebar_hover_expand_row: adw::SwitchRow,
    pub(in crate::ui::preferences) remember_sidebar_row: adw::SwitchRow,
    pub(in crate::ui::preferences) remember_rail_row: adw::SwitchRow,
    pub(in crate::ui::preferences) seen_counts_row: adw::SwitchRow,
    pub(in crate::ui::preferences) message_totals_row: adw::SwitchRow,
    pub(in crate::ui::preferences) trash_junk_unread_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_enabled_row: adw::SwitchRow,
    pub(in crate::ui::preferences) show_unified_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_starred_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_sent_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_drafts_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_archive_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_junk_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_trash_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_snoozed_row: adw::SwitchRow,
    pub(in crate::ui::preferences) favorites_row: adw::SwitchRow,
    pub(in crate::ui::preferences) filters_row: adw::SwitchRow,
    pub(in crate::ui::preferences) tags_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_chips_row: adw::ExpanderRow,
    pub(in crate::ui::preferences) unified_chip_all_inboxes_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_chip_starred_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_chip_drafts_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_chip_archive_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_chip_junk_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_chip_trash_row: adw::SwitchRow,
    pub(in crate::ui::preferences) unified_chip_snoozed_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_dots_row: adw::SwitchRow,
    pub(in crate::ui::preferences) icon_rail_group: adw::PreferencesGroup,
    pub(in crate::ui::preferences) rail_fold_row: adw::ExpanderRow,
    pub(in crate::ui::preferences) rail_fold_accounts_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_all_inboxes_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_starred_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_sent_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_drafts_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_archive_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_junk_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_trash_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_snoozed_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_filtered_row: adw::SwitchRow,
    pub(in crate::ui::preferences) rail_fold_tags_row: adw::SwitchRow,
}

impl SidebarPage {
    pub(in crate::ui::preferences) fn build(model: &Preferences, sender: &ViewSender) -> Self {
<<<<<<< ours
        let page = adw::PreferencesPage::default();
        let preferences_group_1 = adw::PreferencesGroup::default();
        preferences_group_1.set_title(&i18n("Layout"));
        // The account rail is the layout; this switch is the
        // way back to the sidebar from before it.
        let account_rail_row = adw::SwitchRow::default();
        // Kept current by update_view.
        account_rail_row.set_active(!model.account_rail);
        account_rail_row.set_title(&i18n("Classic layout"));
        {
            let sender = sender.clone();
            account_rail_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleAccountRail(!row.is_active()));
            });
        }
        preferences_group_1.add(&account_rail_row);
        let show_accounts_row = adw::SwitchRow::default();
        // Kept current by update_view. Without a unified
        // section to work from, the accounts stay.
        show_accounts_row.set_active(model.show_accounts);
        show_accounts_row.set_sensitive(model.show_accounts_allowed);
        show_accounts_row.set_title(&i18n("Show accounts"));
        show_accounts_row.set_subtitle(&i18n(
            "Off leaves only the unified section. Toggle with Ctrl+Shift+A or the main menu.",
        ));
        {
            let sender = sender.clone();
            show_accounts_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleShowAccounts(row.is_active()));
            });
        }
        preferences_group_1.add(&show_accounts_row);
        let compose_button_row = adw::SwitchRow::default();
        // Kept current by update_view.
        compose_button_row.set_active(model.compose_button);
        compose_button_row.set_title(&i18n("Show New Message button"));
        {
            let sender = sender.clone();
            compose_button_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleComposeButton(row.is_active()));
            });
        }
        preferences_group_1.add(&compose_button_row);
        let start_view_row = adw::ComboRow::default();
        start_view_row.set_title(&i18n("Open at startup"));
        {
            let sender = sender.clone();
            start_view_row.connect_selected_notify(move |row| {
                sender.input(PrefInput::ChangeStartView(row.selected()));
            });
        }
        preferences_group_1.add(&start_view_row);
        let remember_sidebar_row = adw::SwitchRow::default();
        remember_sidebar_row.set_title(&i18n("Remember the sidebar layout"));
        remember_sidebar_row.set_subtitle(&i18n("Off starts every launch folded up."));
        {
            let sender = sender.clone();
            remember_sidebar_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetRememberSidebar(row.is_active()));
            });
        }
        preferences_group_1.add(&remember_sidebar_row);
        let sidebar_hover_expand_row = adw::SwitchRow::default();
        sidebar_hover_expand_row.set_title(&i18n("Show the sidebar when hovering its button"));
        {
            let sender = sender.clone();
            sidebar_hover_expand_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetSidebarHoverExpand(row.is_active()));
            });
        }
        preferences_group_1.add(&sidebar_hover_expand_row);
        let rail_dots_row = adw::SwitchRow::default();
        rail_dots_row.set_title(&i18n("Unread dots instead of counts on rail"));
        {
            let sender = sender.clone();
            rail_dots_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetRailDots(row.is_active()));
            });
        }
        preferences_group_1.add(&rail_dots_row);
        page.add(&preferences_group_1);
        let folders_group = adw::PreferencesGroup::default();
        folders_group.set_title(&i18n("Folders"));
        let folder_sort_row = adw::ComboRow::default();
        folder_sort_row.set_title(&i18n("Folder order"));
        folder_sort_row.set_subtitle(&i18n("Dragging a folder switches to Custom Order."));
        {
            let sender = sender.clone();
            folder_sort_row.connect_selected_notify(move |row| {
                sender.input(PrefInput::ChangeFolderSort(row.selected()));
            });
        }
        folders_group.add(&folder_sort_row);
        let chevron_side_row = adw::ComboRow::default();
        chevron_side_row.set_title(&i18n("Chevron placement"));
        {
            let sender = sender.clone();
            chevron_side_row.connect_selected_notify(move |row| {
                sender.input(PrefInput::ChangeChevronSide(row.selected()));
            });
        }
        folders_group.add(&chevron_side_row);
        let account_click_row = adw::SwitchRow::default();
        // The account rail's accounts never fold.
        account_click_row.set_sensitive(!model.account_rail);
        account_click_row.set_title(&i18n("Fold accounts with one click"));
        account_click_row.set_subtitle(&i18n(
            "Off, only the chevron or a double click folds an account.",
        ));
        {
            let sender = sender.clone();
            account_click_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetAccountClickFolds(row.is_active()));
            });
        }
        folders_group.add(&account_click_row);
        let message_totals_row = adw::SwitchRow::default();
        message_totals_row.set_title(&i18n("Show message totals"));
        message_totals_row.set_subtitle(&i18n("Beside each folder's unread count."));
        {
            let sender = sender.clone();
            message_totals_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetMessageTotals(row.is_active()));
            });
        }
        folders_group.add(&message_totals_row);
        let trash_junk_unread_row = adw::SwitchRow::default();
        trash_junk_unread_row.set_title(&i18n("Show unread counts on Trash and Junk"));
        {
            let sender = sender.clone();
            trash_junk_unread_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetTrashJunkUnread(row.is_active()));
            });
        }
        folders_group.add(&trash_junk_unread_row);
        let seen_counts_row = adw::SwitchRow::default();
        seen_counts_row.set_title(&i18n("Highlight only new unread mail"));
        seen_counts_row.set_subtitle(&i18n(
            "A count turns gray once you have looked at the folder.",
        ));
        {
            let sender = sender.clone();
            seen_counts_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetSeenCounts(row.is_active()));
            });
        }
        folders_group.add(&seen_counts_row);
        page.add(&folders_group);
        let preferences_group_2 = adw::PreferencesGroup::default();
        preferences_group_2.set_title(&i18n("Unified"));
        preferences_group_2.set_description(Some(&i18n("Shown only with more than one account.")));
        let unified_enabled_row = adw::SwitchRow::default();
        unified_enabled_row.set_title(&i18n("Show unified section"));
        {
            let sender = sender.clone();
            unified_enabled_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedEnabled(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_enabled_row);
        let show_unified_row = adw::SwitchRow::default();
        show_unified_row.set_title(&i18n("Inboxes"));
        {
            let sender = sender.clone();
            show_unified_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleShowUnified(row.is_active()));
            });
        }
        preferences_group_2.add(&show_unified_row);
        let unified_starred_row = adw::SwitchRow::default();
        unified_starred_row.set_title(&i18n("Starred"));
        {
            let sender = sender.clone();
            unified_starred_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedStarred(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_starred_row);
        let unified_sent_row = adw::SwitchRow::default();
        unified_sent_row.set_title(&i18n("Sent"));
        {
            let sender = sender.clone();
            unified_sent_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedSent(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_sent_row);
        let unified_drafts_row = adw::SwitchRow::default();
        unified_drafts_row.set_title(&i18n("Drafts"));
        {
            let sender = sender.clone();
            unified_drafts_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedDrafts(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_drafts_row);
        let unified_archive_row = adw::SwitchRow::default();
        unified_archive_row.set_title(&i18n("Archive"));
        {
            let sender = sender.clone();
            unified_archive_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedArchive(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_archive_row);
        let unified_junk_row = adw::SwitchRow::default();
        unified_junk_row.set_title(&i18n("Junk"));
        {
            let sender = sender.clone();
            unified_junk_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedJunk(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_junk_row);
        let unified_trash_row = adw::SwitchRow::default();
        unified_trash_row.set_title(&i18n("Trash"));
        {
            let sender = sender.clone();
            unified_trash_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedTrash(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_trash_row);
        let unified_snoozed_row = adw::SwitchRow::default();
        unified_snoozed_row.set_title(&i18n("Snoozed"));
        unified_snoozed_row.set_subtitle(&i18n("Shown only while mail is snoozed."));
        {
            let sender = sender.clone();
            unified_snoozed_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedSnoozed(row.is_active()));
            });
        }
        preferences_group_2.add(&unified_snoozed_row);
        let favorites_row = adw::SwitchRow::default();
        favorites_row.set_title(&i18n("Favorites"));
        {
            let sender = sender.clone();
            favorites_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetFavoritesEnabled(row.is_active()));
            });
        }
        preferences_group_2.add(&favorites_row);
        let filters_row = adw::SwitchRow::default();
        filters_row.set_title(&i18n("Filters"));
        {
            let sender = sender.clone();
            filters_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetFiltersEnabled(row.is_active()));
            });
        }
        preferences_group_2.add(&filters_row);
        let tags_row = adw::SwitchRow::default();
        tags_row.set_title(&i18n("Tags"));
        {
            let sender = sender.clone();
            tags_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetTagsEnabled(row.is_active()));
            });
        }
        preferences_group_2.add(&tags_row);
        let unified_chips_row = adw::ExpanderRow::default();
        unified_chips_row.set_title(&i18n("Unread counts"));
        unified_chips_row
            .set_subtitle(&i18n("Shown on the unified rows while they are folded up."));
        unified_chips_row.set_expanded(false);
        let unified_chip_all_inboxes_row = adw::SwitchRow::default();
        unified_chip_all_inboxes_row.set_title(&i18n("Inboxes"));
        {
            let sender = sender.clone();
            unified_chip_all_inboxes_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedChipAllInboxes(row.is_active()));
            });
        }
        unified_chips_row.add_row(&unified_chip_all_inboxes_row);
        let unified_chip_starred_row = adw::SwitchRow::default();
        unified_chip_starred_row.set_title(&i18n("Starred"));
        {
            let sender = sender.clone();
            unified_chip_starred_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedChipStarred(row.is_active()));
            });
        }
        unified_chips_row.add_row(&unified_chip_starred_row);
        let unified_chip_drafts_row = adw::SwitchRow::default();
        unified_chip_drafts_row.set_title(&i18n("Drafts"));
        {
            let sender = sender.clone();
            unified_chip_drafts_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedChipDrafts(row.is_active()));
            });
        }
        unified_chips_row.add_row(&unified_chip_drafts_row);
        let unified_chip_archive_row = adw::SwitchRow::default();
        unified_chip_archive_row.set_title(&i18n("Archive"));
        {
            let sender = sender.clone();
            unified_chip_archive_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedChipArchive(row.is_active()));
            });
        }
        unified_chips_row.add_row(&unified_chip_archive_row);
        let unified_chip_junk_row = adw::SwitchRow::default();
        unified_chip_junk_row.set_title(&i18n("Junk"));
        {
            let sender = sender.clone();
            unified_chip_junk_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedChipJunk(row.is_active()));
            });
        }
        unified_chips_row.add_row(&unified_chip_junk_row);
        let unified_chip_trash_row = adw::SwitchRow::default();
        unified_chip_trash_row.set_title(&i18n("Trash"));
        {
            let sender = sender.clone();
            unified_chip_trash_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedChipTrash(row.is_active()));
            });
        }
        unified_chips_row.add_row(&unified_chip_trash_row);
        let unified_chip_snoozed_row = adw::SwitchRow::default();
        unified_chip_snoozed_row.set_title(&i18n("Snoozed"));
        {
            let sender = sender.clone();
            unified_chip_snoozed_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleUnifiedChipSnoozed(row.is_active()));
            });
        }
        unified_chips_row.add_row(&unified_chip_snoozed_row);
        preferences_group_2.add(&unified_chips_row);
        page.add(&preferences_group_2);
        let footer_group = adw::PreferencesGroup::default();
        footer_group.set_title(&i18n("Footer"));
        let show_attachments_row = adw::SwitchRow::default();
        show_attachments_row.set_title(&i18n("Attachments"));
        show_attachments_row.set_subtitle(&i18n("Every account’s attachments in one place."));
        {
            let sender = sender.clone();
            show_attachments_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetAttachmentsRow(row.is_active()));
            });
        }
        footer_group.add(&show_attachments_row);
        // The same switch as Settings → Calendars' first,
        // bound to it when that page is built.
        let show_calendar_row = adw::SwitchRow::default();
        show_calendar_row.set_title(&i18n("Calendars"));
        footer_group.add(&show_calendar_row);
        // The same switch as Settings → Contacts' first,
        // bound to it when that page is built.
        let show_contacts_row = adw::SwitchRow::default();
        show_contacts_row.set_title(&i18n("Contacts"));
        footer_group.add(&show_contacts_row);
        page.add(&footer_group);
        let icon_rail_group = adw::PreferencesGroup::default();
        icon_rail_group.set_title(&i18n("Icon rail"));
        icon_rail_group.set_description(Some(&i18n("Only used when Classic Layout is enabled.")));
        // The account rail takes the icon rail's place.
        icon_rail_group.set_sensitive(!model.account_rail);
        let remember_rail_row = adw::SwitchRow::default();
        remember_rail_row.set_title(&i18n("Remember icon rail state"));
        {
            let sender = sender.clone();
            remember_rail_row.connect_active_notify(move |row| {
                let _ = sender.output(PrefOutput::SetRememberRail(row.is_active()));
            });
        }
        icon_rail_group.add(&remember_rail_row);
        let rail_fold_row = adw::ExpanderRow::default();
        rail_fold_row.set_title(&i18n("Fold up expanded items"));
        rail_fold_row.set_subtitle(&i18n(
            "The items below start folded up in the rail. Long-press to open one.",
        ));
        rail_fold_row.set_show_enable_switch(true);
        rail_fold_row.set_expanded(false);
        {
            let sender = sender.clone();
            rail_fold_row.connect_enable_expansion_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldEnabled(row.enables_expansion()));
            });
        }
        let rail_fold_accounts_row = adw::SwitchRow::default();
        rail_fold_accounts_row.set_title(&i18n("All accounts"));
        {
            let sender = sender.clone();
            rail_fold_accounts_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldAccounts(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_accounts_row);
        let rail_fold_all_inboxes_row = adw::SwitchRow::default();
        rail_fold_all_inboxes_row.set_title(&i18n("Inboxes"));
        {
            let sender = sender.clone();
            rail_fold_all_inboxes_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldAllInboxes(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_all_inboxes_row);
        let rail_fold_starred_row = adw::SwitchRow::default();
        rail_fold_starred_row.set_title(&i18n("Starred"));
        {
            let sender = sender.clone();
            rail_fold_starred_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldStarred(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_starred_row);
        let rail_fold_sent_row = adw::SwitchRow::default();
        rail_fold_sent_row.set_title(&i18n("Sent"));
        {
            let sender = sender.clone();
            rail_fold_sent_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldSent(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_sent_row);
        let rail_fold_drafts_row = adw::SwitchRow::default();
        rail_fold_drafts_row.set_title(&i18n("Drafts"));
        {
            let sender = sender.clone();
            rail_fold_drafts_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldDrafts(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_drafts_row);
        let rail_fold_archive_row = adw::SwitchRow::default();
        rail_fold_archive_row.set_title(&i18n("Archive"));
        {
            let sender = sender.clone();
            rail_fold_archive_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldArchive(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_archive_row);
        let rail_fold_junk_row = adw::SwitchRow::default();
        rail_fold_junk_row.set_title(&i18n("Junk"));
        {
            let sender = sender.clone();
            rail_fold_junk_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldJunk(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_junk_row);
        let rail_fold_trash_row = adw::SwitchRow::default();
        rail_fold_trash_row.set_title(&i18n("Trash"));
        {
            let sender = sender.clone();
            rail_fold_trash_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldTrash(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_trash_row);
        let rail_fold_snoozed_row = adw::SwitchRow::default();
        rail_fold_snoozed_row.set_title(&i18n("Snoozed"));
        {
            let sender = sender.clone();
            rail_fold_snoozed_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldSnoozed(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_snoozed_row);
        let rail_fold_filtered_row = adw::SwitchRow::default();
        rail_fold_filtered_row.set_title(&i18n("Filters"));
        {
            let sender = sender.clone();
            rail_fold_filtered_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldFiltered(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_filtered_row);
        let rail_fold_tags_row = adw::SwitchRow::default();
        rail_fold_tags_row.set_title(&i18n("Tags"));
        {
            let sender = sender.clone();
            rail_fold_tags_row.connect_active_notify(move |row| {
                sender.input(PrefInput::ToggleRailFoldTags(row.is_active()));
            });
        }
        rail_fold_row.add_row(&rail_fold_tags_row);
        icon_rail_group.add(&rail_fold_row);
        page.add(&icon_rail_group);
        Self {
=======
        relm4::view! {
            page = adw::PreferencesPage {
                add = &adw::PreferencesGroup {
                    set_title: &i18n("Layout"),

                    // The account rail is the layout; this switch is the
                    // way back to the sidebar from before it.
                    #[name = "account_rail_row"]
                    adw::SwitchRow {
                        // Kept current by update_view.
                        set_active: !model.account_rail,
                        set_title: &i18n("Classic layout"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleAccountRail(!row.is_active()));
                        },
                    },

                    #[name = "show_accounts_row"]
                    adw::SwitchRow {
                        // Kept current by update_view. Without a unified
                        // section to work from, the accounts stay.
                        set_active: model.show_accounts,
                        set_sensitive: model.show_accounts_allowed,
                        set_title: &i18n("Show accounts"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleShowAccounts(row.is_active()));
                        },
                    },

                    #[name = "compose_button_row"]
                    adw::SwitchRow {
                        // Kept current by update_view.
                        set_active: model.compose_button,
                        set_title: &i18n("Show New Message button"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleComposeButton(row.is_active()));
                        },
                    },

                    #[name = "refresh_place_row"]
                    adw::ComboRow {
                        // The classic layout has no strip to put it in.
                        set_sensitive: model.account_rail,
                        set_title: &i18n("Refresh button position"),
                        connect_selected_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetRefreshBottom(row.selected() == 1));
                        },
                    },

                    #[name = "rail_hold_lists_row"]
                    adw::SwitchRow {
                        // The classic icon rail does this already.
                        set_sensitive: model.account_rail,
                        set_title: &i18n("Show folders on long press in rail"),
                        set_subtitle: &i18n("Disabled when sidebar is expanded"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetRailHoldLists(row.is_active()));
                        },
                    },

                    #[name = "start_view_row"]
                    adw::ComboRow {
                        set_title: &i18n("Open at startup"),
                        connect_selected_notify[sender] => move |row| {
                            sender.input(PrefInput::ChangeStartView(row.selected()));
                        },
                    },

                    #[name = "remember_sidebar_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Remember the sidebar layout"),
                        set_subtitle: &i18n("Off starts every launch folded up."),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetRememberSidebar(row.is_active()));
                        },
                    },

                    #[name = "sidebar_hover_expand_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Show the sidebar when hovering its button"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetSidebarHoverExpand(row.is_active()));
                        },
                    },

                    #[name = "rail_dots_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Unread dots instead of counts on rail"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetRailDots(row.is_active()));
                        },
                    },
                },

                add = &adw::PreferencesGroup {
                    set_title: &i18n("Folders"),

                    #[name = "folder_sort_row"]
                    adw::ComboRow {
                        set_title: &i18n("Folder order"),
                        set_subtitle: &i18n("Dragging a folder switches to Custom Order."),
                        connect_selected_notify[sender] => move |row| {
                            sender.input(PrefInput::ChangeFolderSort(row.selected()));
                        },
                    },

                    #[name = "chevron_side_row"]
                    adw::ComboRow {
                        set_title: &i18n("Chevron placement"),
                        connect_selected_notify[sender] => move |row| {
                            sender.input(PrefInput::ChangeChevronSide(row.selected()));
                        },
                    },

                    #[name = "account_click_row"]
                    adw::SwitchRow {
                        // The account rail's accounts never fold.
                        set_sensitive: !model.account_rail,
                        set_title: &i18n("Fold accounts with one click"),
                        set_subtitle: &i18n("Off, only the chevron or a double click folds an account."),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetAccountClickFolds(row.is_active()));
                        },
                    },

                    #[name = "message_totals_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Show message totals"),
                        set_subtitle: &i18n("Beside each folder's unread count."),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetMessageTotals(row.is_active()));
                        },
                    },

                    #[name = "trash_junk_unread_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Show unread counts on Trash and Junk"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetTrashJunkUnread(row.is_active()));
                        },
                    },

                    #[name = "seen_counts_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Highlight only new unread mail"),
                        set_subtitle: &i18n("A count turns gray once you have looked at the folder."),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetSeenCounts(row.is_active()));
                        },
                    },
                },

                add = &adw::PreferencesGroup {
                    set_title: &i18n("Unified"),
                    set_description: Some(
                        &i18n("Shown only with more than one account."),
                    ),

                    #[name = "unified_enabled_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Show unified section"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedEnabled(row.is_active()));
                        },
                    },

                    #[name = "show_unified_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Inboxes"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleShowUnified(row.is_active()));
                        },
                    },

                    #[name = "unified_starred_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Starred"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedStarred(row.is_active()));
                        },
                    },

                    #[name = "unified_sent_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Sent"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedSent(row.is_active()));
                        },
                    },

                    #[name = "unified_drafts_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Drafts"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedDrafts(row.is_active()));
                        },
                    },

                    #[name = "unified_archive_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Archive"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedArchive(row.is_active()));
                        },
                    },

                    #[name = "unified_junk_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Junk"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedJunk(row.is_active()));
                        },
                    },

                    #[name = "unified_trash_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Trash"),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedTrash(row.is_active()));
                        },
                    },

                    #[name = "unified_snoozed_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Snoozed"),
                        set_subtitle: &i18n("Shown only while mail is snoozed."),
                        connect_active_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleUnifiedSnoozed(row.is_active()));
                        },
                    },

                    #[name = "favorites_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Favorites"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetFavoritesEnabled(row.is_active()));
                        },
                    },

                    #[name = "filters_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Filters"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetFiltersEnabled(row.is_active()));
                        },
                    },

                    #[name = "tags_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Tags"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetTagsEnabled(row.is_active()));
                        },
                    },

                    #[name = "unified_chips_row"]
                    adw::ExpanderRow {
                        set_title: &i18n("Unread counts"),
                        set_subtitle: &i18n("Shown on the unified rows while they are folded up."),
                        set_expanded: false,

                        #[name = "unified_chip_all_inboxes_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Inboxes"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleUnifiedChipAllInboxes(row.is_active()));
                            },
                        },
                        #[name = "unified_chip_starred_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Starred"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleUnifiedChipStarred(row.is_active()));
                            },
                        },
                        #[name = "unified_chip_drafts_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Drafts"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleUnifiedChipDrafts(row.is_active()));
                            },
                        },
                        #[name = "unified_chip_archive_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Archive"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleUnifiedChipArchive(row.is_active()));
                            },
                        },
                        #[name = "unified_chip_junk_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Junk"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleUnifiedChipJunk(row.is_active()));
                            },
                        },
                        #[name = "unified_chip_trash_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Trash"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleUnifiedChipTrash(row.is_active()));
                            },
                        },
                        #[name = "unified_chip_snoozed_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Snoozed"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleUnifiedChipSnoozed(row.is_active()));
                            },
                        },
                    },
                },

                add = &adw::PreferencesGroup {
                    set_title: &i18n("Footer"),

                    #[name = "show_attachments_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Attachments"),
                        set_subtitle: &i18n("Every account’s attachments in one place."),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetAttachmentsRow(row.is_active()));
                        },
                    },

                    #[name = "show_calendar_row"]
                    adw::SwitchRow {
                        // The same switch as Settings → Calendars' first,
                        // bound to it when that page is built.
                        set_title: &i18n("Calendars"),
                    },

                    #[name = "show_contacts_row"]
                    adw::SwitchRow {
                        // The same switch as Settings → Contacts' first,
                        // bound to it when that page is built.
                        set_title: &i18n("Contacts"),
                    },
                },

                #[name = "icon_rail_group"]
                add = &adw::PreferencesGroup {
                    set_title: &i18n("Icon rail"),
                    set_description: Some(&i18n("Only used when Classic Layout is enabled.")),
                    // The account rail takes the icon rail's place.
                    set_sensitive: !model.account_rail,

                    #[name = "remember_rail_row"]
                    adw::SwitchRow {
                        set_title: &i18n("Remember icon rail state"),
                        connect_active_notify[sender] => move |row| {
                            let _ = sender.output(PrefOutput::SetRememberRail(row.is_active()));
                        },
                    },

                    #[name = "rail_fold_row"]
                    adw::ExpanderRow {
                        set_title: &i18n("Fold up expanded items"),
                        set_subtitle: &i18n("The items below start folded up in the rail. Long-press to open one."),
                        set_show_enable_switch: true,
                        set_expanded: false,
                        connect_enable_expansion_notify[sender] => move |row| {
                            sender.input(PrefInput::ToggleRailFoldEnabled(row.enables_expansion()));
                        },

                        #[name = "rail_fold_accounts_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("All accounts"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldAccounts(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_all_inboxes_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Inboxes"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldAllInboxes(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_starred_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Starred"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldStarred(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_sent_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Sent"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldSent(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_drafts_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Drafts"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldDrafts(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_archive_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Archive"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldArchive(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_junk_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Junk"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldJunk(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_trash_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Trash"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldTrash(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_snoozed_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Snoozed"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldSnoozed(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_filtered_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Filters"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldFiltered(row.is_active()));
                            },
                        },
                        #[name = "rail_fold_tags_row"]
                        add_row = &adw::SwitchRow {
                            set_title: &i18n("Tags"),
                            connect_active_notify[sender] => move |row| {
                                sender.input(PrefInput::ToggleRailFoldTags(row.is_active()));
                            },
                        },
                    },
                },
            }
        }
        let built = Self {
>>>>>>> theirs
            page,
            start_view_row,
            show_accounts_row,
            compose_button_row,
            refresh_place_row,
            rail_hold_lists_row,
            account_rail_row,
            folder_sort_row,
            chevron_side_row,
            account_click_row,
            show_attachments_row,
            show_calendar_row,
            show_contacts_row,
            sidebar_hover_expand_row,
            remember_sidebar_row,
            remember_rail_row,
            seen_counts_row,
            message_totals_row,
            trash_junk_unread_row,
            unified_enabled_row,
            show_unified_row,
            unified_starred_row,
            unified_sent_row,
            unified_drafts_row,
            unified_archive_row,
            unified_junk_row,
            unified_trash_row,
            unified_snoozed_row,
            favorites_row,
            filters_row,
            tags_row,
            unified_chips_row,
            unified_chip_all_inboxes_row,
            unified_chip_starred_row,
            unified_chip_drafts_row,
            unified_chip_archive_row,
            unified_chip_junk_row,
            unified_chip_trash_row,
            unified_chip_snoozed_row,
            rail_dots_row,
            icon_rail_group,
            rail_fold_row,
            rail_fold_accounts_row,
            rail_fold_all_inboxes_row,
            rail_fold_starred_row,
            rail_fold_sent_row,
            rail_fold_drafts_row,
            rail_fold_archive_row,
            rail_fold_junk_row,
            rail_fold_trash_row,
            rail_fold_snoozed_row,
            rail_fold_filtered_row,
            rail_fold_tags_row,
        };
        built.sync_layout(model.account_rail);
        built
    }

    /// Grey out what the layout in use leaves without effect, with a
    /// tooltip saying which layout that is: insensitive rows explain
    /// nothing by themselves.
    fn sync_layout(&self, account_rail: bool) {
        let classic_tip = (!account_rail).then(|| i18n("Disabled when classic layout is enabled"));
        let standard_tip = account_rail.then(|| i18n("Disabled when standard layout is enabled"));
        for row in [
            self.refresh_place_row.upcast_ref::<gtk::Widget>(),
            self.rail_hold_lists_row.upcast_ref(),
        ] {
            row.set_sensitive(account_rail);
            row.set_tooltip_text(classic_tip.as_deref());
        }
        for row in [
            self.account_click_row.upcast_ref::<gtk::Widget>(),
            self.icon_rail_group.upcast_ref(),
        ] {
            row.set_sensitive(!account_rail);
            row.set_tooltip_text(standard_tip.as_deref());
        }
    }

    /// The view's `#[watch]` setters for this page, in the order the
    /// view had them (see the module comment of `pages`).
    pub(in crate::ui::preferences) fn update_view(&self, model: &Preferences) {
        self.show_accounts_row.set_active(model.show_accounts);
        self.show_accounts_row
            .set_sensitive(model.show_accounts_allowed);
        self.compose_button_row.set_active(model.compose_button);
        self.account_rail_row.set_active(!model.account_rail);
        self.sync_layout(model.account_rail);
        // The unified section's switch: off, or with one account, it greys
        // out the unified rows and where Favorites, Filters and Tags go.
        let rows_on = model.unified_available && model.unified_enabled;
        // The Unified group: its switch greyed out with one account, and
        // its rows with it, or while it is off.
        self.unified_enabled_row.set_active(model.unified_enabled);
        self.unified_enabled_row
            .set_sensitive(model.unified_available);
        for row in [
            self.show_unified_row.upcast_ref::<gtk::Widget>(),
            self.unified_starred_row.upcast_ref(),
            self.unified_sent_row.upcast_ref(),
            self.unified_drafts_row.upcast_ref(),
            self.unified_archive_row.upcast_ref(),
            self.unified_junk_row.upcast_ref(),
            self.unified_trash_row.upcast_ref(),
            self.unified_snoozed_row.upcast_ref(),
            self.favorites_row.upcast_ref(),
            self.filters_row.upcast_ref(),
            self.tags_row.upcast_ref(),
            self.unified_chips_row.upcast_ref(),
        ] {
            row.set_sensitive(rows_on);
        }
    }
}
