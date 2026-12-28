//! GOA-backed helper transport for Tuta accounts (`org.gnome.OnlineAccounts.TunaTuta`).
//!
//! When a Tuta account is imported from GNOME Online Accounts, `goa-daemon`
//! owns the Tuta session and runs the helper process. Lifafa never sees a
//! password, keyring session, or helper executable: it forwards mail operations
//! over the session bus via `org.gnome.OnlineAccounts.TunaTuta.Call(op, params_json)`
//! and parses the returned `result` JSON object.
//!
//! Only mail operations in [`ALLOWED_OPS`] are forwarded; authentication
//! (`login`, `revoke`), process control (`serve`), and streaming (`watch`) are
//! refused with `unsupported_operation` so `TutaWorker` falls back to polling.

use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::dbus::Connection;
use crate::services::goa::{account_path, GOA_DEST, IFACE_TUNA_TUTA};
use crate::worker::helper::{HelperError, Object, Transport, HELPER_TIMEOUT, PROTOCOL_VERSION};
use crate::worker::tuta::SPEC;

/// Helper operations Lifafa may send over `org.gnome.OnlineAccounts.TunaTuta.Call`.
///
/// Kept as one closed list using the helper's existing op names. Any op
/// outside this list — including `watch`, `login`, `revoke`, and `serve` —
/// is rejected locally with `unsupported_operation`.
pub(super) const ALLOWED_OPS: &[&str] = &[
    "sync",
    "message",
    "messages",
    "mark_read",
    "move",
    "delete",
    "empty_folder",
    "create_folder",
    "rename_folder",
    "delete_folder",
    "create_label",
    "apply_labels",
    "save_draft",
    "delete_draft",
    "contact_passwords",
    "store_contact_passwords",
    "import",
    "send",
];

type ConnectFn = Arc<dyn Fn() -> zbus::Result<Connection> + Send + Sync>;

/// A [`Transport`] that forwards Tuta helper requests to `goa-daemon`'s
/// `org.gnome.OnlineAccounts.TunaTuta.Call` method on the account object.
pub(in crate::worker) fn goa_transport(goa_id: &str) -> Transport {
    if goa_id.trim().is_empty() {
        return Arc::new(|_| Err(HelperError::new("not_signed_in")));
    }
    goa_transport_with(
        Some(GOA_DEST.to_string()),
        account_path(goa_id),
        Arc::new(|| Connection::session_with_timeout(HELPER_TIMEOUT)),
    )
}

/// Build a GOA transport against a custom destination, object path, and
/// connection factory (used on a private peer bus in tests).
///
/// The connection is opened on the first request and reused, since a
/// `mutate_rows` batch sends many requests in a row. A failure other than an
/// error reply from the service drops it, so the next request reconnects. The
/// factory's connection must give up on a call that is never answered (see
/// [`Connection::session_with_timeout`]); the failure maps to `timeout`.
pub(super) fn goa_transport_with(
    dest: Option<String>,
    path: String,
    connect: ConnectFn,
) -> Transport {
    let cached: Mutex<Option<Connection>> = Mutex::new(None);
    Arc::new(move |request: &Value| {
        let Some(obj) = request.as_object() else {
            return Err(HelperError::new("invalid_request"));
        };
        let Some(op) = obj
            .get("op")
            .and_then(Value::as_str)
            .filter(|op| !op.is_empty())
        else {
            return Err(HelperError::new("invalid_request"));
        };
        if !ALLOWED_OPS.contains(&op) {
            tracing::debug!("GOA Tuta op {op:?} is not supported over D-Bus");
            return Err(HelperError::new("unsupported_operation"));
        }

        let mut params = Object::new();
        for (key, value) in obj {
            if !matches!(key.as_str(), "version" | "op" | "session") {
                params.insert(key.clone(), value.clone());
            }
        }
        let params_json = serde_json::to_string(&Value::Object(params))
            .map_err(|_| HelperError::new("invalid_request"))?;

        // The lock is held only to read or replace the cached connection,
        // never across the call.
        let held = cached.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let conn = match held {
            Some(conn) => conn,
            None => {
                let conn = connect().map_err(|e| map_dbus_error(&e))?;
                *cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(conn.clone());
                conn
            }
        };
        let reply = conn
            .call_method(
                dest.as_deref(),
                path.as_str(),
                Some(IFACE_TUNA_TUTA),
                "Call",
                &(op, params_json.as_str()),
            )
            .map_err(|e| {
                if !matches!(e, zbus::Error::MethodError(..) | zbus::Error::FDO(_)) {
                    *cached.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
                map_dbus_error(&e)
            })?;
        let (reply_json,): (String,) = reply
            .body()
            .deserialize()
            .map_err(|_| HelperError::new("invalid_response"))?;
        parse_call_reply(&reply_json)
    })
}

/// Normalize `TunaTuta.Call`'s `result-as-JSON` string into the versioned
/// helper envelope expected by `helper::exchange`.
fn parse_call_reply(reply_json: &str) -> Result<Object, HelperError> {
    let Value::Object(obj) = serde_json::from_str::<Value>(reply_json)
        .map_err(|_| HelperError::new("invalid_response"))?
    else {
        return Err(HelperError::new("invalid_response"));
    };
    if obj.contains_key("version") && (obj.contains_key("result") || obj.contains_key("error")) {
        return Ok(obj);
    }
    let mut envelope = Object::new();
    envelope.insert("version".into(), PROTOCOL_VERSION.into());
    envelope.insert("result".into(), Value::Object(obj));
    Ok(envelope)
}

fn known_code(candidate: &str) -> Option<&'static str> {
    SPEC.codes.iter().copied().find(|&code| code == candidate)
}

