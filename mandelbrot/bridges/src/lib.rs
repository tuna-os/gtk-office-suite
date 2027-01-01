//! Matrix bridge and Beeper protocol support for Mandelbrot.
//!
//! This crate is GTK-free and owns no Matrix client: the app passes in a
//! `reqwest::Client` (the one matrix-sdk re-exports) and the tokens to use.
//! See `docs/design/bridges-and-beeper.md` for the full design.
//!
//! * [`room`]: in-room bridge metadata any client can read from sync — the
//!   `m.bridge` / `uk.half-shot.bridge` state (MSC2346),
//!   `com.beeper.room_features` capabilities, `com.beeper.message_send_status`
//!   delivery receipts and disappearing-message timers.
//! * [`state`]: bridge and per-login connection state (`BridgeState`).
//! * [`provisioning`]: the mautrix bridgev2 provisioning API
//!   (`/_matrix/provision/v3`): logins, login flows and steps, contacts,
//!   starting chats.
//! * [`message`]: Beeper extensions to messages — call notices, per-message
//!   profiles, bundled link previews, transcripts, unresolved and view-once
//!   media.
//! * [`gate`]: which actions to offer in a room, from its room features.
//! * [`commands`]: the bot-command fallback that works with every bridge.
//! * [`image_pack`]: sticker and custom emoji packs of users and rooms.
//! * [`custom_emoji`]: custom emoji in the text of a sent message.
//! * [`floe`]: the media encryption of Beeper's bridges (MSC4571).
//! * [`beeper`]: Beeper's account API (`api.beeper.com`): email-code login and
//!   `whoami` with every bridge on the account.

#[macro_use]
mod macros;

pub mod beeper;
pub mod commands;
pub mod custom_emoji;
pub mod endpoint;
pub mod error;
pub mod floe;
pub mod gate;
pub mod ghost;
pub mod image_pack;
pub mod message;
pub mod provisioning;
mod request_body;
pub mod room;
pub mod state;
pub mod text;

pub use error::{Error, Result};
pub use text::LocalizedText;

/// Installs a rustls crypto provider for tests; the app installs its own.
#[cfg(test)]
pub(crate) fn init_test_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
