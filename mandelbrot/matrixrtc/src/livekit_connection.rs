// SPDX-License-Identifier: GPL-3.0-or-later

//! LiveKit media connection for MatrixRTC calls (feature `livekit`).
//!
//! This module bridges the pure MatrixRTC logic of this crate to the LiveKit
//! Rust SDK: it fetches the SFU JWT from an MSC4195 `lk-jwt-service`,
//! connects to the LiveKit room with end-to-end encryption enabled, and
//! wires the key ring of the [`RtcEncryptionManager`] into LiveKit's frame
//! cryptor.
//!
//! [`RtcEncryptionManager`]: crate::encryption_manager::RtcEncryptionManager

use std::sync::{Mutex, MutexGuard, PoisonError};

use livekit::{
    Room, RoomEvent, RoomOptions,
    e2ee::{
        E2eeOptions, EncryptionType,
        key_provider::{KeyDerivationAlgorithm, KeyProvider, KeyProviderOptions},
    },
    id::{ParticipantIdentity, TrackSid},
    options::TrackPublishOptions,
    track::{LocalAudioTrack, LocalTrack, LocalVideoTrack, TrackSource},
    webrtc::{audio_source::RtcAudioSource, video_source::RtcVideoSource},
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::{
    encryption_manager::KeyRingEntry, key_transport::CallMembershipIdentity,
    speakers::loudest_speakers,
};

/// An error from the LiveKit connection layer.
#[derive(Debug, thiserror::Error)]
pub enum LivekitError {
    /// Fetching the SFU configuration from the JWT service failed.
    #[error("failed to fetch the SFU configuration: {0}")]
    SfuConfig(String),

    /// An HTTP error while talking to the JWT service.
    #[error("HTTP error while talking to the JWT service: {0}")]
    Http(#[from] reqwest::Error),

    /// An error from the LiveKit SDK.
    #[error("LiveKit error: {0}")]
    Room(#[from] livekit::RoomError),
}

/// A Matrix OpenID token, as returned by
/// `POST /_matrix/client/v3/user/{userId}/openid/request_token`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenIdToken {
    /// The access token.
    pub access_token: String,
    /// The token type, always `Bearer`.
    pub token_type: String,
    /// The homeserver domain the token belongs to.
    pub matrix_server_name: String,
    /// The number of seconds until the token expires.
    pub expires_in: u64,
}

/// The SFU access configuration returned by the MSC4195 JWT service.
#[derive(Clone, Debug, Deserialize)]
pub struct SfuConfig {
    /// The websocket URL of the LiveKit SFU.
    pub url: String,
    /// The JWT to authenticate with the SFU.
    pub jwt: String,
}

/// The longest reply of a JWT service that is read.
///
/// An answer is a URL and a JWT, a few hundred bytes, and an error is a line
/// of text. The service is the one the oldest membership of the call names,
/// which any room member can write, so its reply is not read whole:
/// `reqwest`'s `json()` and `text()` keep every byte a server sends, however
/// many there are.
pub const MAX_JWT_SERVICE_REPLY_BYTES: usize = 64 * 1024;

/// The HTTP client to reach a JWT service with.
///
/// It does not follow redirects. The service URL is checked before the
/// request (see [`check_service_url`](crate::focus_url::check_service_url));
/// a redirect would send the request, with the OpenID token in it, to an
/// address nothing checked.
pub fn jwt_service_http_client() -> Result<reqwest::Client, LivekitError> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// Fetch the SFU configuration (URL + JWT) from an MSC4195 `lk-jwt-service`.
///
/// This uses the legacy `POST {service_url}/sfu/get` endpoint, sending the
/// Matrix OpenID token, the Matrix room ID and our device ID, matching
/// Element Call's `getLiveKitJWT`. The service validates the OpenID token
/// against the homeserver and maps the Matrix room ID to a LiveKit room
/// alias.
///
/// The Matrix 2.0 `POST {service_url}/get_token` endpoint (hashed member
/// identities, delayed-event delegation) is not implemented yet; it only
/// matters together with MSC4354 sticky events.
///
/// A reply longer than [`MAX_JWT_SERVICE_REPLY_BYTES`] is an error, and the
/// rest of it is not read.
pub async fn fetch_sfu_config(
    http: &reqwest::Client,
    service_url: &str,
    room_id: &str,
    device_id: &str,
    openid_token: &OpenIdToken,
) -> Result<SfuConfig, LivekitError> {
    let response = http
        .post(format!("{}/sfu/get", service_url.trim_end_matches('/')))
        .json(&serde_json::json!({
            "room": room_id,
            "openid_token": openid_token,
            "device_id": device_id,
        }))
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = read_reply(response).await.unwrap_or_default();
        return Err(LivekitError::SfuConfig(format!(
            "SFU config fetch failed with status code {status}: {}",
            String::from_utf8_lossy(&body)
        )));
    }

    let body = read_reply(response).await?;
    serde_json::from_slice(&body).map_err(|error| {
        LivekitError::SfuConfig(format!("the reply is not an SFU configuration: {error}"))
    })
}

/// Read the reply of a JWT service, up to [`MAX_JWT_SERVICE_REPLY_BYTES`].
///
/// A longer reply is an error. Reading stops there, so what a service can
/// make this client hold is the limit and the piece that crossed it.
async fn read_reply(mut response: reqwest::Response) -> Result<Vec<u8>, LivekitError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_JWT_SERVICE_REPLY_BYTES.saturating_sub(body.len()) {
            return Err(LivekitError::SfuConfig(format!(
                "the reply is longer than {MAX_JWT_SERVICE_REPLY_BYTES} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The options of the key provider that holds the media keys of a call.
///
/// They must match the ones of Element Call, or neither client can decrypt
/// the media of the other.
fn media_key_provider_options() -> KeyProviderOptions {
    KeyProviderOptions {
        // MatrixRTC keys are full encryption keys, not ratcheting material.
        ratchet_window_size: 0,
        // Element Call derives the frame keys with HKDF. The default of
        // LiveKit is PBKDF2.
        key_derivation_algorithm: KeyDerivationAlgorithm::HKDF,
        // The encryption manager rotates the key index modulo 256. With the
        // default ring of 16 keys, the key provider refuses higher indices.
        key_ring_size: 256,
        ..Default::default()
    }
}

/// Set the media key of a participant in the key provider.
///
/// Returns whether the provider accepted the key. A key that the provider
/// cannot hold is dropped with a warning, which never contains the key.
fn set_media_key(
    key_provider: &KeyProvider,
    rtc_backend_identity: &str,
    key_index: u32,
    key: Vec<u8>,
) -> bool {
    let Ok(index) = i32::try_from(key_index) else {
        warn!("Ignoring the media key of {rtc_backend_identity}: invalid index {key_index}");
        return false;
    };

    let identity = ParticipantIdentity(rtc_backend_identity.to_owned());
    let accepted = key_provider.set_key(&identity, index, key);
    if !accepted {
        warn!("The media key of {rtc_backend_identity} at index {key_index} was refused");
    }
    accepted
}

/// The key index that our own tracks must encrypt with after a media key was
/// handed to the key provider, or `None` if that key does not change it.
///
/// Only a key of our own that the provider accepted counts. The latest one
/// wins, whatever its index: the index wraps from 255 to 0, and restarts at 0
/// in a new session.
fn new_sender_key_index(
    local_identity: &str,
    key_identity: &str,
    key_index: u32,
    accepted: bool,
) -> Option<i32> {
    if !accepted || key_identity != local_identity {
        return None;
    }

    i32::try_from(key_index).ok()
}

/// A connection to a LiveKit SFU for a MatrixRTC call.
///
/// The connection owns the LiveKit room and the per-participant key
/// provider. Media keys managed by the
/// [`RtcEncryptionManager`](crate::encryption_manager::RtcEncryptionManager)
/// are injected with [`Self::set_participant_key`], keyed by the RTC backend
/// identity (the LiveKit participant identity).
pub struct LivekitCallConnection {
    room: Room,
    key_provider: KeyProvider,
    /// The key index that our own tracks must encrypt with, `None` until our
    /// own key is set.
    ///
    /// The lock is held while the index is applied to the frame cryptors, so
    /// that a concurrent call cannot apply an older index last.
    sender_key_index: Mutex<Option<i32>>,
}

impl LivekitCallConnection {
    /// Connect to the LiveKit room described by `sfu_config`, with
    /// end-to-end encryption (external key provider) enabled.
    ///
    /// Returns the connection and the stream of LiveKit room events
    /// (including `TrackSubscribed` for remote tracks).
    #[allow(clippy::large_futures)]
    pub async fn connect(
        sfu_config: &SfuConfig,
    ) -> Result<(Self, mpsc::UnboundedReceiver<RoomEvent>), LivekitError> {
        let key_provider = KeyProvider::new(media_key_provider_options());

        // `RoomOptions` is non-exhaustive, so it cannot be built with a
        // struct expression.
        let mut options = RoomOptions::default();
        options.encryption = Some(E2eeOptions {
            encryption_type: EncryptionType::Gcm,
            key_provider: key_provider.clone(),
        });

        let (room, events) = Room::connect(&sfu_config.url, &sfu_config.jwt, options).await?;
        info!("Connected to LiveKit room {}", room.name());

        let connection = Self {
            room,
            key_provider,
            sender_key_index: Mutex::new(None),
        };
        Ok((connection, events))
    }

    /// The underlying LiveKit room.
    pub fn room(&self) -> &Room {
        &self.room
    }

    /// The identities of the remote participants who speak, loudest first.
    pub fn speakers(&self) -> Vec<String> {
        loudest_speakers(
            self.room
                .remote_participants()
                .into_values()
                .map(|participant| {
                    (
                        participant.identity().to_string(),
                        participant.is_speaking(),
                        participant.audio_level(),
                    )
                }),
        )
    }

    /// The LiveKit participant identity of the local participant.
    pub fn local_identity(&self) -> String {
        self.room.local_participant().identity().to_string()
    }

    /// Set the media key of a participant, keyed by their RTC backend
    /// identity (which is the LiveKit participant identity).
    ///
    /// Call this for every
    /// [`EncryptionKeyChanged`](crate::call_session::RtcCallSessionEvent::EncryptionKeyChanged)
    /// event of the session, including our own keys. Our own tracks encrypt
    /// with our key that was set last.
    pub fn set_participant_key(&self, rtc_backend_identity: &str, key_index: u32, key: Vec<u8>) {
        let accepted = set_media_key(&self.key_provider, rtc_backend_identity, key_index, key);

        if let Some(index) = new_sender_key_index(
            &self.local_identity(),
            rtc_backend_identity,
            key_index,
            accepted,
        ) {
            *self.lock_sender_key_index() = Some(index);
            self.apply_sender_key_index();
        }
    }

    /// Make the frame cryptors of our own tracks encrypt with our current key.
    ///
    /// LiveKit creates the frame cryptor of every published track at key index
    /// 0. The methods of this type that set a key or publish a track already
    /// call this. LiveKit also publishes the tracks again by itself after it
    /// restarted its connection, so call this for every
    /// [`RoomEvent::LocalTrackPublished`] too.
    ///
    /// This does nothing until our own key is set, and never changes the frame
    /// cryptors of other participants.
    pub fn apply_sender_key_index(&self) {
        let sender_key_index = self.lock_sender_key_index();
        let Some(index) = *sender_key_index else {
            return;
        };

        let local_identity = self.room.local_participant().identity();
        for ((identity, _), cryptor) in self.room.e2ee_manager().frame_cryptors() {
            if identity == local_identity {
                cryptor.set_key_index(index);
            }
        }
    }

    /// Lock the key index of our own tracks.
    fn lock_sender_key_index(&self) -> MutexGuard<'_, Option<i32>> {
        // The index is always valid, even if a thread panicked with the lock.
        self.sender_key_index
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Apply a whole key ring (e.g. from
    /// [`RtcEncryptionManager::get_encryption_keys`](crate::encryption_manager::RtcEncryptionManager::get_encryption_keys))
    /// at once. Useful when the connection is established after keys have
    /// already been received.
    pub fn apply_key_ring<'a>(&self, entries: impl IntoIterator<Item = &'a KeyRingEntry>) {
        for entry in entries {
            self.set_participant_key(
                &entry.rtc_backend_identity,
                entry.key_index,
                entry.key.clone(),
            );
        }
    }

    /// Publish a microphone audio track backed by the given source.
    ///
    /// Capturing from an actual audio device is the application's
    /// responsibility: feed PCM frames into the source.
    pub async fn publish_microphone_track(
        &self,
        source: RtcAudioSource,
    ) -> Result<(), LivekitError> {
        let track = LocalAudioTrack::create_audio_track("microphone", source);
        self.room
            .local_participant()
            .publish_track(
                LocalTrack::Audio(track),
                TrackPublishOptions {
                    source: TrackSource::Microphone,
                    ..Default::default()
                },
            )
            .await?;
        self.apply_sender_key_index();
        Ok(())
    }

    /// Publish a camera video track backed by the given source.
    ///
    /// Capturing from an actual camera is the application's responsibility:
    /// feed video frames into the source.
    ///
    /// Returns the SID of the published track, to stop publishing it later
    /// with [`Self::unpublish_track`].
    pub async fn publish_camera_track(
        &self,
        source: RtcVideoSource,
    ) -> Result<TrackSid, LivekitError> {
        let track = LocalVideoTrack::create_video_track("camera", source);
        let publication = self
            .room
            .local_participant()
            .publish_track(
                LocalTrack::Video(track),
                TrackPublishOptions {
                    source: TrackSource::Camera,
                    ..Default::default()
                },
            )
            .await?;
        self.apply_sender_key_index();
        Ok(publication.sid())
    }

    /// Publish a screen share video track backed by the given source.
    ///
    /// The other participants see it as a screen share rather than a camera
    /// (LiveKit's `Screenshare` source), the track a presentation goes out on
    /// (INTEGRATION-PLAN A5, ADR 0016). Capturing the screen or window is the
    /// application's responsibility, through the ScreenCast portal: feed its
    /// frames into the source.
    ///
    /// Returns the SID of the published track, to stop sharing later with
    /// [`Self::unpublish_track`].
    pub async fn publish_screen_share_track(
        &self,
        source: RtcVideoSource,
    ) -> Result<TrackSid, LivekitError> {
        let track = LocalVideoTrack::create_video_track("screen_share", source);
        let publication = self
            .room
            .local_participant()
            .publish_track(
                LocalTrack::Video(track),
                TrackPublishOptions {
                    source: TrackSource::Screenshare,
                    ..Default::default()
                },
            )
            .await?;
        self.apply_sender_key_index();
        Ok(publication.sid())
    }

    /// Stop publishing the local track with the given SID.
    ///
    /// This removes the track from the SFU, so that other participants stop
    /// receiving it, unlike muting it locally.
    pub async fn unpublish_track(&self, sid: &TrackSid) -> Result<(), LivekitError> {
        self.room.local_participant().unpublish_track(sid).await?;
        Ok(())
    }

    /// Disconnect from the LiveKit room.
    pub async fn disconnect(&self) -> Result<(), LivekitError> {
        self.room.close().await?;
        Ok(())
    }
}

/// Helper mapping a session member identity to its expected legacy LiveKit
/// participant identity (`{user_id}:{device_id}`).
pub fn legacy_participant_identity(membership: &CallMembershipIdentity) -> String {
    format!("{}:{}", membership.user_id, membership.device_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_keys_are_derived_with_hkdf() {
        assert!(matches!(
            media_key_provider_options().key_derivation_algorithm,
            KeyDerivationAlgorithm::HKDF
        ));
    }

    #[test]
    fn media_keys_are_not_ratcheted() {
        assert_eq!(media_key_provider_options().ratchet_window_size, 0);
    }

    #[test]
    fn key_ring_holds_every_key_index() {
        assert_eq!(media_key_provider_options().key_ring_size, 256);
    }

    #[test]
    fn key_provider_keeps_keys_up_to_the_last_index() {
        let key_provider = KeyProvider::new(media_key_provider_options());
        let identity = ParticipantIdentity("@alice:example.org:DEVICE".to_owned());

        for (key_index, byte) in [(0, 1), (16, 2), (255, 3)] {
            let key = vec![byte; 16];
            assert!(
                key_provider.set_key(&identity, key_index, key.clone()),
                "the key at index {key_index} was refused"
            );
            assert_eq!(
                key_provider.get_key(&identity, key_index),
                Some(key),
                "wrong key at index {key_index}"
            );
        }
    }

    #[test]
    fn out_of_range_key_index_does_not_replace_another_key() {
        let key_provider = KeyProvider::new(media_key_provider_options());
        let identity = ParticipantIdentity("@alice:example.org:DEVICE".to_owned());
        let key = vec![1; 16];
        assert!(set_media_key(
            &key_provider,
            identity.as_str(),
            0,
            key.clone()
        ));

        for key_index in [256, u32::MAX] {
            assert!(!set_media_key(
                &key_provider,
                identity.as_str(),
                key_index,
                vec![2; 16]
            ));
        }

        assert_eq!(key_provider.get_key(&identity, 0), Some(key));
        assert_eq!(key_provider.get_latest_key_index(), 0);
    }

    const ALICE: &str = "@alice:example.org:DEVICE";
    const BOB: &str = "@bob:example.org:DEVICE";

    /// The key index Alice's own tracks end on after the given keys, as
    /// `(identity, key index)`, went through a real key provider.
    fn sender_key_index_after(keys: &[(&str, u32)]) -> Option<i32> {
        let key_provider = KeyProvider::new(media_key_provider_options());
        let mut sender_key_index = None;

        for &(identity, key_index) in keys {
            let accepted = set_media_key(&key_provider, identity, key_index, vec![1; 16]);
            if let Some(index) = new_sender_key_index(ALICE, identity, key_index, accepted) {
                sender_key_index = Some(index);
            }
        }

        sender_key_index
    }

    #[test]
    fn own_key_moves_the_sender_key_index() {
        assert_eq!(sender_key_index_after(&[(ALICE, 0)]), Some(0));
        assert_eq!(sender_key_index_after(&[(ALICE, 0), (ALICE, 1)]), Some(1));
    }

    #[test]
    fn key_of_another_participant_does_not_move_the_sender_key_index() {
        assert_eq!(sender_key_index_after(&[(BOB, 3)]), None);
        assert_eq!(sender_key_index_after(&[(ALICE, 1), (BOB, 3)]), Some(1));
    }

    #[test]
    fn refused_own_key_does_not_move_the_sender_key_index() {
        assert_eq!(new_sender_key_index(ALICE, ALICE, 2, false), None);
        // The provider refuses 256, and the other index does not fit `i32`.
        for key_index in [256, u32::MAX] {
            assert_eq!(
                sender_key_index_after(&[(ALICE, 1), (ALICE, key_index)]),
                Some(1)
            );
        }
    }

    #[test]
    fn sender_key_index_follows_a_wrap_to_zero() {
        assert_eq!(sender_key_index_after(&[(ALICE, 255), (ALICE, 0)]), Some(0));
    }

    #[test]
    fn sender_key_index_ends_on_the_last_own_key_of_a_ring() {
        assert_eq!(
            sender_key_index_after(&[(ALICE, 4), (ALICE, 5), (BOB, 9), (ALICE, 6)]),
            Some(6)
        );
    }
}
