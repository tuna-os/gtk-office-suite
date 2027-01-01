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
use ruma::{OwnedRoomId, OwnedUserId};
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

    /// The homeserver token from the registration.
    pub fn hs_token(&self) -> Option<&str> {
        self.registration.get("hs_token").and_then(|v| v.as_str())
    }

    /// The localpart of the bridge bot (`sh-whatsappbot`).
    pub fn sender_localpart(&self) -> Option<&str> {
        self.registration
            .get("sender_localpart")
            .and_then(|v| v.as_str())
    }

    /// The bridge bot's Matrix user ID.
    pub fn bot_user_id(&self) -> Option<String> {
        Some(format!(
            "@{}:{}",
            self.sender_localpart()?,
            self.homeserver_domain
        ))
    }

    /// The websocket address for a bridge that connects to Beeper instead of
    /// receiving pushes at a public URL.
    pub fn websocket_url(&self) -> Option<String> {
        let mut url = Url::parse(&self.homeserver_url).ok()?;
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" => "ws",
            _ => return None,
        };
        url.set_scheme(scheme).ok()?;
        let path = format!(
            "{}/_matrix/client/unstable/fi.mau.as_sync",
            url.path().trim_end_matches('/')
        );
        url.set_path(&path);
        Some(url.to_string())
    }
}

/// The bridge types `bbctl` recognises, in the order it guesses them from a
/// bridge name, with the names that imply each type.
pub const SELF_HOSTED_BRIDGE_TYPES: &[(&str, &[&str])] = &[
    ("discord", &["discord"]),
    ("meta", &["meta", "facebook"]),
    ("instagram", &["instagram"]),
    ("googlechat", &["googlechat", "gchat"]),
    ("imessagego", &["imessagego"]),
    ("imessage", &["imessage"]),
    ("linkedin", &["linkedin"]),
    ("signal", &["signal"]),
    ("slack", &["slack"]),
    ("telegram", &["telegram"]),
    ("twitter", &["twitter"]),
    ("whatsapp", &["whatsapp"]),
    ("heisenbridge", &["heisenbridge", "irc"]),
    ("gmessages", &["gmessages", "googlemessages", "rcs", "sms"]),
    ("gvoice", &["gvoice", "googlevoice"]),
    ("bluesky", &["bluesky", "bsky"]),
    // A custom bridge built on mautrix-go's bridgev2, which `bbctl config
    // --type bridgev2` supports. Not guessed from a name.
    ("bridgev2", &[]),
];

/// The bridge type a self-hosted bridge name implies, like `bbctl`'s
/// `guessOrAskBridgeType` (`sh-mywhatsappbridge` → `whatsapp`).
pub fn self_hosted_bridge_type_for_name(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("sh-").unwrap_or(name);
    SELF_HOSTED_BRIDGE_TYPES
        .iter()
        .find(|(_, aliases)| aliases.iter().any(|alias| name.contains(alias)))
        .map(|(bridge_type, _)| *bridge_type)
}

/// Beeper's name for a bridge type in the bridge state.
pub fn cloud_bridge_type(bridge_type: &str) -> &str {
    match bridge_type {
        "slack" => "slackgo",
        "discord" => "discordgo",
        "instagram" => "instagramgo",
        "facebook" | "meta" => "facebookgo",
        other => other,
    }
}

/// The state a newly registered self-hosted bridge reports, like `bbctl`:
/// bridges that manage their own state start as `RUNNING`; bridges Beeper
/// tracks by type start as `STARTING`.
pub fn self_hosted_bridge_state(bridge: &str, bridge_type: &str) -> BridgeStateEvent {
    let bridge_type = cloud_bridge_type(bridge_type);
    if (!bridge_type.is_empty() && bridge_type != "heisenbridge")
        || matches!(bridge, "androidsms" | "imessagecloud" | "imessage")
    {
        BridgeStateEvent::Starting
    } else {
        BridgeStateEvent::Running
    }
}

