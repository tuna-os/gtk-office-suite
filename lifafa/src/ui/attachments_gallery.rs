//! Attachments gallery: a grid of every cached attachment across the connected
//! inboxes, with a lightbox preview (prev/next, open, go to message).
//!
//! Data comes from the SQLite cache (what the background prefetch has already
//! downloaded), fed in a page at a time via [`GalleryInput::Page`]. Image attachments and PDFs
//! (rendered from their first page) show as thumbnails; other files show a type
//! icon. Clicking a cell opens a large overlay preview.

use adw::prelude::*;
use gtk::glib;
use crate::relm::prelude::*;

use std::collections::HashMap;

use crate::i18n::i18n;
use crate::models::{GalleryItem, GallerySort};

mod cell;
mod items;
mod labels;
mod lightbox;
mod msg;
mod phone;
mod ratio_box;
mod scope;
mod side;
mod table;
mod update;
mod versions;

use cell::build_cell;
pub(crate) use cell::{deleting_label, deleting_over, deleting_veil, fade_out};
use labels::{caption, column_header, count_text, scan_text};
use msg::key_of;
pub(crate) use msg::{FileKey, GalleryInput, GalleryOutput, GalleryRequest};

use crate::ui::attachment_io::open_bytes;
use crate::ui::lightbox::{loading_spinner, Shown};
use crate::ui::pdf_pages::PdfPages;
use crate::ui::thumbnails::{
    icon_color_class, icon_for, is_pdf_name, spawn_thumbnail_render, thumbnail_spinner,
    thumbnail_texture, Thumbnail,
};
use ratio_box::RatioBox;
pub(crate) use scope::{GalleryAccount, GalleryFolder};
use table::build_row;

/// Width of the table's trailing quick-actions column (three icon buttons);
/// the header carries a spacer of the same width so the columns line up.
const TABLE_ACTIONS_WIDTH: i32 = 100;

/// How many attachments one page holds. Big enough that scrolling rarely waits,
/// small enough that the first screen appears at once and a page's worth of
/// cached thumbnails is not a burden.
const PAGE_SIZE: u32 = 120;

/// How close to the end of the list the scroll has to come before the next page
/// is asked for, in px. Roughly two rows of thumbnails, so the page is usually
/// already there by the time the user reaches it.
const LOAD_MORE_MARGIN: f64 = 700.0;

/// How long typing has to pause before the search runs, in ms. Each search is a
/// query over the whole archive and a rebuilt grid, so running one per keystroke
/// would spend most of its time on words half-typed.
const SEARCH_DEBOUNCE_MS: u32 = 250;

pub(crate) struct AttachmentsGallery {
    /// The pages loaded so far, already filtered and ordered by the database.
    /// This is a window onto `total`, not the whole set: an archive of two
    /// decades holds far more attachments than the UI can hold widgets for, so
    /// the list grows a page at a time as the view is scrolled.
    all_items: Vec<GalleryItem>,
    /// How many attachments match the current query in total, across every
    /// page — what the footer counts and how `has_more` is known.
    total: u32,
    /// A page request is in flight; the footer shows its spinner and no second
    /// request is sent until it lands.
    loading_more: bool,
    /// Messages the scan has still to describe across the folders in scope.
    /// Non-zero means the gallery is not yet showing everything there is.
    scan_remaining: u32,
    /// An attachment that was never downloaded is on its way from the server.
    fetching: bool,
    query: String,
    sort: GallerySort,
    /// Index into `items` currently shown in the lightbox, if any.
    preview: Option<usize>,
    /// What the lightbox shows for the current item.
    shown: Shown,
    /// Holds the PDF while one is shown.
    pages: PdfPages,
    loading: bool,
    /// Show the sortable table instead of the thumbnail grid (persisted).
    view_table: bool,
    /// The most thumbnails to a row, from the size slider (persisted):
    /// fewer is bigger.
    columns: u32,
    /// The window is in the phone layout (#728): two thumbnails to a row,
    /// and the table keeps only the name and the size.
    phone: bool,
    /// The footer type dropdown's row: 0 = all, then one bucket per row.
    type_filter: u32,
    /// Show only one account's attachments; `None` shows every account. Unlike
    /// the folder scope this is a view filter, not a setting, so it resets to
    /// "All accounts" each time the gallery is opened.
    account_filter: Option<u32>,
    /// Every account and the folders it offers, as fed by the app.
    accounts: Vec<GalleryAccount>,
    /// Pull from Archive folders (persisted master switch).
    include_archive: bool,
    /// Pull from folders that are neither Inbox nor Archive (persisted).
    include_other: bool,
    /// The folders the user ticked or unticked by hand, overriding
    /// [`kind_default`]: account id -> path -> on. Persisted.
    overrides: HashMap<u32, HashMap<String, bool>>,
    /// Effective per-folder verdict, recomputed from the master switches and
    /// `overrides` whenever either changes, so filtering is a lookup.
    included: HashMap<u32, HashMap<String, bool>>,
    /// Debounce for the size slider — one rebuild after the drag settles.
    resize_timer: Option<glib::SourceId>,
    /// Debounce for the search box — one query after the typing settles.
    query_timer: Option<glib::SourceId>,
    flow: gtk::FlowBox,
    /// The table view's rows (the grid's sibling stack page).
    table: gtk::ListBox,
    /// The folder list inside the footer's "Folders" popover, rebuilt whenever
    /// the account/folder set changes.
    folder_list: gtk::ListBox,
    /// The account filter dropdown's model: "All accounts" then one row per
    /// account, in `accounts` order.
    account_names: gtk::StringList,
    /// The component's root widget, used to anchor the right-click context menu.
    root: gtk::Widget,
    /// Files being deleted from the server (#289), drawn pale red with
    /// "Deleting…" until the server answers.
    deleting: Vec<FileKey>,
    /// The search and the footer's controls are in the sidebar beside the
    /// account rail, in these boxes (see `side`).
    in_sidebar: bool,
    side: side::SideSlots,
    /// What is known of files' versions, when they are grouped (#841).
    versions: versions::Versions,
    version_bar: lightbox::VersionBar,
}

/// The gallery's widgets: the ones other code reaches by field, and the ones
/// that follow the model, which `apply` sets from it at build and after every
/// message. This is what `#[relm4::component]`'s `view!` block and its
/// `#[watch]` attributes used to generate.
pub(crate) struct AttachmentsGalleryWidgets {
    toolbar: gtk::Box,
    search_entry: gtk::SearchEntry,
    stack: gtk::Stack,
    name_header: gtk::Label,
    sender_header: gtk::Label,
    type_header: gtk::Label,
    date_header: gtk::Label,
    size_header: gtk::Label,
    phone_spinner: gtk::Spinner,
    filter_button: gtk::MenuButton,
    filter_column: gtk::Box,
    sender_button: gtk::Button,
    type_button: gtk::Button,
    date_button: gtk::Button,
    footer: gtk::ActionBar,
    wrap: adw::WrapBox,
    view_toggles: gtk::Box,
    grid_toggle: gtk::ToggleButton,
    grid_handler: glib::SignalHandlerId,
    table_toggle: gtk::ToggleButton,
    table_handler: glib::SignalHandlerId,
    account_dropdown: gtk::DropDown,
    folders_button: gtk::MenuButton,
    folders_box: gtk::Box,
    archive_row: adw::SwitchRow,
    archive_handler: glib::SignalHandlerId,
    other_row: adw::SwitchRow,
    other_handler: glib::SignalHandlerId,
    type_dropdown: gtk::DropDown,
    sort_dropdown: gtk::DropDown,
    count_label: gtk::Label,
    status_box: gtk::Box,
    status_spinner: gtk::Spinner,
    status_label: gtk::Label,
    size_scale: gtk::Scale,
    lightbox: gtk::Box,
    lightbox_title: gtk::Label,
    prev_button: gtk::Button,
    next_button: gtk::Button,
    preview_stack: gtk::Stack,
    preview_picture: gtk::Picture,
    file_icon: gtk::Image,
    file_name: gtk::Label,
    no_preview: gtk::Label,
    caption_label: gtk::Label,
    open_button: gtk::Button,
}

