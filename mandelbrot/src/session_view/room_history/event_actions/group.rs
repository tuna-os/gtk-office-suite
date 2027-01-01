use std::ops::Deref;

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gdk, gio, glib, glib::clone};
use mandelbrot_bridges::{floe::FloeContent, gate::FeatureGate};
use matrix_sdk_ui::timeline::{MembershipChange, Message};
use ruma::events::{
    AnyMessageLikeEventContent,
    poll::unstable_end::UnstablePollEndEventContent,
    room::{message::MessageType, power_levels::PowerLevelUserAction},
};
use tracing::error;

use super::EventPropertiesDialog;
use crate::{
    components::{RoomMemberDestructiveAction, confirm_room_member_destructive_action_dialog},
    hand_off, lifafa,
    prelude::*,
    session::{
        Event, Membership, MessageState, Room, can_mark_unread_from_here, mark_unread_opt_in,
    },
    spawn, spawn_tokio, toast,
};

/// Whether "mark unread from here" makes sense for the given event: it is a
/// message in the live history of a room that we are in, not in a thread, the
/// pinned messages or the history around one event, and an earlier event is
/// loaded.
fn can_be_marked_unread_from(room: &Room, event: &Event) -> bool {
    event.is_message_like()
        && room.is_joined()
        && event.timeline() == room.live_timeline()
        && event
            .event_id()
            .is_some_and(|event_id| room.previous_event_id(&event_id).is_some())
}

/// Trait to help a row that presents an `Event` to provide the proper actions.
pub(crate) trait EventActionsGroup: ObjectSubclass {
    /// The current event of the row, if any.
    fn event(&self) -> Option<Event>;

    /// The current `GdkTexture` of the row, if any.
    fn texture(&self) -> Option<gdk::Texture>;

    /// The current `GtkPopoverMenu` of the row, if any.
    fn popover(&self) -> Option<gtk::PopoverMenu>;

