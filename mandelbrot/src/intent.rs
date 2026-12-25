use std::borrow::Cow;

use gtk::{glib, prelude::*};
use ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};
use serde::{Deserialize, Serialize};

use crate::{session::VerificationKey, utils::matrix::MatrixIdUri};

/// Intents that can be handled by a session.
///
/// It cannot be cloned intentionally, so it is handled only once.
#[derive(Debug)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum SessionIntent {
    /// Show the target of a Matrix ID URI.
    ShowMatrixId(MatrixIdUri),
    /// Show an ongoing identity verification.
    ShowIdentityVerification(VerificationKey),
    /// Show the call view of a room.
    ShowRoomCall(MatrixIdUri),
    /// Show the conversation of a message, ready to type a reply.
    ReplyToMessage(ReplyTarget),
    /// Show the dialog to create a room.
    CreateRoom,
}

impl SessionIntent {
    /// The application action name for the [`SessionIntent::ShowMatrixId`]
    /// variant.
    pub(crate) const SHOW_MATRIX_ID_APP_ACTION_NAME: &str = "app.show-matrix-id";

    /// The action name without the `app.` prefix for the
    /// [`SessionIntent::ShowMatrixId`] variant.
    pub(crate) const SHOW_MATRIX_ID_ACTION_NAME: &str =
        Self::SHOW_MATRIX_ID_APP_ACTION_NAME.split_at(4).1;

    /// The application action name for the
    /// [`SessionIntent::ShowIdentityVerification`] variant.
    pub(crate) const SHOW_IDENTITY_VERIFICATION_APP_ACTION_NAME: &str =
        "app.show-identity-verification";

    /// The action name without the `app.` prefix for the
    /// [`SessionIntent::ShowIdentityVerification`] variant.
    pub(crate) const SHOW_IDENTITY_VERIFICATION_ACTION_NAME: &str =
        Self::SHOW_IDENTITY_VERIFICATION_APP_ACTION_NAME
            .split_at(4)
            .1;

    /// The application action name for the [`SessionIntent::ShowRoomCall`]
    /// variant.
    pub(crate) const SHOW_ROOM_CALL_APP_ACTION_NAME: &str = "app.show-room-call";

    /// The action name without the `app.` prefix for the
    /// [`SessionIntent::ShowRoomCall`] variant.
    pub(crate) const SHOW_ROOM_CALL_ACTION_NAME: &str =
        Self::SHOW_ROOM_CALL_APP_ACTION_NAME.split_at(4).1;

    /// The application action name for the [`SessionIntent::ReplyToMessage`]
    /// variant.
    pub(crate) const REPLY_TO_MESSAGE_APP_ACTION_NAME: &str = "app.reply-to-message";

    /// The action name without the `app.` prefix for the
    /// [`SessionIntent::ReplyToMessage`] variant.
    pub(crate) const REPLY_TO_MESSAGE_ACTION_NAME: &str =
        Self::REPLY_TO_MESSAGE_APP_ACTION_NAME.split_at(4).1;

    /// The application action name for the [`SessionIntent::CreateRoom`]
    /// variant. It is the desktop file's "New Room" action, which a
    /// `DBusActivatable` launcher calls over `ActivateAction` (#2837).
    pub(crate) const CREATE_ROOM_APP_ACTION_NAME: &str = "app.new-room";

    /// The action name without the `app.` prefix for the
    /// [`SessionIntent::CreateRoom`] variant.
    pub(crate) const CREATE_ROOM_ACTION_NAME: &str =
        Self::CREATE_ROOM_APP_ACTION_NAME.split_at(4).1;

