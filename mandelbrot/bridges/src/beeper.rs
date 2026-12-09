//! Beeper's account API (`https://api.<domain>`, default `beeper.com`).
//!
//! **Unofficial.** Beeper accounts have no Matrix password; the only way to
//! sign one in from a third-party client is the email-code flow Beeper's own
//! open-source `bbctl` uses, which authenticates with a fixed bearer Beeper
//! labels as private. It is isolated here so a change on Beeper's side stays
//! contained (decision 2026-12-01, spec §3.4).
//!
//! Flow: [`BeeperClient::start_login`] → [`BeeperClient::send_login_email`] →
//! [`BeeperClient::send_login_code`] → JWT → Matrix `/login` with
//! [`JWT_LOGIN_TYPE`] on `https://matrix.<domain>`.

use std::collections::BTreeMap;

use reqwest::{Method, RequestBuilder};
use ruma::OwnedRoomId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

use crate::{
    Error, Result, endpoint,
    error::decode,
    provisioning::REQUEST_TIMEOUT,
    state::{BridgeState, BridgeStateEvent},
};

/// Beeper's production domain.
pub const DEFAULT_DOMAIN: &str = "beeper.com";

/// Matrix login type for the JWT from [`BeeperClient::send_login_code`].
pub const JWT_LOGIN_TYPE: &str = "org.matrix.login.jwt";

/// The bearer Beeper's login endpoints expect (as sent by `bbctl`).
const LOGIN_AUTH: &str = "BEEPER-PRIVATE-API-PLEASE-DONT-USE";

/// App type reported to Beeper during login.
const APP_TYPE: &str = "mandelbrot";

/// The homeserver base URL for a Beeper domain.
pub fn homeserver_url(domain: &str) -> Result<Url> {
    endpoint::validate(&format!("https://matrix.{domain}"))
}

/// Whether `server_name` is a Beeper homeserver.
pub fn is_beeper_server(server_name: &str) -> bool {
    server_name == DEFAULT_DOMAIN || server_name.ends_with(".beeper.com")
}

/// Whether a homeserver URL host belongs to Beeper (`matrix.beeper.com`).
pub fn is_beeper_server_host(host: &str) -> bool {
    is_beeper_server(host)
}

/// A started login request.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LoginRequest {
    /// Request ID for the next calls.
    #[serde(rename = "request")]
    pub id: String,
    /// Methods offered (`email`, …).
    #[serde(default, rename = "type")]
    pub methods: Vec<String>,
    /// When the request expires (RFC 3339).
    #[serde(default)]
    pub expires: Option<String>,
}

/// The result of a correct login code.
#[derive(Clone, Deserialize)]
pub struct LoginToken {
    /// The JWT for Matrix `/login`. Use once; never log it.
    #[serde(rename = "token")]
    pub jwt: String,
    /// The account, when Beeper includes it.
    #[serde(default)]
    pub whoami: Option<Whoami>,
}

impl std::fmt::Debug for LoginToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginToken")
            .field("jwt", &"<redacted>")
            .field("whoami", &self.whoami)
            .finish()
    }
}

/// Beeper's own bridge state record (camelCase, unlike mautrix's).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BeeperBridgeState {
    /// Beeper username.
    #[serde(default)]
    pub username: String,
    /// Bridge name.
    #[serde(default)]
    pub bridge: String,
    /// The state.
    pub state_event: BridgeStateEvent,
    /// Who reported it.
    #[serde(default)]
    pub source: Option<String>,
    /// When (RFC 3339).
    #[serde(default)]
    pub created_at: Option<String>,
    /// Why.
    #[serde(default)]
    pub reason: Option<String>,
    /// Extra information.
    #[serde(default)]
    pub info: BTreeMap<String, serde_json::Value>,
    /// Whether the user runs this bridge themselves.
    #[serde(default)]
    pub is_self_hosted: bool,
    /// Bridge software type.
    #[serde(default)]
    pub bridge_type: Option<String>,
}

