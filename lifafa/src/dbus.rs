//! A blocking face for the D-Bus calls Lifafa makes from plain threads
//! (#2027).
//!
//! zbus 6 dropped its blocking API. Each call here runs the async one to
//! completion with [`zbus::block_on`], on the calling thread, which is what
//! `zbus::blocking` did. zbus 6 drives a connection on the thread that made
//! it, while that thread is inside `block_on`: keep a [`Connection`] on the
//! thread that opened it, as every caller here does.

use zbus::names::{BusName, InterfaceName, MemberName};
use zbus::wire::ObjectPath;
use zbus::Message;

/// A D-Bus connection used with blocking calls.
#[derive(Clone, Debug)]
pub(crate) struct Connection(zbus::Connection);

impl Connection {
    /// The session bus.
    pub(crate) fn session() -> zbus::Result<Self> {
        zbus::block_on(zbus::Connection::session()).map(Self)
    }

    /// The session bus, with every method call given up on after `timeout`
    /// (it then fails with an `InputOutput` error of kind `TimedOut`). A zbus
    /// call has none of its own, so a peer that never answers would hold the
    /// calling thread for good (#691).
    pub(crate) fn session_with_timeout(timeout: std::time::Duration) -> zbus::Result<Self> {
        zbus::block_on(async {
            zbus::connection::Builder::session()
                .method_timeout(timeout)
                .build()
                .await
        })
        .map(Self)
    }

    /// Wrap an existing `zbus::Connection` (used by tests on an in-process
    /// peer bus).
    #[cfg(test)]
    pub(crate) fn from_zbus(conn: zbus::Connection) -> Self {
        Self(conn)
    }

    /// The async connection underneath, for a call made inside
    /// [`zbus::block_on`] on this thread.
    pub(crate) fn inner(&self) -> &zbus::Connection {
        &self.0
    }

    /// Call a method and wait for its reply.
    pub(crate) fn call_method<'d, 'p, 'i, 'm, D, P, I, M, B>(
        &self,
        destination: Option<D>,
        path: P,
        interface: Option<I>,
        method_name: M,
        body: &B,
    ) -> zbus::Result<Message>
    where
        D: TryInto<BusName<'d>>,
        P: TryInto<ObjectPath<'p>>,
        I: TryInto<InterfaceName<'i>>,
        M: TryInto<MemberName<'m>>,
        D::Error: Into<zbus::Error>,
        P::Error: Into<zbus::Error>,
        I::Error: Into<zbus::Error>,
        M::Error: Into<zbus::Error>,
        B: serde::ser::Serialize + zbus::DynamicType,
    {
        zbus::block_on(
            self.0
                .call_method(destination, path, interface, method_name, body),
        )
    }

    /// Emit a signal.
    pub(crate) fn emit_signal<'d, 'p, 'i, 'm, D, P, I, M, B>(
        &self,
        destination: Option<D>,
        path: P,
        interface: I,
        signal_name: M,
        body: &B,
    ) -> zbus::Result<()>
    where
        D: TryInto<BusName<'d>>,
        P: TryInto<ObjectPath<'p>>,
        I: TryInto<InterfaceName<'i>>,
        M: TryInto<MemberName<'m>>,
        D::Error: Into<zbus::Error>,
        P::Error: Into<zbus::Error>,
        I::Error: Into<zbus::Error>,
        M::Error: Into<zbus::Error>,
        B: serde::ser::Serialize + zbus::DynamicType,
    {
        zbus::block_on(
            self.0
                .emit_signal(destination, path, interface, signal_name, body),
        )
    }
}