fn known_code_in(text: &str) -> Option<&'static str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|token| !token.is_empty())
        .find_map(known_code)
}

fn pascal_to_snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Map a D-Bus failure from `TunaTuta.Call` to a fixed [`HelperError`] code so
/// raw D-Bus or server text never reaches the UI.
pub(super) fn map_dbus_error(err: &zbus::Error) -> HelperError {
    match err {
        zbus::Error::MethodError(name, detail, _) => {
            if let Some(code) = detail.as_deref().and_then(known_code_in) {
                return HelperError::new(code);
            }
            let suffix = name.as_str().rsplit('.').next().unwrap_or_default();
            let code = match suffix {
                "NotAuthorized" | "AuthFailed" | "AccessDenied" => "not_signed_in",
                "NotSupported" => "unsupported_operation",
                "TimedOut" | "Timeout" => "timeout",
                "InvalidArgs" => "invalid_request",
                "SSL" => "transport_failed",
                other => known_code(other)
                    .or_else(|| known_code(&pascal_to_snake(other)))
                    .unwrap_or("request_failed"),
            };
            HelperError::new(code)
        }
        zbus::Error::FDO(fdo) => map_fdo_error(fdo),
        zbus::Error::InputOutput(io) if io.kind() == std::io::ErrorKind::TimedOut => {
            HelperError::new("timeout")
        }
        zbus::Error::InvalidReply
        | zbus::Error::SignatureMismatch(_, _)
        | zbus::Error::IncorrectType
        | zbus::Error::Utf8(_)
        | zbus::Error::IncorrectEndian
        | zbus::Error::MissingField
        | zbus::Error::InvalidField => HelperError::new("invalid_response"),
        zbus::Error::ExcessData => HelperError::new("response_too_large"),
        zbus::Error::Unsupported => HelperError::new("unsupported_operation"),
        _ => HelperError::new("helper_failed"),
    }
}

fn map_fdo_error(fdo: &zbus::fdo::Error) -> HelperError {
    use zbus::fdo::Error as Fdo;
    let (detail, fallback) = match fdo {
        Fdo::TimedOut(msg) | Fdo::Timeout(msg) | Fdo::NoReply(msg) => (msg.as_str(), "timeout"),
        Fdo::NotSupported(msg) | Fdo::UnknownMethod(msg) | Fdo::UnknownInterface(msg) => {
            (msg.as_str(), "unsupported_operation")
        }
        Fdo::InvalidArgs(msg) => (msg.as_str(), "invalid_request"),
        Fdo::AccessDenied(msg) | Fdo::AuthFailed(msg) => (msg.as_str(), "not_signed_in"),
        Fdo::NoNetwork(msg) | Fdo::NoServer(msg) => (msg.as_str(), "transport_failed"),
        Fdo::Failed(msg) => (msg.as_str(), "request_failed"),
        Fdo::ServiceUnknown(msg)
        | Fdo::NameHasNoOwner(msg)
        | Fdo::UnknownObject(msg)
        | Fdo::Disconnected(msg)
        | Fdo::IOError(msg) => (msg.as_str(), "helper_failed"),
        _ => ("", "helper_failed"),
    };
    HelperError::new(known_code_in(detail).unwrap_or(fallback))
}

