//! Location API.

use std::pin::Pin;

use futures_util::Stream;
use geo_uri::GeoUri;

#[cfg(target_os = "linux")]
mod linux;

cfg_if::cfg_if! {
    if #[cfg(target_os = "linux")] {
        /// The secret API.
        pub(crate) type Location = linux::LinuxLocation;
    } else {
        /// The secret API.
        pub(crate) type Location = unimplemented::UnimplementedLocation;
    }
}

/// A stream of location updates, which owns the resources that it needs.
///
/// It must be dropped with a tokio runtime entered, for example by wrapping it
/// in a `TokioDrop`.
pub(crate) type LocationStream = Pin<Box<dyn Stream<Item = GeoUri>>>;

/// Trait implemented by location backends.
pub(crate) trait LocationExt {
    /// Whether the location API is available.
    fn is_available(&self) -> bool;

    /// Initialize the location API.
    async fn init(&self) -> Result<(), LocationError>;

    /// Listen to a stream of location updates.
    async fn into_updates_stream(self) -> Result<LocationStream, LocationError>;
}

/// The fallback location API, used on platforms where it is unimplemented.
#[cfg(not(target_os = "linux"))]
mod unimplemented {
    use super::*;

    #[derive(Debug)]
    pub(crate) struct UnimplementedLocation;

    impl LocationExt for UnimplementedLocation {
        /// Whether the location API is available.
        fn is_available(&self) -> bool {
            false
        }

        /// Initialize the location API.
        async fn init(&self) -> Result<(), LocationError> {
            unimplemented!()
        }

        /// Listen to a stream of location updates.
        async fn into_updates_stream(self) -> Result<LocationStream, LocationError> {
            unimplemented!()
        }
    }
}

/// High-level errors that can occur while fetching the location.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LocationError {
    /// The user cancelled the request to get the location.
    Cancelled,
    /// The location services are disabled on the system.
    Disabled,
    /// Another error occurred.
    Other,
}
