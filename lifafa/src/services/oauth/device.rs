//! The OAuth2 device-authorization grant (RFC 8628), for Microsoft sign-in
//! on a tenant that refuses the browser-redirect (authorization-code) flow.
//!
//! Hylki's own sign-in catches the redirect on a loopback socket. A tenant
//! that blocks unverified third-party apps, or the redirect flow itself,
//! turns that away — but the same tenant often still allows the device-code
//! flow with a client it trusts (seen on locked-down university tenants, and
//! the path DavMail falls back to). The user is shown a short code and a
//! Microsoft URL to type it at; Hylki polls the token endpoint until they
//! have, then keeps the refresh token exactly as the redirect flow does.
//!
//! No redirect is registered or caught, so this also works over SSH on a
//! headless box: the code is plain text the user can enter on any device.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::config::OAuthSettings;

use super::tokens::FlowResult;

/// The device-code endpoint that pairs with a token endpoint:
/// `…/oauth2/v2.0/token` → `…/oauth2/v2.0/devicecode`.
pub(super) fn devicecode_url(token_url: &str) -> String {
    match token_url.strip_suffix("/token") {
        Some(base) => format!("{base}/devicecode"),
        // Fall back to a plain swap for an endpoint shaped unexpectedly.
        None => token_url.replacen("token", "devicecode", 1),
    }
}

#[derive(Debug, Deserialize)]
struct DeviceStartRaw {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: String,
    #[serde(default)]
    message: String,
    expires_in: u64,
    #[serde(default = "default_interval")]
    interval: u64,
}

fn default_interval() -> u64 {
    5
}

/// What to put in front of the user: a code and where to enter it.
#[derive(Debug, Clone)]
pub(crate) struct DeviceCodeStart {
    /// The code the user types, e.g. `FQXZ-RLKMN`.
    pub(crate) user_code: String,
    /// Where they type it, e.g. `https://microsoft.com/devicelogin`.
    pub(crate) verification_uri: String,
    /// The same page with the code already filled in, when the server gives
    /// one — what Hylki opens in the browser. Empty if it did not.
    pub(crate) verification_uri_complete: String,
    /// The server's own one-line instruction, a sensible fallback label.
    pub(crate) message: String,
    /// Opaque handle polled for the token; not shown.
    pub(crate) device_code: String,
    /// Seconds to wait between polls (the server may ask for more).
    pub(crate) interval: u64,
    /// Seconds before the code expires.
    pub(crate) expires_in: u64,
}

/// What a poll of the token endpoint means while a device sign-in is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Poll {
    /// The user has not finished; keep polling.
    Pending,
    /// Poll too fast; wait longer, then keep polling.
    SlowDown,
    /// Give up with this message (declined, expired, or anything else).
    Failed(String),
}

/// Read an error `code` and `description` from a token-endpoint refusal into
/// what the poll loop should do next. Unknown codes end the loop rather than
/// spin on it.
pub(super) fn classify(code: &str, description: &str) -> Poll {
    match code {
        "authorization_pending" => Poll::Pending,
        "slow_down" => Poll::SlowDown,
        "authorization_declined" | "access_denied" => {
            Poll::Failed("the sign-in was declined".into())
        }
        "expired_token" | "code_expired" => {
            Poll::Failed("the sign-in code expired before it was entered".into())
        }
        _ => {
            let msg = description.lines().next().unwrap_or("").trim();
            Poll::Failed(if msg.is_empty() {
                format!("device sign-in failed: {code}")
            } else {
                msg.to_string()
            })
        }
    }
}

fn agent() -> crate::http::Agent {
    crate::http::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(30))
        .timeout(Duration::from_secs(45))
        .build()
}

#[derive(Debug, Deserialize, Default)]
struct ErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

#[derive(Debug, Deserialize)]
struct TokenBody {
    #[serde(default)]
    refresh_token: String,
}