/// One bridge on a Beeper account.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WhoamiBridge {
    /// Bridge version.
    #[serde(default)]
    pub version: Option<String>,
    /// Overall state.
    #[serde(default)]
    pub bridge_state: Option<BeeperBridgeState>,
    /// Per-login state, keyed by remote login ID.
    #[serde(default)]
    pub remote_state: BTreeMap<String, BridgeState>,
}

impl WhoamiBridge {
    /// Whether the user runs this bridge themselves (registered with `bbctl`).
    pub fn is_self_hosted(&self) -> bool {
        self.bridge_state.as_ref().is_some_and(|s| s.is_self_hosted)
    }
}

/// `user` in `/whoami`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct WhoamiUser {
    /// Bridges by name (`whatsapp`, `sh-mybridge`, …).
    #[serde(default)]
    pub bridges: BTreeMap<String, WhoamiBridge>,
    /// The user's hungryserv (Beeper's homeserver) status.
    #[serde(default)]
    pub hungryserv: Option<WhoamiBridge>,
}

/// `userInfo` in `/whoami`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WhoamiUserInfo {
    /// Beeper username (Matrix localpart).
    #[serde(default)]
    pub username: String,
    /// Account email.
    #[serde(default)]
    pub email: Option<String>,
    /// Full name.
    #[serde(default)]
    pub full_name: Option<String>,
    /// Beeper support room.
    #[serde(default)]
    pub support_room_id: Option<OwnedRoomId>,
    /// Whether bridge changes are locked for this account.
    #[serde(default, rename = "isUserBridgeChangesLocked")]
    pub bridge_changes_locked: bool,
    /// Whether the account is on the free plan.
    #[serde(default, rename = "isFree")]
    pub free: bool,
    /// Whether the account uses hungryserv.
    #[serde(default)]
    pub use_hungryserv: bool,
    /// Public hungryserv URL.
    #[serde(default, rename = "hungryUrl")]
    pub hungry_url: Option<String>,
    /// Direct hungryserv URL.
    #[serde(default, rename = "hungryUrlDirect")]
    pub hungry_url_direct: Option<String>,
}

/// `GET /whoami`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Whoami {
    /// Bridges and hungryserv.
    #[serde(default)]
    pub user: WhoamiUser,
    /// Account details.
    #[serde(default)]
    pub user_info: WhoamiUserInfo,
}

/// A client for Beeper's account API.
#[derive(Clone, Debug)]
pub struct BeeperClient {
    http: reqwest::Client,
    base: Url,
}

impl BeeperClient {
    /// A client for `api.<domain>`. Use
    /// [`provisioning::http_client`](crate::provisioning::http_client).
    pub fn new(http: reqwest::Client, domain: &str) -> Result<Self> {
        Self::with_base_url(http, &format!("https://api.{domain}"))
    }

    /// A client for an explicit API base URL (tests, staging).
    pub fn with_base_url(http: reqwest::Client, base: &str) -> Result<Self> {
        Ok(Self {
            http,
            base: endpoint::validate(base)?,
        })
    }

    fn request(&self, method: Method, path: &[&str], token: &str) -> RequestBuilder {
        self.http
            .request(method, endpoint::join(&self.base, path))
            .bearer_auth(token)
            .timeout(REQUEST_TIMEOUT)
    }

    async fn send<T: DeserializeOwned>(&self, req: RequestBuilder) -> Result<T> {
        decode(req.send().await?).await
    }

    /// Starts an email-code login.
    pub async fn start_login(&self) -> Result<LoginRequest> {
        self.send(
            self.request(Method::POST, &["user", "login"], LOGIN_AUTH)
                .json(&serde_json::json!({})),
        )
        .await
    }

    /// Emails the login code. Only existing accounts can sign in; Mandelbrot
    /// doesn't create Beeper accounts.
    pub async fn send_login_email(&self, request: &LoginRequest, email: &str) -> Result<()> {
        let _: serde_json::Value = self
            .send(
                self.request(Method::POST, &["user", "login", "email"], LOGIN_AUTH)
                    .json(&serde_json::json!({
                        "request": request.id,
                        "email": email,
                        "appType": APP_TYPE,
                        "onlyExistingAccounts": true,
                    })),
            )
            .await?;
        Ok(())
    }

