use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use ruma::events::poll::{
    start::PollKind,
    unstable_start::{
        NewUnstablePollStartEventContent, UnstablePollAnswer, UnstablePollAnswers,
        UnstablePollStartContentBlock,
    },
};
use tracing::error;

use crate::{ngettext_f, utils::OneshotNotifier};

/// The minimum number of answers of a poll.
const MIN_ANSWERS: usize = 2;
/// The maximum number of answers of a poll, as defined in MSC3381.
const MAX_ANSWERS: usize = 20;

/// Limits a bridged network places on a new poll (`com.beeper.room_features`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PollLimits {
    /// Most answers a poll can have (`poll_max_options`).
    pub(crate) max_answers: Option<u32>,
    /// Longest answer in characters (`poll_option_max_length`).
    pub(crate) max_answer_length: Option<u32>,
    /// Whether votes can stay hidden while the poll is ongoing
    /// (`poll_hidden_votes`).
    pub(crate) hidden_votes: bool,
    /// Whether two answers can have the same text (`poll_duplicate_options`).
    pub(crate) duplicate_options: bool,
    /// Whether the poll must allow selecting multiple answers
    /// (`poll_multiple_choice_only`).
    pub(crate) multiple_choice_only: bool,
}

impl Default for PollLimits {
    fn default() -> Self {
        Self {
            max_answers: None,
            max_answer_length: None,
            hidden_votes: true,
            duplicate_options: true,
            multiple_choice_only: false,
        }
    }
}

/// The most answers to offer, given the network's limit in a bridged room
/// (`poll_max_options`, #2629).
///
/// A limit below [`MIN_ANSWERS`] can't make a poll, so it is read as
/// [`MIN_ANSWERS`]; one above [`MAX_ANSWERS`] doesn't lift MSC3381's cap.
fn answer_limit(network_max: Option<u32>) -> usize {
    network_max.map_or(MAX_ANSWERS, |max| {
        usize::try_from(max)
            .unwrap_or(MAX_ANSWERS)
            .clamp(MIN_ANSWERS, MAX_ANSWERS)
    })
}

/// Whether `answer` is longer than the network accepts
/// (`poll_option_max_length`), counting characters as the composer does.
fn is_too_long(answer: &str, max_length: Option<u32>) -> bool {
    max_length.is_some_and(|max| {
        answer.trim().chars().count() > usize::try_from(max).unwrap_or(usize::MAX)
    })
}

/// Which entries in `answers` share their trimmed non-empty text with another
/// entry (`poll_duplicate_options`).
fn duplicate_answer_flags(answers: &[String]) -> Vec<bool> {
    let mut counts = std::collections::HashMap::<&str, usize>::new();
    for answer in answers {
        let trimmed = answer.trim();
        if !trimmed.is_empty() {
            *counts.entry(trimmed).or_default() += 1;
        }
    }
    answers
        .iter()
        .map(|answer| {
            let trimmed = answer.trim();
            !trimmed.is_empty() && counts.get(trimmed).copied().unwrap_or_default() > 1
        })
        .collect()
}

/// The [`PollKind`] for a new poll given the switch state and network limits.
fn poll_kind(disclosed: bool, limits: PollLimits) -> PollKind {
    if disclosed || !limits.hidden_votes {
        PollKind::Disclosed
    } else {
        PollKind::Undisclosed
    }
}

