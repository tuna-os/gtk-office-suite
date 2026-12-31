//! Mandelbrot without a user interface.
//!
//! A front end starts an [`Engine`], sends it [`Command`]s and draws the plain
//! data that comes back in [`Event`]s. Nothing here knows about GTK, GLib or
//! Rune.

// matrix-sdk's futures are deeply nested: without this, rustc gives up proving them `Send`.
#![recursion_limit = "256"]

mod engine;
mod model;
mod storage;
mod trust;

pub use engine::{Command, Engine, Event, Older, SessionState};
pub use model::{Body, Delivery, Message, RoomSummary, filter_rooms, sort_rooms};
pub use storage::{Paths, SecretStore, StorageError, check_homeserver_url};
pub use trust::{Emoji, Recovery, Trust, VerificationStep};