#[cfg(test)]
pub(in crate::worker) mod test_support {
    use std::sync::{Arc, Mutex};

    use serde_json::Value;

    use super::{goa_transport_with, Transport};
    use crate::dbus::Connection;
    use crate::services::goa::account_path;

    pub(in crate::worker) enum FakeCallError {
        Fdo(zbus::fdo::Error),
        Custom { name: &'static str, detail: String },
    }

    impl zbus::DBusError for FakeCallError {
        fn create_reply(&self, msg: &zbus::message::Header<'_>) -> zbus::Result<zbus::Message> {
            match self {
                Self::Fdo(err) => err.create_reply(msg),
                Self::Custom { detail, .. } => {
                    let builder = zbus::Message::error(msg, self.name());
                    if detail.is_empty() {
                        builder.build(&())
                    } else {
                        builder.build(&(detail.as_str(),))
                    }
                }
            }
        }

        fn name(&self) -> zbus::names::ErrorName<'_> {
            match self {
                Self::Fdo(err) => err.name(),
                Self::Custom { name, .. } => {
                    zbus::names::ErrorName::from_static_str_unchecked(name)
                }
            }
        }

        fn description(&self) -> Option<&str> {
            match self {
                Self::Fdo(err) => err.description(),
                Self::Custom { detail, .. } => (!detail.is_empty()).then_some(detail.as_str()),
            }
        }
    }

    pub(in crate::worker) type CallLog = Arc<Mutex<Vec<(String, Value)>>>;

    type Handler = Arc<dyn Fn(&str, &Value) -> Result<String, FakeCallError> + Send + Sync>;

    struct FakeTunaTuta {
        log: CallLog,
        handler: Handler,
    }

    #[zbus::interface(name = "org.gnome.OnlineAccounts.TunaTuta")]
    impl FakeTunaTuta {
        fn call(&self, op: &str, params_json: &str) -> Result<String, FakeCallError> {
            let params: Value = serde_json::from_str(params_json).map_err(|e| {
                FakeCallError::Fdo(zbus::fdo::Error::InvalidArgs(format!("bad json: {e}")))
            })?;
            self.log
                .lock()
                .unwrap()
                .push((op.to_string(), params.clone()));
            (self.handler)(op, &params)
        }
    }

    /// A `TunaTuta` that takes every call and never answers.
    struct HangingTunaTuta;

    #[zbus::interface(name = "org.gnome.OnlineAccounts.TunaTuta")]
    impl HangingTunaTuta {
        async fn call(&self, _op: &str, _params_json: &str) -> String {
            std::future::pending().await
        }
    }

    /// A service that never answers `Call`, reached through a connection
    /// that gives up after `timeout`.
    pub(in crate::worker) fn hanging_transport(
        timeout: std::time::Duration,
    ) -> (
        zbus::Connection,
        Transport,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let path = account_path("account_tuta_1");
        let (p0, p1) = std::os::unix::net::UnixStream::pair().expect("unix pair");
        let guid = zbus::Guid::generate();
        let (server, client) = zbus::block_on(async {
            let server_builder = zbus::connection::Builder::unix_stream(p0)
                .server(guid)
                .p2p()
                .serve_at(path.as_str(), HangingTunaTuta);
            let client_builder = zbus::connection::Builder::unix_stream(p1)
                .p2p()
                .method_timeout(timeout);
            futures::try_join!(server_builder.build(), client_builder.build())
                .expect("p2p hanging TunaTuta connection")
        });
        let conn = Connection::from_zbus(client);
        let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = opened.clone();
        let transport = goa_transport_with(
            None,
            path,
            Arc::new(move || {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(conn.clone())
            }),
        );
        (server, transport, opened)
    }