impl AttachmentsGalleryWidgets {
    /// Everything that was `#[watch]`ed: set from the model.
    fn apply(&self, model: &AttachmentsGallery) {
        let show_chrome = model.show_chrome();
        // Beside the account rail its search is the sidebar's.
        self.toolbar
            .set_visible(show_chrome && (model.phone || !model.in_sidebar));
        // On a phone the footer gives way to the spinner and the filter
        // button (#728).
        let busy = model.loading_more || model.scan_remaining > 0;
        self.phone_spinner.set_visible(model.phone && busy);
        self.phone_spinner.set_spinning(model.phone && busy);
        self.phone_spinner
            .set_tooltip_text(Some(&scan_text(model.loading_more, model.scan_remaining)));
        self.filter_button.set_visible(model.phone);
        for button in [&self.sender_button, &self.type_button, &self.date_button] {
            button.set_visible(!model.phone);
        }
        // The slider's count; a narrow window fits fewer, down to one.
        model
            .flow
            .set_max_children_per_line(if model.phone { 8 } else { model.columns });
        self.stack.set_visible_child_name(model.page());
        self.name_header.set_label(&column_header(
            &i18n("Name"),
            model.sort,
            GallerySort::Name,
            GallerySort::NameDesc,
        ));
        self.sender_header.set_label(&column_header(
            &i18n("Sender"),
            model.sort,
            GallerySort::Sender,
            GallerySort::SenderDesc,
        ));
        self.type_header.set_label(&column_header(
            &i18n("Type"),
            model.sort,
            GallerySort::Type,
            GallerySort::TypeDesc,
        ));
        self.date_header.set_label(&column_header(
            &i18n("Date"),
            model.sort,
            GallerySort::Oldest,
            GallerySort::Newest,
        ));
        self.size_header.set_label(&column_header(
            &i18n("Size"),
            model.sort,
            GallerySort::Smallest,
            GallerySort::Largest,
        ));
        // Its controls are the sidebar's beside the account rail.
        self.footer
            .set_revealed(show_chrome && !model.phone && !model.in_sidebar);

        self.grid_toggle.block_signal(&self.grid_handler);
        self.grid_toggle.set_active(!model.view_table);
        self.grid_toggle.unblock_signal(&self.grid_handler);
        self.table_toggle.block_signal(&self.table_handler);
        self.table_toggle.set_active(model.view_table);
        self.table_toggle.unblock_signal(&self.table_handler);

        // Pointless with one account, and it would be the only control there
        // that could never change anything.
        self.account_dropdown.set_visible(model.accounts.len() > 1);
        self.archive_row.block_signal(&self.archive_handler);
        self.archive_row.set_active(model.include_archive);
        self.archive_row.unblock_signal(&self.archive_handler);
        self.other_row.block_signal(&self.other_handler);
        self.other_row.set_active(model.include_other);
        self.other_row.unblock_signal(&self.other_handler);

        self.count_label.set_visible(!model.phone);
        self.count_label
            .set_label(&count_text(model.all_items.len(), model.total as usize));
        self.status_box.set_visible(busy);
        self.status_spinner.set_spinning(busy);
        self.status_label
            .set_label(&scan_text(model.loading_more, model.scan_remaining));
        self.size_scale
            .set_visible(!model.view_table && !model.phone);

        // The lightbox.
        let current = model.current();
        self.lightbox.set_visible(model.preview.is_some());
        let name = current.map(|i| i.name.clone()).unwrap_or_default();
        self.lightbox_title.set_label(&name);
        let several = model.all_items.len() > 1;
        self.prev_button.set_sensitive(several);
        self.next_button.set_sensitive(several);
        self.preview_stack
            .set_visible_child_name(if model.preview_texture.is_some() {
                "image"
            } else if !model.preview_failed
                && current.is_some_and(|i| is_pdf_name(&i.name) && i.data.is_some())
            {
                // A PDF whose full-size render is still on its way.
                "rendering"
            } else {
                "file"
            });
        self.preview_picture
            .set_paintable(model.preview_texture.as_ref());
        self.file_icon
            .set_icon_name(current.map(|i| icon_for(&i.name)));
        self.file_icon.set_css_classes(&[
            "gallery-file-icon",
            current
                .map(|i| icon_color_class(&i.name))
                .unwrap_or("ftype-generic"),
        ]);
        self.file_name.set_label(&name);
        self.no_preview.set_visible(model.preview_failed);
        self.caption_label
            .set_label(&current.map(caption).unwrap_or_default());
        self.open_button
            .set_sensitive(current.is_some_and(|i| i.data.is_some()));
    }
}

/// A scroller over `child` that asks for the next page near its end.
fn paging_scroller(
    sender: &ComponentSender<AttachmentsGallery>,
    child: &impl IsA<gtk::Widget>,
) -> gtk::ScrolledWindow {
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(child));
    let tx = sender.input_sender().clone();
    scroller.connect_edge_reached(move |_, pos| {
        if pos == gtk::PositionType::Bottom {
            tx.emit(GalleryInput::LoadMore);
        }
    });
    let tx = sender.input_sender().clone();
    scroller.vadjustment().connect_value_changed(move |a| {
        if near_end(a) {
            tx.emit(GalleryInput::LoadMore);
        }
    });
    scroller
}

/// A flat, sortable column header button around `label`.
fn header_button(
    sender: &ComponentSender<AttachmentsGallery>,
    label: &gtk::Label,
    column: u8,
    width: Option<i32>,
) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("flat");
    match width {
        Some(w) => {
            button.set_width_request(w);
            button.set_hexpand(false);
        }
        None => button.set_hexpand(true),
    }
    button.set_child(Some(label));
    let tx = sender.input_sender().clone();
    button.connect_clicked(move |_| tx.emit(GalleryInput::SortColumn(column)));
    button
}

fn dropdown(tooltip: &str, labels: &[String]) -> gtk::DropDown {
    let d = gtk::DropDown::new(
        Some(gtk::StringList::new(
            &labels.iter().map(String::as_str).collect::<Vec<_>>(),
        )),
        gtk::Expression::NONE,
    );
    d.set_tooltip_text(Some(tooltip));
    d
}

fn text_button(label: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.set_label(label);
    b
}