    /// Get the `GActionGroup` with the proper actions for the current event.
    fn event_actions_group(&self) -> Option<gio::SimpleActionGroup>
    where
        Self: glib::clone::Downgrade,
        Self::Type: IsA<gtk::Widget>,
        Self::Weak: 'static,
        <Self::Weak as glib::clone::Upgrade>::Strong: Deref,
        <<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target: EventActionsGroup,
        <<<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target as ObjectSubclass>::Type:
            IsA<gtk::Widget>,
    {
        let event = self.event()?;
        let action_group = gio::SimpleActionGroup::new();
        let room = event.room();
        let has_event_id = event.event_id().is_some();

        if has_event_id {
            action_group.add_action_entries([
                // Create a permalink.
                gio::ActionEntry::builder("permalink")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            spawn!(async move {
                                let Some(event) = imp.event() else {
                                    return;
                                };
                                let Some(permalink) = event.matrix_to_uri().await else {
                                    return;
                                };

                                let obj = imp.obj();
                                obj.clipboard().set_text(&permalink.to_string());
                                toast!(obj, gettext("Message link copied to clipboard"));
                            });
                        }
                    ))
                    .build(),
                // View event properties.
                gio::ActionEntry::builder("properties")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            let Some(event) = imp.event() else {
                                return;
                            };

                            let dialog = EventPropertiesDialog::new(&event);
                            dialog.present(Some(&*imp.obj()));
                        }
                    ))
                    .build(),
            ]);

            if room.is_joined() {
                action_group.add_action_entries([
                    // Report the event.
                    gio::ActionEntry::builder("report")
                        .activate(clone!(
                            #[weak(rename_to = imp)]
                            self,
                            move |_, _, _| {
                                spawn!(async move {
                                    imp.report_event().await;
                                });
                            }
                        ))
                        .build(),
                ]);
            }
        } else {
            let state = event.state();

            if matches!(
                state,
                MessageState::Sending
                    | MessageState::RecoverableError
                    | MessageState::PermanentError
            ) {
                // Cancel the event.
                action_group.add_action_entries([gio::ActionEntry::builder("cancel-send")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            spawn!(async move {
                                imp.cancel_send().await;
                            });
                        }
                    ))
                    .build()]);
            }

            // Send the message again after the bridge could not deliver it.
            if event.event_id().is_some() && event.is_bridge_retriable() {
                action_group.add_action_entries([gio::ActionEntry::builder("retry-send")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            spawn!(async move {
                                imp.retry_send().await;
                            });
                        }
                    ))
                    .build()]);
            }
        }

        // Pin or unpin the event.
        if let Some(event_id) = event.event_id()
            && let Some(pin) = pin_action(
                room.can_pin(),
                room.is_pinned(&event_id),
                event.is_message_like(),
            )
        {
            action_group.add_action_entries([gio::ActionEntry::builder(if pin {
                "pin"
            } else {
                "unpin"
            })
            .activate(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _, _| {
                    spawn!(async move {
                        imp.set_pinned(pin).await;
                    });
                }
            ))
            .build()]);
        }

        self.add_message_like_actions(&action_group, &room, &event);
        self.add_state_actions(&action_group, &room, &event);

        Some(action_group)
    }

    /// Add actions to the given action group for the given event, if it is
    /// message-like.
    ///
    /// See [`Event::is_message_like()`] for the definition of a message
    /// event.
    #[allow(clippy::too_many_lines)]
    fn add_message_like_actions(
        &self,
        action_group: &gio::SimpleActionGroup,
        room: &Room,
        event: &Event,
    ) where
        Self: glib::clone::Downgrade,
        Self::Type: IsA<gtk::Widget>,
        Self::Weak: 'static,
        <Self::Weak as glib::clone::Upgrade>::Strong: Deref,
        <<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target: EventActionsGroup,
        <<<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target as ObjectSubclass>::Type:
            IsA<gtk::Widget>,
    {
        if !event.is_message_like() {
            return;
        }

        let own_member = room.own_member();
        let own_user_id = own_member.user_id();
        let is_from_own_user = event.sender_id() == *own_user_id;
        let permissions = room.permissions();
        let has_event_id = event.event_id().is_some();
        // What the bridged network supports, if this is a bridged room (#2581).
        let features = room.bridge_features();
        let features = features.as_ref();
        let age = event.age();

        // Redact/remove the event. Our own messages can only be removed for
        // everyone when the bridged network supports it.
        if has_event_id
            && ((is_from_own_user && permissions.can_redact_own() && features.can_delete(age))
                || permissions.can_redact_other())
        {
            action_group.add_action_entries([gio::ActionEntry::builder("remove")
                .activate(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _| {
                        spawn!(async move {
                            imp.redact_message().await;
                        });
                    }
                ))
                .build()]);
        }

        // Send/redact a reaction.
        if event.can_be_reacted_to() && features.is_none_or(|f| f.reaction.is_usable()) {
            action_group.add_action_entries([
                gio::ActionEntry::builder("toggle-reaction")
                    .parameter_type(Some(&String::static_variant_type()))
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, variant| {
                            let Some(key) = variant
                                .expect("toggle-reaction action should have a parameter")
                                .get::<String>()
                            else {
                                error!("Could not parse reaction to toggle");
                                return;
                            };

                            spawn!(async move {
                                imp.toggle_reaction(key).await;
                            });
                        }
                    ))
                    .build(),
                gio::ActionEntry::builder("show-reactions-chooser")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            imp.show_reactions_chooser();
                        }
                    ))
                    .build(),
            ]);
        }

        // Reply.
        if event.can_be_replied_to() && features.can_reply() {
            action_group.add_action_entries([gio::ActionEntry::builder("reply")
                .activate(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _| {
                        let Some(event) = imp.event() else {
                            error!("Could not reply to timeline item that is not an event");
                            return;
                        };
                        let Some(event_id) = event.event_id() else {
                            error!("Event to reply to does not have an event ID");
                            return;
                        };

                        if imp
                            .obj()
                            .activate_action(
                                "room-history.reply",
                                Some(&event_id.as_str().to_variant()),
                            )
                            .is_err()
                        {
                            error!("Could not activate `room-history.reply` action");
                        }
                    }
                ))
                .build()]);
        }

        // Reply in a thread.
        //
        // Only offered in the main timeline, the thread panel always replies
        // in its thread.
        if event.can_be_replied_to() && !event.timeline().is_thread() && features.can_thread() {
            action_group.add_action_entries([gio::ActionEntry::builder("reply-in-thread")
                .activate(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _| {
                        let Some(event) = imp.event() else {
                            error!(
                                "Could not reply in thread to timeline item that is not an event"
                            );
                            return;
                        };
                        let Some(event_id) = event.event_id() else {
                            error!("Event to reply to in thread does not have an event ID");
                            return;
                        };

                        if imp
                            .obj()
                            .activate_action(
                                "room-history.reply-in-thread",
                                Some(&event_id.as_str().to_variant()),
                            )
                            .is_err()
                        {
                            error!("Could not activate `room-history.reply-in-thread` action");
                        }
                    }
                ))
                .build()]);
        }

        // End the poll.
        if has_event_id
            && event
                .poll()
                .is_some_and(|poll| poll.results().end_time.is_none())
            && (is_from_own_user || permissions.can_redact_other())
            && permissions.can_send_message()
        {
            action_group.add_action_entries([gio::ActionEntry::builder("end-poll")
                .activate(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _| {
                        spawn!(async move {
                            imp.end_poll().await;
                        });
                    }
                ))
                .build()]);
        }

        self.update_mark_unread_action(action_group, room, event);
        self.add_message_actions(action_group, room, event);
    }

    /// Add or remove the action to mark unread from the given event, if the
    /// user opted in to this prototype.
    ///
    /// Call this again before showing the actions: whether there is an earlier
    /// event changes when the history is loaded, which rebuilds nothing.
    fn update_mark_unread_action(
        &self,
        action_group: &gio::SimpleActionGroup,
        room: &Room,
        event: &Event,
    ) where
        Self: glib::clone::Downgrade,
        Self::Type: IsA<gtk::Widget>,
        Self::Weak: 'static,
        <Self::Weak as glib::clone::Upgrade>::Strong: Deref,
        <<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target: EventActionsGroup,
        <<<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target as ObjectSubclass>::Type:
            IsA<gtk::Widget>,
    {
        const NAME: &str = "mark-unread-from-here";

        let Some(opt_in) = mark_unread_opt_in() else {
            return;
        };
        if !can_be_marked_unread_from(room, event) {
            action_group.remove_action(NAME);
            return;
        }
        if action_group.has_action(NAME) {
            return;
        }
        let Some(session) = room.session() else {
            return;
        };

        let entry = gio::ActionEntry::builder(NAME)
            .activate(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _, _| {
                    spawn!(async move {
                        imp.mark_unread_from_here().await;
                    });
                }
            ))
            .build();

        // Added once we know that the server supports it.
        let client = session.client();
        spawn!(clone!(
            #[weak]
            action_group,
            async move {
                let handle =
                    spawn_tokio!(
                        async move { can_mark_unread_from_here(&client, Some(&opt_in)).await }
                    );

                if handle.await.expect("task was not aborted") {
                    action_group.add_action_entries([entry]);
                }
            }
        ));
    }

    /// Add actions to the given action group for the given event, if it
    /// is a message.
    #[allow(clippy::too_many_lines)]
    fn add_message_actions(&self, action_group: &gio::SimpleActionGroup, room: &Room, event: &Event)
    where
        Self: glib::clone::Downgrade,
        Self::Type: IsA<gtk::Widget>,
        Self::Weak: 'static,
        <Self::Weak as glib::clone::Upgrade>::Strong: Deref,
        <<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target: EventActionsGroup,
        <<<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target as ObjectSubclass>::Type:
            IsA<gtk::Widget>,
    {
        let message = event.message();
        // Media that only Mandelbrot can read has no SDK message.
        let Some(msgtype) = message.as_ref().map(|m| m.msgtype().clone()).or_else(|| {
            match event.floe_content()? {
                FloeContent::Message(content) => Some(content.msgtype),
                FloeContent::Sticker(_) => None,
            }
        }) else {
            return;
        };

        let own_member = room.own_member();
        let own_user_id = own_member.user_id();
        let is_from_own_user = event.sender_id() == *own_user_id;
        let permissions = room.permissions();
        let has_event_id = event.event_id().is_some();
        // View-once media from someone else is never saved or copied, like on
        // its network.
        let is_view_once = !is_from_own_user && event.bridge_extras().view_limited.is_some();

        match &msgtype {
            MessageType::Image(_)
            | MessageType::Video(_)
            | MessageType::Audio(_)
            | MessageType::File(_)
                if is_view_once => {}
            MessageType::Text(_) | MessageType::Emote(_) => {
                // Copy text.
                action_group.add_action_entries([gio::ActionEntry::builder("copy-text")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            imp.copy_text();
                        }
                    ))
                    .build()]);

                // Edit message, if the bridged network allows editing it: not
                // too old, and not edited too many times already.
                let features = room.bridge_features();
                let features = features.as_ref();
                let is_edited = message.as_ref().is_some_and(Message::is_edited);
                if has_event_id
                    && is_from_own_user
                    && permissions.can_send_message()
                    && features.can_edit(event.age(), u32::from(is_edited))
                {
                    action_group.add_action_entries([gio::ActionEntry::builder("edit")
                        .activate(clone!(
                            #[weak(rename_to = imp)]
                            self,
                            move |_, _, _| {
                                imp.edit_message();
                            }
                        ))
                        .build()]);

                    // Counting the edits takes a lookup; drop the action if
                    // they are used up.
                    let max_edits = features.and_then(|f| f.edit_max_count).unwrap_or_default();
                    if is_edited && max_edits > 1 {
                        let event = event.clone();
                        spawn!(clone!(
                            #[weak]
                            action_group,
                            async move {
                                if !event.bridge_allows_edit().await {
                                    action_group.remove_action("edit");
                                }
                            }
                        ));
                    }
                }
            }
            MessageType::File(_) => {
                // Open message's file in another app.
                action_group.add_action_entries([gio::ActionEntry::builder("file-open")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            spawn!(async move {
                                imp.open_file().await;
                            });
                        }
                    ))
                    .build()]);

                // Save message's file.
                action_group.add_action_entries([gio::ActionEntry::builder("file-save")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            spawn!(async move {
                                imp.save_file().await;
                            });
                        }
                    ))
                    .build()]);
            }
            MessageType::Notice(_) => {
                // Copy text.
                action_group.add_action_entries([gio::ActionEntry::builder("copy-text")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            imp.copy_text();
                        }
                    ))
                    .build()]);
            }
            MessageType::Image(_) => {
                action_group.add_action_entries([
                    // Copy the texture to the clipboard.
                    gio::ActionEntry::builder("copy-image")
                        .activate(clone!(
                            #[weak(rename_to = imp)]
                            self,
                            move |_, _, _| {
                                let Some(texture) = imp.texture() else {
                                    error!("Could not find texture to copy");
                                    return;
                                };

                                let obj = imp.obj();
                                obj.clipboard().set_texture(&texture);
                                toast!(obj, gettext("Thumbnail copied to clipboard"));
                            }
                        ))
                        .build(),
                    // Save the image to a file.
                    gio::ActionEntry::builder("save-image")
                        .activate(clone!(
                            #[weak(rename_to = imp)]
                            self,
                            move |_, _, _| {
                                spawn!(async move {
                                    imp.save_file().await;
                                });
                            }
                        ))
                        .build(),
                ]);
            }
            MessageType::Video(_) => {
                // Save the video to a file.
                action_group.add_action_entries([gio::ActionEntry::builder("save-video")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            spawn!(async move {
                                imp.save_file().await;
                            });
                        }
                    ))
                    .build()]);
            }
            MessageType::Audio(_) => {
                // Save the audio to a file.
                action_group.add_action_entries([gio::ActionEntry::builder("save-audio")
                    .activate(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_, _, _| {
                            spawn!(async move {
                                imp.save_file().await;
                            });
                        }
                    ))
                    .build()]);
            }
            _ => {}
        }

        // Send by Mail, only while the mail app is installed.
        if matches!(
            msgtype,
            MessageType::Text(_) | MessageType::Emote(_) | MessageType::Notice(_)
        ) {
            let entry = gio::ActionEntry::builder("send-by-mail")
                .activate(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _| {
                        imp.send_by_mail();
                    }
                ))
                .build();
            // Whether Lifafa is installed is looked up once, at startup. Once
            // known, the action is added at once, so the item does not depend
            // on a bus reply.
            match lifafa::installed_if_known() {
                Some(true) => action_group.add_action_entries([entry]),
                Some(false) => {}
                None => {
                    spawn!(clone!(
                        #[weak]
                        action_group,
                        async move {
                            if lifafa::installed().await {
                                action_group.add_action_entries([entry]);
                            }
                        }
                    ));
                }
            }
        }

        if event
            .media_message()
            .is_some_and(|media_message| media_message.caption().is_some())
        {
            // Copy caption.
            action_group.add_action_entries([gio::ActionEntry::builder("copy-text")
                .activate(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _| {
                        imp.copy_text();
                    }
                ))
                .build()]);
        }
    }

    /// Add actions to the given action group for the given event, if it is a
    /// state event.
    fn add_state_actions(&self, action_group: &gio::SimpleActionGroup, room: &Room, event: &Event)
    where
        Self: glib::clone::Downgrade,
        Self::Weak: 'static,
        <Self::Weak as glib::clone::Upgrade>::Strong: Deref,
        <<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target: EventActionsGroup,
        <<<Self::Weak as glib::clone::Upgrade>::Strong as Deref>::Target as ObjectSubclass>::Type:
            IsA<gtk::Widget>,
    {
        let Some(membership_change) = event.membership_change() else {
            return;
        };
        let Some(target_user) = event.target_user() else {
            return;
        };

        let permissions = room.permissions();

        // Revoke invite.
        if membership_change == MembershipChange::Invited
            && target_user.membership() == Membership::Invite
            && permissions.can_do_to_user(target_user.user_id(), PowerLevelUserAction::Kick)
        {
            action_group.add_action_entries([gio::ActionEntry::builder("revoke-invite")
                .activate(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _, _| {
                        spawn!(async move {
                            imp.revoke_invite().await;
                        });
                    }
                ))
                .build()]);
        }
    }

    /// Replace the context menu with an emoji chooser for reactions.
    fn show_reactions_chooser(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(popover) = self.popover() else {
            return;
        };

        let obj = self.obj();
        let (_, rectangle) = popover.pointing_to();

        // A bridged network that only accepts some reactions gets a chooser
        // with just those.
        let allowed_reactions = self
            .event()
            .and_then(|event| event.room().bridge_features())
            .and_then(|features| features.allowed_reactions);
        if let Some(allowed_reactions) = allowed_reactions {
            let chooser = allowed_reactions_popover(&allowed_reactions);
            chooser.set_pointing_to(Some(&rectangle));
            chooser.connect_closed(|chooser| {
                chooser.unparent();
            });
            chooser.set_parent(&*obj);

            popover.popdown();
            chooser.popup();
            return;
        }

        let emoji_chooser = gtk::EmojiChooser::builder()
            .has_arrow(false)
            .pointing_to(&rectangle)
            .build();

        emoji_chooser.connect_emoji_picked(clone!(
            #[strong]
            obj,
            move |_, emoji| {
                let _ = obj.activate_action("event.toggle-reaction", Some(&emoji.to_variant()));
            }
        ));
        emoji_chooser.connect_closed(|emoji_chooser| {
            emoji_chooser.unparent();
        });
        emoji_chooser.set_parent(&*obj);

        popover.popdown();
        emoji_chooser.popup();
    }

    /// The text of the message of this row: its body, or the caption of a
    /// media message.
    fn message_text(&self) -> Option<String> {
        let Some(event) = self.event() else {
            error!("Could not get text of timeline item that is not an event");
            return None;
        };
        let Some(message) = event.message() else {
            let caption = event
                .media_message()
                .and_then(|m| m.caption().map(|(caption, _)| caption));
            if caption.is_none() {
                error!("Could not get text of event that is not a message");
            }
            return caption;
        };

        match message.msgtype() {
            MessageType::Text(text_message) => Some(text_message.body.clone()),
            MessageType::Emote(emote_message) => {
                let display_name = event.sender().display_name();
                Some(format!("{display_name} {}", emote_message.body))
            }
            MessageType::Notice(notice_message) => Some(notice_message.body.clone()),
            _ => {
                let caption = event
                    .media_message()
                    .and_then(|m| m.caption().map(|(caption, _)| caption));
                if caption.is_none() {
                    error!("Could not get text of event that is not a textual message");
                }
                caption
            }
        }
    }

    /// Copy the text of this row.
    fn copy_text(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(text) = self.message_text() else {
            return;
        };

        let obj = self.obj();
        obj.clipboard().set_text(&text);
        toast!(obj, gettext("Text copied to clipboard"));
    }

    /// Open a mail draft with the text of this row in the mail app. Nothing is
    /// sent: the person finishes the draft there.
    fn send_by_mail(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(text) = self.message_text() else {
            return;
        };

        let obj = self.obj();
        let Some(window) = obj.root().and_downcast::<gtk::Window>() else {
            error!("Could not find the window to open a mail draft from");
            return;
        };
        let toaster = obj.downgrade();
        suite_common::mail::compose(
            &window,
            hand_off::draft_from_message(&text),
            move |result| {
                if let Err(error) = result {
                    error!("Could not open a mail draft: {error}");
                    if let Some(obj) = toaster.upgrade() {
                        toast!(obj, gettext("Could not open a mail draft"));
                    }
                }
            },
        );
    }

    /// Edit the message of this row.
    fn edit_message(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not edit timeline item that is not an event");
            return;
        };
        let Some(event_id) = event.event_id() else {
            error!("Could not edit event without an event ID");
            return;
        };

        if self
            .obj()
            .activate_action("room-history.edit", Some(&event_id.as_str().to_variant()))
            .is_err()
        {
            error!("Could not activate `room-history.edit` action");
        }
    }

    /// Save the media file of this row.
    async fn save_file(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not save file of timeline item that is not an event");
            return;
        };
        let Some(session) = event.room().session() else {
            // Should only happen if the process is being closed.
            return;
        };
        let Some(media_message) = event.media_message() else {
            error!("Could not save file for non-media event");
            return;
        };

        let client = session.client();
        media_message
            .save_to_file(&event.timestamp(), &client, &*self.obj())
            .await;
    }

    /// Open the file of this row in another app.
    async fn open_file(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not open file of timeline item that is not an event");
            return;
        };
        let Some(session) = event.room().session() else {
            // Should only happen if the process is being closed.
            return;
        };
        let Some(media_message) = event.media_message() else {
            error!("Could not open file for non-media event");
            return;
        };

        let client = session.client();
        media_message
            .open(&event.timestamp(), &client, &*self.obj())
            .await;
    }

    /// Redact the event of this row.
    async fn redact_message(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not redact timeline item that is not an event");
            return;
        };
        let Some(event_id) = event.event_id() else {
            error!("Event to redact does not have an event ID");
            return;
        };
        let obj = self.obj();

        let confirm_dialog = adw::AlertDialog::builder()
            .default_response("cancel")
            .heading(gettext("Remove Message?"))
            .body(gettext(
                "Do you really want to remove this message? This cannot be undone.",
            ))
            .build();
        confirm_dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("remove", &gettext("Remove")),
        ]);
        confirm_dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);

        if confirm_dialog.choose_future(Some(&*obj)).await != "remove" {
            return;
        }

        if event.room().redact(&[event_id], None).await.is_err() {
            toast!(obj, gettext("Could not remove message"));
        }
    }

    /// Mark the messages from the event of this row as unread.
    async fn mark_unread_from_here(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            return;
        };
        let Some(event_id) = event.event_id() else {
            return;
        };
        let obj = self.obj();

        if event.room().mark_unread_from(&event_id).await.is_err() {
            toast!(obj, gettext("Could not mark messages as unread"));
        }
    }

    /// Pin or unpin the event of this row.
    async fn set_pinned(&self, pinned: bool)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not pin timeline item that is not an event");
            return;
        };
        let Some(event_id) = event.event_id() else {
            error!("Event to pin does not have an event ID");
            return;
        };
        let obj = self.obj();

        if event.room().set_pinned(event_id, pinned).await.is_err() {
            if pinned {
                toast!(obj, gettext("Could not pin message"));
            } else {
                toast!(obj, gettext("Could not unpin message"));
            }
        }
    }

    /// End the poll of this row.
    async fn end_poll(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not end poll of timeline item that is not an event");
            return;
        };
        let Some(event_id) = event.event_id() else {
            error!("Poll to end does not have an event ID");
            return;
        };
        let obj = self.obj();

        let confirm_dialog = adw::AlertDialog::builder()
            .default_response("cancel")
            .heading(gettext("End Poll?"))
            .body(gettext(
                "Do you really want to end this poll? This will reveal the final results and voting will be closed. This cannot be undone.",
            ))
            .build();
        confirm_dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            // Translators: This is a verb, as in 'End Poll'.
            ("end", &gettext("End")),
        ]);
        confirm_dialog.set_response_appearance("end", adw::ResponseAppearance::Destructive);

        if confirm_dialog.choose_future(Some(&*obj)).await != "end" {
            return;
        }

        let content = UnstablePollEndEventContent::new(gettext("The poll has ended"), event_id);
        let matrix_timeline = event.timeline().matrix_timeline();
        let handle = spawn_tokio!(async move {
            matrix_timeline
                .send(AnyMessageLikeEventContent::UnstablePollEnd(content))
                .await
        });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!("Could not end poll: {error}");
            toast!(obj, gettext("Could not end poll"));
        }
    }

    /// Toggle the reaction with the given key for the event of this row.
    async fn toggle_reaction(&self, key: String)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not toggle reaction on timeline item that is not an event");
            return;
        };

        let room = event.room();
        // Removing our own reaction is always allowed; adding one has to be
        // something the bridged network accepts (#2581).
        let already_reacted = event
            .reactions()
            .reaction_group_by_key(&key)
            .is_some_and(|group| group.has_own_user());
        if !already_reacted && !room.bridge_features().as_ref().can_react(&key) {
            let network = room
                .bridge()
                .map(|bridge| bridge.network_name())
                .unwrap_or_default();
            toast!(
                self.obj(),
                crate::gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this
                    // is a variable name.
                    "This reaction is not supported on {network}",
                    &[("network", &network)],
                )
            );
            return;
        }

        // A network that keeps few reactions per user replaces the oldest
        // ones (#2629); remove them here too so the timeline matches.
        if !already_reacted && let Some(max) = room.bridge_features().as_ref().max_reactions() {
            let own_user_id = room.own_member().user_id().clone();
            let own_reactions = Some(event.item().reactions())
                .map(|by_key| {
                    by_key
                        .iter()
                        .filter_map(|(key, by_sender)| {
                            let info = by_sender.get(&own_user_id)?;
                            Some((key.clone(), u64::from(info.timestamp.get())))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for old_key in mandelbrot_bridges::gate::reactions_to_replace(max, own_reactions) {
                if room.toggle_reaction(old_key, &event).await.is_err() {
                    toast!(self.obj(), gettext("Could not toggle reaction"));
                    return;
                }
            }
        }

        if room.toggle_reaction(key, &event).await.is_err() {
            toast!(self.obj(), gettext("Could not toggle reaction"));
        }
    }

    /// Report the current event.
    async fn report_event(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not report timeline item that is not an event");
            return;
        };
        let Some(event_id) = event.event_id() else {
            error!("Event to report does not have an event ID");
            return;
        };
        let obj = self.obj();

        // Ask the user to confirm, and provide optional reason.
        let reason_entry = adw::EntryRow::builder()
            .title(gettext("Reason (optional)"))
            .build();
        let list_box = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .margin_top(6)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        list_box.append(&reason_entry);

        let confirm_dialog = adw::AlertDialog::builder()
            .default_response("cancel")
            .heading(gettext("Report Event?"))
            .body(gettext(
                "Reporting an event will send its unique ID to the administrator of your homeserver. The administrator will not be able to see the content of the event if it is encrypted or redacted.",
            ))
            .extra_child(&list_box)
            .build();
        confirm_dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            // Translators: This is a verb, as in 'Report Event'.
            ("report", &gettext("Report")),
        ]);
        confirm_dialog.set_response_appearance("report", adw::ResponseAppearance::Destructive);

        if confirm_dialog.choose_future(Some(&*obj)).await != "report" {
            return;
        }

        let reason = Some(reason_entry.text())
            .filter(|s| !s.is_empty())
            .map(Into::into);

        if event
            .room()
            .report_events(&[(event_id, reason)])
            .await
            .is_err()
        {
            toast!(obj, gettext("Could not report event"));
        }
    }

    /// Cancel sending the event of this row.
    async fn cancel_send(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not discard timeline item that is not an event");
            return;
        };

        let matrix_timeline = event.timeline().matrix_timeline();
        let identifier = event.identifier();
        let handle = spawn_tokio!(async move { matrix_timeline.redact(&identifier, None).await });

        if let Err(error) = handle.await.unwrap() {
            error!("Could not discard local event: {error}");
            toast!(self.obj(), gettext("Could not discard message"));
        }
    }

    /// Send the current event again through the send queue, after the bridge
    /// reported a retriable failure.
    ///
    /// Only text messages are resent: media would have to be uploaded again.
    async fn retry_send(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not retry timeline item that is not an event");
            return;
        };
        let Some(message) = event.message() else {
            return;
        };
        let msgtype = message.msgtype().clone();
        if !matches!(
            msgtype,
            MessageType::Text(_) | MessageType::Notice(_) | MessageType::Emote(_)
        ) {
            toast!(self.obj(), gettext("Only text messages can be resent"));
            return;
        }

        let content = ruma::events::room::message::RoomMessageEventContent::new(msgtype);
        let matrix_timeline = event.timeline().matrix_timeline();
        let handle = spawn_tokio!(async move { matrix_timeline.send(content.into()).await });

        if let Err(error) = handle.await.unwrap() {
            error!("Could not resend message: {error}");
            toast!(self.obj(), gettext("Could not resend message"));
        }
    }

    /// Revoke the invite of the target user of the current event.
    async fn revoke_invite(&self)
    where
        Self::Type: IsA<gtk::Widget>,
    {
        let Some(event) = self.event() else {
            error!("Could not revoke invite for timeline item that is not an event");
            return;
        };
        let Some(target_user) = event.target_user() else {
            error!("Could not revoke invite for event without a target user");
            return;
        };
        let obj = self.obj();

        let Some(response) = confirm_room_member_destructive_action_dialog(
            &target_user,
            RoomMemberDestructiveAction::Kick,
            &*obj,
        )
        .await
        else {
            return;
        };

        toast!(obj, gettext("Revoking invite…"));

        let room = target_user.room();
        let user_id = target_user.user_id().clone();
        if room.kick(&[(user_id, response.reason)]).await.is_err() {
            toast!(obj, gettext("Could not revoke invite of user"));
        }
    }
}