    /// Get the application action name for this session intent type.
    pub(crate) fn app_action_name(&self) -> &'static str {
        match self {
            SessionIntent::ShowMatrixId(_) => Self::SHOW_MATRIX_ID_APP_ACTION_NAME,
            SessionIntent::ShowIdentityVerification(_) => {
                Self::SHOW_IDENTITY_VERIFICATION_APP_ACTION_NAME
            }
            SessionIntent::ShowRoomCall(_) => Self::SHOW_ROOM_CALL_APP_ACTION_NAME,
            SessionIntent::ReplyToMessage(_) => Self::REPLY_TO_MESSAGE_APP_ACTION_NAME,
            SessionIntent::CreateRoom => Self::CREATE_ROOM_APP_ACTION_NAME,
        }
    }

    /// Convert the given `GVariant` to a [`SessionIntent::ShowMatrixId`] and
    /// session ID, given the intent type.
    ///
    /// Returns a  `(session_id, intent)` tuple on success. Returns `None` if
    /// the `GVariant` could not be parsed successfully.
    pub(crate) fn show_matrix_id_from_variant(variant: &glib::Variant) -> Option<(String, Self)> {
        let SessionIntentActionParameter {
            session_id,
            payload,
        } = variant.get()?;

        Some((session_id, Self::ShowMatrixId(payload.get()?)))
    }

    /// Convert the given `GVariant` to a
    /// [`SessionIntent::ShowIdentityVerification`] and session ID, given the
    /// intent type.
    ///
    /// Returns a  `(session_id, intent)` tuple on success. Returns `None` if
    /// the `GVariant` could not be parsed successfully.
    pub(crate) fn show_identity_verification_from_variant(
        variant: &glib::Variant,
    ) -> Option<(String, Self)> {
        let SessionIntentActionParameter {
            session_id,
            payload,
        } = variant.get()?;

        Some((session_id, Self::ShowIdentityVerification(payload.get()?)))
    }

    /// Convert the given `GVariant` to a [`SessionIntent::ShowRoomCall`] and
    /// session ID, given the intent type.
    ///
    /// Returns a  `(session_id, intent)` tuple on success. Returns `None` if
    /// the `GVariant` could not be parsed successfully.
    pub(crate) fn show_room_call_from_variant(variant: &glib::Variant) -> Option<(String, Self)> {
        let SessionIntentActionParameter {
            session_id,
            payload,
        } = variant.get()?;

        Some((session_id, Self::ShowRoomCall(payload.get()?)))
    }

    /// Convert the given `GVariant` to a [`ReplyTarget`] and session ID.
    ///
    /// Returns `None` if the `GVariant` could not be parsed successfully.
    pub(crate) fn reply_target_from_variant(
        variant: &glib::Variant,
    ) -> Option<(String, ReplyTarget)> {
        let SessionIntentActionParameter {
            session_id,
            payload,
        } = variant.get()?;

        Some((session_id, payload.get()?))
    }

    /// Convert this intent to a `GVariant` with the given session ID.
    pub(crate) fn to_variant_with_session_id(&self, session_id: String) -> glib::Variant {
        let payload = match self {
            Self::ShowMatrixId(uri) | Self::ShowRoomCall(uri) => uri.to_variant(),
            Self::ShowIdentityVerification(key) => key.to_variant(),
            Self::ReplyToMessage(target) => target.to_variant(),
            Self::CreateRoom => ().to_variant(),
        };

        SessionIntentActionParameter {
            session_id,
            payload,
        }
        .to_variant()
    }
}

impl StaticVariantType for SessionIntent {
    fn static_variant_type() -> Cow<'static, glib::VariantTy> {
        SessionIntentActionParameter::static_variant_type()
    }
}

impl From<MatrixIdUri> for SessionIntent {
    fn from(value: MatrixIdUri) -> Self {
        Self::ShowMatrixId(value)
    }
}

impl From<VerificationKey> for SessionIntent {
    fn from(value: VerificationKey) -> Self {
        Self::ShowIdentityVerification(value)
    }
}

/// The message that a reply is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReplyTarget {
    /// The room of the message.
    pub(crate) room_id: OwnedRoomId,
    /// The message.
    pub(crate) event_id: OwnedEventId,
    /// The root of the thread of the message, if it is in a thread.
    pub(crate) thread_root_id: Option<OwnedEventId>,
}

impl StaticVariantType for ReplyTarget {
    fn static_variant_type() -> Cow<'static, glib::VariantTy> {
        <(String, String, String)>::static_variant_type()
    }
}

impl ToVariant for ReplyTarget {
    fn to_variant(&self) -> glib::Variant {
        // D-Bus has no optional type, so no thread is an empty string.
        (
            self.room_id.as_str(),
            self.event_id.as_str(),
            self.thread_root_id.as_deref().map_or("", EventId::as_str),
        )
            .to_variant()
    }
}

impl FromVariant for ReplyTarget {
    fn from_variant(variant: &glib::Variant) -> Option<Self> {
        let (room_id, event_id, thread_root_id) = variant.get::<(String, String, String)>()?;

        Some(Self {
            room_id: RoomId::parse(room_id).ok()?,
            event_id: EventId::parse(event_id).ok()?,
            thread_root_id: if thread_root_id.is_empty() {
                None
            } else {
                Some(EventId::parse(thread_root_id).ok()?)
            },
        })
    }
}

/// The payload of a [`SessionIntent`], when converted to a `GVariant` for an
/// app action.
#[derive(Debug, Clone, glib::Variant)]
struct SessionIntentActionParameter {
    /// The ID of the session that should handle the intent.
    session_id: String,
    /// The payload of the intent.
    payload: glib::Variant,
}
