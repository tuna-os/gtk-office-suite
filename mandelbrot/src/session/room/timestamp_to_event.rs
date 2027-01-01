//! Looking up the first event in a room at or after a timestamp.

use std::ffi::OsStr;

use ruma::{
    MilliSecondsSinceUnixEpoch,
    api::{client::room::get_event_by_timestamp::v1::Request, error::ErrorKind},
};

use super::Room;
use crate::spawn_tokio;

/// The environment variable that opts into the date-jump prototype.
pub(crate) const DATE_JUMP_OPT_IN_ENV: &str = "MANDELBROT_EXPERIMENTAL_DATE_JUMP";

/// Whether the date-jump prototype is opted into.
pub(crate) fn date_jump_opt_in() -> bool {
    std::env::var_os(DATE_JUMP_OPT_IN_ENV)
        .as_deref()
        .is_some_and(|value| value == OsStr::new("1"))
}

/// Why an event could not be found at the requested timestamp.
#[derive(Debug)]
pub(crate) enum TimestampToEventError {
    /// There is no event on or after the requested timestamp.
    NotFound,
    /// The homeserver does not implement the timestamp lookup endpoint.
    Unsupported,
    /// The lookup failed for another reason.
    Request(matrix_sdk::Error),
}

impl Room {
    /// Get the first event on or after the given timestamp.
    pub(crate) async fn timestamp_to_event(
        &self,
        timestamp: MilliSecondsSinceUnixEpoch,
    ) -> Result<ruma::OwnedEventId, TimestampToEventError> {
        let matrix_room = self.matrix_room().clone();
        let request = Request::since(matrix_room.room_id().to_owned(), timestamp);
        let client = matrix_room.client();
        let handle = spawn_tokio!(async move { client.send(request).await });

        handle
            .await
            .expect("task was not aborted")
            .map(|response| response.event_id)
            .map_err(|error| match &error {
                matrix_sdk::Error::Http(http_error) if http_error.is_endpoint_not_implemented() => {
                    TimestampToEventError::Unsupported
                }
                matrix_sdk::Error::Http(http_error)
                    if matches!(
                        http_error.client_api_error_kind(),
                        Some(ErrorKind::NotFound)
                    ) =>
                {
                    TimestampToEventError::NotFound
                }
                matrix_sdk::Error::Http(http_error)
                    if http_error
                        .as_client_api_error()
                        .is_some_and(|api_error| api_error.status_code.as_u16() == 404) =>
                {
                    TimestampToEventError::Unsupported
                }
                _ => TimestampToEventError::Request(error),
            })
    }
}
