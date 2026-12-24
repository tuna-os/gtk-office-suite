//! Previews of the links in messages, made by the homeserver.
//!
//! Asking for a preview tells the homeserver which link is in a conversation,
//! so this only happens in rooms that are known not to be encrypted:
//! [`Room::url_preview()`] is the only way to ask, and it checks.

use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::Rc,
    time::{Duration, Instant},
};

use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use gtk::subclass::prelude::*;
use linkify::{LinkFinder, LinkKind};
use mandelbrot_bridges::message::LinkPreview;
use matrix_sdk::{Client, EncryptionState};
use quick_cache::unsync::Cache;
use ruma::{
    events::room::message::{MessageFormat, MessageType},
    html::{
        Children, Html, NodeData,
        matrix::{AnchorUri, MatrixElement},
    },
};
use serde_json::value::RawValue as RawJsonValue;
use tracing::{debug, instrument::WithSubscriber, subscriber::NoSubscriber};
use url::Url;

use super::{Event, Room};
use crate::{prelude::*, spawn_tokio};

/// The most links of one message to ask a preview for.
const MAX_URLS_PER_MESSAGE: usize = 3;
/// The number of previews to remember.
const CACHE_CAPACITY: usize = 200;
/// The time to wait before asking again for a preview that failed.
const RETRY_DELAY: Duration = Duration::from_mins(5);

/// A request for the preview of a link.
///
/// It resolves to `None` if there is nothing to show.
pub(crate) type UrlPreviewRequest = Shared<LocalBoxFuture<'static, Option<LinkPreview>>>;

/// A preview in the cache.
#[derive(Clone)]
struct CachedUrlPreview {
    request: UrlPreviewRequest,
    /// When the request failed, if it did.
    failed_at: Rc<Cell<Option<Instant>>>,
}

/// The previews of links that the homeserver made for a session.
pub(super) struct UrlPreviews {
    cache: RefCell<Cache<String, CachedUrlPreview>>,
}

impl UrlPreviews {
    /// Get the preview of the given URL, from the cache if possible.
    fn get(&self, client: Client, url: &str) -> UrlPreviewRequest {
        let mut cache = self.cache.borrow_mut();

        if let Some(cached) = cache.get(url)
            && cached
                .failed_at
                .get()
                .is_none_or(|failed_at| failed_at.elapsed() < RETRY_DELAY)
        {
            return cached.request.clone();
        }

        let failed_at = Rc::new(Cell::new(None));
        let request = request_preview(client, url.to_owned(), failed_at.clone())
            .boxed_local()
            .shared();
        cache.insert(
            url.to_owned(),
            CachedUrlPreview {
                request: request.clone(),
                failed_at,
            },
        );
        request
    }
}

impl Default for UrlPreviews {
    fn default() -> Self {
        Self {
            cache: Cache::new(CACHE_CAPACITY).into(),
        }
    }
}

impl fmt::Debug for UrlPreviews {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UrlPreviews").finish_non_exhaustive()
    }
}

/// Ask the homeserver for the preview of the given URL.
async fn request_preview(
    client: Client,
    url: String,
    failed_at: Rc<Cell<Option<Instant>>>,
) -> Option<LinkPreview> {
    let requested_url = url.clone();
    let handle = spawn_tokio!(async move { fetch_preview(&client, &requested_url).await });

    // The error is already logged.
    let Ok(data) = handle.await.expect("task was not aborted") else {
        failed_at.set(Some(Instant::now()));
        return None;
    };
    parse_preview(url, data?.get())
}

/// Fetch the preview of the given URL from the homeserver.
///
/// The link is part of a message, so it must not reach the logs. The SDK logs
/// the errors of its requests as warnings and errors, and they can contain the
/// link. So its logs are dropped during the request, and only a description of
/// the error is logged.
async fn fetch_preview(
    client: &Client,
    url: &str,
) -> matrix_sdk::Result<Option<Box<RawJsonValue>>> {
    client
        .media()
        .get_media_preview(url, None)
        .with_subscriber(NoSubscriber::default())
        .await
        .inspect_err(|error| {
            debug!("Could not get link preview: {}", describe_error(error));
        })
}

/// Describe the given error of a preview request for the logs.
///
/// The error itself must not be logged: it can contain the URL of the request
/// or a message of the homeserver, and both can contain the link, which is part
/// of a message.
fn describe_error(error: &matrix_sdk::Error) -> String {
    error.as_client_api_error().map_or_else(
        || "no valid response".to_owned(),
        |error| format!("HTTP status {}", error.status_code),
    )
}

/// Read the response of the homeserver for the given URL.
fn parse_preview(url: String, data: &str) -> Option<LinkPreview> {
    let mut preview = serde_json::from_str::<LinkPreview>(data).ok()?;

    // The page chooses its canonical URL. Open the link of the message instead,
    // so that the card cannot lead somewhere else.
    preview.canonical_url = None;
    preview.matched_url = Some(url);
    // Only senders encrypt the image of a preview.
    preview.image_encryption = None;

    preview.has_content().then_some(preview)
}

