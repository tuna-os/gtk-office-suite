use adw::{prelude::*, subclass::prelude::*};
use gtk::{
    glib,
    glib::{clone, closure_local},
};

use crate::{session::ReactionList, utils::BoundObject};

/// The quick reactions to present, when the room accepts any reaction.
static QUICK_REACTIONS: &[&str] = &["👍️", "👎️", "😄", "🎉", "😕", "❤️", "🚀"];

/// The number of columns of the grid.
const COLUMNS: usize = 4;
/// The number of cells in the grid, including the "More reactions" button.
const CELLS: usize = 8;

mod imp {

    use std::{cell::RefCell, collections::HashMap, sync::LazyLock};

    use glib::subclass::{InitializingObject, Signal};

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/event_actions/quick_reaction_chooser.ui"
    )]
    #[properties(wrapper_type = super::QuickReactionChooser)]
    pub struct QuickReactionChooser {
        #[template_child]
        reaction_grid: TemplateChild<gtk::Grid>,
        #[template_child]
        more_button: TemplateChild<gtk::Button>,
        /// The list of reactions of the event for which this chooser is
        /// presented.
        #[property(get, set = Self::set_reactions, explicit_notify, nullable)]
        reactions: BoundObject<ReactionList>,
        reaction_bindings: RefCell<HashMap<String, glib::Binding>>,
        /// The reaction buttons, with their key.
        buttons: RefCell<Vec<(String, gtk::ToggleButton)>>,
        /// The only reactions the room accepts, if it restricts them.
        allowed_reactions: RefCell<Option<Vec<String>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for QuickReactionChooser {
        const NAME: &'static str = "QuickReactionChooser";
        type Type = super::QuickReactionChooser;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for QuickReactionChooser {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> =
                LazyLock::new(|| vec![Signal::builder("more-reactions-activated").build()]);
            SIGNALS.as_ref()
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.build_buttons();
        }
    }

    impl WidgetImpl for QuickReactionChooser {}
    impl BinImpl for QuickReactionChooser {}

    #[gtk::template_callbacks]
    impl QuickReactionChooser {
        /// Set the list of reactions of the event for which this chooser is
        /// presented.
        fn set_reactions(&self, reactions: Option<ReactionList>) {
            let prev_reactions = self.reactions.obj();

            if prev_reactions == reactions {
                return;
            }

            self.reactions.disconnect_signals();
            self.reset_buttons_state();

            if let Some(reactions) = reactions {
                let signal_handler = reactions.connect_items_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _, _| {
                        imp.update_reactions();
                    }
                ));
                self.reactions.set(reactions, vec![signal_handler]);
            }

            self.update_reactions();
        }

        /// Set the only reactions the room accepts, or `None` if it accepts
        /// any.
        pub(super) fn set_allowed_reactions(&self, allowed: Option<Vec<String>>) {
            if *self.allowed_reactions.borrow() == allowed {
                return;
            }
            self.allowed_reactions.replace(allowed);

            self.reset_buttons_state();
            for (_, button) in self.buttons.take() {
                self.reaction_grid.remove(&button);
            }
            self.build_buttons();
            self.update_reactions();
        }

        /// Create the reaction buttons for the reactions to offer.
        fn build_buttons(&self) {
            let allowed = self.allowed_reactions.borrow();
            let keys: Vec<&str> = match allowed.as_deref() {
                Some(allowed) => allowed.iter().map(String::as_str).collect(),
                None => QUICK_REACTIONS.to_vec(),
            };

            // Leave the last cell for "More reactions" when they don't all fit.
            let show_more = allowed.is_none() || keys.len() > CELLS;
            let n_buttons = if show_more {
                keys.len().min(CELLS - 1)
            } else {
                keys.len()
            };
            self.more_button.set_visible(show_more);

            let mut buttons = Vec::with_capacity(n_buttons);
            for (index, key) in keys.into_iter().take(n_buttons).enumerate() {
                let button = gtk::ToggleButton::builder()
                    .label(key)
                    .action_name("event.toggle-reaction")
                    .action_target(&key.to_variant())
                    .css_classes(["flat", "circular"])
                    .build();
                button.connect_clicked(|button| {
                    button.activate_action("context-menu.close", None).unwrap();
                });
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                self.reaction_grid.attach(
                    &button,
                    (index % COLUMNS) as i32,
                    (index / COLUMNS) as i32,
                    1,
                    1,
                );
                buttons.push((key.to_owned(), button));
            }
            self.buttons.replace(buttons);
        }

        /// Unbind the buttons from the reactions and untoggle them.
        fn reset_buttons_state(&self) {
            for (_, binding) in self.reaction_bindings.borrow_mut().drain() {
                binding.unbind();
            }
            for (_, button) in self.buttons.borrow().iter() {
                button.set_active(false);
            }
        }

        /// Update the state of the quick reactions.
        fn update_reactions(&self) {
            let mut reaction_bindings = self.reaction_bindings.borrow_mut();
            let reactions = self.reactions.obj();

            for (key, button) in self.buttons.borrow().iter() {
                if let Some(reaction) = reactions
                    .as_ref()
                    .and_then(|reactions| reactions.reaction_group_by_key(key))
                {
                    if reaction_bindings.get(key).is_none() {
                        let binding = reaction
                            .bind_property("has-own-user", button, "active")
                            .sync_create()
                            .build();
                        reaction_bindings.insert(key.clone(), binding);
                    }
                } else if let Some(binding) = reaction_bindings.remove(key) {
                    button.set_active(false);
                    binding.unbind();
                }
            }
        }

        /// Handle when the "More reactions" button is activated.
        #[template_callback]
        fn more_reactions_activated(&self) {
            self.obj()
                .emit_by_name::<()>("more-reactions-activated", &[]);
        }
    }
}

glib::wrapper! {
    /// A widget displaying quick reactions and taking its state from a [`ReactionList`].
    pub struct QuickReactionChooser(ObjectSubclass<imp::QuickReactionChooser>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl QuickReactionChooser {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Set the only reactions the room accepts, or `None` if it accepts any.
    ///
    /// In a bridged room, the network may only accept some reactions
    /// (`allowed_reactions`); then only those are offered.
    pub(crate) fn set_allowed_reactions(&self, allowed: Option<Vec<String>>) {
        self.imp().set_allowed_reactions(allowed);
    }

    /// Connect to the signal emitted when the "More reactions" button is
    /// activated.
    pub fn connect_more_reactions_activated<F: Fn(&Self) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "more-reactions-activated",
            true,
            closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }
}

impl Default for QuickReactionChooser {
    fn default() -> Self {
        Self::new()
    }
}
