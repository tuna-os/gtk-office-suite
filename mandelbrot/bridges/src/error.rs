//! Errors from bridge and Beeper API calls.

use serde::Deserialize;

/// A `Result` with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error talking to a bridge or to Beeper.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The endpoint URL is unusable (bad scheme, not https, …).
    #[error("invalid endpoint: {0}")]
    InvalidEndpoint(String),
    /// The request never got a response.
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    /// The server answered with an error status.
    #[error("{}", .0)]
    Api(ApiError),
    /// The response body wasn't what the API documents.
    #[error("unexpected response: {0}")]
    Decode(#[from] serde_json::Error),
}

impl Error {
    /// The Matrix-style error code, if the server sent one.
    pub fn errcode(&self) -> Option<&str> {
        match self {
            Self::Api(e) => e.errcode.as_deref(),
            _ => None,
        }
    }

    /// The HTTP status, if the server answered.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api(e) => Some(e.status),
            Self::Http(e) => e.status().map(|s| s.as_u16()),
            _ => None,
        }
    }
}

/// An error response from a bridge or Beeper.
///
/// Bridges answer with Matrix-style `{"errcode", "error"}` bodies; Beeper's API
/// with `{"error"}` and, for login codes, `{"retries"}`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP status code.
    #[serde(skip)]
    pub status: u16,
    /// Matrix-style error code, such as `FI.MAU.BRIDGE.LOGIN_LOST`.
    #[serde(default)]
    pub errcode: Option<String>,
    /// Human-readable message.
    #[serde(default, rename = "error")]
    pub message: Option<String>,
    /// Remaining attempts, for Beeper login codes.
    #[serde(default)]
    pub retries: Option<u32>,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}", self.status)?;
        if let Some(code) = &self.errcode {
            write!(f, " {code}")?;
        }
        if let Some(msg) = &self.message {
            write!(f, ": {msg}")?;
        }
        Ok(())
    }
}

/// Turns a response into its decoded body, or an [`Error::Api`].
pub(crate) async fn decode<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
    let status = resp.status();
    let bytes = resp.bytes().await?;
    if !status.is_success() {
        let mut err: ApiError = serde_json::from_slice(&bytes).unwrap_or_default();
        err.status = status.as_u16();
        return Err(Error::Api(err));
    }
    // Some endpoints answer 200 with an empty body; treat it as `{}`.
    let body: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        &bytes
    };
    Ok(serde_json::from_slice(body)?)
}
