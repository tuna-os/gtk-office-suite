//! The mautrix bridgev2 provisioning API (`/_matrix/provision/v3`).
//!
//! Authentication is always a Matrix OpenID token (`Bearer openid:<token>`),
//! which the bridge verifies over federation; this client has no way to send
//! an access token, by design. Get one with
//! `POST /_matrix/client/v3/user/{userId}/openid/request_token` and make a new
//! client when it expires.

use std::{collections::BTreeMap, time::Duration};

use regex::Regex;
use reqwest::{Method, RequestBuilder};
use ruma::{EventId, OwnedRoomId, OwnedUserId, RoomId, UserId};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

use crate::{
    Error, LocalizedText, Result, endpoint,
    error::decode,
    message::{UnresolvedMedia, ViewLimited},
    request_body,
    state::BridgeState,
};

/// How long to wait for a `display_and_wait` step (the user scanning a QR
/// code). The bridge itself times out the login before this.
pub const LONG_POLL_TIMEOUT: Duration = Duration::from_mins(10);

/// Timeout for every other call.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Whether a Rust URL regex can be run by the sign-in page with equivalent,
/// bounded-time JavaScript semantics.
///
/// The page accepts a deliberately small regex subset: ASCII literals,
/// escaped metacharacters, anchors, dot, and at most one simple quantifier.
/// Quantified patterns must be anchored so matching stays linear in the URL.
pub fn webkit_url_regex_is_safe(pattern: &str) -> bool {
    const MAX_PATTERN_LENGTH: usize = 256;

    if pattern.len() > MAX_PATTERN_LENGTH || !pattern.is_ascii() || Regex::new(pattern).is_err() {
        return false;
    }

    let mut previous_is_atom = false;
    let mut previous_is_quantifier = false;
    let mut quantifiers = 0;
    let mut bytes = pattern.bytes();
    while let Some(byte) = bytes.next() {
        if !(b' '..=b'~').contains(&byte) {
            return false;
        }
        match byte {
            b'\\' => {
                let Some(escaped) = bytes.next() else {
                    return false;
                };
                if !b"\\.^$*+?{}[]()|".contains(&escaped) {
                    return false;
                }
                previous_is_atom = true;
                previous_is_quantifier = false;
            }
            b'^' | b'$' => {
                previous_is_atom = false;
                previous_is_quantifier = false;
            }
            b'*' | b'+' | b'?' => {
                if byte == b'?' && previous_is_quantifier {
                    previous_is_quantifier = false;
                    continue;
                }
                if !previous_is_atom || quantifiers != 0 {
                    return false;
                }
                quantifiers += 1;
                previous_is_atom = false;
                previous_is_quantifier = true;
            }
            b'(' | b')' | b'|' | b'[' | b']' | b'{' | b'}' => return false,
            _ => {
                previous_is_atom = true;
                previous_is_quantifier = false;
            }
        }
    }

    quantifiers == 0 || pattern.starts_with('^')
}

/// Builds the HTTP client to use for bridge and Beeper calls: no redirects
/// (an `Authorization` header must not follow one to another host), rustls.
///
/// # Panics
///
/// Never in practice: the configuration is static.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Mandelbrot/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("static client configuration is valid")
}

/// The bridge network, as `whoami` describes it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct BridgeName {
    /// Display name, e.g. `WhatsApp`.
    #[serde(default, rename = "displayname")]
    pub display_name: String,
    /// Website of the network.
    #[serde(default)]
    pub network_url: String,
    /// `mxc://` icon.
    #[serde(default)]
    pub network_icon: String,
    /// Network identifier, e.g. `whatsapp`.
    #[serde(default)]
    pub network_id: String,
    /// Bridge software identifier.
    #[serde(default)]
    pub beeper_bridge_type: String,
}

/// A way to log in.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LoginFlow {
    /// The flow ID to pass to `login/start`.
    pub id: String,
    /// Name to show.
    #[serde(default)]
    pub name: LocalizedText,
    /// Longer description.
    #[serde(default)]
    pub description: LocalizedText,
    /// Client capabilities the flow needs; skip flows that need any we lack.
    #[serde(default)]
    pub required_client_capabilities: Vec<String>,
}

impl LoginFlow {
    /// Whether this client can complete the flow: it advertises no extra
    /// capabilities, so only flows that need none qualify.
    pub fn is_supported(&self) -> bool {
        self.required_client_capabilities.is_empty()
    }
}

/// One login of the user on the bridge.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct WhoamiLogin {
    /// The login ID, for `logout` and re-login.
    pub id: String,
    /// Name to show.
    #[serde(default)]
    pub name: String,
    /// Current state.
    pub state: BridgeState,
    /// The remote account.
    #[serde(default)]
    pub profile: crate::state::RemoteProfile,
    /// The Matrix space holding this login's chats.
    #[serde(default)]
    pub space_room: Option<OwnedRoomId>,
}

/// `GET /v3/whoami`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Whoami {
    /// The network.
    pub network: BridgeName,
    /// Available login flows.
    #[serde(default)]
    pub login_flows: Vec<LoginFlow>,
    /// The homeserver domain the bridge serves.
    #[serde(default)]
    pub homeserver: String,
    /// The bridge bot.
    pub bridge_bot: OwnedUserId,
    /// Prefix for bot commands outside the management room (`!wa`).
    #[serde(default)]
    pub command_prefix: String,
    /// The user's management room with the bot.
    #[serde(default)]
    pub management_room: Option<OwnedRoomId>,
    /// The user's logins.
    #[serde(default)]
    pub logins: Vec<WhoamiLogin>,
}

open_string_enum! {
    /// The type of a login step.
    pub enum LoginStepType {
        /// Fill in a form.
        UserInput => "user_input",
        /// Sign in on a website and extract cookies.
        Cookies => "cookies",
        /// Show something (QR, emoji, code) and wait.
        DisplayAndWait => "display_and_wait",
        /// Proxied HTTP requests (needs a client capability).
        ClientHttp => "client_http",
        /// WebAuthn (needs a client capability).
        WebAuthn => "webauthn",
        /// Done.
        Complete => "complete",
    }
}

open_string_enum! {
    /// What a `display_and_wait` step shows.
    pub enum DisplayType {
        /// A QR code of `data`.
        Qr => "qr",
        /// An emoji.
        Emoji => "emoji",
        /// A text code.
        Code => "code",
        /// Nothing; just wait.
        Nothing => "nothing",
    }
}

/// Parameters of a `display_and_wait` step.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DisplayAndWait {
    /// What to show.
    #[serde(rename = "type")]
    pub kind: DisplayType,
    /// The QR payload, emoji or code.
    #[serde(default)]
    pub data: Option<String>,
    /// An image of it, preferred over rendering `data` when present.
    #[serde(default)]
    pub image_url: Option<String>,
    /// Whether the user can go back.
    #[serde(default)]
    pub can_cancel: bool,
}

impl DisplayAndWait {
    /// The bytes of `image_url` when it is an inline `data:` URI with
    /// base64 content, such as a QR code the bridge rendered itself.
    ///
    /// Other URLs give `None`: the dialog doesn't fetch images from where a
    /// bridge points it.
    pub fn image_bytes(&self) -> Option<Vec<u8>> {
        let rest = self.image_url.as_deref()?.strip_prefix("data:")?;
        let (meta, data) = rest.split_once(',')?;
        if !meta
            .split(';')
            .any(|part| part.eq_ignore_ascii_case("base64"))
        {
            return None;
        }
        decode_base64(data)
    }
}

/// Standard base64, padded or not, as Go's `[]byte` and data URIs use.
fn decode_base64(data: &str) -> Option<Vec<u8>> {
    let bytes = ruma::serde::Base64::<ruma::serde::base64::Standard>::parse(data.trim())
        .ok()?
        .into_inner();
    (!bytes.is_empty()).then_some(bytes)
}

open_string_enum! {
    /// Input hint of a form field.
    pub enum InputFieldType {
        /// Username.
        Username => "username",
        /// Password.
        Password => "password",
        /// Phone number.
        PhoneNumber => "phone_number",
        /// Email.
        Email => "email",
        /// Two-factor code.
        TwoFactorCode => "2fa_code",
        /// Token.
        Token => "token",
        /// URL.
        Url => "url",
        /// Domain.
        Domain => "domain",
        /// One of `options`.
        Select => "select",
        /// Captcha answer.
        CaptchaCode => "captcha_code",
    }
}

/// An option of a select field. v3 sends bare strings.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct InputOption {
    /// Submitted value.
    pub value: String,
    /// Shown label.
    pub label: LocalizedText,
}

impl<'de> Deserialize<'de> for InputOption {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Plain(String),
            Full { value: String, label: LocalizedText },
        }
        Ok(match Wire::deserialize(d)? {
            Wire::Plain(value) => Self {
                label: LocalizedText::plain(value.clone()),
                value,
            },
            Wire::Full { value, label } => Self { value, label },
        })
    }
}

/// A form field of a `user_input` step.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct InputField {
    /// Input hint.
    #[serde(rename = "type")]
    pub kind: InputFieldType,
    /// Key in the submitted map.
    pub id: String,
    /// Label.
    #[serde(default)]
    pub name: LocalizedText,
    /// Help text.
    #[serde(default)]
    pub description: LocalizedText,
    /// Pre-filled value.
    #[serde(default)]
    pub default_value: Option<String>,
    /// Placeholder.
    #[serde(default)]
    pub placeholder: Option<LocalizedText>,
    /// Domain for password-manager autofill.
    #[serde(default)]
    pub autofill_domain: Option<String>,
    /// Whether the field can be left empty.
    #[serde(default)]
    pub optional: bool,
    /// Regex the value must match.
    #[serde(default)]
    pub pattern: Option<String>,
    /// Minimum length.
    #[serde(default)]
    pub min_length: Option<u32>,
    /// Maximum length.
    #[serde(default)]
    pub max_length: Option<u32>,
    /// Options of a select field.
    #[serde(default)]
    pub options: Vec<InputOption>,
}