    /// An in-process fake `org.gnome.OnlineAccounts.TunaTuta` D-Bus service on
    /// a private peer-to-peer Unix socket pair.
    pub(in crate::worker) struct FakeGoaTutaService {
        _server: zbus::Connection,
        /// The client side of the peer connection.
        pub(in crate::worker) connection: Connection,
        pub(in crate::worker) transport: Transport,
        pub(in crate::worker) calls: CallLog,
    }

    impl FakeGoaTutaService {
        pub(in crate::worker) fn start(
            goa_id: &str,
            handler: impl Fn(&str, &Value) -> Result<String, FakeCallError> + Send + Sync + 'static,
        ) -> Self {
            let path = account_path(goa_id);
            let calls: CallLog = Arc::default();
            let iface = FakeTunaTuta {
                log: calls.clone(),
                handler: Arc::new(handler),
            };
            let (p0, p1) = std::os::unix::net::UnixStream::pair().expect("unix pair");
            let guid = zbus::Guid::generate();
            let (server, client) = zbus::block_on(async {
                let server_builder = zbus::connection::Builder::unix_stream(p0)
                    .server(guid)
                    .p2p()
                    .serve_at(path.as_str(), iface);
                let client_builder = zbus::connection::Builder::unix_stream(p1).p2p();
                futures::try_join!(server_builder.build(), client_builder.build())
                    .expect("p2p TunaTuta connection")
            });
            let conn = Connection::from_zbus(client);
            let shared = conn.clone();
            let transport = goa_transport_with(None, path, Arc::new(move || Ok(shared.clone())));
            FakeGoaTutaService {
                _server: server,
                connection: conn,
                transport,
                calls,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::test_support::{FakeCallError, FakeGoaTutaService};
    use super::*;
    use crate::worker::helper::{request, HelperClient, HelperError};

    /// One `sync` request, as `wire::sync` sends it.
    fn sync(client: &HelperClient, limit: u64) -> Result<Object, HelperError> {
        let mut params = Object::new();
        params.insert("folder".into(), Value::Null);
        params.insert("limit".into(), limit.into());
        params.insert("offset".into(), 0.into());
        client.request("sync", params)
    }

    type ErrorCase = (&'static str, fn() -> FakeCallError, &'static str);

    #[test]
    fn call_round_trip_sends_params_without_session_and_parses_result_json() {
        let svc = FakeGoaTutaService::start("account_tuta_1", |op, params| {
            assert_eq!(op, "sync");
            let obj = params.as_object().expect("params object");
            assert!(!obj.contains_key("version"));
            assert!(!obj.contains_key("op"));
            assert!(!obj.contains_key("session"));
            assert_eq!(obj.get("limit"), Some(&json!(25)));
            assert_eq!(obj.get("offset"), Some(&json!(0)));
            Ok(json!({
                "folders": [
                    {"id": "f/inbox", "role": "inbox", "label": "Inbox", "parent": ""}
                ],
                "folder": "f/inbox",
                "messages": [],
                "all_ids": []
            })
            .to_string())
        });

        let client = HelperClient::without_session(SPEC, svc.transport.clone(), "me@tuta.com");
        let page = sync(&client, 25).expect("sync over TunaTuta.Call");
        assert_eq!(page["folder"], "f/inbox");
        assert_eq!(page["folders"][0]["id"], "f/inbox");
        assert_eq!(svc.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn disallowed_ops_including_watch_fail_without_dbus_call() {
        let svc = FakeGoaTutaService::start("account_tuta_1", |_, _| Ok("{}".to_string()));
        for op in ["watch", "login", "revoke", "serve", "delete_label"] {
            let err = request(&svc.transport, SPEC, op, Object::new()).unwrap_err();
            assert_eq!(err.code, "unsupported_operation", "op {op}");
        }
        assert!(svc.calls.lock().unwrap().is_empty());

        let client = HelperClient::without_session(SPEC, svc.transport.clone(), "me@tuta.com");
        let watch_err = client
            .watch(Path::new("/nonexistent"), "watch")
            .unwrap_err();
        assert_eq!(watch_err.code, "unsupported_operation");
    }

    #[test]
    fn a_call_that_is_never_answered_times_out() {
        let (_server, transport, opened) =
            test_support::hanging_transport(std::time::Duration::from_millis(200));
        let client = HelperClient::without_session(SPEC, transport, "me@tuta.com");
        let started = std::time::Instant::now();
        let err = sync(&client, 1).unwrap_err();
        assert_eq!(err.code, "timeout");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        // A timeout drops the cached connection: the next request reconnects.
        assert_eq!(sync(&client, 1).unwrap_err().code, "timeout");
        assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn requests_share_one_connection() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let svc = FakeGoaTutaService::start("account_tuta_1", |_, _| Ok("{}".to_string()));
        let conn = svc.connection.clone();
        let opened = Arc::new(AtomicUsize::new(0));
        let count = opened.clone();
        let transport = goa_transport_with(
            None,
            crate::services::goa::account_path("account_tuta_1"),
            Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(conn.clone())
            }),
        );
        let client = HelperClient::without_session(SPEC, transport, "me@tuta.com");
        for _ in 0..3 {
            sync(&client, 1).expect("sync");
        }
        assert_eq!(opened.load(Ordering::SeqCst), 1);
        assert_eq!(svc.calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn call_round_trip_handles_invalid_json_replies() {
        let svc = FakeGoaTutaService::start("account_tuta_1", |_, _| Ok("not json".to_string()));
        let client = HelperClient::without_session(SPEC, svc.transport.clone(), "me@tuta.com");
        let err = sync(&client, 1).unwrap_err();
        assert_eq!(err.code, "invalid_response");
    }

    #[test]
    fn dbus_errors_from_call_map_to_fixed_helper_error_codes() {
        let cases: &[ErrorCase] = &[
            (
                "not_authorized",
                || FakeCallError::Custom {
                    name: "org.gnome.OnlineAccounts.Error.NotAuthorized",
                    detail: "Account needs attention".into(),
                },
                "not_signed_in",
            ),
            (
                "not_supported",
                || FakeCallError::Custom {
                    name: "org.gnome.OnlineAccounts.Error.NotSupported",
                    detail: String::new(),
                },
                "unsupported_operation",
            ),
            (
                "pascal_suffix_code",
                || FakeCallError::Custom {
                    name: "org.gnome.OnlineAccounts.TunaTuta.Error.SessionRevoked",
                    detail: "revoked by server".into(),
                },
                "session_revoked",
            ),
            (
                "detail_token_code",
                || FakeCallError::Custom {
                    name: "org.gnome.OnlineAccounts.Error.Failed",
                    detail: "rate_limited: wait before retrying".into(),
                },
                "rate_limited",
            ),
            (
                "unknown_detail_sanitized",
                || FakeCallError::Custom {
                    name: "org.gnome.OnlineAccounts.Error.Failed",
                    detail: "secret internal backend trace".into(),
                },
                "request_failed",
            ),
            (
                "fdo_timeout",
                || FakeCallError::Fdo(zbus::fdo::Error::TimedOut("timed out".into())),
                "timeout",
            ),
            (
                "fdo_unknown_method",
                || FakeCallError::Fdo(zbus::fdo::Error::UnknownMethod("no Call".into())),
                "unsupported_operation",
            ),
            (
                "fdo_invalid_args",
                || FakeCallError::Fdo(zbus::fdo::Error::InvalidArgs("bad params".into())),
                "invalid_request",
            ),
        ];

        for (label, make_err, expected) in cases {
            let make_err = *make_err;
            let svc = FakeGoaTutaService::start("account_tuta_1", move |_, _| Err(make_err()));
            let client = HelperClient::without_session(SPEC, svc.transport.clone(), "me@tuta.com");
            let err = sync(&client, 1).unwrap_err();
            assert_eq!(err.code, *expected, "case {label}");
            assert!(!err.message().contains("secret internal backend trace"));
        }

        assert_eq!(
            map_dbus_error(&zbus::Error::ExcessData),
            HelperError::new("response_too_large")
        );
        assert_eq!(
            map_dbus_error(&zbus::Error::InvalidReply),
            HelperError::new("invalid_response")
        );
        assert_eq!(
            map_dbus_error(&zbus::Error::InputOutput(std::sync::Arc::new(
                std::io::Error::new(std::io::ErrorKind::TimedOut, "t")
            ))),
            HelperError::new("timeout")
        );
    }
}
