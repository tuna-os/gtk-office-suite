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

/// The longest reply of a bridge or of Beeper that is read.
///
/// The long answers are lists (contacts, chats, logins); this holds a contact
/// list of a hundred thousand entries. `reqwest`'s `bytes()` keeps every byte
/// a server sends, so without a limit the size of a reply is the server's
/// choice, for as long as the timeout of the request lets it send.
pub const MAX_REPLY_BYTES: usize = 32 * 1024 * 1024;

/// Turns a response into its decoded body, or an [`Error::Api`].
///
/// A reply longer than [`MAX_REPLY_BYTES`] is not read to its end: with an
/// error status it is an [`Error::Api`] that carries the status and nothing
/// else, otherwise an [`Error::Decode`].
pub(crate) async fn decode<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
    let status = resp.status();
    let bytes = read_reply(resp).await?;
    if !status.is_success() {
        let mut err: ApiError = bytes
            .as_deref()
            .and_then(|bytes| serde_json::from_slice(bytes).ok())
            .unwrap_or_default();
        err.status = status.as_u16();
        return Err(Error::Api(err));
    }
    let Some(bytes) = bytes else {
        return Err(Error::Decode(serde::de::Error::custom(format_args!(
            "the reply is longer than {MAX_REPLY_BYTES} bytes"
        ))));
    };
    // Some endpoints answer 200 with an empty body; treat it as `{}`.
    let body: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        &bytes
    };
    Ok(serde_json::from_slice(body)?)
}

/// Reads a reply up to [`MAX_REPLY_BYTES`]; `None` when it is longer.
///
/// Reading stops at the limit, so what a server can make this client hold is
/// the limit and the piece that crossed it.
async fn read_reply(mut resp: reqwest::Response) -> Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if chunk.len() > MAX_REPLY_BYTES.saturating_sub(body.len()) {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}
