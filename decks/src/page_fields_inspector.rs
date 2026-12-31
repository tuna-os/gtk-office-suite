//! page_fields_inspector.rs — the inspector's Slide Number and Footer
//! group: which of the number, footer and date the current slide shows,
//! and what the footer and date read.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Impress' Insert ▸ Header and Footer, without the dialog. Each change
//! goes to the current slide through `DecksController::set_page_fields`
//! (one undo step; a typed word is one); Apply to All gives every slide
//! the current one's settings.

use adw::prelude::*;
use decks_core::page_fields::{DateFormat, PageFields, SlideDate};
use decks_core::DecksController;
use gtk4::{self as gtk, glib};
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(crate) struct PageFieldsGroup {
    pub group: adw::PreferencesGroup,
    /// Fill the rows from the model (the current slide).
    pub sync: Rc<dyn Fn()>,
}

/// The language a new date is written in, as ODF names it (`en-GB`).
fn session_language() -> String {
    let name = glib::language_names().first().map(|n| n.to_string()).unwrap_or_default();
    let tag = name.split(['.', '@']).next().unwrap_or_default().replace('_', "-");
    if matches!(tag.as_str(), "" | "C" | "POSIX") { "en-US".into() } else { tag }
}

/// Applies a change to the current slide's fields.
type Edit = dyn Fn(&dyn Fn(&mut PageFields));

/// The first row of the Date Shown list; the formats follow it.
const TYPED: &str = "Typed Text";

