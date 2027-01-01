// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's side of a share: the Unix socket it listens on, and the
//! connections accepted on it, for as long as the user shares one document.

use std::collections::HashMap;
use std::io::{BufReader, Error, ErrorKind, Result};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::{serve, Config, ContextSource, Grant};

/// How often the accept thread looks for a client and for the stop.
const POLL: Duration = Duration::from_millis(50);

type Connections = Arc<Mutex<HashMap<u64, UnixStream>>>;

/// A running share. [`Share::stop`], which dropping it also runs, ends it.
pub struct Share {
    socket: PathBuf,
    /// Device and inode of the socket this share made.
    made: (u64, u64),
    grant: Grant,
    stopped: Arc<AtomicBool>,
    connections: Connections,
    accepting: Option<JoinHandle<()>>,
}

impl Share {
    /// Listen on `socket` and [`serve`] each connection on a thread of its
    /// own, with a source from `source`. The socket's directory is made, or
    /// restricted to, 0700.
    pub fn start<S, F>(socket: &Path, cfg: Config, grant: Grant, source: F) -> Result<Share>
    where
        S: ContextSource + Send + 'static,
        F: Fn() -> S + Send + 'static,
    {
        if !cfg.enabled {
            return Err(Error::new(ErrorKind::PermissionDenied, "sharing is disabled"));
        }
        let dir = socket.parent().ok_or_else(|| Error::new(ErrorKind::InvalidInput, "the socket needs a directory"))?;
        restrict(dir)?;
        remove_stale(socket)?;
        let listener = UnixListener::bind(socket)?;
        listener.set_nonblocking(true)?;
        let meta = std::fs::symlink_metadata(socket)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let connections = Connections::default();
        let accepting = std::thread::Builder::new().name("context-mcp".into()).spawn({
            let (stopped, connections, grant) = (stopped.clone(), connections.clone(), grant.clone());
            move || accept(&listener, &stopped, &connections, &cfg, &grant, &source)
        })?;
        Ok(Share {
            socket: socket.to_path_buf(),
            made: (meta.dev(), meta.ino()),
            grant,
            stopped,
            connections,
            accepting: Some(accepting),
        })
    }

    /// Revoke the grant, close the listener and every accepted connection,
    /// and unlink the socket. It does not wait for the connection threads,
    /// so a source that is waiting on the caller's thread cannot block it.
    pub fn stop(&mut self) {
        let Some(accepting) = self.accepting.take() else { return };
        self.grant.revoke();
        self.stopped.store(true, Ordering::SeqCst);
        // The listener closes with its thread; nothing is accepted after this.
        let _ = accepting.join();
        for stream in self.connections.lock().unwrap_or_else(PoisonError::into_inner).values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        // Only the socket made here: never one another share has put there.
        if std::fs::symlink_metadata(&self.socket).is_ok_and(|m| (m.dev(), m.ino()) == self.made) {
            let _ = std::fs::remove_file(&self.socket);
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Make `dir` a real directory only this user can enter.
fn restrict(dir: &Path) -> Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // `symlink_metadata`: a link to a directory is not a directory here.
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(Error::new(ErrorKind::InvalidInput, format!("{} is not a directory", dir.display())));
    }
    // Fails for a directory another user owns.
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Remove a socket nothing listens on any more. Anything else stays.
fn remove_stale(socket: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(socket) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if !meta.file_type().is_socket() {
        return Err(Error::new(ErrorKind::AlreadyExists, format!("{} is not a socket", socket.display())));
    }
    match UnixStream::connect(socket) {
        Ok(_) => Err(Error::new(ErrorKind::AddrInUse, "a document is already being shared")),
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => std::fs::remove_file(socket),
        Err(e) => Err(e),
    }
}

fn accept<S, F>(listener: &UnixListener, stopped: &AtomicBool, connections: &Connections, cfg: &Config, grant: &Grant, source: &F)
where
    S: ContextSource + Send + 'static,
    F: Fn() -> S,
{
    let mut next = 0u64;
    while !stopped.load(Ordering::SeqCst) {
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(POLL);
            continue;
        };
        // A connection that cannot be closed by `stop` is not served.
        let Ok(kept) = stream.try_clone() else { continue };
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        next += 1;
        let id = next;
        connections.lock().unwrap_or_else(PoisonError::into_inner).insert(id, kept);
        let (cfg, grant, source, open) = (cfg.clone(), grant.clone(), source(), connections.clone());
        let spawned = std::thread::Builder::new().name("context-mcp-client".into()).spawn(move || {
            // A client that went away is no fault of the share.
            let _ = serve(&cfg, &grant, &source, BufReader::new(&stream), &stream);
            let _ = stream.shutdown(Shutdown::Both);
            open.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
        });
        if spawned.is_err() {
            connections.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
        }
    }
}

#[cfg(test)]
mod tests;