/// An attachment shown with a `user_input` step (e.g. a captcha image).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct InputAttachment {
    /// Matrix msgtype (`m.image`, …).
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    /// File name.
    #[serde(default)]
    pub filename: Option<String>,
    /// Everything else (content, info); shape depends on the type.
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

impl InputAttachment {
    /// The image to show, if this is an `m.image` attachment with inline
    /// `content` (base64, as mautrix-go encodes `[]byte`).
    pub fn image_bytes(&self) -> Option<Vec<u8>> {
        if self.kind.as_deref() != Some("m.image") {
            return None;
        }
        decode_base64(self.other.get("content")?.as_str()?)
    }
}

/// Parameters of a `user_input` step.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct UserInput {
    /// The fields.
    #[serde(default)]
    pub fields: Vec<InputField>,
    /// Attachments to show.
    #[serde(default)]
    pub attachments: Option<Vec<InputAttachment>>,
    /// Whether the user can go back.
    #[serde(default)]
    pub can_cancel: bool,
}

open_string_enum! {
    /// Where a cookie-login field's value comes from.
    pub enum CookieSourceType {
        /// A cookie.
        Cookie => "cookie",
        /// A local-storage key.
        LocalStorage => "local_storage",
        /// A request header.
        RequestHeader => "request_header",
        /// A field of a request body.
        RequestBody => "request_body",
        /// A redirect target URL.
        RedirectUrl => "redirect_url",
        /// Something a client handles specially.
        Special => "special",
    }
}

/// One possible source of a cookie-login field.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CookieSource {
    /// Kind of source.
    #[serde(rename = "type")]
    pub kind: CookieSourceType,
    /// Cookie name, storage key, header name or body field.
    #[serde(default)]
    pub name: String,
    /// For request and redirect sources: which URLs to look at.
    #[serde(default)]
    pub request_url_regex: Option<String>,
    /// For cookies: the cookie's domain.
    #[serde(default)]
    pub cookie_domain: Option<String>,
}

/// A value the cookie login needs.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CookieField {
    /// Key in the submitted map.
    pub id: String,
    /// Whether the login fails without it.
    #[serde(default)]
    pub required: bool,
    /// Where it can come from; any one is enough.
    #[serde(default)]
    pub sources: Vec<CookieSource>,
    /// Regex the value must match.
    #[serde(default)]
    pub pattern: Option<String>,
}

/// A cookie to set before loading the sign-in page.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Cookie {
    /// Name.
    pub name: String,
    /// Value.
    pub value: String,
    /// Domain.
    #[serde(default)]
    pub domain: String,
    /// Path; `/` when empty.
    #[serde(default)]
    pub path: Option<String>,
    /// Whether to send it over https only, if the bridge said so; see
    /// [`Self::is_secure`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secure: Option<bool>,
    /// Whether to hide it from the page's scripts.
    #[serde(default)]
    pub http_only: bool,
}

impl Cookie {
    /// Whether to send the cookie over https only: yes, unless the bridge
    /// says otherwise.
    pub fn is_secure(&self) -> bool {
        self.secure.unwrap_or(true)
    }
}

open_string_enum! {
    /// What kind of user agent the sign-in page needs.
    pub enum UserAgentHint {
        /// A desktop browser.
        Desktop => "desktop",
        /// The web view's own, unchanged user agent.
        Native => "native",
    }
}

/// Parameters of a `cookies` step.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Cookies {
    /// Sign-in page to open.
    pub url: String,
    /// User agent the web view should use.
    #[serde(default)]
    pub user_agent: Option<String>,
    /// What kind of user agent the page needs; see
    /// [`Self::web_view_user_agent`].
    #[serde(default, deserialize_with = "null_as_default")]
    pub user_agent_hints: Vec<UserAgentHint>,
    /// Cookies to set before loading `url`.
    #[serde(default)]
    pub initial_cookies: Vec<Cookie>,
    /// The values to extract.
    #[serde(default)]
    pub fields: Vec<CookieField>,
    /// JavaScript to run in the main frame at the start of every document.
    #[serde(default)]
    pub init_js: Option<String>,
    /// JavaScript evaluating to a promise of `{field id: value}`.
    #[serde(default)]
    pub extract_js: Option<String>,
    /// Close the web view once the page URL matches this regex.
    #[serde(default)]
    pub wait_for_url_pattern: Option<String>,
    /// Load the page without showing it, and only run `extract_js`.
    #[serde(default)]
    pub hidden: bool,
    /// `extract_js` must run; fail the login if it can't.
    #[serde(default)]
    pub js_required: bool,
}

impl Cookies {
    /// The sign-in page to open, if it is an `https` web page.
    ///
    /// The web view must not open anything else for a bridge. The step's
    /// `extract_js` and its local-storage fields are read from the page that
    /// opens, and what they return goes to the bridge. With a `file:` URL
    /// that page is a file on the user's computer, so the bridge could read
    /// it; with plain `http` on a loopback host it is a service that only
    /// listens locally. `data:`, `javascript:` and the web view's own schemes
    /// are no sign-in pages either.
    pub fn sign_in_url(&self) -> Result<Url> {
        let url = Url::parse(self.url.trim())
            .map_err(|e| crate::Error::InvalidEndpoint(e.to_string()))?;
        if url.scheme() != "https" {
            return Err(crate::Error::InvalidEndpoint(format!(
                "the sign-in page must be https, not {}",
                url.scheme()
            )));
        }
        if url.host().is_none() {
            return Err(crate::Error::InvalidEndpoint(
                "the sign-in page has no host".to_owned(),
            ));
        }
        Ok(url)
    }

    /// The user agent to set on the web view, or `None` to leave its own.
    pub fn web_view_user_agent(&self) -> Option<&str> {
        if self.user_agent_hints.contains(&UserAgentHint::Native) {
            return None;
        }
        self.user_agent.as_deref().filter(|ua| !ua.is_empty())
    }

    /// The `extract_js` script, if there is one.
    pub fn extract_script(&self) -> Option<&str> {
        self.extract_js.as_deref().filter(|js| !js.is_empty())
    }

    /// The regex the page's URL must match for the login to finish. An
    /// invalid one is an error: the login could never finish at the right
    /// page.
    pub fn wait_for_url(&self) -> Result<Option<Regex>, regex::Error> {
        self.wait_for_url_pattern
            .as_deref()
            .map(Regex::new)
            .transpose()
    }

    /// The required fields that Mandelbrot has no way to get: none of their
    /// sources is supported (`special` needs a script), and there is no
    /// `extract_js` that could return them.
    pub fn fields_without_source(&self) -> Vec<&str> {
        if self.extract_script().is_some() {
            return Vec::new();
        }
        self.fields
            .iter()
            .filter(|field| {
                field.required
                    && !field
                        .sources
                        .iter()
                        .any(|source| source.kind.is_supported())
            })
            .map(|field| field.id.as_str())
            .collect()
    }
}

impl CookieSourceType {
    /// Whether Mandelbrot can read a value from this kind of source itself.
    fn is_supported(&self) -> bool {
        matches!(
            self,
            Self::Cookie
                | Self::LocalStorage
                | Self::RequestHeader
                | Self::RequestBody
                | Self::RedirectUrl
        )
    }
}

/// A regex from the bridge.
enum Pattern {
    /// The bridge gave none.
    Any,
    /// The bridge's regex.
    Regex(Regex),
    /// What the bridge gave is not a regex. It matches nothing: matching
    /// everything would send the bridge values it did not ask for.
    Invalid,
}

impl Pattern {
    fn new(pattern: Option<&str>) -> Self {
        match pattern.map(Regex::new) {
            None => Self::Any,
            Some(Ok(regex)) => Self::Regex(regex),
            Some(Err(_)) => Self::Invalid,
        }
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Regex(regex) => regex.is_match(text),
            Self::Invalid => false,
        }
    }
}

/// A field of a cookie login, with its regexes compiled.
struct CollectedField {
    id: String,
    required: bool,
    pattern: Pattern,
    /// The sources, each with the URLs it applies to.
    sources: Vec<(CookieSource, Pattern)>,
}

/// Collects the values of one cookie login, whatever source they come from.
///
/// Has no `Debug`, as it holds the user's credentials.
pub struct CookieCollector {
    fields: Vec<CollectedField>,
    found: BTreeMap<String, String>,
}

impl CookieCollector {
    /// A collector for the fields of `params`, with nothing found yet.
    pub fn new(params: &Cookies) -> Self {
        let fields = params
            .fields
            .iter()
            .map(|field| CollectedField {
                id: field.id.clone(),
                required: field.required,
                pattern: Pattern::new(field.pattern.as_deref()),
                sources: field
                    .sources
                    .iter()
                    .map(|source| {
                        let urls = Pattern::new(source.request_url_regex.as_deref());
                        (source.clone(), urls)
                    })
                    .collect(),
            })
            .collect();
        Self {
            fields,
            found: BTreeMap::new(),
        }
    }