/// Builds the widget tree under `root` (the overlay).
fn build_widgets(
    root: &gtk::Overlay,
    sender: &ComponentSender<AttachmentsGallery>,
    model: &AttachmentsGallery,
) -> AttachmentsGalleryWidgets {
    root.add_css_class("attachments-gallery");
    let tx = sender.input_sender().clone();

    // Base layer: a search/sort toolbar above the scrolling grid.
    let base = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_child(Some(&base));

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    toolbar.add_css_class("gallery-toolbar");
    let search_entry = gtk::SearchEntry::new();
    search_entry.set_hexpand(true);
    search_entry.set_placeholder_text(Some(&i18n("Search by sender, subject, type, filename…")));
    let t = tx.clone();
    search_entry.connect_search_changed(move |e| {
        t.emit(GalleryInput::SetQuery(e.text().to_string()));
    });
    toolbar.append(&search_entry);

    // On a phone the footer gives way to these (#728): what the network is
    // doing, and its controls in one sheet.
    let phone_spinner = gtk::Spinner::new();
    phone_spinner.set_valign(gtk::Align::Center);
    toolbar.append(&phone_spinner);
    let filter_button = gtk::MenuButton::new();
    filter_button.set_icon_name("filter-symbolic");
    filter_button.set_tooltip_text(Some(&i18n("Sort and filter attachments")));
    filter_button.set_valign(gtk::Align::Center);
    filter_button.add_css_class("flat");
    let filter_popover = gtk::Popover::new();
    let filter_sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    filter_sheet.add_css_class("sort-filter-popover");
    let filter_column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    filter_column.add_css_class("sort-filter-column");
    filter_sheet.append(&filter_column);
    filter_popover.set_child(Some(&filter_sheet));
    filter_button.set_popover(Some(&filter_popover));
    toolbar.append(&filter_button);
    base.append(&toolbar);

    let stack = gtk::Stack::new();
    stack.set_vexpand(true);
    base.append(&stack);

    let loading = gtk::Box::new(gtk::Orientation::Vertical, 14);
    loading.set_halign(gtk::Align::Center);
    loading.set_valign(gtk::Align::Center);
    let spinner = gtk::Spinner::new();
    spinner.set_spinning(true);
    spinner.set_width_request(36);
    spinner.set_height_request(36);
    loading.append(&spinner);
    let loading_label = gtk::Label::new(Some(&i18n("Loading attachments…")));
    loading_label.add_css_class("dim-label");
    loading.append(&loading_label);
    stack.add_named(&loading, Some("loading"));

    let empty = adw::StatusPage::new();
    empty.set_icon_name(Some("mail-attachment-symbolic"));
    empty.set_title(&i18n("No attachments"));
    empty.set_description(Some(&i18n(
        "Attachments from your inboxes will appear here.",
    )));
    stack.add_named(&empty, Some("empty"));

    let noresults = adw::StatusPage::new();
    noresults.set_icon_name(Some("system-search-symbolic"));
    noresults.set_title(&i18n("No matching attachments"));
    noresults.set_description(Some(&i18n(
        "Try a different search, or check which accounts and folders the footer is pulling from.",
    )));
    stack.add_named(&noresults, Some("noresults"));

    let flow = &model.flow;
    flow.set_valign(gtk::Align::Start);
    flow.set_max_children_per_line(8);
    flow.set_min_children_per_line(1);
    flow.set_row_spacing(14);
    flow.set_column_spacing(14);
    flow.set_homogeneous(true);
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_activate_on_single_click(true);
    flow.add_css_class("gallery-flow");
    let t = tx.clone();
    flow.connect_child_activated(move |_, child| {
        t.emit(GalleryInput::Activate(child.index() as u32));
    });
    stack.add_named(&paging_scroller(sender, flow), Some("grid"));

    // Table view: fixed sortable column headers over the rows.
    let table_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    header.add_css_class("gallery-table-header");
    // Aligns the headers with the rows' leading thumbnail.
    let lead = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    lead.set_width_request(28);
    header.append(&lead);
    let header_label = |xalign: f32| {
        let l = gtk::Label::new(None);
        l.set_xalign(xalign);
        l
    };
    let name_header = header_label(0.0);
    let sender_header = header_label(0.0);
    let type_header = header_label(0.0);
    let date_header = header_label(0.0);
    let size_header = header_label(1.0);
    // Only Name expands, as in the rows: a header that also took spare width
    // (a child's hexpand propagates to its button) would shift every column
    // between them off its cells.
    header.append(&header_button(sender, &name_header, 0, None));
    // A phone keeps the name and the size (#728).
    let sender_button = header_button(sender, &sender_header, 1, Some(170));
    let type_button = header_button(sender, &type_header, 4, Some(90));
    let date_button = header_button(sender, &date_header, 2, Some(110));
    header.append(&sender_button);
    header.append(&type_button);
    header.append(&date_button);
    header.append(&header_button(sender, &size_header, 3, Some(90)));
    // Aligns with the rows' trailing actions column.
    let trail = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    trail.set_width_request(TABLE_ACTIONS_WIDTH);
    header.append(&trail);
    table_page.append(&header);

    let table = &model.table;
    table.set_selection_mode(gtk::SelectionMode::None);
    table.set_activate_on_single_click(true);
    table.add_css_class("gallery-table");
    let t = tx.clone();
    table.connect_row_activated(move |_, row| {
        t.emit(GalleryInput::Activate(row.index() as u32));
    });
    table_page.append(&paging_scroller(sender, table));
    stack.add_named(&table_page, Some("table"));

    // Footer: view toggle, filtering/ordering, size, count — the gallery's
    // controls in one place, out of the content's way.
    let footer = gtk::ActionBar::new();
    footer.add_css_class("gallery-footer");
    // The controls wrap to a second line where one is too narrow for them,
    // as on a phone (#728).
    let wrap = adw::WrapBox::new();
    wrap.set_child_spacing(6);
    wrap.set_line_spacing(6);
    let view_toggles = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    view_toggles.add_css_class("linked");
    let grid_toggle = gtk::ToggleButton::new();
    grid_toggle.set_icon_name("view-grid-symbolic");
    grid_toggle.set_tooltip_text(Some(&i18n("Show as thumbnails")));
    let t = tx.clone();
    let grid_handler = grid_toggle.connect_clicked(move |_| {
        t.emit(GalleryInput::SetViewTable(false));
    });
    let table_toggle = gtk::ToggleButton::new();
    table_toggle.set_icon_name("view-list-bullet-symbolic");
    table_toggle.set_tooltip_text(Some(&i18n("Show as a list")));
    let t = tx.clone();
    let table_handler = table_toggle.connect_clicked(move |_| {
        t.emit(GalleryInput::SetViewTable(true));
    });
    view_toggles.append(&grid_toggle);
    view_toggles.append(&table_toggle);
    wrap.append(&view_toggles);

    // Scope: which account and which folders feed the gallery.
    let account_dropdown =
        gtk::DropDown::new(Some(model.account_names.clone()), gtk::Expression::NONE);
    account_dropdown.set_tooltip_text(Some(&i18n("Show only this account")));
    let t = tx.clone();
    account_dropdown.connect_selected_notify(move |d| {
        t.emit(GalleryInput::SetAccountFilter(d.selected()));
    });
    wrap.append(&account_dropdown);

    let folders_button = gtk::MenuButton::new();
    folders_button.set_icon_name("folder-symbolic");
    folders_button.set_tooltip_text(Some(&i18n("Folders to pull from")));
    let popover = gtk::Popover::new();
    popover.add_css_class("gallery-folders-popover");
    let folders_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
    folders_box.set_width_request(320);
    let switches = gtk::ListBox::new();
    switches.add_css_class("boxed-list");
    switches.set_selection_mode(gtk::SelectionMode::None);
    let archive_row = adw::SwitchRow::new();
    archive_row.set_title(&i18n("Include Archive"));
    let t = tx.clone();
    let archive_handler = archive_row.connect_active_notify(move |r| {
        t.emit(GalleryInput::SetIncludeArchive(r.is_active()));
    });
    let other_row = adw::SwitchRow::new();
    other_row.set_title(&i18n("Include other folders"));
    other_row.set_subtitle(&i18n("Everything that is not an inbox or an archive"));
    let t = tx.clone();
    let other_handler = other_row.connect_active_notify(move |r| {
        t.emit(GalleryInput::SetIncludeOther(r.is_active()));
    });
    switches.append(&archive_row);
    switches.append(&other_row);
    folders_box.append(&switches);
    let pulling = gtk::Label::new(Some(&i18n("Pulling attachments from")));
    pulling.set_xalign(0.0);
    pulling.add_css_class("heading");
    folders_box.append(&pulling);
    let folder_scroll = gtk::ScrolledWindow::new();
    folder_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    folder_scroll.set_propagate_natural_height(true);
    folder_scroll.set_max_content_height(380);
    // The scroller is the rounded card, and the list scrolls inside it: a
    // boxed list in a scroller has its corners and shadow cut at the
    // scroller's edges.
    folder_scroll.add_css_class("card");
    folder_scroll.add_css_class("gallery-folders-scroller");
    folder_scroll.set_overflow(gtk::Overflow::Hidden);
    let folder_list = &model.folder_list;
    folder_list.add_css_class("gallery-folders-list");
    folder_list.set_selection_mode(gtk::SelectionMode::None);
    folder_scroll.set_child(Some(folder_list));
    folders_box.append(&folder_scroll);
    popover.set_child(Some(&folders_box));
    folders_button.set_popover(Some(&popover));
    wrap.append(&folders_button);

    let type_dropdown = dropdown(
        &i18n("Show only this type"),
        &[
            i18n("All types"),
            i18n("Images"),
            i18n("PDFs"),
            i18n("Documents"),
            i18n("Archives"),
            i18n("Audio & Video"),
            i18n("Other"),
        ],
    );
    let t = tx.clone();
    type_dropdown.connect_selected_notify(move |d| {
        t.emit(GalleryInput::SetTypeFilter(d.selected()));
    });
    wrap.append(&type_dropdown);

    let sort_dropdown = dropdown(
        &i18n("Sort"),
        &[
            i18n("Newest first"),
            i18n("Oldest first"),
            i18n("Name (A–Z)"),
            i18n("Name (Z–A)"),
            i18n("Sender (A–Z)"),
            i18n("Sender (Z–A)"),
            i18n("Largest first"),
            i18n("Smallest first"),
            i18n("Type (A–Z)"),
            i18n("Type (Z–A)"),
        ],
    );
    sort_dropdown.set_selected(model.sort.index());
    let t = tx.clone();
    sort_dropdown.connect_selected_notify(move |d| {
        t.emit(GalleryInput::SetSort(d.selected()));
    });
    wrap.append(&sort_dropdown);
    footer.pack_start(&wrap);

    let count_label = gtk::Label::new(None);
    count_label.add_css_class("dim-label");
    footer.pack_end(&count_label);

    // What the network is doing, in the one place the gallery keeps its
    // status: a page on its way, or the scan still working back through the
    // archive.
    let status_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    status_box.set_valign(gtk::Align::Center);
    let status_spinner = gtk::Spinner::new();
    status_spinner.set_width_request(16);
    status_spinner.set_height_request(16);
    let status_label = gtk::Label::new(None);
    status_label.add_css_class("dim-label");
    status_box.append(&status_spinner);
    status_box.append(&status_label);
    footer.pack_end(&status_box);

    let size_scale = gtk::Scale::with_range(
        gtk::Orientation::Horizontal,
        1.0,
        crate::config::GALLERY_COLUMNS_MAX as f64,
        1.0,
    );
    // Toward the end, fewer to a row and so bigger.
    size_scale.set_inverted(true);
    size_scale.set_round_digits(0);
    size_scale.set_value(model.columns as f64);
    size_scale.set_increments(1.0, 1.0);
    size_scale.set_width_request(140);
    size_scale.set_draw_value(false);
    size_scale.set_tooltip_text(Some(&i18n("Thumbnail size")));
    let t = tx.clone();
    size_scale.connect_value_changed(move |s| {
        t.emit(GalleryInput::SetColumns(s.value()));
    });
    footer.pack_end(&size_scale);
    base.append(&footer);

    // Lightbox overlay, shown while previewing an item.
    let lightbox = gtk::Box::new(gtk::Orientation::Vertical, 0);
    lightbox.add_css_class("gallery-lightbox");
    root.add_overlay(&lightbox);

    // Top bar: title + close.
    let top = gtk::CenterBox::new();
    top.add_css_class("gallery-lightbox-bar");
    let lightbox_title = gtk::Label::new(None);
    lightbox_title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    lightbox_title.set_halign(gtk::Align::Start);
    lightbox_title.add_css_class("gallery-lightbox-title");
    top.set_start_widget(Some(&lightbox_title));
    let close = gtk::Button::from_icon_name("window-close-symbolic");
    close.set_tooltip_text(Some(&i18n("Close")));
    close.add_css_class("circular");
    close.add_css_class("flat");
    let t = tx.clone();
    close.connect_clicked(move |_| t.emit(GalleryInput::ClosePreview));
    top.set_end_widget(Some(&close));
    lightbox.append(&top);

    // Middle: prev  |  image/icon  |  next.
    let middle = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    middle.set_vexpand(true);
    let nav = |icon: &str, tooltip: &str, input: fn() -> GalleryInput| {
        let b = gtk::Button::from_icon_name(icon);
        b.set_tooltip_text(Some(tooltip));
        b.set_valign(gtk::Align::Center);
        b.add_css_class("circular");
        b.add_css_class("osd");
        let t = tx.clone();
        b.connect_clicked(move |_| t.emit(input()));
        b
    };
    let prev_button = nav("go-previous-symbolic", &i18n("Previous"), || {
        GalleryInput::Prev
    });
    let next_button = nav("go-next-symbolic", &i18n("Next"), || GalleryInput::Next);
    middle.append(&prev_button);

    let preview_stack = gtk::Stack::new();
    preview_stack.set_hexpand(true);
    preview_stack.set_vexpand(true);
    let preview_picture = gtk::Picture::new();
    preview_picture.set_can_shrink(true);
    preview_picture.set_content_fit(gtk::ContentFit::Contain);
    preview_stack.add_named(&preview_picture, Some("image"));
    let rendering = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    rendering.set_halign(gtk::Align::Center);
    rendering.set_valign(gtk::Align::Center);
    let render_spinner = gtk::Spinner::new();
    render_spinner.set_spinning(true);
    render_spinner.set_width_request(36);
    render_spinner.set_height_request(36);
    rendering.append(&render_spinner);
    preview_stack.add_named(&rendering, Some("rendering"));
    let file_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    file_page.add_css_class("gallery-lightbox-file");
    file_page.set_halign(gtk::Align::Center);
    file_page.set_valign(gtk::Align::Center);
    let file_icon = gtk::Image::new();
    file_icon.set_pixel_size(96);
    let file_name = gtk::Label::new(None);
    file_name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    file_name.add_css_class("title-3");
    let no_preview = gtk::Label::new(Some(&i18n("No preview available")));
    no_preview.add_css_class("dim-label");
    file_page.append(&file_icon);
    file_page.append(&file_name);
    file_page.append(&no_preview);
    preview_stack.add_named(&file_page, Some("file"));
    middle.append(&preview_stack);
    middle.append(&next_button);
    lightbox.append(&middle);

    // Bottom bar: caption + actions.
    let bottom = gtk::CenterBox::new();
    bottom.add_css_class("gallery-lightbox-bar");
    let caption_label = gtk::Label::new(None);
    caption_label.set_halign(gtk::Align::Start);
    caption_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caption_label.add_css_class("dim-label");
    bottom.set_start_widget(Some(&caption_label));
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let open_button = text_button(&i18n("Open"));
    open_button.set_tooltip_text(Some(&i18n("Open in the default app")));
    let t = tx.clone();
    open_button.connect_clicked(move |_| t.emit(GalleryInput::OpenCurrent));
    let goto_button = text_button(&i18n("Go to Message"));
    goto_button.add_css_class("suggested-action");
    let t = tx.clone();
    goto_button.connect_clicked(move |_| t.emit(GalleryInput::GoToCurrent));
    actions.append(&open_button);
    actions.append(&goto_button);
    bottom.set_end_widget(Some(&actions));
    lightbox.append(&bottom);

    let widgets = AttachmentsGalleryWidgets {
        toolbar,
        search_entry,
        stack,
        name_header,
        sender_header,
        type_header,
        date_header,
        size_header,
        phone_spinner,
        filter_button,
        filter_column,
        sender_button,
        type_button,
        date_button,
        footer,
        wrap,
        view_toggles,
        grid_toggle,
        grid_handler,
        table_toggle,
        table_handler,
        account_dropdown,
        folders_button,
        folders_box,
        archive_row,
        archive_handler,
        other_row,
        other_handler,
        type_dropdown,
        sort_dropdown,
        count_label,
        status_box,
        status_spinner,
        status_label,
        size_scale,
        lightbox,
        lightbox_title,
        prev_button,
        next_button,
        preview_stack,
        preview_picture,
        file_icon,
        file_name,
        no_preview,
        caption_label,
        open_button,
    };
    widgets.apply(model);
    widgets
}