pub(crate) fn build(ctl: &Rc<DecksController>, changed: Rc<dyn Fn()>) -> PageFieldsGroup {
    let group = adw::PreferencesGroup::builder().title("Slide Number and Footer").build();
    let number = adw::SwitchRow::builder().title("Slide Number").build();
    let footer = adw::SwitchRow::builder().title("Footer").build();
    let footer_text = adw::EntryRow::builder().title("Footer Text").build();
    let date = adw::SwitchRow::builder().title("Date").build();
    let model = gtk::StringList::new(&[TYPED]);
    let date_shown = adw::ComboRow::builder().title("Date Shown").model(&model).build();
    let date_text = adw::EntryRow::builder().title("Date Text").build();
    let all = gtk::Button::with_label("Apply to All");
    all.set_valign(gtk::Align::Center);
    let all_row = adw::ActionRow::builder().title("Every Slide").subtitle("Same number, footer and date").build();
    all_row.add_suffix(&all);
    let rows: [&gtk::Widget; 7] = [
        number.upcast_ref(),
        footer.upcast_ref(),
        footer_text.upcast_ref(),
        date.upcast_ref(),
        date_shown.upcast_ref(),
        date_text.upcast_ref(),
        all_row.upcast_ref(),
    ];
    for row in rows {
        group.add(row);
    }

    let syncing = Rc::new(Cell::new(false));
    // The language and formats behind the list's rows after the first.
    let choices: Rc<RefCell<(String, Vec<DateFormat>)>> = Rc::default();

    let sync: Rc<dyn Fn()> = {
        let (ctl, syncing, choices, group) = (ctl.clone(), syncing.clone(), choices.clone(), group.clone());
        let (number, footer, footer_text) = (number.clone(), footer.clone(), footer_text.clone());
        let (date, date_shown, date_text, all) = (date.clone(), date_shown.clone(), date_text.clone(), all.clone());
        Rc::new(move || {
            // A master shows no number of its own: it holds the frames.
            let fields = ctl.selection().slide_id.filter(|_| ctl.editing_master().is_none()).and_then(|id| ctl.page_fields(id));
            group.set_visible(fields.is_some());
            let Some(fields) = fields else { return };
            syncing.set(true);
            number.set_active(fields.show_number);
            footer.set_active(fields.show_footer);
            date.set_active(fields.show_date);
            all.set_sensitive(ctl.slide_count() > 1);
            // Setting an entry's text moves the caret, even to the same text.
            let fill = |entry: &adw::EntryRow, text: &str| {
                if entry.text() != text {
                    entry.set_text(text);
                }
            };
            fill(&footer_text, &fields.footer);
            footer_text.set_visible(fields.show_footer);

            let language = match &fields.date {
                SlideDate::Today { language, .. } => language.clone(),
                SlideDate::Fixed(_) => session_language(),
            };
            let offered = DateFormat::choices_today(&language);
            let names: Vec<&str> = std::iter::once(TYPED).chain(offered.iter().map(|(_, text)| text.as_str())).collect();
            let now: Vec<_> = (0..model.n_items()).filter_map(|i| model.string(i)).collect();
            if now != names {
                model.splice(0, model.n_items(), &names);
            }
            let selected = match &fields.date {
                SlideDate::Today { .. } => offered.iter().position(|(_, x)| *x == fields.date.text_today()).map_or(0, |i| i + 1),
                SlideDate::Fixed(_) => 0,
            };
            date_shown.set_selected(selected as u32);
            *choices.borrow_mut() = (language, offered.into_iter().map(|(f, _)| f).collect());
            date_shown.set_visible(fields.show_date);
            let typed = match &fields.date {
                SlideDate::Fixed(text) => Some(text),
                SlideDate::Today { .. } => None,
            };
            if let Some(text) = typed {
                fill(&date_text, text);
            }
            date_text.set_visible(fields.show_date && typed.is_some());
            syncing.set(false);
        })
    };

    // Change the current slide's fields, and show what came of it.
    let edit: Rc<Edit> = {
        let (ctl, syncing, changed) = (ctl.clone(), syncing.clone(), changed.clone());
        Rc::new(move |change| {
            if syncing.get() {
                return;
            }
            let Some(id) = ctl.selection().slide_id else { return };
            let Some(mut fields) = ctl.page_fields(id) else { return };
            change(&mut fields);
            if ctl.set_page_fields(&[id], &fields) {
                changed();
            }
        })
    };
    {
        let edit = edit.clone();
        number.connect_active_notify(move |r| edit(&|f| f.show_number = r.is_active()));
    }
    {
        let edit = edit.clone();
        footer.connect_active_notify(move |r| edit(&|f| f.show_footer = r.is_active()));
    }
    {
        let edit = edit.clone();
        footer_text.connect_changed(move |r| edit(&|f| f.footer = r.text().into()));
    }
    {
        let edit = edit.clone();
        date.connect_active_notify(move |r| {
            edit(&|f| {
                f.show_date = r.is_active();
                // A date nobody typed would show nothing: today's instead.
                if f.show_date && f.date == SlideDate::default() {
                    f.date = SlideDate::Today { format: DateFormat::Numeric, language: session_language() };
                }
            });
        });
    }
    {
        let edit = edit.clone();
        date_shown.connect_selected_notify(move |r| {
            let (language, format) = {
                let c = choices.borrow();
                (c.0.clone(), (r.selected() as usize).checked_sub(1).and_then(|i| c.1.get(i).copied()))
            };
            edit(&|f| {
                f.date = match format {
                    Some(format) => SlideDate::Today { format, language: language.clone() },
                    // To type over: the date as it stood.
                    None => SlideDate::Fixed(f.date.text_today()),
                };
            });
        });
    }
    date_text.connect_changed(move |r| {
        edit(&|f| {
            if matches!(f.date, SlideDate::Fixed(_)) {
                f.date = SlideDate::Fixed(r.text().into());
            }
        });
    });
    {
        let ctl = ctl.clone();
        all.connect_clicked(move |_| {
            let Some(fields) = ctl.selection().slide_id.and_then(|id| ctl.page_fields(id)) else { return };
            let ids: Vec<u64> = ctl.slides.borrow().iter().map(|s| s.ids.slide).collect();
            if ctl.set_page_fields(&ids, &fields) {
                changed();
            }
        });
    }
    PageFieldsGroup { group, sync }
}