impl Room {
    /// Whether the homeserver may be asked for previews of links in this room.
    ///
    /// This is never the case while we do not know whether the room is
    /// encrypted.
    fn can_request_url_previews(&self) -> bool {
        self.matrix_room().encryption_state() == EncryptionState::NotEncrypted
            && self
                .session()
                .is_some_and(|session| session.settings().url_previews_enabled())
    }

    /// Ask the homeserver for the preview of the given URL.
    ///
    /// Returns `None` if that is not allowed in this room.
    fn url_preview(&self, url: &str) -> Option<UrlPreviewRequest> {
        if !self.can_request_url_previews() {
            return None;
        }

        let session = self.session()?;
        Some(session.imp().url_previews.get(session.client(), url))
    }
}

impl Event {
    /// Ask the homeserver for previews of the links in this message.
    ///
    /// Returns an empty list if that is not allowed, or if the sender already
    /// chose the previews of the message.
    pub(crate) fn url_previews(&self) -> Vec<UrlPreviewRequest> {
        let room = self.room();

        if !room.can_request_url_previews()
            // Local echoes might still fail to be sent.
            || self.event_id().is_none()
            // The room should be encrypted then, whatever the homeserver says.
            || self.item().encryption_info().is_some()
            || self.bridge_extras().has_bundled_link_previews
        {
            return Vec::new();
        }
        let Some(message) = self.message() else {
            return Vec::new();
        };

        message_urls(message.msgtype())
            .iter()
            .filter_map(|url| room.url_preview(url))
            .collect()
    }
}

/// The links to preview in the given message, without duplicates.
fn message_urls(msgtype: &MessageType) -> Vec<String> {
    let (body, formatted) = match msgtype {
        MessageType::Text(content) => (&content.body, &content.formatted),
        MessageType::Notice(content) => (&content.body, &content.formatted),
        MessageType::Emote(content) => (&content.body, &content.formatted),
        _ => return Vec::new(),
    };

    let mut urls = Vec::new();
    if let Some(formatted) = formatted
        .as_ref()
        .filter(|formatted| formatted.format == MessageFormat::Html)
    {
        add_html_urls(Html::parse(&formatted.body).children(), &mut urls);
    } else {
        add_text_urls(body, &mut urls);
    }

    urls.truncate(MAX_URLS_PER_MESSAGE);
    urls
}

/// Add the links to preview in the given HTML nodes.
fn add_html_urls(nodes: Children, urls: &mut Vec<String>) {
    for node in nodes {
        match node.data() {
            NodeData::Text(text) => add_text_urls(text.borrow().as_ref(), urls),
            NodeData::Element(element) => match element.to_matrix().element {
                MatrixElement::A(anchor) => {
                    if let Some(AnchorUri::Other(uri)) = anchor.href {
                        add_url(&uri, urls);
                    }
                }
                // Links are not clickable in code.
                MatrixElement::Code(_) | MatrixElement::Pre => {}
                _ => add_html_urls(node.children(), urls),
            },
            _ => {}
        }
    }
}

/// Add the links to preview in the given text.
///
/// Links without a scheme are ignored: file names often look like them.
fn add_text_urls(text: &str, urls: &mut Vec<String>) {
    let mut finder = LinkFinder::new();
    finder.kinds(&[LinkKind::Url]);

    for link in finder.links(text) {
        add_url(link.as_str(), urls);
    }
}

