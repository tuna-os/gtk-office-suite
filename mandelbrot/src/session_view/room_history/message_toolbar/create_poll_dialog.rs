use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use ruma::{
    UInt,
    events::poll::{
        start::PollKind,
        unstable_start::{
            NewUnstablePollStartEventContent, UnstablePollAnswer, UnstablePollAnswers,
            UnstablePollStartContentBlock,
        },
    },
};
use tracing::error;

use crate::{ngettext_f, utils::OneshotNotifier};

/// The minimum number of answers of a poll.
const MIN_ANSWERS: usize = 2;
/// The maximum number of answers of a poll, as defined in MSC3381.
const MAX_ANSWERS: usize = 20;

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

/// Whether any non-empty answers are duplicates after trimming.
fn has_duplicate_answers(answers: &[String]) -> bool {
    let mut seen = std::collections::HashSet::new();
    answers
        .iter()
        .map(|answer| answer.trim())
        .filter(|answer| !answer.is_empty())
        .any(|answer| !seen.insert(answer))
}

/// The [`PollKind`] to send given `disclosed_switch` and whether the network
/// accepts polls with hidden votes (`poll_hidden_votes`).
fn poll_kind(disclosed_switch: bool, hidden_allowed: bool) -> PollKind {
    if disclosed_switch || !hidden_allowed {
        PollKind::Disclosed
    } else {
        PollKind::Undisclosed
    }
}