/// The `max_selections` for a new poll with `n_answers` answers given the
/// network limits.
fn poll_max_selections(n_answers: usize, limits: PollLimits) -> ruma::UInt {
    if limits.multiple_choice_only {
        ruma::UInt::new_saturating(u64::try_from(n_answers).unwrap_or(u64::MAX))
    } else {
        ruma::uint!(1)
    }
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/message_toolbar/create_poll_dialog.ui"
    )]
    pub struct CreatePollDialog {
        #[template_child]
        create_button: TemplateChild<gtk::Button>,
        #[template_child]
        question_entry: TemplateChild<adw::EntryRow>,
        #[template_child]
        answers_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        add_answer_row: TemplateChild<adw::ButtonRow>,
        #[template_child]
        disclosed_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        disclosed_row: TemplateChild<adw::SwitchRow>,
        /// The rows to enter the answers, with their remove buttons.
        answer_rows: RefCell<Vec<(adw::EntryRow, gtk::Button)>>,
        /// The network's limits on a new poll, in a bridged room.
        limits: Cell<PollLimits>,
        /// The notifier to send the response.
        notifier: OnceCell<OneshotNotifier<Option<NewUnstablePollStartEventContent>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CreatePollDialog {
        const NAME: &'static str = "CreatePollDialog";
        type Type = super::CreatePollDialog;
        type ParentType = adw::Dialog;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for CreatePollDialog {
        fn constructed(&self) {
            self.parent_constructed();

            for _ in 0..MIN_ANSWERS {
                self.add_answer();
            }
        }
    }

    impl WidgetImpl for CreatePollDialog {
        fn grab_focus(&self) -> bool {
            self.question_entry.grab_focus()
        }
    }

    impl AdwDialogImpl for CreatePollDialog {
        fn closed(&self) {
            self.notifier().notify();
        }
    }

    #[gtk::template_callbacks]
    impl CreatePollDialog {
        /// The notifier to send the response.
        fn notifier(&self) -> &OneshotNotifier<Option<NewUnstablePollStartEventContent>> {
            self.notifier
                .get_or_init(|| OneshotNotifier::new("CreatePollDialog"))
        }

        /// Apply the network's poll limits, in a bridged room.
        pub(super) fn set_limits(&self, limits: PollLimits) {
            self.limits.set(limits);
            self.disclosed_list.set_visible(limits.hidden_votes);
            if !limits.hidden_votes {
                self.disclosed_row.set_active(true);
            }
            self.update_answer_rows();
        }

        /// The most answers that can be entered.
        fn max_answers(&self) -> usize {
            answer_limit(self.limits.get().max_answers)
        }

        /// Add a row to enter an answer.
        #[template_callback]
        fn add_answer(&self) {
            let n_answers = self.answer_rows.borrow().len();
            if n_answers >= self.max_answers() {
                return;
            }

            let entry = adw::EntryRow::builder().title(gettext("Answer")).build();
            entry.connect_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.validate();
                }
            ));

            let remove_button = gtk::Button::builder()
                .icon_name("remove-symbolic")
                .tooltip_text(gettext("Remove Answer"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            remove_button.connect_clicked(clone!(
                #[weak(rename_to = imp)]
                self,
                #[weak]
                entry,
                move |_| {
                    imp.remove_answer(&entry);
                }
            ));
            entry.add_suffix(&remove_button);

            // Insert before the "Add Answer" row.
            self.answers_list
                .insert(&entry, n_answers.try_into().unwrap_or(i32::MAX));
            self.answer_rows.borrow_mut().push((entry, remove_button));

            self.update_answer_rows();
        }

        /// Remove the given answer row.
        fn remove_answer(&self, entry: &adw::EntryRow) {
            {
                let mut answer_rows = self.answer_rows.borrow_mut();

                if answer_rows.len() <= MIN_ANSWERS {
                    return;
                }
                let Some(pos) = answer_rows.iter().position(|(row, _)| row == entry) else {
                    return;
                };

                answer_rows.remove(pos);
            }

            self.answers_list.remove(entry);
            self.update_answer_rows();
        }

        /// Update the state of the answer rows.
        fn update_answer_rows(&self) {
            let answer_rows = self.answer_rows.borrow();

            let can_remove = answer_rows.len() > MIN_ANSWERS;
            for (_, remove_button) in answer_rows.iter() {
                remove_button.set_visible(can_remove);
            }

            self.add_answer_row
                .set_visible(answer_rows.len() < self.max_answers());

            drop(answer_rows);
            self.validate();
        }

        /// The non-empty answers that were entered.
        fn answers(&self) -> Vec<String> {
            self.answer_rows
                .borrow()
                .iter()
                .filter_map(|(entry, _)| {
                    let text = entry.text().trim().to_owned();
                    (!text.is_empty()).then_some(text)
                })
                .collect()
        }

        /// Mark the answers that are too long or duplicate for the network, and
        /// return whether there are any.
        fn mark_invalid_answers(&self) -> bool {
            let limits = self.limits.get();
            let answer_rows = self.answer_rows.borrow();
            let texts: Vec<String> = answer_rows
                .iter()
                .map(|(entry, _)| entry.text().as_str().to_owned())
                .collect();
            let duplicates = if limits.duplicate_options {
                vec![false; texts.len()]
            } else {
                duplicate_answer_flags(&texts)
            };
            let mut any = false;
            for ((entry, _), (text, is_duplicate)) in
                answer_rows.iter().zip(texts.iter().zip(duplicates))
            {
                if is_too_long(text, limits.max_answer_length) {
                    entry.add_css_class("error");
                    let max = limits.max_answer_length.unwrap_or_default();
                    entry.set_tooltip_text(Some(&ngettext_f(
                        // Translators: Do NOT translate the content between '{' and '}',
                        // this is a variable name.
                        "An answer can be at most {max} character long",
                        "An answer can be at most {max} characters long",
                        max,
                        &[("max", &max.to_string())],
                    )));
                    any = true;
                } else if is_duplicate {
                    entry.add_css_class("error");
                    entry.set_tooltip_text(Some(&gettext("Answers must be unique")));
                    any = true;
                } else {
                    entry.remove_css_class("error");
                    entry.set_tooltip_text(None);
                }
            }
            any
        }

        /// Validate the current state of the poll and update the create button.
        #[template_callback]
        fn validate(&self) {
            let invalid = self.mark_invalid_answers();
            let is_valid = !invalid
                && !self.question_entry.text().trim().is_empty()
                && self.answers().len() >= MIN_ANSWERS;
            self.create_button.set_sensitive(is_valid);
        }

        /// Create the poll event content and close the dialog.
        #[template_callback]
        fn create(&self) {
            let question = self.question_entry.text().trim().to_owned();
            let answers = self.answers();

            let limits = self.limits.get();
            if question.is_empty()
                || answers.len() < MIN_ANSWERS
                || answers.len() > self.max_answers()
                || answers
                    .iter()
                    .any(|answer| is_too_long(answer, limits.max_answer_length))
                || (!limits.duplicate_options && duplicate_answer_flags(&answers).contains(&true))
            {
                return;
            }

            // Construct a text representation of the poll for clients that do
            // not support polls.
            let fallback_text = std::iter::once(question.clone())
                .chain(
                    answers
                        .iter()
                        .enumerate()
                        .map(|(i, answer)| format!("{}. {answer}", i + 1)),
                )
                .collect::<Vec<_>>()
                .join("\n");

            let poll_answers = answers
                .into_iter()
                .map(|answer| {
                    UnstablePollAnswer::new(glib::uuid_string_random().to_string(), answer)
                })
                .collect::<Vec<_>>();
            let Ok(poll_answers) = UnstablePollAnswers::try_from(poll_answers)
                .inspect_err(|error| error!("Could not construct poll answers: {error}"))
            else {
                return;
            };

            let mut poll_start = UnstablePollStartContentBlock::new(question, poll_answers);
            poll_start.kind = poll_kind(self.disclosed_row.is_active(), limits);
            poll_start.max_selections = poll_max_selections(poll_start.answers.len(), limits);

            let content = NewUnstablePollStartEventContent::plain_text(fallback_text, poll_start);

            self.notifier().notify_value(Some(content));
            self.obj().close();
        }

        /// Present the dialog and wait for the poll created by the user.
        ///
        /// Returns `None` if the dialog was closed without creating a poll.
        pub(super) async fn response_future(
            &self,
            parent: &gtk::Widget,
        ) -> Option<NewUnstablePollStartEventContent> {
            let receiver = self.notifier().listen();

            self.obj().present(Some(parent));

            receiver.await
        }
    }
}

