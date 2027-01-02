//! Mandelbrot without a user interface.
//!
//! A front end starts an [`Engine`], sends it [`Command`]s and draws the plain
//! data that comes back in [`Event`]s. Nothing here knows about GTK, GLib or
//! Rune.

// matrix-sdk's futures are deeply nested: without this, rustc gives up proving them `Send`.
#![recursion_limit = "256"]

mod bridge;
mod engine;
mod format;
mod login;
mod media;
mod model;
mod notify;
mod read_state;
mod settings;
mod storage;
mod timeline;
mod trust;

pub use engine::{Command, Engine, Event, Older, SessionState};
pub use format::{Block, BlockKind, Mark, MarkStyle, Rich};
pub use login::LoginStep;
pub use model::{
    Body, Delivery, Media, MediaKind, Message, Network, Quote, Reaction, RoomSummary, ThreadInfo,
    filter_rooms, sort_rooms,
};
pub use notify::Notice;
pub use read_state::{is_read_from_unread_count, use_timeline_read_state};
pub use settings::Settings;
pub use storage::{Paths, SecretStore, StorageError, check_homeserver_url};
pub use trust::{Emoji, Recovery, Trust, VerificationStep};