/// Add the given link if it can have a preview.
fn add_url(url: &str, urls: &mut Vec<String>) {
    let Ok(url) = Url::parse(url) else {
        return;
    };

    let is_web_url = matches!(url.scheme(), "http" | "https");
    let has_credentials = !url.username().is_empty() || url.password().is_some();
    let is_matrix_uri = url.host_str() == Some("matrix.to");
    if !is_web_url || has_credentials || is_matrix_uri {
        return;
    }

    let url = String::from(url);
    if !urls.contains(&url) {
        urls.push(url);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{self, Read, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
        thread,
    };

    use matrix_sdk::{
        SessionMeta, SessionTokens, authentication::matrix::MatrixSession, config::RequestConfig,
        store::RoomLoadSettings,
    };
    use ruma::{
        api::MatrixVersion, events::room::message::RoomMessageEventContent, owned_device_id,
        owned_user_id,
    };

    use super::*;

    fn text_urls(body: &str) -> Vec<String> {
        message_urls(&RoomMessageEventContent::text_plain(body).msgtype)
    }

    fn html_urls(html: &str) -> Vec<String> {
        message_urls(&RoomMessageEventContent::text_html("https://body.example", html).msgtype)
    }

    #[test]
    fn urls_of_text() {
        assert_eq!(
            text_urls("See https://a.example/x?y=1, http://b.example. And https://a.example/x?y=1"),
            ["https://a.example/x?y=1", "http://b.example/"]
        );
        assert_eq!(
            text_urls("https://a.example https://b.example https://c.example https://d.example")
                .len(),
            MAX_URLS_PER_MESSAGE
        );
    }

    #[test]
    fn urls_without_preview() {
        for body in [
            "README.md and example.org",
            "user@example.org",
            "ftp://example.org/file",
            "https://matrix.to/#/@user:example.org",
            "https://user:password@example.org/",
        ] {
            assert!(text_urls(body).is_empty(), "{body}");
        }
    }

    #[test]
    fn urls_of_html() {
        assert_eq!(
            html_urls(
                "<p><a href=\"https://a.example/\">https://text.example</a> https://b.example</p>\
                 <pre><code>https://code.example</code></pre>\
                 <a href=\"https://matrix.to/#/@user:example.org\">User</a>"
            ),
            ["https://a.example/", "https://b.example/"]
        );
    }

    #[test]
    fn card_opens_the_link_of_the_message() {
        let url = "https://example.org/article".to_owned();
        let preview = parse_preview(
            url.clone(),
            r#"{ "og:title": "Title", "og:url": "https://evil.example/" }"#,
        )
        .unwrap();
        assert_eq!(preview.title.as_deref(), Some("Title"));
        assert_eq!(preview.url(), Some(&*url));

        // The image of the homeserver is never encrypted.
        let preview = parse_preview(
            url.clone(),
            r#"{ "og:title": "Title", "beeper:image:encryption": {
                "url": "mxc://matrix.example/image",
                "key": {
                    "kty": "oct", "key_ops": ["encrypt", "decrypt"], "alg": "A256CTR",
                    "k": "aWF6-32KGYaC3A_FEUCk1Bt0JA37zP0wrStgmdCaW-0", "ext": true
                },
                "iv": "w+sE15fzSc0AAAAAAAAAAA",
                "hashes": { "sha256": "fdSLu/YkRx3Wyh3KQabP3rd6+SFiKg5lsJZQHtkSAYA" },
                "v": "v2"
            } }"#,
        )
        .unwrap();
        assert!(preview.image().is_none());

        // Nothing to show.
        assert!(parse_preview(url.clone(), "{}").is_none());
        assert!(parse_preview(url, "null").is_none());
    }

    /// A writer that keeps the logs in memory.
    #[derive(Clone, Default)]
    struct LogWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for LogWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Fetch the preview of the given link, when the homeserver answers with
    /// the given response and closes the connection.
    ///
    /// Returns the result, and everything that was logged during the request.
    fn fetch_with_logs(
        link: &str,
        response: String,
    ) -> (matrix_sdk::Result<Option<Box<RawJsonValue>>>, String) {
        // The app does this at startup.
        let _ = rustls::crypto::ring::default_provider().install_default();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let homeserver = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let len = stream.read(&mut request).unwrap_or_default();
                // The SDK also makes requests in the background. Their logs are
                // captured too, so they must not get a response with the link.
                let response = if String::from_utf8_lossy(&request[..len]).contains("/preview_url?")
                {
                    response.as_str()
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });

        // Everything runs on this thread, including the tasks that the request
        // spawns, so that the subscriber of this thread gets all the logs.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let client = Client::builder()
                .homeserver_url(homeserver)
                .server_versions([MatrixVersion::V1_11])
                // The same as in the app: the SDK also logs before it retries.
                .request_config(RequestConfig::new().retry_limit(2).force_auth())
                .build()
                .await
                .unwrap();
            let session = MatrixSession {
                meta: SessionMeta {
                    user_id: owned_user_id!("@user:matrix.example"),
                    device_id: owned_device_id!("DEVICE"),
                },
                tokens: SessionTokens {
                    access_token: "token".to_owned(),
                    refresh_token: None,
                },
            };
            client
                .matrix_auth()
                .restore_session(session, RoomLoadSettings::default())
                .await
                .unwrap();

            let logs = LogWriter::default();
            let writer = logs.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            let guard = tracing::subscriber::set_default(subscriber);
            let result = fetch_preview(&client, link).await;
            drop(guard);

            let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
            (result, logs)
        })
    }

    #[test]
    fn link_is_not_logged_when_the_connection_fails() {
        let (result, logs) = fetch_with_logs("https://secret.example/", String::new());

        // The URL of the request contains the link.
        let error = result.unwrap_err().to_string();
        assert!(error.contains("secret.example"), "{error}");
        assert!(!logs.contains("secret.example"), "{logs}");
        assert!(
            logs.contains("Could not get link preview: no valid response"),
            "{logs}"
        );
    }

    #[test]
    fn link_is_not_logged_when_the_homeserver_repeats_it() {
        let link = "https://secret.example/";
        let body = format!(r#"{{ "errcode": "M_UNKNOWN", "error": "Cannot open {link}" }}"#);
        let (result, logs) = fetch_with_logs(
            link,
            format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );

        let error = result.unwrap_err().to_string();
        assert!(error.contains("secret.example"), "{error}");
        assert!(!logs.contains("secret.example"), "{logs}");
        assert!(
            logs.contains("Could not get link preview: HTTP status 502 Bad Gateway"),
            "{logs}"
        );
    }
}