glib::wrapper! {
    /// A dialog to create a poll.
    pub struct CreatePollDialog(ObjectSubclass<imp::CreatePollDialog>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

impl CreatePollDialog {
    /// Create a new `CreatePollDialog`.
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Apply the network's poll limits in a bridged room.
    pub(crate) fn set_limits(&self, limits: PollLimits) {
        self.imp().set_limits(limits);
    }

    /// Present the dialog and wait for the poll created by the user.
    ///
    /// Returns `None` if the dialog was closed without creating a poll.
    pub(crate) async fn response_future(
        &self,
        parent: &impl IsA<gtk::Widget>,
    ) -> Option<NewUnstablePollStartEventContent> {
        self.imp().response_future(parent.upcast_ref()).await
    }
}

impl Default for CreatePollDialog {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_limit_follows_the_network_within_msc3381() {
        assert_eq!(answer_limit(None), MAX_ANSWERS);
        assert_eq!(answer_limit(Some(12)), 12);
        assert_eq!(answer_limit(Some(100)), MAX_ANSWERS);
        assert_eq!(answer_limit(Some(1)), MIN_ANSWERS);
    }

    #[test]
    fn answer_length_counts_characters_of_the_trimmed_text() {
        assert!(!is_too_long("anything at all", None));
        assert!(!is_too_long("  four  ", Some(4)));
        assert!(is_too_long("fives", Some(4)));
        // Characters, not bytes.
        assert!(!is_too_long("ñañá", Some(4)));
    }

    #[test]
    fn duplicate_answers_are_flagged_after_trimming() {
        let answers = vec![
            "  Yes ".to_owned(),
            "No".to_owned(),
            "Yes".to_owned(),
            String::new(),
            "   ".to_owned(),
        ];
        assert_eq!(
            duplicate_answer_flags(&answers),
            vec![true, false, true, false, false]
        );
    }

    #[test]
    fn poll_kind_respects_hidden_votes_limit() {
        let unrestricted = PollLimits::default();
        assert_eq!(poll_kind(false, unrestricted), PollKind::Undisclosed);
        assert_eq!(poll_kind(true, unrestricted), PollKind::Disclosed);

        let no_hidden_votes = PollLimits {
            hidden_votes: false,
            ..Default::default()
        };
        assert_eq!(poll_kind(false, no_hidden_votes), PollKind::Disclosed);
        assert_eq!(poll_kind(true, no_hidden_votes), PollKind::Disclosed);
    }

    #[test]
    fn max_selections_follows_multiple_choice_only() {
        assert_eq!(
            poll_max_selections(4, PollLimits::default()),
            ruma::uint!(1)
        );
        let multiple_only = PollLimits {
            multiple_choice_only: true,
            ..Default::default()
        };
        assert_eq!(poll_max_selections(4, multiple_only), ruma::uint!(4));
    }
}