    /// The IDs of the fields with an invalid `pattern` or
    /// `request_url_regex`, which match nothing.
    pub fn invalid_patterns(&self) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|field| {
                std::iter::once(&field.pattern)
                    .chain(field.sources.iter().map(|(_, urls)| urls))
                    .any(|pattern| matches!(pattern, Pattern::Invalid))
            })
            .map(|field| field.id.as_str())
            .collect()
    }

    /// Store `value` for the field `id` if it is acceptable: not empty, and
    /// matching the field's pattern. Returns whether it was; a rejected value
    /// changes nothing.
    ///
    /// An `id` the bridge did not list has no pattern to match. Only
    /// `extract_js`, the bridge's own script, returns such values.
    pub fn accept(&mut self, id: &str, value: &str) -> bool {
        let accepted = !value.is_empty()
            && self
                .fields
                .iter()
                .filter(|field| field.id == id)
                .all(|field| field.pattern.matches(value));
        if accepted {
            self.found.insert(id.to_owned(), value.to_owned());
        }
        accepted
    }

    /// Store the acceptable values of what `extract_js` returned, a JSON object
    /// of `{field id: value}`. Returns `false` if `json` is no such object.
    pub fn accept_script_result(&mut self, json: &str) -> bool {
        let Ok(values) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(json) else {
            return false;
        };
        for (id, value) in values {
            match value {
                serde_json::Value::Null => {}
                serde_json::Value::String(value) => {
                    self.accept(&id, &value);
                }
                other => {
                    self.accept(&id, &other.to_string());
                }
            }
        }
        true
    }

    /// The field ID and source of every `request_header` and `redirect_url`
    /// source that applies to a request to `url`.
    pub fn request_sources(&self, url: &str) -> Vec<(String, CookieSource)> {
        self.fields
            .iter()
            .flat_map(|field| field.sources.iter().map(move |source| (field, source)))
            .filter(|(_, (source, urls))| {
                matches!(
                    source.kind,
                    CookieSourceType::RequestHeader | CookieSourceType::RedirectUrl
                ) && urls.matches(url)
            })
            .map(|(field, (source, _))| (field.id.clone(), source.clone()))
            .collect()
    }

    /// Store the acceptable values that the `request_body` sources for `url`
    /// find in a request body of this content type. Returns whether any was.
    ///
    /// A source's `name` is a field of the parsed body: JSON, URL-encoded or
    /// multipart. A body that is malformed, too large or of another type has
    /// none.
    pub fn accept_request_body(&mut self, url: &str, content_type: &str, body: &[u8]) -> bool {
        let wanted: Vec<(String, String)> = self
            .fields
            .iter()
            .flat_map(|field| field.sources.iter().map(move |source| (field, source)))
            .filter(|(_, (source, urls))| {
                source.kind == CookieSourceType::RequestBody && urls.matches(url)
            })
            .map(|(field, (source, _))| (field.id.clone(), source.name.clone()))
            .collect();
        // Don't parse the body of a request that no source asks about.
        if wanted.is_empty() {
            return false;
        }
        let Some(body) = request_body::fields(content_type, body) else {
            return false;
        };
        let mut accepted = false;
        for (id, name) in wanted {
            if let Some(value) = body.get(&name) {
                accepted |= self.accept(&id, value);
            }
        }
        accepted
    }

    /// Whether every required field was found.
    pub fn has_required(&self) -> bool {
        self.fields
            .iter()
            .filter(|field| field.required)
            .all(|field| self.found.contains_key(&field.id))
    }

    /// The values found so far, by field ID.
    pub fn found(&self) -> &BTreeMap<String, String> {
        &self.found
    }
}

/// Parameters of the final step.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Complete {
    /// The new (or refreshed) login.
    #[serde(default)]
    pub user_login_id: Option<String>,
}

/// A login step returned by `login/start` or `login/step`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LoginStep {
    /// The login process, for the next calls.
    pub login_id: String,
    /// Step type; also the `{stepType}` path segment when submitting.
    #[serde(rename = "type")]
    pub kind: LoginStepType,
    /// Step ID; the `{stepID}` path segment when submitting.
    pub step_id: String,
    /// Transaction ID for safe retries of the submission.
    #[serde(default)]
    pub txn_id: Option<String>,
    /// What to tell the user.
    #[serde(default)]
    pub instructions: LocalizedText,
    /// Set for `display_and_wait`.
    #[serde(default)]
    pub display_and_wait: Option<DisplayAndWait>,
    /// Set for `user_input`.
    #[serde(default)]
    pub user_input: Option<UserInput>,
    /// Set for `cookies`.
    #[serde(default)]
    pub cookies: Option<Cookies>,
    /// Set for `complete`.
    #[serde(default)]
    pub complete: Option<Complete>,
}

impl LoginStep {
    /// Whether the user can go back from this step.
    pub fn can_cancel(&self) -> bool {
        self.display_and_wait.as_ref().is_some_and(|p| p.can_cancel)
            || self.user_input.as_ref().is_some_and(|p| p.can_cancel)
    }
}

/// A contact on the remote network.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Contact {
    /// Remote user ID.
    pub id: String,
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
    /// `mxc://` avatar.
    #[serde(default)]
    pub avatar_url: Option<String>,
    /// Phone numbers, usernames, … (`tel:+1…`, `username:…`).
    #[serde(default)]
    pub identifiers: Vec<String>,
    /// The ghost user on Matrix.
    #[serde(default)]
    pub mxid: Option<OwnedUserId>,
    /// The existing DM room, if any.
    #[serde(default, rename = "dm_room_mxid")]
    pub dm_room_id: Option<OwnedRoomId>,
}

/// Parameters of `create_group`.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct CreateGroup {
    /// Participants: remote user IDs or ghost MXIDs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<String>,
    /// Group name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<NameContent>,
    /// Group topic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<TopicContent>,
    /// Username for networks with public group handles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Group avatar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<AvatarContent>,
    /// Disappearing messages for the new group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disappear: Option<DisappearingTimer>,
}

/// `{"url": "mxc://…"}`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct AvatarContent {
    /// The `mxc://` URI of the image.
    pub url: String,
}

/// A disappearing messages setting (`com.beeper.disappearing_timer`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DisappearingTimer {
    /// `after_read` or `after_send`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The timer, in milliseconds.
    pub timer: u64,
}

/// `{"name": …}`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct NameContent {
    /// The name.
    pub name: String,
}

/// `{"topic": …}`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TopicContent {
    /// The topic.
    pub topic: String,
}

/// Result of `create_group`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CreatedGroup {
    /// Remote group ID.
    pub id: String,
    /// The new room.
    #[serde(default)]
    pub mxid: Option<OwnedRoomId>,
    /// Participants who couldn't be added, by remote ID.
    #[serde(default)]
    pub failed_participants: BTreeMap<String, serde_json::Value>,
}

/// What a bridge's provisioning API supports (`GET /v3/capabilities`, mautrix
/// `bridgev2.ProvisioningCapabilities`).
///
/// Unknown fields are ignored and missing ones default to "not supported", so
/// newer and older bridges both parse.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Capabilities {
    /// How users can be found on the network.
    #[serde(deserialize_with = "null_as_default")]
    pub resolve_identifier: ResolveIdentifierCapabilities,
    /// The kinds of groups that can be created, by type ID.
    #[serde(deserialize_with = "null_as_default")]
    pub group_creation: BTreeMap<String, GroupTypeCapabilities>,
    /// Whether sticker packs can be imported.
    pub image_pack_import: bool,
    /// Whether the user's network profile can be changed.
    pub profile_update: bool,
}

/// How users can be found on the network.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ResolveIdentifierCapabilities {
    /// DMs can be created after resolving an identifier.
    pub create_dm: bool,
    /// Users can be looked up by phone number.
    pub lookup_phone: bool,
    /// Users can be looked up by email address.
    pub lookup_email: bool,
    /// Users can be looked up by network-specific username.
    pub lookup_username: bool,
    /// Any phone number can be contacted without looking it up first.
    pub any_phone: bool,
    /// The contact list can be retrieved.
    pub contact_list: bool,
    /// Users can be searched by name.
    pub search: bool,
}

impl ResolveIdentifierCapabilities {
    /// Whether the bridge said anything about looking users up. Bridges that
    /// don't fill in their capabilities report everything as unsupported
    /// even when resolving identifiers works.
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// One kind of group (`bridgev2.GroupTypeCapabilities`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GroupTypeCapabilities {
    /// A human-readable name of the type, like "Group" or "Channel".
    pub type_description: String,
    /// The group name.
    pub name: GroupFieldCapability,
    /// A public username or handle.
    pub username: GroupFieldCapability,
    /// The group avatar.
    pub avatar: GroupFieldCapability,
    /// The group topic or description.
    pub topic: GroupFieldCapability,
    /// Disappearing messages.
    pub disappear: GroupFieldCapability,
    /// The other members; lengths count members besides the creator.
    pub participants: GroupFieldCapability,
    /// A parent group or community.
    pub parent: GroupFieldCapability,
}

