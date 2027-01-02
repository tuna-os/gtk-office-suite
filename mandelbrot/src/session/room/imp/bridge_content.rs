//! What bridges add to messages in this room, beyond the message itself:
//! per-message avatars, transcripts, unresolved and view-once media
//! (`mandelbrot_bridges::message`).

use gettextrs::gettext;
use mandelbrot_bridges::message::BridgedImage;
use ruma::{EventId, OwnedEventId};
use tracing::warn;

use super::Room;
use crate::{
    components::{AvatarData, AvatarImage, AvatarUriSource},
    session::{BridgeAnnotation, BridgeMediaRequest, bridges::user_facing_error},
    spawn_tokio,
};

impl Room {
    /// The avatar of a per-message profile (`com.beeper.per_message_profile`)
    /// named `name`, shared by the messages that use it so the image loads
    /// once.
    pub(crate) fn per_message_avatar(&self, name: &str, image: Option<BridgedImage>) -> AvatarData {
        let key = format!(
            "{name}\n{}",
            image.as_ref().map(|i| i.uri().as_str()).unwrap_or_default()
        );
        if let Some(data) = self.per_message_avatars.borrow().get(&key) {
            return data.clone();
        }

        let data = AvatarData::new();
        data.set_display_name(name.to_owned());
        if let Some(session) = self.session.upgrade() {
            data.set_image(image.map(|image| match image {
                BridgedImage::Plain(uri) => {
                    AvatarImage::new(&session, AvatarUriSource::User, Some(uri), None)
                }
                BridgedImage::Encrypted(file) => {
                    AvatarImage::new_encrypted(&session, AvatarUriSource::User, *file)
                }
            }));
        }
        self.per_message_avatars
            .borrow_mut()
            .insert(key, data.clone());
        data
    }

    /// Remember what a bridge's event says about another event.
    pub(crate) fn add_bridge_annotation(&self, annotation: BridgeAnnotation) {
        match annotation {
            BridgeAnnotation::Transcription(transcription) => {
                self.transcripts
                    .borrow_mut()
                    .insert(transcription.event_id, transcription.text);
            }
            BridgeAnnotation::ViewLimited(update) => {
                // Updates only ever lower the count; keep the lowest whatever
                // order they are loaded in.
                self.view_once_remaining
                    .borrow_mut()
                    .entry(update.event_id)
                    .and_modify(|count| *count = (*count).min(update.remaining_count))
                    .or_insert(update.remaining_count);
            }
        }
    }

    /// The transcript of the voice message `event_id`, if its bridge sent
    /// one. Mandelbrot never asks for transcripts.
    pub(crate) fn transcript(&self, event_id: &EventId) -> Option<String> {
        self.transcripts.borrow().get(event_id).cloned()
    }

    /// How many views of the view-once media `event_id` are left, if the
    /// bridge said since it was sent.
    pub(crate) fn view_once_remaining(&self, event_id: &EventId) -> Option<u32> {
        self.view_once_remaining.borrow().get(event_id).copied()
    }

    /// Whether the view-once media `event_id` was opened in this session.
    pub(crate) fn is_view_once_open(&self, event_id: &EventId) -> bool {
        self.open_view_once.borrow().contains(event_id)
    }

    /// Whether a request about `event_id` is waiting for the bridge.
    pub(crate) fn is_bridge_request_pending(&self, event_id: &EventId) -> bool {
        self.pending_bridge_requests.borrow().contains(event_id)
    }

    /// Ask this room's bridge to act on the message `event_id`, and refresh
    /// the message when the answer comes.
    ///
    /// Returns a message for the user on failure.
    pub(crate) async fn send_bridge_media_request(
        &self,
        event_id: OwnedEventId,
        request: BridgeMediaRequest,
    ) -> Result<(), String> {
        if !self
            .pending_bridge_requests
            .borrow_mut()
            .insert(event_id.clone())
        {
            // Already asked.
            return Ok(());
        }
        self.refresh_event(&event_id);

        let result = self.do_bridge_media_request(&event_id, &request).await;

        self.pending_bridge_requests.borrow_mut().remove(&event_id);
        if result.is_ok() && matches!(request, BridgeMediaRequest::ViewOnce(_)) {
            self.open_view_once.borrow_mut().insert(event_id.clone());
        }
        self.refresh_event(&event_id);
        result
    }

    async fn do_bridge_media_request(
        &self,
        event_id: &EventId,
        request: &BridgeMediaRequest,
    ) -> Result<(), String> {
        let Some(session) = self.session.upgrade() else {
            return Err(gettext("The bridge of this chat is not available"));
        };
        let Some((bot_id, receiver)) = self
            .bridge
            .borrow()
            .as_ref()
            .and_then(super::super::bridge::RoomBridge::info)
            .map(|info| (info.bridge_bot, info.channel.receiver))
        else {
            return Err(gettext("This chat is not bridged"));
        };

        let manager = session.bridges();
        let bridge = if let Some(bridge) = manager.bridge(&bot_id) {
            bridge
        } else {
            // The bridges are only discovered when first needed.
            manager.refresh().await;
            manager
                .bridge(&bot_id)
                .ok_or_else(|| gettext("The bridge of this chat is not available"))?
        };
        let Some(client) = manager.provisioning_client(&bridge).await else {
            return Err(gettext(
                "Set up this chat’s bridge in the Bridges settings to load its media",
            ));
        };

        let event_id = event_id.to_owned();
        let request = request.clone();
        let handle = spawn_tokio!(async move {
            let login = receiver.as_deref();
            match &request {
                BridgeMediaRequest::Resolve(media) => {
                    client.resolve_media(&event_id, media, login).await
                }
                BridgeMediaRequest::ViewOnce(limit) => {
                    client.view_limited_media(&event_id, limit, login).await
                }
            }
        });
        handle
            .await
            .expect("task was not aborted")
            .map_err(|error| {
                warn!("Bridge media request failed: {error}");
                user_facing_error(&error)
            })
    }

    /// Refresh what is shown of the event `event_id` in the live timeline.
    fn refresh_event(&self, event_id: &EventId) {
        let item_id = matrix_sdk_ui::timeline::TimelineEventItemId::EventId(event_id.to_owned());
        let event = self
            .live_timeline
            .borrow()
            .clone()
            .and_then(|timeline| timeline.event_by_identifier(&item_id));
        if let Some(event) = event {
            event.emit_bridge_content_changed();
        }
    }
}
