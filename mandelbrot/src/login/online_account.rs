//! The identity that Tuna's accounts portal offers as a hint for signing in.
//!
//! Only the Matrix user ID and homeserver URL are used. Mandelbrot still signs
//! in itself, as its own device with its own keys, and the portal never hands
//! out a token (ADR 0013).

use gtk::{gio, glib, prelude::*};
use matrix_sdk::sanitize_server_name;
use ruma::{OwnedUserId, UserId};
use url::Url;

const BUS_NAME: &str = "org.tunaos.portal.Accounts";
const OBJECT_PATH: &str = "/org/tunaos/portal/Accounts";
const INTERFACE: &str = "org.tunaos.portal.Accounts";

/// How long to wait for the portal to open the browser, in milliseconds.
const SIGN_IN_TIMEOUT: i32 = 60_000;

/// The account that the person is signed in to on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OnlineAccount {
    pub(super) user_id: OwnedUserId,
    homeserver: Option<Url>,
}

impl OnlineAccount {
    /// Parse the `(a{sv})` reply of `GetIdentity`.
    fn from_reply(reply: &glib::Variant) -> Option<Self> {
        if reply.type_().as_str() != "(a{sv})" {
            return None;
        }

        let identity = glib::VariantDict::new(Some(&reply.child_value(0)));
        let string = |key| identity.lookup::<String>(key).ok().flatten();

        let user_id = UserId::parse(string("user-id")?).ok()?;
        let homeserver = string("homeserver-url")
            .and_then(|url| Url::parse(&url).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host());

        Some(Self {
            user_id,
            homeserver,
        })
    }

    /// The text to put in the homeserver entry.
    pub(super) fn homeserver_text(&self) -> String {
        match &self.homeserver {
            Some(url) => url.as_str().trim_end_matches('/').to_owned(),
            None => self.user_id.server_name().to_string(),
        }
    }

    /// Whether this account belongs to the homeserver that is being signed in
    /// to, given the URL of the client and the text of the homeserver entry.
    ///
    /// The person can change the homeserver after asking for their account, and
    /// their user ID must not be sent to another one.
    pub(super) fn is_on(&self, homeserver: &Url, entry: &str) -> bool {
        let same_url = self.homeserver.as_ref().is_some_and(|url| {
            url.origin() == homeserver.origin()
                && url.path().trim_end_matches('/') == homeserver.path().trim_end_matches('/')
        });

        same_url
            || entry == self.homeserver_text()
            || sanitize_server_name(entry)
                .is_ok_and(|server_name| server_name == self.user_id.server_name())
    }
}

/// Whether the accounts portal is on the session bus, running or activatable.
///
/// This does not call the portal, so it never asks the person anything.
pub(super) async fn is_available() -> bool {
    match gio::bus_get_future(gio::BusType::Session).await {
        Ok(connection) => is_available_on(&connection).await,
        Err(_) => false,
    }
}

async fn is_available_on(connection: &gio::DBusConnection) -> bool {
    let call = async |method, parameters: Option<&glib::Variant>| {
        connection
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                parameters,
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
    };

    let owned = call("NameHasOwner", Some(&(BUS_NAME,).to_variant())).await;
    if owned.is_ok_and(|reply| reply.get::<(bool,)>() == Some((true,))) {
        return true;
    }

    call("ListActivatableNames", None)
        .await
        .ok()
        .and_then(|reply| reply.get::<(Vec<String>,)>())
        .is_some_and(|(names,)| names.iter().any(|name| name == BUS_NAME))
}

/// Why the portal did not give the account.
#[derive(Debug)]
pub(super) enum OnlineAccountError {
    /// The person did not let Mandelbrot see it.
    Denied,
    /// Anything else.
    Failed(String),
}

impl From<glib::Error> for OnlineAccountError {
    fn from(error: glib::Error) -> Self {
        if error.matches(gio::DBusError::AccessDenied) {
            Self::Denied
        } else {
            Self::Failed(error.to_string())
        }
    }
}