impl GroupTypeCapabilities {
    /// The type's description as a title: bridges describe types as phrases
    /// like "a normal group", which reads as "Normal Group". Empty when the
    /// bridge gave none.
    pub fn title(&self) -> String {
        let text = self.type_description.trim();
        let lower = text.to_lowercase();
        let text = ["a ", "an ", "the "]
            .iter()
            .find(|article| lower.starts_with(**article))
            .map_or(text, |article| text[article.len()..].trim_start());
        text.split_whitespace()
            .map(|word| {
                let mut chars = word.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// One field of a group creation request (`bridgev2.GroupFieldCapability`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GroupFieldCapability {
    /// The field can be set when creating the group.
    pub allowed: bool,
    /// The field must be set.
    pub required: bool,
    /// Minimum length (or number of participants), 0 for none.
    pub min_length: usize,
    /// Maximum length (or number of participants), 0 for no limit.
    pub max_length: usize,
    /// For `disappear`: the allowed settings.
    #[serde(rename = "settings")]
    pub disappear_settings: Option<DisappearingTimerCapability>,
}

/// The disappearing message settings a group can use.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DisappearingTimerCapability {
    /// `after_read`, `after_send`, …
    #[serde(deserialize_with = "null_as_default")]
    pub types: Vec<String>,
    /// The allowed timers in milliseconds; empty for any.
    #[serde(deserialize_with = "null_as_default")]
    pub timers: Vec<u64>,
    /// Whether "off" is sent by leaving the timer out.
    pub omit_empty_timer: bool,
}

/// Deserialize `null` like a missing field. Go marshals empty maps and slices
/// as `null`.
fn null_as_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// What a manual backfill request did (see [`ProvisioningClient::backfill`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backfill {
    /// The bridge fetched a batch of older messages into the room.
    Fetched,
    /// The network has no older messages for this room.
    NoMoreHistory,
    /// The bridge can't backfill this room on request: the homeserver can't
    /// batch-send history (only Beeper's can), manual backfill is off, or the
    /// room isn't one of its portals.
    Unsupported,
}

/// Well-known bridgev2 error codes.
pub mod errcode {
    /// The user has the maximum number of logins.
    pub const TOO_MANY_LOGINS: &str = "FI.MAU.BRIDGE.TOO_MANY_LOGINS";
    /// The bridge restarted during the login; start again.
    pub const LOGIN_LOST: &str = "FI.MAU.BRIDGE.LOGIN_LOST";
    /// The login already finished.
    pub const LOGIN_ALREADY_FINISHED: &str = "FI.MAU.BRIDGE.LOGIN_ALREADY_FINISHED";
    /// A manual backfill didn't finish within the bridge's 25 seconds; it
    /// may still be running.
    pub const BACKFILL_TIMEOUT: &str = "FI.MAU.BRIDGE_BACKFILL_TIMEOUT";
}

/// How requests to a bridge authenticate.
#[derive(Clone)]
enum Auth {
    /// A Matrix OpenID token, verified by the bridge over federation. Used
    /// for every bridge the user points Mandelbrot at.
    OpenId(String),
    /// The account's access token, sent only to the host of the account's
    /// own homeserver: Beeper's bridge proxy, or a bridge reverse-proxied on
    /// the homeserver's host.
    AccessToken(String),
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OpenId(_) => "OpenId(<redacted>)",
            Self::AccessToken(_) => "AccessToken(<redacted>)",
        })
    }
}

/// A client for one bridge's provisioning API, acting as one user.
#[derive(Clone, Debug)]
pub struct ProvisioningClient {
    http: reqwest::Client,
    base: Url,
    user_id: OwnedUserId,
    auth: Auth,
}

impl ProvisioningClient {
    /// A client for the bridge at `endpoint`, which may be the bridge's base
    /// URL or already end in `/_matrix/provision`.
    ///
    /// Use [`http_client`] for `http` (redirects must be off).
    pub fn new(
        http: reqwest::Client,
        endpoint: &str,
        user_id: &UserId,
        openid_token: impl Into<String>,
    ) -> Result<Self> {
        let mut base = endpoint::validate(endpoint)?;
        if !base.path().ends_with("/_matrix/provision") {
            base = endpoint::join(&base, &["_matrix", "provision"]);
        }
        Ok(Self {
            http,
            base,
            user_id: user_id.to_owned(),
            auth: Auth::OpenId(openid_token.into()),
        })
    }

    /// A client for a Beeper-hosted bridge, reached through the account's
    /// own Beeper homeserver at
    /// `{homeserver}/_matrix/client/unstable/com.beeper.bridge/{bridge}`
    /// (the route Beeper's own clients use).
    ///
    /// The access token is only ever sent to `homeserver`, and only when it
    /// is a Beeper homeserver.
    pub fn beeper(
        http: reqwest::Client,
        homeserver: &Url,
        bridge: &str,
        user_id: &UserId,
        access_token: impl Into<String>,
    ) -> Result<Self> {
        let homeserver = endpoint::validate(homeserver.as_str())?;
        let is_beeper = homeserver
            .host_str()
            .is_some_and(|host| host == "beeper.com" || host.ends_with(".beeper.com"));
        if !is_beeper || homeserver.scheme() != "https" {
            return Err(crate::Error::InvalidEndpoint(
                "not a Beeper homeserver".to_owned(),
            ));
        }
        let base = endpoint::join(
            &homeserver,
            &[
                "_matrix",
                "client",
                "unstable",
                "com.beeper.bridge",
                bridge,
                "_matrix",
                "provision",
            ],
        );
        Ok(Self {
            http,
            base,
            user_id: user_id.to_owned(),
            auth: Auth::AccessToken(access_token.into()),
        })
    }

    /// A client for a bridge served under the user's homeserver's own
    /// origin (same scheme, host and port, as behind the homeserver's
    /// reverse proxy), authenticating with the access token, which that
    /// origin already receives. The bridge checks it with the homeserver
    /// (`provisioning.allow_matrix_auth`).
    ///
    /// Fails unless `endpoint` has `homeserver`'s exact origin: another
    /// service on the same host but another port never gets the token.
    pub fn same_origin(
        http: reqwest::Client,
        endpoint: &str,
        homeserver: &Url,
        user_id: &UserId,
        access_token: impl Into<String>,
    ) -> Result<Self> {
        if !Self::is_same_origin(endpoint, homeserver) {
            return Err(crate::Error::InvalidEndpoint(
                "the bridge is not at the homeserver's address".to_owned(),
            ));
        }
        Self::with_access_token(http, endpoint, user_id, access_token)
    }

    /// A client for a bridge the user chose to trust with their access
    /// token, for when the bridge can't check OpenID tokens (a homeserver
    /// that isn't reachable over federation, like a LAN-only one).
    ///
    /// Only call this after the user agreed for this bridge: the bridge
    /// receives a token with full access to the account.
    pub fn with_access_token(
        http: reqwest::Client,
        endpoint: &str,
        user_id: &UserId,
        access_token: impl Into<String>,
    ) -> Result<Self> {
        let mut client = Self::new(http, endpoint, user_id, "")?;
        client.auth = Auth::AccessToken(access_token.into());
        Ok(client)
    }

    /// Whether `endpoint` has `homeserver`'s origin: the same scheme, host
    /// and port.
    pub fn is_same_origin(endpoint: &str, homeserver: &Url) -> bool {
        endpoint::validate(endpoint).is_ok_and(|url| url.origin() == homeserver.origin())
    }

    /// The resolved `…/_matrix/provision` base URL.
    pub fn base_url(&self) -> &Url {
        &self.base
    }

    fn request(&self, method: Method, path: &[&str]) -> RequestBuilder {
        let mut segments = vec!["v3"];
        segments.extend_from_slice(path);
        let url = endpoint::join(&self.base, &segments);
        self.http
            .request(method, url)
            .query(&[("user_id", self.user_id.as_str())])
            .bearer_auth(match &self.auth {
                Auth::OpenId(token) => format!("openid:{token}"),
                Auth::AccessToken(token) => token.clone(),
            })
            .timeout(REQUEST_TIMEOUT)
    }

    async fn send<T: DeserializeOwned>(&self, req: RequestBuilder) -> Result<T> {
        decode(req.send().await?).await
    }

    /// The bridge, its login flows and the user's logins.
    pub async fn whoami(&self) -> Result<Whoami> {
        self.send(self.request(Method::GET, &["whoami"])).await
    }

    /// The login flows.
    pub async fn login_flows(&self) -> Result<Vec<LoginFlow>> {
        #[derive(Deserialize)]
        struct Resp {
            flows: Vec<LoginFlow>,
        }
        let resp: Resp = self
            .send(self.request(Method::GET, &["login", "flows"]))
            .await?;
        Ok(resp.flows)
    }

    /// Starts `flow_id`. With `relogin`, refreshes that existing login.
    pub async fn start_login(&self, flow_id: &str, relogin: Option<&str>) -> Result<LoginStep> {
        let mut req = self
            .request(Method::POST, &["login", "start", flow_id])
            .json(&serde_json::json!({}));
        if let Some(login) = relogin {
            req = req.query(&[("login_id", login)]);
        }
        self.send(req).await
    }

    /// Submits a `user_input` or `cookies` step with its field values.
    ///
    /// When the step has a `txn_id` and the request gets no response (the
    /// connection failed, dropped or timed out), it is sent once more with
    /// the same `txn_id`, so the bridge sees a retry instead of a second
    /// submission. Without a `txn_id` a resend isn't safe, so it isn't tried.
    pub async fn submit_step(
        &self,
        step: &LoginStep,
        values: &BTreeMap<String, String>,
    ) -> Result<LoginStep> {
        let req = self.step_request(step).json(values);
        let retry = step.txn_id.as_ref().and_then(|_| req.try_clone());
        match (self.send(req).await, retry) {
            (Err(Error::Http(e)), Some(retry)) if e.status().is_none() => self.send(retry).await,
            (result, _) => result,
        }
    }

    /// Waits on a `display_and_wait` step until the bridge moves on (the user
    /// scanned the code, or it timed out and sent a fresh one).
    pub async fn wait_step(&self, step: &LoginStep) -> Result<LoginStep> {
        let req = self
            .step_request(step)
            .json(&serde_json::json!({}))
            .timeout(LONG_POLL_TIMEOUT);
        self.send(req).await
    }

    fn step_request(&self, step: &LoginStep) -> RequestBuilder {
        let mut req = self.request(
            Method::POST,
            &[
                "login",
                "step",
                &step.login_id,
                &step.step_id,
                step.kind.as_str(),
            ],
        );
        if let Some(txn) = &step.txn_id {
            req = req.query(&[("txn_id", txn)]);
        }
        req
    }

    /// Goes back from a cancellable step.
    pub async fn cancel_step(&self, step: &LoginStep) -> Result<LoginStep> {
        let mut req = self.request(
            Method::POST,
            &["login", "step", &step.login_id, &step.step_id, "cancel"],
        );
        if let Some(txn) = &step.txn_id {
            req = req.query(&[("txn_id", txn)]);
        }
        self.send(req.json(&serde_json::json!({}))).await
    }