impl Component for AttachmentsGallery {
    type Init = ();
    type Input = GalleryInput;
    type Output = GalleryOutput;
    type CommandOutput = ();
    type Root = gtk::Overlay;
    type Widgets = AttachmentsGalleryWidgets;

<<<<<<< ours
    fn init_root() -> Self::Root {
        gtk::Overlay::new()
    }

    fn update_view(&self, widgets: &mut Self::Widgets, _sender: ComponentSender<Self>) {
        widgets.apply(self);
=======
    view! {
        gtk::Overlay {
            add_css_class: "attachments-gallery",

            // Base layer: a search/sort toolbar above the scrolling grid.
            #[wrap(Some)]
            set_child = &gtk::Box {
                set_orientation: gtk::Orientation::Vertical,

                #[name = "toolbar"]
                gtk::Box {
                    add_css_class: "gallery-toolbar",
                    set_spacing: 8,
                    // Beside the account rail its search is the sidebar's.
                    #[watch]
                    set_visible: model.show_chrome() && (model.phone || !model.in_sidebar),

                    #[name = "search_entry"]
                    gtk::SearchEntry {
                        set_hexpand: true,
                        set_placeholder_text: Some(i18n("Search by sender, subject, type, filename…").as_str()),
                        connect_search_changed[sender] => move |e| {
                            sender.input(GalleryInput::SetQuery(e.text().to_string()));
                        },
                    },

                    // On a phone the footer gives way to these (#728): what
                    // the network is doing, and its controls in one sheet.
                    gtk::Spinner {
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.phone && (model.loading_more || model.scan_remaining > 0),
                        #[watch]
                        set_spinning: model.phone && (model.loading_more || model.scan_remaining > 0),
                        #[watch]
                        set_tooltip_text: Some(&scan_text(model.loading_more, model.scan_remaining)),
                    },
                    #[name = "filter_button"]
                    gtk::MenuButton {
                        set_icon_name: "filter-symbolic",
                        set_tooltip_text: Some(i18n("Sort and filter attachments").as_str()),
                        set_valign: gtk::Align::Center,
                        add_css_class: "flat",
                        #[watch]
                        set_visible: model.phone,
                        #[wrap(Some)]
                        set_popover = &gtk::Popover {
                            gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                add_css_class: "sort-filter-popover",

                                #[name = "filter_column"]
                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    add_css_class: "sort-filter-column",
                                },
                            },
                        },
                    },
                },

                gtk::Stack {
                    set_vexpand: true,

                    add_named[Some("loading")] = &gtk::Box {
                        set_halign: gtk::Align::Center,
                        set_valign: gtk::Align::Center,
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 14,
                        gtk::Spinner { set_spinning: true, set_width_request: 36, set_height_request: 36 },
                        gtk::Label { set_label: &i18n("Loading attachments…"), add_css_class: "dim-label" },
                    },

                    add_named[Some("empty")] = &adw::StatusPage {
                        set_icon_name: Some("mail-attachment-symbolic"),
                        set_title: &i18n("No attachments"),
                        set_description: Some(i18n("Attachments from your inboxes will appear here.").as_str()),
                    },

                    add_named[Some("noresults")] = &adw::StatusPage {
                        set_icon_name: Some("system-search-symbolic"),
                        set_title: &i18n("No matching attachments"),
                        set_description: Some(i18n("Try a different search, or check which accounts and folders the footer is pulling from.").as_str()),
                    },

                    add_named[Some("grid")] = &gtk::ScrolledWindow {
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    set_vexpand: true,
                    connect_edge_reached[sender] => move |_, pos| {
                        if pos == gtk::PositionType::Bottom {
                            sender.input(GalleryInput::LoadMore);
                        }
                    },
                    #[wrap(Some)]
                    set_vadjustment = &gtk::Adjustment {
                        connect_value_changed[sender] => move |a| {
                            if near_end(a) {
                                sender.input(GalleryInput::LoadMore);
                            }
                        },
                    },

                    #[local_ref]
                    flow -> gtk::FlowBox {
                        set_valign: gtk::Align::Start,
                        // The slider's count; a narrow window fits fewer,
                        // down to one.
                        #[watch]
                        set_max_children_per_line: if model.phone { 8 } else { model.columns },
                        set_min_children_per_line: 1,
                        set_row_spacing: 14,
                        set_column_spacing: 14,
                        set_homogeneous: true,
                        set_selection_mode: gtk::SelectionMode::None,
                        set_activate_on_single_click: true,
                        add_css_class: "gallery-flow",
                        connect_child_activated[sender] => move |_, child| {
                            sender.input(GalleryInput::Activate(child.index() as u32));
                        },
                    },
                    },

                    // Table view: fixed sortable column headers over the rows.
                    add_named[Some("table")] = &gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,

                        gtk::Box {
                            add_css_class: "gallery-table-header",
                            set_spacing: 10,

                            // Aligns the headers with the rows' leading thumbnail.
                            gtk::Box { set_width_request: 28 },
                            gtk::Button {
                                add_css_class: "flat",
                                set_hexpand: true,
                                connect_clicked => GalleryInput::SortColumn(0),
                                gtk::Label {
                                    #[watch]
                                    set_label: &column_header(&i18n("Name"), model.sort, GallerySort::Name, GallerySort::NameDesc),
                                    set_xalign: 0.0,
                                },
                            },
                            gtk::Button {
                                add_css_class: "flat",
                                #[watch]
                                set_visible: !model.phone,
                                set_width_request: 170,
                                set_hexpand: false,
                                connect_clicked => GalleryInput::SortColumn(1),
                                gtk::Label {
                                    #[watch]
                                    set_label: &column_header(&i18n("Sender"), model.sort, GallerySort::Sender, GallerySort::SenderDesc),
                                    set_xalign: 0.0,
                                },
                            },
                            gtk::Button {
                                add_css_class: "flat",
                                #[watch]
                                set_visible: !model.phone,
                                set_width_request: 90,
                                set_hexpand: false,
                                connect_clicked => GalleryInput::SortColumn(4),
                                gtk::Label {
                                    #[watch]
                                    set_label: &column_header(&i18n("Type"), model.sort, GallerySort::Type, GallerySort::TypeDesc),
                                    set_xalign: 0.0,
                                },
                            },
                            gtk::Button {
                                add_css_class: "flat",
                                #[watch]
                                set_visible: !model.phone,
                                set_width_request: 110,
                                set_hexpand: false,
                                connect_clicked => GalleryInput::SortColumn(2),
                                gtk::Label {
                                    #[watch]
                                    set_label: &column_header(&i18n("Date"), model.sort, GallerySort::Oldest, GallerySort::Newest),
                                    set_xalign: 0.0,
                                },
                            },
                            // Only Name expands, as in the rows: a header
                            // that also took spare width (a child's hexpand
                            // propagates to its button) would shift every
                            // column between them off its cells.
                            gtk::Button {
                                add_css_class: "flat",
                                set_width_request: 90,
                                set_hexpand: false,
                                connect_clicked => GalleryInput::SortColumn(3),
                                gtk::Label {
                                    #[watch]
                                    set_label: &column_header(&i18n("Size"), model.sort, GallerySort::Smallest, GallerySort::Largest),
                                    set_xalign: 1.0,
                                },
                            },
                            // Aligns with the rows' trailing actions column.
                            gtk::Box { set_width_request: TABLE_ACTIONS_WIDTH },
                        },

                        gtk::ScrolledWindow {
                            set_hscrollbar_policy: gtk::PolicyType::Never,
                            set_vexpand: true,
                            connect_edge_reached[sender] => move |_, pos| {
                                if pos == gtk::PositionType::Bottom {
                                    sender.input(GalleryInput::LoadMore);
                                }
                            },
                            #[wrap(Some)]
                            set_vadjustment = &gtk::Adjustment {
                                connect_value_changed[sender] => move |a| {
                                    if near_end(a) {
                                        sender.input(GalleryInput::LoadMore);
                                    }
                                },
                            },

                            #[local_ref]
                            table -> gtk::ListBox {
                                set_selection_mode: gtk::SelectionMode::None,
                                set_activate_on_single_click: true,
                                add_css_class: "gallery-table",
                                connect_row_activated[sender] => move |_, row| {
                                    sender.input(GalleryInput::Activate(row.index() as u32));
                                },
                            },
                        },
                    },

                    #[watch]
                    set_visible_child_name: model.page(),
                },

                // Footer: view toggle, filtering/ordering, size, count — the
                // gallery's controls in one place, out of the content's way.
                #[name = "footer"]
                gtk::ActionBar {
                    add_css_class: "gallery-footer",
                    // Its controls are the sidebar's beside the account rail.
                    #[watch]
                    set_revealed: model.show_chrome() && !model.phone && !model.in_sidebar,

                    // The controls wrap to a second line where one is too
                    // narrow for them, as on a phone (#728).
                    #[name = "wrap"]
                    pack_start = &adw::WrapBox {
                        set_child_spacing: 6,
                        set_line_spacing: 6,

                        #[name = "view_toggles"]
                        append = &gtk::Box {
                            add_css_class: "linked",

                            gtk::ToggleButton {
                                set_icon_name: "view-grid-symbolic",
                                set_tooltip_text: Some(i18n("Show as thumbnails").as_str()),
                                #[watch]
                                #[block_signal(grid_toggle)]
                                set_active: !model.view_table,
                                connect_clicked[sender] => move |_| {
                                    sender.input(GalleryInput::SetViewTable(false));
                                } @grid_toggle,
                            },
                            #[name = "table_toggle_btn"]
                            gtk::ToggleButton {
                                set_icon_name: "view-list-bullet-symbolic",
                                set_tooltip_text: Some(i18n("Show as a list").as_str()),
                                #[watch]
                                #[block_signal(table_toggle)]
                                set_active: model.view_table,
                                connect_clicked[sender] => move |_| {
                                    sender.input(GalleryInput::SetViewTable(true));
                                } @table_toggle,
                            },
                        },

                        // Scope: which account and which folders feed the gallery.
                        #[name = "account_dropdown"]
                        append = &gtk::DropDown {
                            set_tooltip_text: Some(i18n("Show only this account").as_str()),
                            // Pointless with one account, and it would be the only
                            // control there that could never change anything.
                            #[watch]
                            set_visible: model.accounts.len() > 1,
                            set_model: Some(&model.account_names),
                            connect_selected_notify[sender] => move |d| {
                                sender.input(GalleryInput::SetAccountFilter(d.selected()));
                            },
                        },

                        #[name = "folders_button"]
                        append = &gtk::MenuButton {
                            set_icon_name: "folder-symbolic",
                            set_tooltip_text: Some(i18n("Folders to pull from").as_str()),

                            #[wrap(Some)]
                            set_popover = &gtk::Popover {
                                add_css_class: "gallery-folders-popover",

                                #[name = "folders_box"]
                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    set_spacing: 10,
                                    set_width_request: 320,

                                    gtk::ListBox {
                                        add_css_class: "boxed-list",
                                        set_selection_mode: gtk::SelectionMode::None,

                                        #[name = "archive_row"]
                                        adw::SwitchRow {
                                            set_title: &i18n("Include Archive"),
                                            #[watch]
                                            #[block_signal(archive_toggle)]
                                            set_active: model.include_archive,
                                            connect_active_notify[sender] => move |r| {
                                                sender.input(GalleryInput::SetIncludeArchive(r.is_active()));
                                            } @archive_toggle,
                                        },
                                        #[name = "other_row"]
                                        adw::SwitchRow {
                                            set_title: &i18n("Include other folders"),
                                            set_subtitle: &i18n("Everything that is not an inbox or an archive"),
                                            #[watch]
                                            #[block_signal(other_toggle)]
                                            set_active: model.include_other,
                                            connect_active_notify[sender] => move |r| {
                                                sender.input(GalleryInput::SetIncludeOther(r.is_active()));
                                            } @other_toggle,
                                        },
                                    },

                                    gtk::Label {
                                        set_label: &i18n("Pulling attachments from"),
                                        set_xalign: 0.0,
                                        add_css_class: "heading",
                                    },

                                    // The scroller is the rounded card, and the
                                    // list scrolls inside it: a boxed list in a
                                    // scroller has its corners and shadow cut at
                                    // the scroller's edges.
                                    gtk::ScrolledWindow {
                                        set_hscrollbar_policy: gtk::PolicyType::Never,
                                        set_propagate_natural_height: true,
                                        set_max_content_height: 380,
                                        add_css_class: "card",
                                        add_css_class: "gallery-folders-scroller",
                                        set_overflow: gtk::Overflow::Hidden,

                                        #[local_ref]
                                        folder_list -> gtk::ListBox {
                                            add_css_class: "gallery-folders-list",
                                            set_selection_mode: gtk::SelectionMode::None,
                                        },
                                    },
                                },
                            },
                        },

                        #[name = "type_dropdown"]
                        append = &gtk::DropDown {
                            set_tooltip_text: Some(i18n("Show only this type").as_str()),
                            #[wrap(Some)]
                            set_model = &gtk::StringList::new(&[
                                i18n("All types").as_str(),
                                i18n("Images").as_str(),
                                i18n("PDFs").as_str(),
                                i18n("Documents").as_str(),
                                i18n("Archives").as_str(),
                                i18n("Audio & Video").as_str(),
                                i18n("Other").as_str(),
                            ]),
                            connect_selected_notify[sender] => move |d| {
                                sender.input(GalleryInput::SetTypeFilter(d.selected()));
                            },
                        },

                        #[name = "sort_dropdown"]
                        append = &gtk::DropDown {
                            set_tooltip_text: Some(i18n("Sort").as_str()),
                            set_selected: model.sort.index(),
                            #[wrap(Some)]
                            set_model = &gtk::StringList::new(&[
                                i18n("Newest first").as_str(),
                                i18n("Oldest first").as_str(),
                                i18n("Name (A–Z)").as_str(),
                                i18n("Name (Z–A)").as_str(),
                                i18n("Sender (A–Z)").as_str(),
                                i18n("Sender (Z–A)").as_str(),
                                i18n("Largest first").as_str(),
                                i18n("Smallest first").as_str(),
                                i18n("Type (A–Z)").as_str(),
                                i18n("Type (Z–A)").as_str(),
                            ]),
                            connect_selected_notify[sender] => move |d| {
                                sender.input(GalleryInput::SetSort(d.selected()));
                            },
                        },

                        #[name = "versions_toggle"]
                        append = &gtk::ToggleButton {
                            set_icon_name: "layers-symbolic",
                            set_tooltip_text: Some(i18n("Group file versions").as_str()),
                            set_active: model.versions.grouped,
                            connect_toggled[sender] => move |b| {
                                sender.input(GalleryInput::SetGroupVersions(b.is_active()));
                            },
                        },
                    },

                    #[name = "count_label"]
                    pack_end = &gtk::Label {
                        add_css_class: "dim-label",
                        // Beside the account rail this is in the sidebar's
                        // foot: shortened, never widening the sidebar (#840).
                        set_ellipsize: gtk::pango::EllipsizeMode::End,
                        #[watch]
                        set_visible: !model.phone,
                        #[watch]
                        set_label: &count_text(model.all_items.len(), model.total as usize),
                    },

                    // What the network is doing, in the one place the gallery
                    // keeps its status: a page on its way, or the scan still
                    // working back through the archive.
                    #[name = "status_box"]
                    pack_end = &gtk::Box {
                        set_spacing: 6,
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.loading_more || model.scan_remaining > 0,

                        gtk::Spinner {
                            #[watch]
                            set_spinning: model.loading_more || model.scan_remaining > 0,
                            set_width_request: 16,
                            set_height_request: 16,
                        },
                        // Its number changes all through a scan: shortened
                        // where there is no room rather than widening the
                        // sidebar each time (#840).
                        gtk::Label {
                            add_css_class: "dim-label",
                            set_xalign: 0.0,
                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                            #[watch]
                            set_label: &scan_text(model.loading_more, model.scan_remaining),
                            #[watch]
                            set_tooltip_text: Some(&scan_text(model.loading_more, model.scan_remaining)),
                        },
                    },

                    #[name = "size_scale"]
                    pack_end = &gtk::Scale {
                        // Toward the end, fewer to a row and so bigger.
                        set_range: (1.0, crate::config::GALLERY_COLUMNS_MAX as f64),
                        set_inverted: true,
                        set_round_digits: 0,
                        set_value: model.columns as f64,
                        set_increments: (1.0, 1.0),
                        set_width_request: 140,
                        set_draw_value: false,
                        set_tooltip_text: Some(i18n("Thumbnail size").as_str()),
                        #[watch]
                        set_visible: !model.view_table && !model.phone,
                        connect_value_changed[sender] => move |s| {
                            sender.input(GalleryInput::SetColumns(s.value()));
                        },
                    },
                },
            },

            // Lightbox overlay, shown while previewing an item.
            #[name = "preview_ground"]
            add_overlay = &gtk::Box {
                add_css_class: "gallery-lightbox",
                set_orientation: gtk::Orientation::Vertical,
                #[watch]
                set_visible: model.preview.is_some(),

                // Top bar: title + close.
                gtk::CenterBox {
                    add_css_class: "gallery-lightbox-bar",
                    #[wrap(Some)]
                    set_start_widget = &gtk::Label {
                        #[watch]
                        set_label: &model.current().map(|i| i.name.clone()).unwrap_or_default(),
                        set_ellipsize: gtk::pango::EllipsizeMode::Middle,
                        set_halign: gtk::Align::Start,
                        add_css_class: "gallery-lightbox-title",
                    },
                    set_center_widget: Some(model.version_bar.widget()),
                    #[wrap(Some)]
                    set_end_widget = &gtk::Button {
                        set_icon_name: "window-close-symbolic",
                        set_tooltip_text: Some(i18n("Close").as_str()),
                        add_css_class: "circular",
                        add_css_class: "flat",
                        connect_clicked => GalleryInput::ClosePreview,
                    },
                },

                // Middle: prev  |  image/icon  |  next.
                gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_vexpand: true,
                    set_spacing: 8,

                    gtk::Button {
                        set_icon_name: "go-previous-symbolic",
                        set_tooltip_text: Some(i18n("Previous").as_str()),
                        set_valign: gtk::Align::Center,
                        add_css_class: "circular",
                        add_css_class: "osd",
                        #[watch]
                        set_sensitive: model.all_items.len() > 1,
                        connect_clicked => GalleryInput::Prev,
                    },

                    #[name = "preview_stack"]
                    gtk::Stack {
                        set_hexpand: true,
                        set_vexpand: true,

                        #[name = "preview_picture"]
                        add_named[Some("image")] = &gtk::Picture {
                            set_can_shrink: true,
                            set_content_fit: gtk::ContentFit::Contain,
                            #[watch]
                            set_paintable: model.shown.texture(),
                        },

                        add_named[Some("pages")] = model.pages.widget(),

                        add_named[Some("loading")] = &loading_spinner(),

                        add_named[Some("file")] = &gtk::Box {
                            add_css_class: "gallery-lightbox-file",
                            set_orientation: gtk::Orientation::Vertical,
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,
                            set_spacing: 12,
                            gtk::Image {
                                #[watch]
                                set_icon_name: model.current().map(|i| icon_for(&i.name)),
                                set_pixel_size: 96,
                                #[watch]
                                set_css_classes: &[
                                    "gallery-file-icon",
                                    model.current().map(|i| icon_color_class(&i.name)).unwrap_or("ftype-generic"),
                                ],
                            },
                            gtk::Label {
                                #[watch]
                                set_label: &model.current().map(|i| i.name.clone()).unwrap_or_default(),
                                set_ellipsize: gtk::pango::EllipsizeMode::Middle,
                                add_css_class: "title-3",
                            },
                            gtk::Label {
                                set_label: &i18n("No preview available"),
                                add_css_class: "dim-label",
                                #[watch]
                                set_visible: model.shown.failed(),
                            },
                        },

                        #[watch]
                        set_visible_child_name: model.shown.page(),
                    },

                    gtk::Button {
                        set_icon_name: "go-next-symbolic",
                        set_tooltip_text: Some(i18n("Next").as_str()),
                        set_valign: gtk::Align::Center,
                        add_css_class: "circular",
                        add_css_class: "osd",
                        #[watch]
                        set_sensitive: model.all_items.len() > 1,
                        connect_clicked => GalleryInput::Next,
                    },
                },

                // Bottom bar: caption + actions.
                gtk::CenterBox {
                    add_css_class: "gallery-lightbox-bar",
                    #[wrap(Some)]
                    set_start_widget = &gtk::Label {
                        #[watch]
                        set_label: &model.current().map(caption).unwrap_or_default(),
                        set_halign: gtk::Align::Start,
                        set_ellipsize: gtk::pango::EllipsizeMode::End,
                        add_css_class: "dim-label",
                    },
                    set_center_widget: Some(model.pages.label()),
                    #[wrap(Some)]
                    set_end_widget = &gtk::Box {
                        set_spacing: 8,
                        gtk::Button {
                            set_label: &i18n("Open"),
                            set_tooltip_text: Some(i18n("Open in the default app").as_str()),
                            #[watch]
                            set_sensitive: model.current().is_some_and(|i| i.data.is_some()),
                            connect_clicked => GalleryInput::OpenCurrent,
                        },
                        gtk::Button {
                            set_label: &i18n("Go to Message"),
                            add_css_class: "suggested-action",
                            connect_clicked => GalleryInput::GoToCurrent,
                        },
                    },
                },
            },
        }