/// Ask the portal for the account.
///
/// The portal asks the person for consent the first time, so only call this
/// when they asked for their account.
pub(super) async fn get() -> Result<OnlineAccount, OnlineAccountError> {
    let connection = gio::bus_get_future(gio::BusType::Session).await?;
    get_on(&connection).await
}

async fn get_on(connection: &gio::DBusConnection) -> Result<OnlineAccount, OnlineAccountError> {
    let reply = connection
        .call_future(
            Some(BUS_NAME),
            OBJECT_PATH,
            INTERFACE,
            "GetIdentity",
            None,
            None,
            gio::DBusCallFlags::NONE,
            // No timeout, the consent dialog waits for the person.
            i32::MAX,
        )
        .await?;

    OnlineAccount::from_reply(&reply)
        .ok_or_else(|| OnlineAccountError::Failed("the portal gave no Matrix account".to_owned()))
}

/// Have the portal open our own authorization URL in the browser, with the
/// given user filled in.
pub(super) async fn sign_in(url: &Url, user_id: &UserId) -> Result<(), glib::Error> {
    let connection = gio::bus_get_future(gio::BusType::Session).await?;
    sign_in_on(&connection, url, user_id).await
}

async fn sign_in_on(
    connection: &gio::DBusConnection,
    url: &Url,
    user_id: &UserId,
) -> Result<(), glib::Error> {
    connection
        .call_future(
            Some(BUS_NAME),
            OBJECT_PATH,
            INTERFACE,
            "SignIn",
            Some(&(url.as_str(), user_id.as_str()).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            SIGN_IN_TIMEOUT,
        )
        .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Mutex, mpsc},
        thread,
    };

    use ruma::user_id;

    use super::*;
    use crate::session::SessionBus;

    const INTERFACES: &str = r#"<node>
  <interface name="org.tunaos.portal.Accounts">
    <method name="GetIdentity">
      <arg type="a{sv}" direction="out"/>
    </method>
    <method name="SignIn">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
    </method>
  </interface>