    /// Abandons a login process.
    pub async fn cancel_login(&self, login_id: &str) -> Result<()> {
        let _: serde_json::Value = self
            .send(
                self.request(Method::POST, &["login", "cancel", login_id])
                    .json(&serde_json::json!({})),
            )
            .await?;
        Ok(())
    }

    /// Logs out `login_id`.
    pub async fn logout(&self, login_id: &str) -> Result<()> {
        let _: serde_json::Value = self
            .send(
                self.request(Method::POST, &["logout", login_id])
                    .json(&serde_json::json!({})),
            )
            .await?;
        Ok(())
    }

    /// The user's login IDs.
    pub async fn logins(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Resp {
            login_ids: Vec<String>,
        }
        let resp: Resp = self.send(self.request(Method::GET, &["logins"])).await?;
        Ok(resp.login_ids)
    }

    /// The contact list of `login` (or the default login).
    pub async fn contacts(&self, login: Option<&str>) -> Result<Vec<Contact>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            contacts: Vec<Contact>,
        }
        let resp: Resp = self
            .send(with_login(self.request(Method::GET, &["contacts"]), login))
            .await?;
        Ok(resp.contacts)
    }

    /// Searches the network's users.
    pub async fn search_users(&self, query: &str, login: Option<&str>) -> Result<Vec<Contact>> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            results: Vec<Contact>,
        }
        let req = with_login(self.request(Method::POST, &["search_users"]), login)
            .json(&serde_json::json!({ "query": query }));
        let resp: Resp = self.send(req).await?;
        Ok(resp.results)
    }

    /// Looks up a phone number, username, … on the network.
    pub async fn resolve_identifier(
        &self,
        identifier: &str,
        login: Option<&str>,
    ) -> Result<Contact> {
        self.send(with_login(
            self.request(Method::GET, &["resolve_identifier", identifier]),
            login,
        ))
        .await
    }

    /// Resolves `identifier` and makes sure a DM room exists; the returned
    /// contact's `dm_room_id` is the room to open.
    pub async fn create_dm(&self, identifier: &str, login: Option<&str>) -> Result<Contact> {
        self.send(
            with_login(
                self.request(Method::POST, &["create_dm", identifier]),
                login,
            )
            .json(&serde_json::json!({})),
        )
        .await
    }

    /// Creates a group of `group_type` (see [`Self::capabilities`]).
    pub async fn create_group(
        &self,
        group_type: &str,
        params: &CreateGroup,
        login: Option<&str>,
    ) -> Result<CreatedGroup> {
        self.send(
            with_login(
                self.request(Method::POST, &["create_group", group_type]),
                login,
            )
            .json(params),
        )
        .await
    }

    /// Asks the bridge to fetch media it left on the network
    /// (`com.beeper.unresolved_media`). On success the bridge edits the
    /// message to carry the media.
    ///
    /// `event_id` is the placeholder message; `login` its receiver, if the
    /// room says.
    pub async fn resolve_media(
        &self,
        event_id: &EventId,
        media: &UnresolvedMedia,
        login: Option<&str>,
    ) -> Result<()> {
        let _: serde_json::Value = self
            .send(
                with_login(
                    self.request(Method::POST, &["resolve_media", event_id.as_str()]),
                    login,
                )
                .json(&serde_json::json!({ "com.beeper.unresolved_media": media })),
            )
            .await?;
        Ok(())
    }

    /// Uses one view of view-once media (`com.beeper.view_limited`). The
    /// bridge then lowers the count, or removes the message after the last
    /// view.
    pub async fn view_limited_media(
        &self,
        event_id: &EventId,
        limit: &ViewLimited,
        login: Option<&str>,
    ) -> Result<()> {
        let _: serde_json::Value = self
            .send(
                with_login(
                    self.request(Method::POST, &["view_limited_media", event_id.as_str()]),
                    login,
                )
                .json(&serde_json::json!({ "com.beeper.view_limited": limit })),
            )
            .await?;
        Ok(())
    }

    /// Asks the bridge to fetch one more batch of older messages from the
    /// network into `room_id` (`POST /v3/backfill/{roomID}`).
    ///
    /// Bridges only offer this where the homeserver can insert history
    /// (Beeper's); everywhere else the answer is [`Backfill::Unsupported`]
    /// rather than an error. A timeout ([`errcode::BACKFILL_TIMEOUT`]) and
    /// other failures are errors: trying again later may work.
    pub async fn backfill(&self, room_id: &RoomId) -> Result<Backfill> {
        let resp = self
            .request(Method::POST, &["backfill", room_id.as_str()])
            .json(&serde_json::json!({}))
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NO_CONTENT {
            return Ok(Backfill::NoMoreHistory);
        }
        match decode::<serde_json::Value>(resp).await {
            Ok(_) => Ok(Backfill::Fetched),
            Err(error) if backfill_unsupported(&error) => Ok(Backfill::Unsupported),
            Err(error) => Err(error),
        }
    }

    /// What the provisioning API supports: how users can be found, and the
    /// group types with their fields.
    pub async fn capabilities(&self) -> Result<Capabilities> {
        self.send(self.request(Method::GET, &["capabilities"]))
            .await
    }
}

/// Whether `error` says the bridge can't backfill on request at all, as
/// opposed to failing this time.
fn backfill_unsupported(error: &crate::Error) -> bool {
    match error.errcode() {
        // No batch sending, manual backfill off (`M_UNRECOGNIZED`), or not a
        // portal of this bridge (`M_NOT_FOUND`).
        Some(code) => code == "M_UNRECOGNIZED" || code == "M_NOT_FOUND",
        // A bridge too old for the endpoint, behind a proxy that answers
        // without a Matrix error body.
        None => matches!(error.status(), Some(404 | 405 | 501)),
    }
}