    /// Submits the emailed code. On a wrong code the error is
    /// [`Error::Api`] with status 403 and `retries` set to the attempts left.
    pub async fn send_login_code(&self, request: &LoginRequest, code: &str) -> Result<LoginToken> {
        self.send(
            self.request(Method::POST, &["user", "login", "response"], LOGIN_AUTH)
                .json(&serde_json::json!({
                    "request": request.id,
                    "response": code.trim(),
                    "appType": APP_TYPE,
                    "onlyExistingAccounts": true,
                })),
        )
        .await
    }

    /// The account's bridges and details, using the Matrix access token of a
    /// session on Beeper's homeserver.
    pub async fn whoami(&self, access_token: &str) -> Result<Whoami> {
        self.send(self.request(Method::GET, &["whoami"], access_token))
            .await
    }

    /// Removes a self-hosted bridge from the account.
    pub async fn delete_bridge(&self, access_token: &str, bridge: &str) -> Result<()> {
        if !bridge.starts_with("sh-") {
            return Err(Error::InvalidEndpoint(
                "only self-hosted (sh-) bridges can be deleted".to_owned(),
            ));
        }
        let _: serde_json::Value = self
            .send(self.request(Method::DELETE, &["bridge", bridge], access_token))
            .await?;
        Ok(())
    }
}

/// A self-hosted bridge registered with a Beeper account (`bbctl register`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SelfHostedRegistration {
    /// The appservice registration to give the bridge. It is JSON, which is
    /// also valid YAML, so it can be saved as the bridge's
    /// `registration.yaml` as is.
    pub registration: serde_json::Value,
    /// The homeserver URL for the bridge's configuration.
    pub homeserver_url: String,
    /// The homeserver domain for the bridge's configuration.
    pub homeserver_domain: String,
}

impl SelfHostedRegistration {
    /// The appservice token, which authenticates the bridge.
    pub fn as_token(&self) -> Option<&str> {
        self.registration.get("as_token").and_then(|v| v.as_str())
    }
}