/// Whether to offer to pin (`true`) or to unpin (`false`) an event, if any.
///
/// Anything that is pinned can be unpinned, also a message that was removed
/// since.
fn pin_action(can_pin: bool, is_pinned: bool, is_message_like: bool) -> Option<bool> {
    if !can_pin {
        None
    } else if is_pinned {
        Some(false)
    } else {
        is_message_like.then_some(true)
    }
}

/// A popover offering only the reactions in `allowed`, for a bridged network
/// that accepts no others.
fn allowed_reactions_popover(allowed: &[String]) -> gtk::Popover {
    let flow_box = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(4)
        .max_children_per_line(8)
        .column_spacing(4)
        .row_spacing(4)
        .build();
    flow_box.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Send a Reaction",
    ))]);

    let popover = gtk::Popover::builder()
        .has_arrow(false)
        .child(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .propagate_natural_width(true)
                .max_content_height(300)
                .child(&flow_box)
                .build(),
        )
        .build();

    for key in allowed {
        let button = gtk::Button::builder()
            .label(key)
            .action_name("event.toggle-reaction")
            .action_target(&key.to_variant())
            .css_classes(["flat", "circular"])
            .build();
        // The action runs first, while the popover is still in the tree.
        button.connect_clicked(clone!(
            #[weak]
            popover,
            move |_| {
                popover.popdown();
            }
        ));
        flow_box.append(&button);
    }

    popover
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_action_follows_permission_and_state() {
        // Not allowed to change the pinned messages.
        assert_eq!(pin_action(false, false, true), None);
        assert_eq!(pin_action(false, true, true), None);
        // A message.
        assert_eq!(pin_action(true, false, true), Some(true));
        assert_eq!(pin_action(true, true, true), Some(false));
        // Anything else, like a removed message.
        assert_eq!(pin_action(true, false, false), None);
        assert_eq!(pin_action(true, true, false), Some(false));
    }
}