fn with_login(req: RequestBuilder, login: Option<&str>) -> RequestBuilder {
    match login {
        Some(login) => req.query(&[("login_id", login)]),
        None => req,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn group_type_title_drops_the_article() {
        let caps = |d: &str| GroupTypeCapabilities {
            type_description: d.to_owned(),
            ..Default::default()
        };
        assert_eq!(caps("a normal group").title(), "Normal Group");
        assert_eq!(
            caps("An announcement channel").title(),
            "Announcement Channel"
        );
        assert_eq!(caps("supergroup").title(), "Supergroup");
        assert_eq!(caps("").title(), "");
    }

    use serde_json::json;

    use super::*;
    use crate::request_body::MAX_REQUEST_BODY;

    #[test]
    fn webkit_url_regexes_are_compatible_and_bounded() {
        for pattern in [
            r"^https://signin\.example/api/",
            r"^https://signin\.example/api/.*$",
            r"^https://signin\.example/api/login\?$",
            r"^https://signin\.example/api/\.$",
        ] {
            assert!(webkit_url_regex_is_safe(pattern), "{pattern}");
        }

        for pattern in [
            r"^https://signin\.example/api/\z",
            r"^https://signin\.example/api/\w+$",
            r"^https://signin\.example/api/(a+)+$",
            r"^https://signin\.example/api/.*.*$",
            r"https://signin\.example/api/.*",
            r"(?i)^https://signin\.example/api/",
        ] {
            assert!(!webkit_url_regex_is_safe(pattern), "{pattern}");
        }

        assert!(!webkit_url_regex_is_safe(&format!("^{}", "a".repeat(256))));
    }

    #[test]
    fn parses_v3_user_input_step() {
        let step: LoginStep = serde_json::from_value(json!({
            "login_id": "abc",
            "type": "user_input",
            "step_id": "fi.mau.signal.phone",
            "txn_id": "t1",
            "instructions": "Enter your phone number",
            "user_input": {
                "fields": [
                    {"type": "phone_number", "id": "phone", "name": "Phone number", "pattern": "^\\+[0-9]+$"},
                    {"type": "select", "id": "method", "name": "Method", "options": ["sms", "call"]}
                ]
            }
        }))
        .unwrap();
        assert_eq!(step.kind, LoginStepType::UserInput);
        let fields = &step.user_input.as_ref().unwrap().fields;
        assert_eq!(fields[0].kind, InputFieldType::PhoneNumber);
        assert_eq!(fields[1].options[1].value, "call");
        assert_eq!(fields[1].options[1].label.text, "call");
        assert!(!step.can_cancel());
    }

    #[test]
    fn parses_v4_qr_step() {
        let step: LoginStep = serde_json::from_value(json!({
            "login_id": "abc",
            "type": "display_and_wait",
            "step_id": "fi.mau.whatsapp.qr",
            "instructions": {"key": "wa.qr", "text": "Scan with WhatsApp"},
            "display_and_wait": {"type": "qr", "data": "2@abc,def", "can_cancel": true}
        }))
        .unwrap();
        let params = step.display_and_wait.as_ref().unwrap();
        assert_eq!(params.kind, DisplayType::Qr);
        assert_eq!(step.instructions.key.as_deref(), Some("wa.qr"));
        assert!(step.can_cancel());
    }

    #[test]
    fn parses_cookie_step() {
        let step: LoginStep = serde_json::from_value(json!({
            "login_id": "abc",
            "type": "cookies",
            "step_id": "fi.mau.meta.cookies",
            "instructions": "Log in to Instagram",
            "cookies": {
                "url": "https://www.instagram.com/accounts/login/",
                "user_agent": "Mozilla/5.0",
                "fields": [
                    {"id": "sessionid", "required": true, "sources": [
                        {"type": "cookie", "name": "sessionid", "cookie_domain": "instagram.com"}
                    ]},
                    {"id": "csrftoken", "required": true, "sources": [
                        {"type": "cookie", "name": "csrftoken", "cookie_domain": "instagram.com"},
                        {"type": "request_header", "name": "X-CSRFToken", "request_url_regex": "^https://www\\.instagram\\.com/"}
                    ]}
                ],
                "wait_for_url_pattern": "^https://www\\.instagram\\.com/(?:$|direct)"
            }
        }))
        .unwrap();
        let cookies = step.cookies.unwrap();
        assert_eq!(cookies.fields.len(), 2);
        assert_eq!(
            cookies.fields[1].sources[1].kind,
            CookieSourceType::RequestHeader
        );
    }

    /// A collector for this `cookies` step.
    fn collector(params: serde_json::Value) -> CookieCollector {
        CookieCollector::new(&serde_json::from_value::<Cookies>(params).unwrap())
    }

    #[test]
    fn parses_hidden_cookie_step() {
        let cookies: Cookies = serde_json::from_value(json!({
            "url": "https://example.org/start",
            "user_agent": "Example/1.0",
            "user_agent_hints": ["desktop", "tablet"],
            "initial_cookies": [
                {"name": "a", "value": "1", "domain": "example.org", "secure": false, "http_only": true},
                {"name": "b", "value": "2", "domain": "example.org", "secure": true},
                {"name": "c", "value": "3", "domain": "example.org", "path": "/x"}
            ],
            "fields": [{"id": "answer", "required": true, "sources": [
                {"type": "special", "name": "example.answer"}
            ]}],
            "extract_js": "Promise.resolve({answer: 'x'})",
            "hidden": true,
            "js_required": true
        }))
        .unwrap();
        assert!(cookies.hidden && cookies.js_required);
        assert_eq!(cookies.fields[0].sources[0].kind, CookieSourceType::Special);
        assert_eq!(
            cookies.user_agent_hints,
            [
                UserAgentHint::Desktop,
                UserAgentHint::Other("tablet".to_owned())
            ]
        );
        assert_eq!(cookies.web_view_user_agent(), Some("Example/1.0"));

        let [a, b, c] = cookies.initial_cookies.as_slice() else {
            panic!("three cookies");
        };
        // Absent and false differ: a cookie is secure unless the bridge says no.
        assert_eq!(
            (a.secure, a.is_secure(), a.http_only),
            (Some(false), false, true)
        );
        assert_eq!(
            (b.secure, b.is_secure(), b.http_only),
            (Some(true), true, false)
        );
        assert_eq!((c.secure, c.is_secure(), c.http_only), (None, true, false));
    }

    #[test]
    fn parses_cookie_step_with_init_js() {
        let mut cookies: Cookies = serde_json::from_value(json!({
            "url": "https://example.org/login",
            "user_agent": "Example/1.0",
            "user_agent_hints": ["native"],
            "init_js": "window.example = 1"
        }))
        .unwrap();
        assert_eq!(cookies.init_js.as_deref(), Some("window.example = 1"));
        // `native` wins over `user_agent`.
        assert_eq!(cookies.web_view_user_agent(), None);

        cookies.user_agent_hints.clear();
        cookies.user_agent = Some(String::new());
        assert_eq!(cookies.web_view_user_agent(), None);
    }

    #[test]
    fn parses_old_cookie_step() {
        let cookies: Cookies = serde_json::from_value(json!({
            "url": "https://example.org/login",
            "user_agent": "Example/1.0",
            "initial_cookies": [{"name": "a", "value": "1", "domain": "example.org"}],
            "fields": [{"id": "sid", "required": true, "sources": [{"type": "cookie", "name": "sid"}]}]
        }))
        .unwrap();
        assert_eq!(cookies.init_js, None);
        assert_eq!(cookies.user_agent_hints, []);
        assert!(!cookies.hidden && !cookies.js_required);
        assert_eq!(cookies.web_view_user_agent(), Some("Example/1.0"));

        // Go sends an empty list as `null`.
        let cookies: Cookies = serde_json::from_value(
            json!({"url": "https://example.org/", "user_agent_hints": null}),
        )
        .unwrap();
        assert_eq!(cookies.user_agent_hints, []);
    }

    #[test]
    fn cookie_values_must_match_their_pattern() {
        let mut collector = collector(json!({
            "url": "https://example.org/",
            "fields": [
                {"id": "digits", "required": true, "pattern": "^[0-9]+$"},
                {"id": "any", "required": true},
                {"id": "broken", "required": false, "pattern": "("}
            ]
        }));
        assert!(!collector.accept("digits", "abc"));
        assert!(!collector.found().contains_key("digits"));
        assert!(collector.accept("digits", "123"));
        // A rejected value doesn't replace an accepted one.
        assert!(!collector.accept("digits", "abc"));
        assert_eq!(collector.found()["digits"], "123");
        assert!(collector.accept("digits", "456"));
        assert_eq!(collector.found()["digits"], "456");

        assert!(!collector.accept("any", ""));
        assert!(collector.accept("any", "anything"));

        // An invalid pattern matches nothing, not everything.
        assert!(!collector.accept("broken", "("));
        assert!(!collector.found().contains_key("broken"));
        assert_eq!(collector.invalid_patterns(), ["broken"]);

        // What `extract_js` returns beyond the listed fields has no pattern.
        assert!(collector.accept("extra", "x"));
    }

    #[test]
    fn cookie_script_results_must_match_their_pattern() {
        let mut collector = collector(json!({
            "url": "https://example.org/",
            "fields": [
                {"id": "digits", "required": true, "pattern": "^[0-9]+$"},
                {"id": "text", "required": true, "pattern": "^x"}
            ]
        }));
        assert!(collector.accept_script_result(r#"{"digits": 12, "text": "y", "none": null}"#));
        assert_eq!(collector.found().len(), 1);
        assert_eq!(collector.found()["digits"], "12");
        assert!(!collector.has_required());

        assert!(!collector.accept_script_result("null"));
        assert!(!collector.accept_script_result(r#"["x"]"#));
        assert!(collector.accept_script_result(r#"{"text": "x"}"#));
        assert!(collector.has_required());
    }

    #[test]
    fn cookie_request_sources_match_their_url() {
        let ids = |collector: &CookieCollector, url: &str| -> Vec<String> {
            collector
                .request_sources(url)
                .into_iter()
                .map(|(id, _)| id)
                .collect()
        };
        let collector = collector(json!({
            "url": "https://example.org/",
            "fields": [
                {"id": "absent", "sources": [{"type": "request_header", "name": "X-A"}]},
                {"id": "valid", "sources": [
                    {"type": "redirect_url", "request_url_regex": "^https://example\\.org/done"}
                ]},
                {"id": "invalid", "sources": [
                    {"type": "request_header", "name": "X-B", "request_url_regex": "["}
                ]},
                {"id": "other", "sources": [
                    {"type": "cookie", "name": "sid"}, {"type": "request_body", "name": "b"}
                ]}
            ]
        }));
        assert_eq!(
            ids(&collector, "https://example.org/done?x"),
            ["absent", "valid"]
        );
        assert_eq!(ids(&collector, "https://example.org/other"), ["absent"]);
        assert_eq!(collector.invalid_patterns(), ["invalid"]);
    }

    /// A collector with `request_body` sources for the body tests.
    fn body_collector() -> CookieCollector {
        collector(json!({
            "url": "https://example.org/",
            "fields": [
                {"id": "token", "required": true, "pattern": "^xox", "sources": [
                    {"type": "request_body", "name": "tok",
                     "request_url_regex": "^https://example\\.org/api/"}
                ]},
                {"id": "num", "sources": [{"type": "request_body", "name": "n"}]},
                {"id": "header", "sources": [{"type": "request_header", "name": "h"}]}
            ]
        }))
    }

    const API: &str = "https://example.org/api/boot";
    const MULTIPART: &str = "multipart/form-data; boundary=XyZ";

    /// A `multipart/form-data` body with the boundary `XyZ`.
    fn multipart(parts: &[(&str, &str)]) -> Vec<u8> {
        use std::fmt::Write;

        let mut body = String::new();
        for (disposition, value) in parts {
            let _ = write!(
                body,
                "--XyZ\r\nContent-Disposition: {disposition}\r\n\r\n{value}\r\n"
            );
        }
        body += "--XyZ--\r\n";
        body.into_bytes()
    }

    #[test]
    fn cookie_request_body_reads_json() {
        let mut fields = body_collector();
        assert!(fields.accept_request_body(
            API,
            "Application/JSON; charset=utf-8",
            br#"{"tok": "xoxc-1", "n": 12, "h": "no"}"#,
        ));
        assert_eq!(fields.found()["token"], "xoxc-1");
        assert_eq!(fields.found()["num"], "12");
        // Only `request_body` sources read the body.
        assert!(!fields.found().contains_key("header"));
        assert!(fields.has_required());

        // Objects, lists and null are no values.
        let mut fields = body_collector();
        for body in [r#"{"n": {"a": 1}}"#, r#"{"n": [1]}"#, r#"{"n": null}"#] {
            assert!(!fields.accept_request_body(API, "application/json", body.as_bytes()));
        }
        assert!(fields.found().is_empty());
    }

    #[test]
    fn cookie_request_body_reads_forms() {
        let mut fields = body_collector();
        assert!(fields.accept_request_body(
            API,
            "application/x-www-form-urlencoded;charset=UTF-8",
            b"x=1&tok=xoxc%2D2+a&n=3",
        ));
        assert_eq!(fields.found()["token"], "xoxc-2 a");
        assert_eq!(fields.found()["num"], "3");
    }

    #[test]
    fn cookie_request_body_reads_multipart() {
        let mut fields = body_collector();
        let body = multipart(&[
            (r#"form-data; name="n"; filename="n.txt""#, "file"),
            (r#"form-data; name="n;x""#, "other"),
            (r#"form-data; name="tok""#, "xoxc-3"),
        ]);
        assert!(fields.accept_request_body(API, MULTIPART, &body));
        assert_eq!(fields.found()["token"], "xoxc-3");
        assert!(!fields.found().contains_key("num"));

        let mut fields = body_collector();
        assert!(fields.accept_request_body(
            API,
            r#"multipart/form-data; boundary="XyZ""#,
            &multipart(&[("form-data; name=n", "4")]),
        ));
        assert_eq!(fields.found()["num"], "4");
    }

    #[test]
    fn cookie_request_body_matches_url_and_pattern() {
        let mut fields = body_collector();
        let body = br#"{"tok": "xoxc-1"}"#;
        assert!(!fields.accept_request_body("https://evil.example/api/", "application/json", body));
        assert!(!fields.accept_request_body(API, "application/json", br#"{"tok": "bad"}"#));
        assert!(fields.found().is_empty());
    }

    #[test]
    fn cookie_request_body_is_capped() {
        let body = |len: usize| {
            let mut body = b"n=1&pad=".to_vec();
            body.resize(len, b'a');
            body
        };
        let form = "application/x-www-form-urlencoded";
        let mut fields = body_collector();
        assert!(!fields.accept_request_body(API, form, &body(MAX_REQUEST_BODY + 1)));
        assert!(fields.found().is_empty());
        assert!(fields.accept_request_body(API, form, &body(MAX_REQUEST_BODY)));
    }

    #[test]
    fn cookie_request_body_ignores_malformed_bodies() {
        let mut fields = body_collector();
        let whole = multipart(&[("form-data; name=n", "1")]);
        let truncated = &whole[..whole.len() - 6];
        for (content_type, body) in [
            ("application/json", br#"{"n": 1"#.as_slice()),
            ("application/json", b"[1]"),
            ("application/x-www-form-urlencoded", b"n=\xff"),
            ("text/plain", b"n=1"),
            ("", b"n=1"),
            ("multipart/form-data", &whole),
            ("multipart/form-data; boundary=", &whole),
            ("multipart/form-data; boundary=other", &whole),
            (MULTIPART, truncated),
        ] {
            assert!(
                !fields.accept_request_body(API, content_type, body),
                "{content_type}"
            );
        }
        assert!(fields.found().is_empty());
    }

    #[test]
    fn cookie_login_needs_its_required_fields() {
        let mut fields = collector(json!({
            "url": "https://example.org/",
            "fields": [
                {"id": "a", "required": true, "pattern": "^a"},
                {"id": "b", "required": true},
                {"id": "c", "required": false}
            ]
        }));
        assert!(!fields.has_required());
        fields.accept("b", "1");
        fields.accept("c", "1");
        fields.accept("a", "wrong");
        assert!(!fields.has_required());
        fields.accept("a", "a1");
        assert!(fields.has_required());

        assert!(collector(json!({"url": "https://example.org/"})).has_required());
    }

    #[test]
    fn finds_cookie_fields_without_a_usable_source() {
        let mut params = json!({
            "url": "https://example.org/",
            "fields": [
                {"id": "body", "required": true, "sources": [{"type": "request_body", "name": "b"}]},
                {"id": "special", "required": true, "sources": [{"type": "special", "name": "s"}]},
                {"id": "optional", "sources": [{"type": "request_body", "name": "b"}]},
                {"id": "either", "required": true, "sources": [
                    {"type": "request_body", "name": "b"}, {"type": "local_storage", "name": "l"}
                ]}
            ]
        });
        let cookies: Cookies = serde_json::from_value(params.clone()).unwrap();
        assert_eq!(cookies.fields_without_source(), ["special"]);

        // The script may still return them.
        params["extract_js"] = json!("({})");
        let cookies: Cookies = serde_json::from_value(params).unwrap();
        assert_eq!(cookies.fields_without_source(), Vec::<&str>::new());
    }

    #[test]
    fn cookie_wait_pattern_must_be_valid() {
        let wait = |pattern: serde_json::Value| {
            serde_json::from_value::<Cookies>(
                json!({"url": "https://example.org/", "wait_for_url_pattern": pattern}),
            )
            .unwrap()
            .wait_for_url()
        };
        assert!(wait(json!(null)).unwrap().is_none());
        let regex = wait(json!("/home$")).unwrap().unwrap();
        assert!(regex.is_match("https://example.org/home"));
        assert!(!regex.is_match("https://example.org/login"));
        assert!(wait(json!("(")).is_err());
    }

    #[test]
    fn cookie_sign_in_page_must_be_https() {
        let cookies =
            |url: &str| -> Cookies { serde_json::from_value(json!({ "url": url })).unwrap() };

        // A real sign-in page, kept whole: query and fragment matter to sites.
        let page = "https://www.instagram.com/accounts/login/?next=%2Fdirect%2F#top";
        assert_eq!(cookies(page).sign_in_url().unwrap().as_str(), page);
        assert!(cookies(" https://example.org/login ").sign_in_url().is_ok());

        // Local files and services: `extract_js` would read them for the bridge.
        for url in [
            "file:///etc/passwd",
            "file:///home/user/.ssh/id_ed25519",
            "FILE:///etc/passwd",
            "http://localhost:8384/",
            "http://127.0.0.1:631/printers",
            "http://example.org/login",
            "javascript:alert(1)",
            "data:text/html,<p>hi</p>",
            "about:blank",
            "resource:///org/gnome/x",
            "webkit://gpu",
            "//example.org/login",
            "",
        ] {
            assert!(
                cookies(url).sign_in_url().is_err(),
                "{url:?} must not open in the sign-in web view"
            );
        }
    }

    #[test]
    fn parses_whoami() {
        let whoami: Whoami = serde_json::from_value(json!({
            "network": {
                "displayname": "WhatsApp",
                "network_url": "https://whatsapp.com",
                "network_icon": "mxc://maunium.net/NeXNQarUbrlYBiPCpprYsRqr",
                "network_id": "whatsapp",
                "beeper_bridge_type": "whatsapp"
            },
            "login_flows": [
                {"id": "qr", "name": "QR", "description": "Scan a QR code"},
                {"id": "webauthn", "name": "Passkey", "description": "", "required_client_capabilities": ["webauthn"]}
            ],
            "homeserver": "example.org",
            "bridge_bot": "@whatsappbot:example.org",
            "command_prefix": "!wa",
            "management_room": "!mgmt:example.org",
            "logins": [{
                "state_event": "CONNECTED",
                "state_ts": 1_764_000_000,
                "state": {"state_event": "CONNECTED", "timestamp": 1_764_000_000, "ttl": 21600},
                "id": "15550199",
                "name": "+1 555 0199",
                "profile": {"phone": "+15550199"},
                "space_room": "!space:example.org"
            }]
        }))
        .unwrap();
        assert_eq!(whoami.network.display_name, "WhatsApp");
        assert!(whoami.login_flows[0].is_supported());
        assert!(!whoami.login_flows[1].is_supported());
        assert_eq!(whoami.logins[0].state.state.as_str(), "CONNECTED");
    }

    #[test]
    fn base_url_normalisation() {
        crate::init_test_tls();
        let user = ruma::user_id!("@alice:example.org");
        let a =
            ProvisioningClient::new(http_client(), "https://wa.example.org/", user, "t").unwrap();
        assert_eq!(
            a.base_url().as_str(),
            "https://wa.example.org/_matrix/provision"
        );
        let b = ProvisioningClient::new(
            http_client(),
            "https://example.org/_matrix/provision",
            user,
            "t",
        )
        .unwrap();
        assert_eq!(
            b.base_url().as_str(),
            "https://example.org/_matrix/provision"
        );
        assert!(
            ProvisioningClient::new(http_client(), "http://wa.example.org", user, "t").is_err()
        );
    }

    #[test]
    fn beeper_client_only_for_beeper_homeservers() {
        crate::init_test_tls();
        let user = ruma::user_id!("@alice:beeper.com");
        let hs = Url::parse("https://matrix.beeper.com/").unwrap();
        let client =
            ProvisioningClient::beeper(http_client(), &hs, "whatsapp", user, "secret").unwrap();
        assert_eq!(
            client.base_url().as_str(),
            "https://matrix.beeper.com/_matrix/client/unstable/com.beeper.bridge/whatsapp/_matrix/provision"
        );
        let evil = Url::parse("https://matrix.beeper.com.evil.example/").unwrap();
        assert!(ProvisioningClient::beeper(http_client(), &evil, "whatsapp", user, "t").is_err());
        let other = Url::parse("https://matrix.example.org/").unwrap();
        assert!(ProvisioningClient::beeper(http_client(), &other, "whatsapp", user, "t").is_err());
        assert!(!format!("{client:?}").contains("secret"));
    }

    #[test]
    fn same_origin_client_requires_the_homeserver_origin() {
        crate::init_test_tls();
        let user = ruma::user_id!("@alice:example.org");
        let hs = Url::parse("https://matrix.example.org/").unwrap();
        let same_origin = |endpoint| {
            ProvisioningClient::same_origin(http_client(), endpoint, &hs, user, "secret")
        };
        assert!(same_origin("https://matrix.example.org/whatsapp").is_ok());
        assert!(same_origin("https://MATRIX.example.org:443/whatsapp").is_ok());
        // The same host on another port, or over plain HTTP, is another
        // service: it never gets the access token.
        assert!(same_origin("https://matrix.example.org:29318").is_err());
        assert!(same_origin("http://matrix.example.org").is_err());
        assert!(same_origin("https://bridge.evil.example").is_err());
        assert!(same_origin("https://example.org").is_err());

        assert!(ProvisioningClient::is_same_origin(
            "https://MATRIX.example.org/",
            &hs
        ));
        assert!(!ProvisioningClient::is_same_origin(
            "https://matrix.example.org:29318",
            &hs
        ));

        let lan = Url::parse("http://127.0.0.1:8008/").unwrap();
        assert!(ProvisioningClient::is_same_origin(
            "http://127.0.0.1:8008/bridge",
            &lan
        ));
        assert!(!ProvisioningClient::is_same_origin(
            "http://127.0.0.1:29318",
            &lan
        ));
    }

    /// Serves one HTTP request with `status` and `body`, returning the request
    /// line, headers and body it received.
    async fn serve_once(
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).into_owned();
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if rest.len() >= len || n == 0 {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn resolve_media_echoes_the_marker() {
        crate::init_test_tls();
        let (addr, server) = serve_once(200, "{}").await;
        let client =
            ProvisioningClient::new(http_client(), &addr, ruma::user_id!("@a:b.c"), "tok").unwrap();
        let marker = json!({"kind": "permanent", "fi.mau.instagram.base_part": {"body": "x"}});
        client
            .resolve_media(
                ruma::event_id!("$ev:b.c"),
                &crate::message::UnresolvedMedia(marker.clone()),
                Some("login1"),
            )
            .await
            .unwrap();
        let request = server.await.unwrap();
        let first = request.lines().next().unwrap();
        assert!(
            first.starts_with("POST /_matrix/provision/v3/resolve_media/$ev:b.c?"),
            "{first}"
        );
        assert!(first.contains("login_id=login1"), "{first}");
        assert!(request.contains("openid:tok"));
        let body: serde_json::Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body, json!({ "com.beeper.unresolved_media": marker }));
    }

    #[tokio::test]
    async fn view_limited_media_sends_the_limit_and_reports_errors() {
        crate::init_test_tls();
        let limit =
            crate::message::ViewLimited::from_value(&json!({"type": "count", "count": 1})).unwrap();
        let (addr, server) = serve_once(200, "{}").await;
        let client =
            ProvisioningClient::new(http_client(), &addr, ruma::user_id!("@a:b.c"), "tok").unwrap();
        client
            .view_limited_media(ruma::event_id!("$ev:b.c"), &limit, None)
            .await
            .unwrap();
        let request = server.await.unwrap();
        assert!(
            request
                .lines()
                .next()
                .unwrap()
                .starts_with("POST /_matrix/provision/v3/view_limited_media/$ev:b.c?user_id=")
        );
        let body: serde_json::Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            body,
            json!({ "com.beeper.view_limited": {"type": "count", "count": 1} })
        );

        let (addr, server) = serve_once(
            404,
            r#"{"errcode":"M_NOT_FOUND","error":"Message not found"}"#,
        )
        .await;
        let client =
            ProvisioningClient::new(http_client(), &addr, ruma::user_id!("@a:b.c"), "tok").unwrap();
        let error = client
            .view_limited_media(ruma::event_id!("$ev:b.c"), &limit, None)
            .await
            .unwrap_err();
        server.await.unwrap();
        assert!(matches!(error, crate::Error::Api(api) if api.status == 404));
    }

    /// A full response, as mautrix-go marshals `ProvisioningCapabilities`
    /// for a network with contacts, search and two group types (fields with
    /// `omitzero` left out when zero).
    #[test]
    fn parses_full_capabilities() {
        let caps: Capabilities = serde_json::from_value(json!({
            "resolve_identifier": {
                "create_dm": true,
                "lookup_phone": true,
                "lookup_email": false,
                "lookup_username": true,
                "any_phone": true,
                "contact_list": true,
                "search": true
            },
            "group_creation": {
                "group": {
                    "type_description": "Group",
                    "name": {"allowed": true, "required": true, "max_length": 100},
                    "username": {"allowed": false},
                    "avatar": {"allowed": true},
                    "topic": {"allowed": true, "max_length": 2048},
                    "disappear": {
                        "allowed": true,
                        "settings": {
                            "types": ["after_send"],
                            "timers": [86_400_000, 604_800_000, 7_776_000_000_u64],
                            "omit_empty_timer": true
                        }
                    },
                    "participants": {"allowed": true, "required": true, "min_length": 1, "max_length": 1023},
                    "parent": {"allowed": false}
                },
                "channel": {
                    "type_description": "Channel",
                    "name": {"allowed": true, "required": true},
                    "username": {"allowed": true, "min_length": 5, "max_length": 32},
                    "avatar": {"allowed": false},
                    "topic": {"allowed": true},
                    "disappear": {"allowed": false},
                    "participants": {"allowed": false},
                    "parent": {"allowed": false}
                }
            },
            "image_pack_import": true
        }))
        .unwrap();
        let ri = &caps.resolve_identifier;
        assert!(ri.create_dm && ri.lookup_phone && ri.lookup_username && ri.any_phone);
        assert!(ri.contact_list && ri.search && !ri.lookup_email);
        assert!(!ri.is_unset());
        assert!(caps.image_pack_import && !caps.profile_update);

        let group = &caps.group_creation["group"];
        assert_eq!(group.type_description, "Group");
        assert!(group.name.allowed && group.name.required);
        assert_eq!(group.name.max_length, 100);
        assert!(!group.username.allowed);
        assert_eq!(group.participants.min_length, 1);
        assert_eq!(group.participants.max_length, 1023);
        let disappear = group.disappear.disappear_settings.as_ref().unwrap();
        assert_eq!(disappear.types, ["after_send"]);
        assert_eq!(disappear.timers, [86_400_000, 604_800_000, 7_776_000_000]);
        assert!(disappear.omit_empty_timer);

        let channel = &caps.group_creation["channel"];
        assert_eq!(channel.username.min_length, 5);
        assert!(!channel.participants.allowed);
        assert!(channel.disappear.disappear_settings.is_none());
    }

    /// A connector that leaves `Provisioning` at its zero value (dummybridge
    /// does): every flag false, and no group types — `null` from Go's v1
    /// encoder, `{}` from v2.
    #[test]
    fn parses_zero_capabilities() {
        for group_creation in [json!(null), json!({})] {
            let caps: Capabilities = serde_json::from_value(json!({
                "resolve_identifier": {
                    "create_dm": false,
                    "lookup_phone": false,
                    "lookup_email": false,
                    "lookup_username": false,
                    "any_phone": false,
                    "contact_list": false,
                    "search": false
                },
                "group_creation": group_creation
            }))
            .unwrap();
            assert!(caps.resolve_identifier.is_unset());
            assert!(caps.group_creation.is_empty());
        }
    }

    #[test]
    fn capabilities_tolerate_unknown_and_missing_fields() {
        let caps: Capabilities = serde_json::from_value(json!({
            "resolve_identifier": {"search": true, "lookup_carrier_pigeon": true},
            "group_creation": {
                "space": {"name": {"allowed": true, "future": 1}, "emoji": {"allowed": true}}
            },
            "future_capability": {"x": 1}
        }))
        .unwrap();
        assert!(caps.resolve_identifier.search);
        assert!(!caps.resolve_identifier.create_dm);
        let space = &caps.group_creation["space"];
        assert!(space.name.allowed);
        assert_eq!(space.type_description, "");
        assert!(!space.participants.allowed);

        let empty: Capabilities = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, Capabilities::default());
    }

    #[test]
    fn serializes_create_group() {
        let params = CreateGroup {
            participants: vec!["alice".into(), "@dummy_bob:example.org".into()],
            name: Some(NameContent {
                name: "Friends".into(),
            }),
            disappear: Some(DisappearingTimer {
                kind: "after_send".into(),
                timer: 86_400_000,
            }),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({
                "participants": ["alice", "@dummy_bob:example.org"],
                "name": {"name": "Friends"},
                "disappear": {"type": "after_send", "timer": 86_400_000}
            })
        );
    }

    // A 1x1 PNG, as a bridge would send a QR code or a captcha.
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn display(image_url: Option<&str>) -> DisplayAndWait {
        serde_json::from_value(json!({"type": "qr", "data": "qrdata", "image_url": image_url}))
            .unwrap()
    }

    #[test]
    fn display_image_is_read_from_a_base64_data_uri() {
        let bytes = display(Some(&format!("data:image/png;base64,{PNG_B64}")))
            .image_bytes()
            .unwrap();
        assert!(bytes.starts_with(b"\x89PNG"));

        // Unpadded base64 and a parameter before `base64` work too.
        let unpadded = PNG_B64.trim_end_matches('=');
        let bytes2 = display(Some(&format!("data:image/png;charset=x;BASE64,{unpadded}")))
            .image_bytes()
            .unwrap();
        assert_eq!(bytes, bytes2);
    }

    #[test]
    fn display_image_ignores_remote_and_unencoded_urls() {
        for url in [
            None,
            Some("https://bridge.example.org/qr.png"),
            Some("mxc://example.org/abc"),
            Some("data:image/svg+xml,<svg/>"),
            Some("data:image/png;base64,"),
            Some("data:image/png;base64,not base64!"),
        ] {
            assert_eq!(display(url).image_bytes(), None, "{url:?}");
        }
    }

    #[test]
    fn captcha_attachment_image() {
        let input: UserInput = serde_json::from_value(json!({
            "fields": [{"type": "token", "id": "captcha", "name": "Captcha"}],
            "attachments": [
                {"type": "m.image", "filename": "captcha.png", "content": PNG_B64,
                 "info": {"mimetype": "image/png", "w": 1, "h": 1}},
                {"type": "m.file", "filename": "terms.txt", "content": "aGk="},
                {"type": "m.image", "filename": "nothing.png"}
            ]
        }))
        .unwrap();
        let attachments = input.attachments.unwrap();
        assert!(
            attachments[0]
                .image_bytes()
                .unwrap()
                .starts_with(b"\x89PNG")
        );
        assert_eq!(attachments[1].image_bytes(), None);
        assert_eq!(attachments[2].image_bytes(), None);
    }
}