>>>>>>> theirs
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let (view_table, columns, sort_index) = crate::config::load_gallery_view();
        let (include_archive, include_other, saved_folders) = crate::config::load_gallery_scope();
        let mut overrides: HashMap<u32, HashMap<String, bool>> = HashMap::new();
        for (id, path, on) in saved_folders {
            overrides.entry(id).or_default().insert(path, on);
        }
        let model = AttachmentsGallery {
            all_items: Vec::new(),
            total: 0,
            loading_more: false,
            scan_remaining: 0,
            fetching: false,
            query: String::new(),
            sort: GallerySort::from_index(sort_index),
            preview: None,
            shown: Shown::default(),
            pages: PdfPages::new(),
            loading: false,
            view_table,
            columns,
            phone: false,
            type_filter: 0,
            account_filter: None,
            accounts: Vec::new(),
            include_archive,
            include_other,
            overrides,
            included: HashMap::new(),
            resize_timer: None,
            query_timer: None,
            flow: gtk::FlowBox::new(),
            table: gtk::ListBox::new(),
            folder_list: gtk::ListBox::new(),
            account_names: gtk::StringList::new(&[i18n("All accounts").as_str()]),
            root: root.clone().upcast(),
            deleting: Vec::new(),
            in_sidebar: false,
            side: side::SideSlots::new(),
            versions: versions::Versions::load(),
            version_bar: lightbox::VersionBar::new(&sender),
        };
        let widgets = build_widgets(&root, &sender, &model);
        crate::ui::context_menu::sheet_on_phone(&widgets.folders_button);
        side::wire(&widgets);
        phone::wire(
            &widgets.filter_button,
            phone::FilterParts {
                column: widgets.filter_column.clone(),
                table: widgets.table_toggle.clone(),
                account: widgets.account_dropdown.clone(),
                kind: widgets.type_dropdown.clone(),
                sort: widgets.sort_dropdown.clone(),
                versions: widgets.versions_toggle.clone(),
                folders: widgets.folders_button.clone(),
                sender: sender.clone(),
            },
        );
        // HYLKI_SHOWCASE_GALLERY_FILTER=1 opens the phone's filter sheet at 6 s.
        if std::env::var_os("HYLKI_SHOWCASE_GALLERY_FILTER").is_some() {
            let b = widgets.filter_button.clone();
            glib::timeout_add_local_once(std::time::Duration::from_secs(6), move || b.popup());
        }

        lightbox::wire(
            &widgets.preview_picture,
            &model.pages,
            &widgets.preview_ground,
            &root,
            &sender,
        );

        ComponentParts { model, widgets }
    }

    fn update_with_view(
        &mut self,
        widgets: &mut Self::Widgets,
        msg: Self::Input,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            GalleryInput::Page {
                items,
                total,
                offset,
            } => self.on_page(items, total, offset, &sender),
            GalleryInput::LoadMore => self.load_more(&sender),
            GalleryInput::ScanProgress => {
                if self.all_items.len() <= PAGE_SIZE as usize {
                    self.reload(&sender);
                }
            }
            GalleryInput::ScanStatus(remaining) => self.scan_remaining = remaining,
            GalleryInput::SetFetching(on) => self.fetching = on,
            GalleryInput::Fetched {
                account_id,
                path,
                uid,
                items,
            } => self.on_fetched(account_id, path, uid, items, &sender),
            GalleryInput::FetchFailed {
                account_id,
                path,
                uid,
            } => self.on_fetch_failed(account_id, &path, uid, &sender),
            GalleryInput::SetDeleting(key, on) => self.on_set_deleting(key, on, &sender),
            GalleryInput::Removed(key) => self.on_removed(key, &sender),
            GalleryInput::RemoveNow(key) => {
                if !self.on_remove_now(key, &sender) {
                    return;
                }
            }
            GalleryInput::SetQuery(q) => self.on_set_query(q, &sender),
            GalleryInput::ApplyQuery => {
                self.query_timer = None;
                self.reload(&sender);
            }
            GalleryInput::SetSort(i) => self.on_set_sort(i, &sender),
            GalleryInput::SortColumn(col) => self.on_sort_column(col, widgets, &sender),
            GalleryInput::SetViewTable(table) => self.on_set_view_table(table, &sender),
            GalleryInput::Phone(on) => {
                if self.phone != on {
                    self.phone = on;
                    self.rebuild_view(&sender);
                }
            }
            GalleryInput::ControlsInSidebar(on) => {
                if self.in_sidebar != on {
                    self.in_sidebar = on;
                    self.side.hold(widgets, on);
                }
            }
            GalleryInput::OpenSearch => self.open_search(widgets),
            GalleryInput::SetColumns(v) => self.on_set_columns(v, &sender),
            GalleryInput::SaveColumns => self.save_columns(),
            GalleryInput::SetTypeFilter(bucket) => {
                if self.type_filter != bucket {
                    self.type_filter = bucket;
                    self.reload(&sender);
                }
            }
            GalleryInput::SetAccounts(accounts) => self.on_set_accounts(accounts, widgets, &sender),
            GalleryInput::SetAccountFilter(row) => {
                self.on_set_account_filter(row, widgets, &sender)
            }
            GalleryInput::SetIncludeArchive(on) => {
                if self.include_archive != on {
                    self.include_archive = on;
                    self.scope_changed(&sender);
                }
            }
            GalleryInput::SetIncludeOther(on) => {
                if self.include_other != on {
                    self.include_other = on;
                    self.scope_changed(&sender);
                }
            }
            GalleryInput::SetFolder {
                account_id,
                path,
                on,
            } => self.on_set_folder(account_id, path, on, &sender),
            GalleryInput::SetLoading(on) => self.loading = on,
            GalleryInput::Activate(i) => self.show_preview(i as usize, None, &sender),
            GalleryInput::Versions { key, items } => self.on_versions(key, items, &sender),
            GalleryInput::SetGroupVersions(on) => self.on_set_group_versions(on, &sender),
            GalleryInput::ToggleVersions(i) => self.on_toggle_versions(i, &sender),
            GalleryInput::ShowVersion { index, version } => {
                self.show_preview(index, Some(version), &sender)
            }
            GalleryInput::StepVersion(delta) => self.step_version(delta, &sender),
            GalleryInput::PickVersion(version) => self.pick_version(version, &sender),
            GalleryInput::Prev => self.step(-1, &sender),
            GalleryInput::Next => self.step(1, &sender),
            GalleryInput::ClosePreview => self.close_preview(),
            GalleryInput::PreviewOpened(serial, opened) => self.on_preview_opened(serial, opened),
            GalleryInput::OpenCurrent => self.open_current(&sender),
            GalleryInput::GoToCurrent => self.goto_current(&sender),
            GalleryInput::OpenItem(i) => self.open_item(i, &sender),
            GalleryInput::PreviewItem(i) => self.preview_item(i, &sender),
            GalleryInput::DownloadItem(i) => self.download_item(i, &sender),
            GalleryInput::GoToItem(i) => self.goto_item(i, &sender),
            GalleryInput::ShowcaseDelete(name) => self.on_showcase_delete(name, &sender),
            GalleryInput::DeleteItem(i) => self.on_delete_item(i, &sender),
            GalleryInput::OpenExternal(i) => {
                // Double-click: skip/close the preview and open the file directly.
                self.close_preview();
                self.open_item(i, &sender);
            }
            GalleryInput::ContextMenu { index, x, y } => {
                self.show_context_menu(index, x, y, &sender)
            }
            GalleryInput::ShowcaseSearch(text) => self.on_showcase_search(text, widgets),
            GalleryInput::ShowcaseFolders => self.on_showcase_folders(widgets),
        }
        self.sync_version_bar();
        self.update_view(widgets, sender);
    }
}

/// Whether a scroller has come close enough to its end to be worth asking for
/// the next page. `upper - page_size` is the furthest the view can scroll, so
/// this is "within a couple of rows of the bottom".
fn near_end(a: &gtk::Adjustment) -> bool {
    a.upper() - a.page_size() - a.value() < LOAD_MORE_MARGIN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_index_roundtrips_every_criterion() {
        for i in 0..10 {
            assert_eq!(GallerySort::from_index(i).index(), i);
        }
    }
}