/// Whether `name` is a valid self-hosted bridge name: `sh-` and then
/// lowercase letters, digits and dashes, 32 characters in all like `bbctl`.
pub fn is_valid_self_hosted_name(name: &str) -> bool {
    name.strip_prefix("sh-").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 29
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

impl BeeperClient {
    /// The URL of `bridge`'s appservice registration on Beeper's homeserver.
    fn self_hosted_appservice_url(
        homeserver: &Url,
        username: &str,
        bridge: &str,
    ) -> Result<(Url, Url)> {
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
        Ok((hungry, url))
    }

    fn self_hosted_registration(
        hungry: &Url,
        registration: serde_json::Value,
    ) -> SelfHostedRegistration {
        SelfHostedRegistration {
            registration,
            homeserver_url: hungry.to_string(),
            homeserver_domain: "beeper.local".to_owned(),
        }
    }

    /// Read the existing appservice registration of the self-hosted `bridge`,
    /// like `bbctl register --get`. This is also how a stopped bridge's
    /// registration can be recovered.
    ///
    /// `homeserver` is the account's homeserver (`https://matrix.beeper.com`).
    pub async fn get_self_hosted(
        &self,
        homeserver: &Url,
        username: &str,
        access_token: &str,
        bridge: &str,
    ) -> Result<SelfHostedRegistration> {
        let (hungry, url) = Self::self_hosted_appservice_url(homeserver, username, bridge)?;
        let registration: serde_json::Value = self
            .send(
                self.http
                    .get(url)
                    .bearer_auth(access_token)
                    .timeout(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(Self::self_hosted_registration(&hungry, registration))
    }

    /// Remove only the self-hosted bridge's appservice registration.
    pub async fn delete_self_hosted_appservice(
        &self,
        homeserver: &Url,
        username: &str,
        access_token: &str,
        bridge: &str,
    ) -> Result<()> {
        let (_, url) = Self::self_hosted_appservice_url(homeserver, username, bridge)?;
        let _: serde_json::Value = self
            .send(
                self.http
                    .delete(url)
                    .bearer_auth(access_token)
                    .timeout(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(())
    }

    /// Remove a self-hosted bridge from the account: its appservice
    /// registration and the bridge itself (`DELETE /bridge/{name}`), like
    /// `bbctl delete`.
    pub async fn delete_self_hosted(
        &self,
        homeserver: &Url,
        username: &str,
        access_token: &str,
        bridge: &str,
    ) -> Result<()> {
        match self
            .delete_self_hosted_appservice(homeserver, username, access_token, bridge)
            .await
        {
            // The registration may already be gone; the bridge can still be.
            Err(Error::Api(api)) if api.status == 404 => {}
            result => result?,
        }
        self.delete_bridge(access_token, bridge).await
    }

    /// Register (or get, if it exists) the self-hosted bridge `bridge` of
    /// `username`'s account with Beeper's homeserver, like `bbctl register`,
    /// and report its initial state.
    ///
    /// `homeserver` is the account's homeserver (`https://matrix.beeper.com`).
    /// `bridge_type` is the type the user picked (empty for an untyped bridge,
    /// or e.g. `whatsapp`/`heisenbridge`), which Beeper uses to show the
    /// bridge and its state.
    pub async fn register_self_hosted(
        &self,
        homeserver: &Url,
        username: &str,
        access_token: &str,
        bridge: &str,
        bridge_type: &str,
    ) -> Result<SelfHostedRegistration> {
        let (hungry, url) = Self::self_hosted_appservice_url(homeserver, username, bridge)?;
        let registration: serde_json::Value = self
            .send(
                self.http
                    .put(url)
                    .bearer_auth(access_token)
                    .timeout(REQUEST_TIMEOUT)
                    .json(&serde_json::json!({
                        "push": false,
                        "receive_ephemeral": true,
                        "self_hosted": true,
                    })),
            )
            .await?;
        let result = Self::self_hosted_registration(&hungry, registration);
        if let Some(as_token) = result.as_token() {
            let cloud_type = cloud_bridge_type(bridge_type);
            let mut state = serde_json::json!({
                "stateEvent": self_hosted_bridge_state(bridge, bridge_type).as_str(),
                "reason": "SELF_HOST_REGISTERED",
                "isSelfHosted": true,
            });
            // bbctl omits an empty bridgeType.
            if !cloud_type.is_empty() {
                state["bridgeType"] = serde_json::json!(cloud_type);
            }
            let _: serde_json::Value = self
                .send(
                    self.request(
                        Method::POST,
                        &["bridgebox", username, "bridge", bridge, "bridge_state"],
                        as_token,
                    )
                    .json(&state),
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

/// The bots to remember for an account's bridges, by bridge name.
///
/// `listed` is each bridge the account has now, with its bot if it answered.
/// A bridge that didn't keeps the bot it had; one that is no longer listed is
/// forgotten.
pub fn bridge_bots<'a>(
    saved: &BTreeMap<String, OwnedUserId>,
    listed: impl IntoIterator<Item = (&'a str, Option<OwnedUserId>)>,
) -> BTreeMap<String, OwnedUserId> {
    listed
        .into_iter()
        .filter_map(|(name, bot)| {
            let bot = bot.or_else(|| saved.get(name).cloned())?;
            Some((name.to_owned(), bot))
        })
        .collect()
}

/// Room account data marking a chat as done (archived) in Beeper's inbox:
/// `{updated_ts, at_ts}`. The chat stays archived until a message newer
/// than `at_ts` arrives.
pub const INBOX_DONE_TYPE: &str = "com.beeper.inbox.done";

/// Feature flag in Matrix `/versions` `unstable_features` advertising
/// Beeper's `com.beeper.inbox` endpoints.
pub const INBOX_STATE_FEATURE: &str = "com.beeper.inbox_state";

/// Path of the `batch_archive` endpoint.
pub const BATCH_ARCHIVE_PATH: &str = "/_matrix/client/unstable/com.beeper.inbox/batch_archive";

/// Whether a `/versions` `unstable_features` JSON map advertises Beeper
/// inbox-state support.
pub fn server_supports_inbox_state(unstable_features: &serde_json::Value) -> bool {
    unstable_features
        .get(INBOX_STATE_FEATURE)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// No chat was done before this (September 2001). Taking a marker back counts
/// from the homeserver's clock with the client's time, so what is left is the
/// difference of the two: often a little above 0.
const EARLIEST_DONE_MS: i64 = 1_000_000_000_000;

/// When a `com.beeper.inbox.done` content archived the chat (milliseconds),
/// or `None` if it doesn't.
pub fn inbox_done_at(content: &serde_json::Value) -> Option<i64> {
    content
        .get("at_ts")
        .and_then(serde_json::Value::as_i64)
        .filter(|ts| *ts >= EARLIEST_DONE_MS)
}

/// Whether a room is archived in Beeper's inbox: it has a done marker
/// (`done_at > 0`) and no activity newer than it.
pub fn is_inbox_archived(done_at: Option<i64>, latest_event_ts: u64) -> bool {
    done_at
        .is_some_and(|done| done > 0 && u64::try_from(done).is_ok_and(|ts| ts >= latest_event_ts))
}

/// URL of the `inbox_state` endpoint on `homeserver` for `user_id` and
/// `room_id`.
pub fn inbox_state_url(homeserver: &Url, user_id: &str, room_id: &str) -> Url {
    endpoint::join(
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
    )
}

/// URL of the `batch_archive` endpoint on `homeserver`.
pub fn batch_archive_url(homeserver: &Url) -> Url {
    endpoint::join(
        homeserver,
        &[
            "_matrix",
            "client",
            "unstable",
            "com.beeper.inbox",
            "batch_archive",
        ],
    )
}

/// Fields to update via `PUT .../inbox_state`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InboxStateUpdate {
    /// `Some(true)` archives as of server now (`at_delta: 0`); `Some(false)`
    /// unarchives (`at_delta: -now_ms`); `None` leaves done unchanged.
    pub done: Option<bool>,
    /// `Some(unread)` sets `marked_unread`; `None` leaves it unchanged.
    pub marked_unread: Option<bool>,
    /// Client timestamp in milliseconds, used to move `at_ts` to the epoch
    /// when unarchiving.
    pub now_ms: i64,
}

/// JSON request body for `PUT .../inbox_state`.
pub fn inbox_state_body(update: InboxStateUpdate) -> serde_json::Value {
    let mut body = serde_json::Map::new();
    if let Some(done) = update.done {
        let at_delta = if done { 0 } else { -update.now_ms.max(0) };
        body.insert(
            "done".to_owned(),
            serde_json::json!({ "at_delta": at_delta }),
        );
    }
    if let Some(unread) = update.marked_unread {
        body.insert("marked_unread".to_owned(), serde_json::json!(unread));
    }
    serde_json::Value::Object(body)
}

/// JSON request body for `POST .../batch_archive`: archive each room as of
/// `at_ts`.
pub fn batch_archive_body(room_ids: &[&str], at_ts: u64) -> serde_json::Value {
    serde_json::json!({ "rooms": room_ids, "done": { "at_ts": at_ts } })
}

/// Update a room's Beeper inbox state (`done` and/or `marked_unread`) through
/// the `com.beeper.inbox` `inbox_state` endpoint.
pub async fn set_inbox_state(
    http: &reqwest::Client,
    homeserver: &Url,
    user_id: &str,
    room_id: &str,
    access_token: &str,
    update: InboxStateUpdate,
) -> Result<()> {
    let url = inbox_state_url(homeserver, user_id, room_id);
    let response = http
        .put(url)
        .bearer_auth(access_token)
        .timeout(REQUEST_TIMEOUT)
        .json(&inbox_state_body(update))
        .send()
        .await?;
    let _: serde_json::Value = decode(response).await?;
    Ok(())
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
    set_inbox_state(
        http,
        homeserver,
        user_id,
        room_id,
        access_token,
        InboxStateUpdate {
            done: Some(done),
            marked_unread: None,
            now_ms,
        },
    )
    .await
}

/// Archive multiple rooms as of `at_ts` via `POST .../batch_archive`.
pub async fn batch_archive(
    http: &reqwest::Client,
    homeserver: &Url,
    room_ids: &[&str],
    access_token: &str,
    at_ts: u64,
) -> Result<()> {
    let url = batch_archive_url(homeserver);
    let response = http
        .post(url)
        .bearer_auth(access_token)
        .timeout(REQUEST_TIMEOUT)
        .json(&batch_archive_body(room_ids, at_ts))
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
    use crate::error::ApiError;

    fn api(status: u16, retries: Option<u32>) -> Error {
        Error::Api(ApiError {
            status,
            retries,
            ..Default::default()
        })
    }

    #[test]
    fn expiry_restarts_but_a_wrong_code_does_not() {
        assert!(!login_request_expired(&api(403, Some(2))));
        assert!(login_request_expired(&api(403, Some(0))));
        assert!(login_request_expired(&api(403, None)));
        assert!(login_request_expired(&api(404, None)));
        assert!(login_request_expired(&api(410, None)));
        assert!(!login_request_expired(&Error::InvalidEndpoint(
            String::new()
        )));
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
    fn bridge_bots_are_kept_while_a_bridge_is_silent() {
        let bot = |name: &str| OwnedUserId::try_from(format!("@{name}:example.org")).unwrap();
        let saved = BTreeMap::from([
            ("signal".to_owned(), bot("signalbot")),
            ("gone".to_owned(), bot("gonebot")),
        ]);

        let bots = bridge_bots(
            &saved,
            [
                ("signal", None),
                ("whatsapp", Some(bot("whatsappbot"))),
                ("never", None),
            ],
        );

        assert_eq!(
            bots,
            BTreeMap::from([
                ("signal".to_owned(), bot("signalbot")),
                ("whatsapp".to_owned(), bot("whatsappbot")),
            ])
        );
    }

    #[test]
    fn inbox_done_at_reads_at_ts() {
        assert_eq!(inbox_done_at(&json!({})), None);
        assert_eq!(inbox_done_at(&json!({"at_ts": 0})), None);
        assert_eq!(inbox_done_at(&json!({"at_ts": -5})), None);
        // What taking a marker back leaves behind.
        assert_eq!(inbox_done_at(&json!({"at_ts": 1})), None);
        assert_eq!(inbox_done_at(&json!({"at_ts": 999_999_999_999_i64})), None);
        assert_eq!(inbox_done_at(&json!({"at_ts": "x"})), None);
        assert_eq!(
            inbox_done_at(&json!({"updated_ts": 5, "at_ts": 1_700_000_000_000_i64})),
            Some(1_700_000_000_000)
        );
    }

    #[test]
    fn inbox_state_feature_detection() {
        assert!(server_supports_inbox_state(&json!({
            "com.beeper.inbox_state": true
        })));
        assert!(!server_supports_inbox_state(&json!({
            "com.beeper.inbox_state": false
        })));
        assert!(!server_supports_inbox_state(&json!({})));
    }

    #[test]
    fn newer_message_brings_chat_back() {
        assert!(!is_inbox_archived(None, 5));
        assert!(!is_inbox_archived(Some(0), 5));
        assert!(is_inbox_archived(Some(10), 10));
        assert!(is_inbox_archived(Some(10), 3));
        assert!(!is_inbox_archived(Some(10), 11));
        assert!(is_inbox_archived(Some(10), 0));
    }

    #[test]
    fn inbox_state_urls_and_bodies() {
        assert_eq!(INBOX_DONE_TYPE, "com.beeper.inbox.done");
        assert_eq!(INBOX_STATE_FEATURE, "com.beeper.inbox_state");
        assert!(BATCH_ARCHIVE_PATH.ends_with("/batch_archive"));

        let base = Url::parse("https://matrix.beeper.com").unwrap();
        assert_eq!(
            inbox_state_url(&base, "@a:beeper.com", "!r:beeper.com").path(),
            "/_matrix/client/unstable/com.beeper.inbox/user/@a:beeper.com/rooms/!r:beeper.com/inbox_state"
        );
        assert_eq!(batch_archive_url(&base).path(), BATCH_ARCHIVE_PATH);

        assert_eq!(
            inbox_state_body(InboxStateUpdate {
                done: Some(true),
                marked_unread: Some(false),
                now_ms: 5000,
            }),
            json!({"done": {"at_delta": 0}, "marked_unread": false})
        );
        assert_eq!(
            inbox_state_body(InboxStateUpdate {
                done: Some(false),
                marked_unread: None,
                now_ms: 5000,
            }),
            json!({"done": {"at_delta": -5000}})
        );
        assert_eq!(
            inbox_state_body(InboxStateUpdate {
                done: None,
                marked_unread: Some(true),
                now_ms: 5000,
            }),
            json!({"marked_unread": true})
        );
        assert_eq!(
            batch_archive_body(&["!a:x", "!b:x"], 9),
            json!({"rooms": ["!a:x", "!b:x"], "done": {"at_ts": 9}})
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
        assert!(is_valid_self_hosted_name(
            "sh-12345678901234567890123456789"
        ));
        assert!(!is_valid_self_hosted_name(
            "sh-123456789012345678901234567890"
        ));
    }

    #[test]
    fn self_hosted_bridge_type_is_guessed_from_the_name() {
        assert_eq!(
            self_hosted_bridge_type_for_name("sh-mywhatsappbridge"),
            Some("whatsapp")
        );
        assert_eq!(
            self_hosted_bridge_type_for_name("sh-irc"),
            Some("heisenbridge")
        );
        assert_eq!(self_hosted_bridge_type_for_name("sh-custom"), None);
        assert_eq!(cloud_bridge_type("discord"), "discordgo");
        assert_eq!(cloud_bridge_type("meta"), "facebookgo");
        assert_eq!(cloud_bridge_type("heisenbridge"), "heisenbridge");
        assert_eq!(cloud_bridge_type("custom"), "custom");
    }

    #[test]
    fn self_hosted_initial_state_matches_bbctl() {
        assert_eq!(
            self_hosted_bridge_state("sh-whatsapp", "whatsapp"),
            BridgeStateEvent::Starting
        );
        assert_eq!(
            self_hosted_bridge_state("sh-irc", "heisenbridge"),
            BridgeStateEvent::Running
        );
        assert_eq!(
            self_hosted_bridge_state("sh-custom", ""),
            BridgeStateEvent::Running
        );
        // bbctl's special names are the whole name, before the sh- prefix.
        assert_eq!(
            self_hosted_bridge_state("androidsms", ""),
            BridgeStateEvent::Starting
        );
        assert_eq!(
            self_hosted_bridge_state("imessage", ""),
            BridgeStateEvent::Starting
        );
        assert_eq!(
            self_hosted_bridge_state("sh-imessage", ""),
            BridgeStateEvent::Running
        );
    }

    #[test]
    fn self_hosted_registration_details() {
        let registration = SelfHostedRegistration {
            registration: serde_json::json!({
                "as_token": "as",
                "hs_token": "hs",
                "sender_localpart": "whatsappbot",
            }),
            homeserver_url: "https://matrix.beeper.com/_hungryserv/alice".to_owned(),
            homeserver_domain: "beeper.local".to_owned(),
        };
        assert_eq!(registration.as_token(), Some("as"));
        assert_eq!(registration.hs_token(), Some("hs"));
        assert_eq!(registration.sender_localpart(), Some("whatsappbot"));
        assert_eq!(
            registration.bot_user_id().as_deref(),
            Some("@whatsappbot:beeper.local")
        );
        assert_eq!(
            registration.websocket_url().as_deref(),
            Some(
                "wss://matrix.beeper.com/_hungryserv/alice/_matrix/client/unstable/fi.mau.as_sync"
            )
        );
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