/// The `max_selections` to send for a poll with `n_answers` answers, given
/// `multiple_switch` and whether the network only accepts multiple-choice
/// polls (`poll_multiple_choice_only`).
fn max_selections(multiple_switch: bool, multiple_only: bool, n_answers: usize) -> UInt {
    if multiple_switch || multiple_only {
        UInt::try_from(n_answers).unwrap_or(UInt::MAX)
    } else {
        UInt::from(1_u8)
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
        disclosed_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        multiple_row: TemplateChild<adw::SwitchRow>,
        /// The rows to enter the answers, with their remove buttons.
        answer_rows: RefCell<Vec<(adw::EntryRow, gtk::Button)>>,
        /// The network's limit on the number of answers, in a bridged room.
        network_max_answers: Cell<Option<u32>>,
        /// The network's limit on the length of an answer, in a bridged room.
        max_answer_length: Cell<Option<u32>>,
        /// Whether the network accepts duplicate answers, if bridged.
        allow_duplicate_answers: Cell<Option<bool>>,
        /// Whether the network accepts polls with hidden votes, if bridged.
        allow_hidden_votes: Cell<Option<bool>>,
        /// Whether the network only accepts multiple-choice polls.
        multiple_choice_only: Cell<bool>,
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
        pub(super) fn set_limits(
            &self,
            max_answers: Option<u32>,
            max_answer_length: Option<u32>,
            allow_duplicate_answers: bool,
            allow_hidden_votes: bool,
            multiple_choice_only: bool,
        ) {
            self.network_max_answers.set(max_answers);
            self.max_answer_length.set(max_answer_length);
            self.allow_duplicate_answers
                .set(Some(allow_duplicate_answers));
            self.allow_hidden_votes.set(Some(allow_hidden_votes));
            if allow_hidden_votes {
                self.disclosed_row.set_sensitive(true);
                self.disclosed_row.set_subtitle(&gettext(
                    "Voters can see the current results before the poll ends",
                ));
            } else {
                self.disclosed_row.set_active(true);
                self.disclosed_row.set_sensitive(false);
                self.disclosed_row
                    .set_subtitle(&gettext("This chat's network always shows results"));
            }
            self.multiple_choice_only.set(multiple_choice_only);
            if multiple_choice_only {
                self.multiple_row.set_active(true);
                self.multiple_row.set_sensitive(false);
                self.multiple_row.set_subtitle(&gettext(
                    "This chat's network only allows multiple-answer polls",
                ));
            } else {
                self.multiple_row.set_sensitive(true);
                self.multiple_row
                    .set_subtitle(&gettext("Voters can choose more than one answer"));
            }
            self.update_answer_rows();
        }

        /// The most answers that can be entered.
        fn max_answers(&self) -> usize {
            answer_limit(self.network_max_answers.get())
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

        /// Mark answers the network does not accept, and return whether any
        /// are invalid.
        fn mark_invalid_answers(&self) -> bool {
            let max_length = self.max_answer_length.get();
            let answers = self.answers();
            let allow_duplicate_answers = self.allow_duplicate_answers.get().unwrap_or(true);
            let mut any = false;
            for (entry, _) in self.answer_rows.borrow().iter() {
                let answer = entry.text();
                let too_long = is_too_long(&answer, max_length);
                let trimmed_answer = answer.trim();
                let duplicate = !allow_duplicate_answers
                    && !trimmed_answer.is_empty()
                    && answers
                        .iter()
                        .filter(|candidate| candidate.as_str() == trimmed_answer)
                        .count()
                        > 1;
                if too_long {
                    entry.add_css_class("error");
                    let max = max_length.unwrap_or_default();
                    entry.set_tooltip_text(Some(&ngettext_f(
                        // Translators: Do NOT translate the content between '{' and '}',
                        // this is a variable name.
                        "An answer can be at most {max} character long",
                        "An answer can be at most {max} characters long",
                        max,
                        &[("max", &max.to_string())],
                    )));
                } else if duplicate {
                    entry.add_css_class("error");
                    entry.set_tooltip_text(Some(&gettext(
                        "Duplicate answers are not allowed by the network",
                    )));
                } else {
                    entry.remove_css_class("error");
                    entry.set_tooltip_text(None);
                }
                any |= too_long || duplicate;
            }
            any
        }

        /// Validate the current state of the poll and update the create button.
        #[template_callback]
        fn validate(&self) {
            let has_invalid_answers = self.mark_invalid_answers();
            let is_valid = !has_invalid_answers
                && !self.question_entry.text().trim().is_empty()
                && self.answers().len() >= MIN_ANSWERS;
            self.create_button.set_sensitive(is_valid);
        }

        /// Create the poll event content and close the dialog.
        #[template_callback]
        fn create(&self) {
            let question = self.question_entry.text().trim().to_owned();
            let answers = self.answers();

            let max_length = self.max_answer_length.get();
            let allow_duplicate_answers = self.allow_duplicate_answers.get().unwrap_or(true);
            if question.is_empty()
                || answers.len() < MIN_ANSWERS
                || answers.len() > self.max_answers()
                || answers.iter().any(|answer| is_too_long(answer, max_length))
                || (!allow_duplicate_answers && has_duplicate_answers(&answers))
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

            let max_selections = max_selections(
                self.multiple_row.is_active(),
                self.multiple_choice_only.get(),
                answers.len(),
            );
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
            poll_start.kind = poll_kind(
                self.disclosed_row.is_active(),
                self.allow_hidden_votes.get().unwrap_or(true),
            );
            poll_start.max_selections = max_selections;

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

    /// Apply the network's poll limits in a bridged room: the most answers
    /// (`poll_max_options`), the longest answer, in characters
    /// (`poll_option_max_length`), whether duplicate answers are allowed
    /// (`poll_duplicate_options`), whether hidden votes are allowed
    /// (`poll_hidden_votes`), and whether only multiple-choice polls are
    /// (`poll_multiple_choice_only`). `None` means no limit for numeric fields.
    pub(crate) fn set_limits(
        &self,
        max_answers: Option<u32>,
        max_answer_length: Option<u32>,
        allow_duplicate_answers: bool,
        allow_hidden_votes: bool,
        multiple_choice_only: bool,
    ) {
        self.imp().set_limits(
            max_answers,
            max_answer_length,
            allow_duplicate_answers,
            allow_hidden_votes,
            multiple_choice_only,
        );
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
    fn duplicate_answers_compare_trimmed_text_case_sensitively() {
        assert!(has_duplicate_answers(&[
            " answer ".to_owned(),
            "answer".to_owned(),
        ]));
        assert!(!has_duplicate_answers(&[
            "Answer".to_owned(),
            "answer".to_owned(),
        ]));
        assert!(!has_duplicate_answers(&[
            " ".to_owned(),
            String::new(),
            "answer".to_owned(),
        ]));
    }

    #[test]
    fn poll_kind_always_discloses_when_hidden_votes_are_not_allowed() {
        assert_eq!(poll_kind(false, true), PollKind::Undisclosed);
        assert_eq!(poll_kind(true, true), PollKind::Disclosed);
        assert_eq!(poll_kind(false, false), PollKind::Disclosed);
        assert_eq!(poll_kind(true, false), PollKind::Disclosed);
    }

    #[test]
    fn max_selections_covers_every_answer_when_multiple_choice() {
        let n = |switch, only| u64::from(max_selections(switch, only, 3));
        assert_eq!(n(false, false), 1);
        assert_eq!(n(true, false), 3);
        assert_eq!(n(false, true), 3);
        assert_eq!(n(true, true), 3);
    }
}