</node>"#;

    fn reply(fields: &[(&str, &str)]) -> glib::Variant {
        let identity = glib::VariantDict::new(None);
        for (key, value) in fields {
            identity.insert(key, value);
        }
        glib::Variant::tuple_from_iter([identity.end()])
    }

    fn alice() -> OnlineAccount {
        OnlineAccount::from_reply(&reply(&[
            ("user-id", "@alice:example.org"),
            ("homeserver-url", "https://matrix.example.org/"),
        ]))
        .unwrap()
    }

    fn url(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    #[test]
    fn reply_gives_the_user_and_homeserver() {
        let account = alice();
        assert_eq!(account.user_id, user_id!("@alice:example.org"));
        assert_eq!(account.homeserver_text(), "https://matrix.example.org");
    }

    #[test]
    fn the_server_name_stands_in_for_a_missing_homeserver() {
        for homeserver in ["", "file:///etc/passwd"] {
            let account = OnlineAccount::from_reply(&reply(&[
                ("user-id", "@alice:example.org"),
                ("homeserver-url", homeserver),
            ]))
            .unwrap();
            assert_eq!(account.homeserver_text(), "example.org");
        }
    }

    #[test]
    fn a_reply_without_a_matrix_user_is_no_account() {
        for fields in [&[][..], &[("user-id", "")], &[("user-id", "alice")]] {
            assert_eq!(OnlineAccount::from_reply(&reply(fields)), None);
        }
        assert_eq!(
            OnlineAccount::from_reply(&("@alice:example.org",).to_variant()),
            None
        );
    }

    #[test]
    fn the_account_is_only_for_its_own_homeserver() {
        let account = alice();
        let own = url("https://matrix.example.org/");
        let other = url("https://matrix.example.com/");

        assert!(account.is_on(&own, "anything"));
        assert!(account.is_on(&other, "example.org"));
        assert!(account.is_on(&other, "https://matrix.example.org"));
        assert!(!account.is_on(&other, "example.com"));
        assert!(!account.is_on(&url("http://matrix.example.org/"), "example.com"));
    }

    /// What the fake portal was asked, and how it answers.
    struct Portal {
        allow: bool,
        sign_ins: Mutex<Vec<(String, String)>>,
    }

    /// Serve a fake portal on its own thread, on the given bus.
    fn serve(address: &str, portal: Arc<Portal>) {
        let address = address.to_owned();
        let (ready, is_ready) = mpsc::channel();

        thread::spawn(move || {
            let context = glib::MainContext::new();
            context
                .with_thread_default(|| {
                    let connection = connect(&address);
                    let interface = gio::DBusNodeInfo::for_xml(INTERFACES)
                        .unwrap()
                        .lookup_interface(INTERFACE)
                        .unwrap();
                    connection
                        .register_object(OBJECT_PATH, &interface)
                        .method_call(move |_, _, _, _, method, parameters, invocation| {
                            if method == "SignIn" {
                                let call = parameters.get::<(String, String)>().unwrap();
                                portal.sign_ins.lock().unwrap().push(call);
                                invocation.return_value(None);
                            } else if portal.allow {
                                invocation.return_value(Some(&reply(&[
                                    ("user-id", "@alice:example.org"),
                                    ("homeserver-url", "https://matrix.example.org"),
                                ])));
                            } else {
                                invocation.return_error(
                                    gio::DBusError::AccessDenied,
                                    "access to the identity was denied",
                                );
                            }
                        })
                        .build()
                        .unwrap();
                    connection
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "RequestName",
                            Some(&(BUS_NAME, 0u32).to_variant()),
                            None,
                            gio::DBusCallFlags::NONE,
                            -1,
                            gio::Cancellable::NONE,
                        )
                        .unwrap();
                    ready.send(()).unwrap();
                    glib::MainLoop::new(Some(&context), false).run();
                })
                .unwrap();
        });

        is_ready.recv().unwrap();
    }

    fn connect(address: &str) -> gio::DBusConnection {
        gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap()
    }

    /// Run the given future against a bus with a fake portal, or with none.
    fn with_bus<F: AsyncFnOnce(gio::DBusConnection)>(portal: Option<Arc<Portal>>, test: F) {
        let dir = tempfile::tempdir().unwrap();
        let bus = SessionBus::start(dir.path());
        if let Some(portal) = portal {
            serve(bus.address(), portal);
        }

        let context = glib::MainContext::new();
        context
            .with_thread_default(|| context.block_on(test(connect(bus.address()))))
            .unwrap();
    }

    fn portal(allow: bool) -> Arc<Portal> {
        Arc::new(Portal {
            allow,
            sign_ins: Mutex::default(),
        })
    }

    #[test]
    fn nothing_is_offered_without_a_portal() {
        with_bus(None, async |connection| {
            assert!(!is_available_on(&connection).await);
            assert!(matches!(
                get_on(&connection).await,
                Err(OnlineAccountError::Failed(_))
            ));
        });
    }

    #[test]
    fn the_portal_gives_the_account_and_opens_our_url() {
        let portal = portal(true);
        with_bus(Some(portal.clone()), async |connection| {
            assert!(is_available_on(&connection).await);
            let account = get_on(&connection).await.unwrap();
            assert_eq!(account, alice());

            let authorization = url("https://matrix.example.org/authorize?client_id=app");
            sign_in_on(&connection, &authorization, &account.user_id)
                .await
                .unwrap();
        });

        assert_eq!(
            *portal.sign_ins.lock().unwrap(),
            [(
                "https://matrix.example.org/authorize?client_id=app".to_owned(),
                "@alice:example.org".to_owned()
            )]
        );
    }

    #[test]
    fn a_refusal_is_told_apart() {
        with_bus(Some(portal(false)), async |connection| {
            assert!(matches!(
                get_on(&connection).await,
                Err(OnlineAccountError::Denied)
            ));
        });
    }
}
