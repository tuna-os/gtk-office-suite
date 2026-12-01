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

/// The Matrix `/login` body for a Beeper JWT.
pub fn matrix_login_body(jwt: &str, device_display_name: &str) -> serde_json::Value {
    serde_json::json!({
        "type": JWT_LOGIN_TYPE,
        "token": jwt,
        "initial_device_display_name": device_display_name,
    })
}

#[cfg(test)]
mod tests {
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