/// Whether `name` is a valid self-hosted bridge name: `sh-` and then
/// lowercase letters, digits and dashes.
pub fn is_valid_self_hosted_name(name: &str) -> bool {
    name.strip_prefix("sh-").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 32
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

impl BeeperClient {
    /// Register (or get, if it exists) the self-hosted bridge `bridge` of
    /// `username`'s account with Beeper's homeserver, like `bbctl register`,
    /// and mark it as starting so Beeper waits for it.
    ///
    /// `homeserver` is the account's homeserver (`https://matrix.beeper.com`).
    pub async fn register_self_hosted(
        &self,
        homeserver: &Url,
        username: &str,
        access_token: &str,
        bridge: &str,
    ) -> Result<SelfHostedRegistration> {
        if !is_valid_self_hosted_name(bridge) {
            return Err(Error::InvalidEndpoint(
                "self-hosted bridge names start with sh-".to_owned(),
            ));
        }
        let hungry = endpoint::join(
            &endpoint::validate(homeserver.as_str())?,
            &["_hungryserv", username],
        );
        let url = endpoint::join(
            &hungry,
            &["_matrix", "asmux", "mxauth", "appservice", username, bridge],
        );
        let registration: serde_json::Value = self
            .send(
                self.http
                    .put(url)
                    .bearer_auth(access_token)
                    .timeout(REQUEST_TIMEOUT)
                    .json(&serde_json::json!({ "push": false, "self_hosted": true })),
            )
            .await?;
        let result = SelfHostedRegistration {
            registration,
            homeserver_url: hungry.to_string(),
            homeserver_domain: "beeper.local".to_owned(),
        };
        if let Some(as_token) = result.as_token() {
            let _: serde_json::Value = self
                .send(
                    self.request(
                        Method::POST,
                        &["bridgebox", username, "bridge", bridge, "bridge_state"],
                        as_token,
                    )
                    .json(&serde_json::json!({
                        "stateEvent": "STARTING",
                        "reason": "SELF_HOST_REGISTERED",
                        "isSelfHosted": true,
                    })),
                )
                .await?;
        }
        Ok(result)
    }
}

/// The Matrix `/login` body for a Beeper JWT.
pub fn matrix_login_body(jwt: &str, device_display_name: &str) -> serde_json::Value {
    serde_json::json!({
        "type": JWT_LOGIN_TYPE,
        "token": jwt,
        "initial_device_display_name": device_display_name,
    })
}

/// A short form of a bridge version string. Beeper reports whole build
/// strings like `megabridge-… mautrix-whatsapp/v0.2611.1-0.2026… maut…`;
/// this picks the bridge's own `vX.Y.Z`. Anything else is returned as is.
pub fn short_version(version: &str) -> &str {
    version
        .split_whitespace()
        .find_map(|part| {
            let (name, rest) = part.split_once('/')?;
            if !name.starts_with("mautrix-") || name == "mautrix-go" {
                return None;
            }
            let end = rest.find('-').unwrap_or(rest.len());
            Some(&rest[..end])
        })
        .filter(|v| !v.is_empty())
        .unwrap_or(version)
}

/// Room account data marking a chat as done (archived) in Beeper's inbox:
/// `{updated_ts, at_ts}`. The chat stays archived until a message newer
/// than `at_ts` arrives.
pub const INBOX_DONE_TYPE: &str = "com.beeper.inbox.done";

/// When a `com.beeper.inbox.done` content archived the chat (milliseconds),
/// or `None` if it doesn't.
pub fn inbox_done_at(content: &serde_json::Value) -> Option<i64> {
    content
        .get("at_ts")
        .and_then(serde_json::Value::as_i64)
        .filter(|ts| *ts > 0)
}

/// Archive (`done`) or unarchive a chat in Beeper's inbox, through the
/// homeserver's `com.beeper.inbox` API, so Beeper's apps agree.
///
/// Unarchiving moves the done time to the epoch: any message is newer.
pub async fn set_inbox_done(
    http: &reqwest::Client,
    homeserver: &Url,
    user_id: &str,
    room_id: &str,
    access_token: &str,
    done: bool,
    now_ms: i64,
) -> Result<()> {
    let url = endpoint::join(
        homeserver,
        &[
            "_matrix",
            "client",
            "unstable",
            "com.beeper.inbox",
            "user",
            user_id,
            "rooms",
            room_id,
            "inbox_state",
        ],
    );
    let at_delta = if done { 0 } else { -now_ms };
    let response = http
        .put(url)
        .bearer_auth(access_token)
        .timeout(REQUEST_TIMEOUT)
        .json(&serde_json::json!({ "done": { "at_delta": at_delta } }))
        .send()
        .await?;
    let _: serde_json::Value = decode(response).await?;
    Ok(())
}

/// Whether a failed code submission means the login request is spent and the
/// sign-in must restart from the email step.
///
/// A wrong code with attempts left (403 with `retries` above zero) is not
/// that: the user can type the code again. Any other answer from Beeper means
/// the request expired, ran out of attempts or is unknown.
pub fn login_request_expired(error: &crate::Error) -> bool {
    match error {
        crate::Error::Api(api) => !(api.status == 403 && api.retries.is_some_and(|n| n > 0)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Error, error::ApiError};

    fn api(status: u16, retries: Option<u32>) -> Error {
        Error::Api(ApiError { status, retries, ..Default::default() })
    }

    #[test]
    fn expiry_restarts_but_a_wrong_code_does_not() {
        assert!(!login_request_expired(&api(403, Some(2))));
        assert!(login_request_expired(&api(403, Some(0))));
        assert!(login_request_expired(&api(403, None)));
        assert!(login_request_expired(&api(404, None)));
        assert!(login_request_expired(&api(410, None)));
        assert!(!login_request_expired(&Error::InvalidEndpoint(String::new())));
    }

    #[test]
    fn short_version_picks_the_bridge_version() {
        assert_eq!(
            short_version(
                "megabridge-0c92b89-7-xh7t5 mautrix-whatsapp/v0.2611.1-0.20261201153004-e575bf85feb5 \
                 mautrix/v0.33.0+dev.0230f454 go/1.27.3 build/2026-12-01T18:35:05+00:00"
            ),
            "v0.2611.1"
        );
        assert_eq!(short_version("v1.2.3"), "v1.2.3");
        assert_eq!(short_version(""), "");
    }

    #[test]
    fn inbox_done_at_reads_at_ts() {
        assert_eq!(inbox_done_at(&serde_json::json!({})), None);
        assert_eq!(inbox_done_at(&serde_json::json!({"at_ts": 0})), None);
        assert_eq!(
            inbox_done_at(&serde_json::json!({"updated_ts": 5, "at_ts": 1234})),
            Some(1234)
        );
    }

    use serde_json::json;

    use super::*;

    #[test]
    fn parses_whoami() {
        let whoami: Whoami = serde_json::from_value(json!({
            "user": {
                "bridges": {
                    "whatsapp": {
                        "version": "v0.12.0",
                        "configHash": "x",
                        "bridgeState": {
                            "username": "alice", "bridge": "whatsapp",
                            "stateEvent": "RUNNING", "source": "bridge",
                            "createdAt": "2026-11-30T10:00:00Z", "isSelfHosted": false
                        },
                        "remoteState": {
                            "15550199": {"state_event": "CONNECTED", "timestamp": 1_764_000_000}
                        }
                    },
                    "sh-discord": {
                        "bridgeState": {"stateEvent": "BRIDGE_UNREACHABLE", "isSelfHosted": true, "bridgeType": "discordgo"},
                        "remoteState": {}
                    }
                },
                "hungryserv": {"bridgeState": {"stateEvent": "RUNNING"}, "remoteState": {}},
                "asmuxData": {"login_token": "should-be-ignored"}
            },
            "userInfo": {
                "username": "alice",
                "email": "alice@example.org",
                "supportRoomId": "!support:beeper.com",
                "isUserBridgeChangesLocked": false,
                "useHungryserv": true,
                "hungryUrl": "https://matrix.beeper.com/_hungryserv/alice"
            }
        }))
        .unwrap();
        let wa = &whoami.user.bridges["whatsapp"];
        assert!(!wa.is_self_hosted());
        assert_eq!(
            wa.remote_state["15550199"].state,
            BridgeStateEvent::Connected
        );
        assert!(whoami.user.bridges["sh-discord"].is_self_hosted());
        assert_eq!(
            whoami.user_info.support_room_id.as_ref().unwrap().as_str(),
            "!support:beeper.com"
        );
    }

    #[test]
    fn login_token_debug_redacts_jwt() {
        let token: LoginToken = serde_json::from_value(json!({"token": "eyJsecret"})).unwrap();
        assert!(!format!("{token:?}").contains("eyJsecret"));
    }

    #[test]
    fn self_hosted_names() {
        assert!(is_valid_self_hosted_name("sh-whatsapp"));
        assert!(is_valid_self_hosted_name("sh-my-bridge2"));
        assert!(!is_valid_self_hosted_name("whatsapp"));
        assert!(!is_valid_self_hosted_name("sh-"));
        assert!(!is_valid_self_hosted_name("sh-Bad"));
        assert!(!is_valid_self_hosted_name("sh-../x"));
    }

    #[test]
    fn beeper_servers() {
        assert!(is_beeper_server("beeper.com"));
        assert!(is_beeper_server("beeper-staging.beeper.com"));
        assert!(!is_beeper_server("notbeeper.com"));
        assert_eq!(
            homeserver_url("beeper.com").unwrap().as_str(),
            "https://matrix.beeper.com/"
        );
    }
}