/// Ask the device-code endpoint for a code to show the user (blocking).
pub(crate) fn device_authorize(settings: &OAuthSettings) -> Result<DeviceCodeStart, String> {
    let url = devicecode_url(&settings.token_url);
    let form = [
        ("client_id", settings.client_id.as_str()),
        ("scope", settings.scopes.as_str()),
    ];
    let raw: DeviceStartRaw = agent()
        .post(&url)
        .send_form(&form)
        .map_err(|e| match e {
            crate::http::Error::Status(_, resp) => resp
                .into_json::<ErrorBody>()
                .ok()
                .filter(|b| !b.error.is_empty())
                .map(|b| {
                    super::flow::explain_microsoft_refusal(
                        settings,
                        if b.error_description.is_empty() {
                            b.error
                        } else {
                            b.error_description.lines().next().unwrap_or("").trim().to_string()
                        },
                    )
                })
                .unwrap_or_else(|| "could not start the device sign-in".to_string()),
            other => other.to_string(),
        })?
        .into_json()
        .map_err(|e| e.to_string())?;
    Ok(DeviceCodeStart {
        user_code: raw.user_code,
        verification_uri: raw.verification_uri,
        verification_uri_complete: raw.verification_uri_complete,
        message: raw.message,
        device_code: raw.device_code,
        interval: raw.interval.max(1),
        expires_in: raw.expires_in,
    })
}

/// Poll the token endpoint until the user finishes the device sign-in, the
/// code expires, or `cancelled` returns true (blocking). Returns the refresh
/// token to keep, exactly as the redirect flow does.
pub(crate) fn device_poll(
    settings: &OAuthSettings,
    start: &DeviceCodeStart,
    cancelled: impl Fn() -> bool,
) -> Result<FlowResult, String> {
    let url = settings.token_url.clone();
    let mut interval = start.interval.max(1);
    let deadline = Instant::now() + Duration::from_secs(start.expires_in.clamp(60, 1800));
    let form = [
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("client_id", settings.client_id.as_str()),
        ("device_code", start.device_code.as_str()),
    ];
    loop {
        // Wait the interval first: the code was only just issued.
        let waited = Instant::now();
        while waited.elapsed() < Duration::from_secs(interval) {
            if cancelled() {
                return Err("the sign-in was cancelled".into());
            }
            if Instant::now() > deadline {
                return Err("the sign-in code expired before it was entered".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        match agent().post(&url).send_form(&form) {
            Ok(resp) => {
                let body: TokenBody = resp.into_json().map_err(|e| e.to_string())?;
                if body.refresh_token.is_empty() {
                    return Err("the provider did not return a refresh token".into());
                }
                return Ok(FlowResult {
                    refresh_token: body.refresh_token,
                });
            }
            Err(crate::http::Error::Status(_, resp)) => {
                let err: ErrorBody = resp.into_json().unwrap_or_default();
                match classify(&err.error, &err.error_description) {
                    Poll::Pending => {}
                    Poll::SlowDown => interval += 5,
                    Poll::Failed(msg) => return Err(msg),
                }
            }
            Err(other) => return Err(other.to_string()),
        }
        if Instant::now() > deadline {
            return Err("the sign-in code expired before it was entered".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_devicecode_endpoint_pairs_with_the_token_one() {
        assert_eq!(
            devicecode_url("https://login.microsoftonline.com/common/oauth2/v2.0/token"),
            "https://login.microsoftonline.com/common/oauth2/v2.0/devicecode"
        );
        assert_eq!(
            devicecode_url("https://login.microsoftonline.com/organizations/oauth2/v2.0/token"),
            "https://login.microsoftonline.com/organizations/oauth2/v2.0/devicecode"
        );
    }

    #[test]
    fn a_pending_poll_keeps_going_and_a_declined_one_stops() {
        assert_eq!(classify("authorization_pending", ""), Poll::Pending);
        assert_eq!(classify("slow_down", ""), Poll::SlowDown);
        assert_eq!(
            classify("authorization_declined", "User declined"),
            Poll::Failed("the sign-in was declined".into())
        );
        assert_eq!(
            classify("expired_token", "AADSTS70020"),
            Poll::Failed("the sign-in code expired before it was entered".into())
        );
        // An unknown code ends the loop with the server's wording, not a spin.
        assert_eq!(
            classify("invalid_grant", "AADSTS9000: something\r\nTrace: x"),
            Poll::Failed("AADSTS9000: something".into())
        );
        assert_eq!(
            classify("some_code", ""),
            Poll::Failed("device sign-in failed: some_code".into())
        );
    }
}
