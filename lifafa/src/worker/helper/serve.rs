//! A helper kept running between requests (#3039): started once with
//! `{"version":1,"op":"serve"}`, it answers one request per line on the
//! same pipes and keeps the session it resumed, so a request no longer pays
//! for a process start and a sign-in each (#2535).
//!
//! The protocol is unchanged otherwise: the same request objects, the same
//! replies, one per line, in order. stderr is discarded as for any run.
//!
//! Nothing depends on the helper supporting it:
//! - a helper from before `serve` reads its request until stdin closes, so
//!   it says nothing to the opening line; closing stdin gets its answer,
//!   an error, and from then on every request runs the one-shot way;
//! - a request that arrives while the kept helper is busy runs the
//!   one-shot way beside it, as all requests did before;
//! - a kept helper that fails, crashes or overruns is stopped, and the
//!   next request starts another.

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{
    envelope, locate_helper, run_helper, HelperError, HelperSpec, Object, Transport,
    PROTOCOL_VERSION, WATCH_EXIT_GRACE,
};

/// How long a helper started with `serve` has to say it is serving. A
/// helper that knows the request answers before it does any network work.
const SERVE_READY_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(10)
};

/// After a kept helper failed to start for some reason other than not
/// knowing `serve`, requests run one-shot for this long before another
/// start is tried.
const SERVE_RETRY: Duration = Duration::from_secs(10 * 60);

/// The kept helper of one transport.
#[derive(Default)]
enum Server {
    /// None yet, or the last one was stopped.
    #[default]
    Idle,
    Running(Serving),
    /// The helper answered `serve` as a request it does not know: it is
    /// from before it. Every request runs one-shot.
    Unsupported,
    /// A start failed; not tried again before this.
    Resting(Instant),
}

/// One request per run while a kept helper can't be had, else through it,
/// for the helper `spec` names.
pub(in crate::worker) fn serving_transport(spec: HelperSpec) -> Transport {
    serving_transport_with(spec, move || locate_helper(spec))
}

/// [`serving_transport`] with the helper found by `locate`.
fn serving_transport_with(
    spec: HelperSpec,
    locate: impl Fn() -> Result<PathBuf, HelperError> + Send + Sync + 'static,
) -> Transport {
    let server = Arc::new(Mutex::new(Server::Idle));
    Arc::new(move |request| {
        let executable = locate()?;
        let started = Instant::now();
        let Some(result) = serve_request(&server, &executable, request, spec) else {
            // Not taken by a kept helper: `run_helper` logs its own time.
            return run_helper(&executable, request, spec);
        };
        let op = request.get("op").and_then(Value::as_str).unwrap_or("?");
        tracing::debug!(
            "kept helper {} op {} took {:?} ({})",
            spec.name,
            op,
            started.elapsed(),
            if result.is_ok() { "ok" } else { "failed" }
        );
        result
    })
}

/// `request` answered by the kept helper, started first when there is
/// none; `None` when it is to run one-shot instead.
fn serve_request(
    server: &Mutex<Server>,
    executable: &Path,
    request: &Value,
    spec: HelperSpec,
) -> Option<Result<Object, HelperError>> {
    // Busy with another request: that one keeps it.
    let mut server = server.try_lock().ok()?;
    match &*server {
        Server::Running(_) | Server::Idle => {}
        Server::Unsupported => return None,
        Server::Resting(until) if Instant::now() < *until => return None,
        Server::Resting(_) => *server = Server::Idle,
    }
    if matches!(*server, Server::Idle) {
        *server = match Serving::start(executable, spec) {
            Started::Serving(serving) => Server::Running(serving),
            Started::Unsupported => {
                tracing::info!("helper {} can't serve; one run per request", spec.name);
                Server::Unsupported
            }
            Started::Failed => {
                tracing::warn!("helper {} did not start serving", spec.name);
                Server::Resting(Instant::now() + SERVE_RETRY)
            }
        };
    }
    let Server::Running(serving) = &mut *server else {
        return None;
    };
    match serving.ask(request, spec) {
        Ok(reply) => Some(Ok(reply)),
        Err(lost) => {
            // Dropping it stops the process.
            *server = Server::Idle;
            match lost {
                // Nothing reached it: the request can run one-shot.
                Lost::Unsent => None,
                Lost::Failed(error) => Some(Err(error)),
            }
        }
    }
}

/// How a kept helper's start went.
enum Started {
    Serving(Serving),
    Unsupported,
    Failed,
}

/// How a request through a kept helper failed. Either way it is stopped.
#[derive(Debug)]
enum Lost {
    /// The request never reached it whole, so it did nothing with it.
    Unsent,
    /// It may have acted on the request; the code says how it ended.
    Failed(HelperError),
}

/// A running `serve` helper.
struct Serving {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Result<Object, HelperError>>,
}

impl Serving {
    fn start(executable: &Path, spec: HelperSpec) -> Started {
        let Ok(mut child) = Command::new(executable)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return Started::Failed;
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Started::Failed;
        };
        let (tx, lines) = std::sync::mpsc::channel();
        let reader = std::thread::Builder::new()
            .name(format!("{}-serve", spec.name))
            .spawn(move || read_lines(stdout, spec.max_response_bytes, &tx));
        // From here on dropping it stops the process.
        let mut serving = Serving {
            child,
            stdin: Some(stdin),
            lines,
        };
        if reader.is_err() {
            return Started::Failed;
        }
        let mut hello = envelope("serve", Object::new()).to_string().into_bytes();
        hello.push(b'\n');
        let written = serving
            .stdin
            .as_mut()
            .map(|stdin| stdin.write_all(&hello).and_then(|()| stdin.flush()));
        if !matches!(written, Some(Ok(()))) {
            return Started::Failed;
        }
        match serving.lines.recv_timeout(SERVE_READY_WAIT) {
            Ok(Ok(reply)) if is_ready(&reply) => Started::Serving(serving),
            // It answered, and not by serving: it does not know the request.
            Ok(Ok(_)) => Started::Unsupported,
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => Started::Failed,
            Err(RecvTimeoutError::Timeout) => {
                // A helper from before `serve` reads its request until
                // stdin closes, and only then answers it, with an error.
                drop(serving.stdin.take());
                match serving.lines.recv_timeout(WATCH_EXIT_GRACE) {
                    Ok(Ok(reply)) if !is_ready(&reply) => Started::Unsupported,
                    _ => Started::Failed,
                }
            }
        }
    }

    /// One request and its reply. Blocking for at most `spec.timeout`.
    fn ask(&mut self, request: &Value, spec: HelperSpec) -> Result<Object, Lost> {
        let mut input = serde_json::to_vec(request)
            .map_err(|_| Lost::Failed(HelperError::new("invalid_request")))?;
        // serde_json escapes every newline inside a string, so this one
        // is the only one in the line.
        input.push(b'\n');
        let mut stdin = self.stdin.take().ok_or(Lost::Unsent)?;
        // The request may be larger than the pipe holds: written beside the
        // wait, so a helper that stops reading is caught by the deadline.
        let writer = std::thread::spawn(move || {
            stdin
                .write_all(&input)
                .and_then(|()| stdin.flush())
                .map(|()| stdin)
        });
        let reply = self.lines.recv_timeout(spec.timeout);
        if matches!(reply, Err(RecvTimeoutError::Timeout)) {
            // Also ends a write that is stuck.
            let _ = self.child.kill();
        }
        let written = writer.join().ok().and_then(Result::ok);
        match reply {
            Ok(Ok(reply)) => {
                self.stdin = written;
                if self.stdin.is_none() {
                    return Err(Lost::Failed(HelperError::new("helper_failed")));
                }
                Ok(reply)
            }
            Ok(Err(error)) => Err(Lost::Failed(error)),
            Err(RecvTimeoutError::Timeout) => {
                tracing::warn!("kept helper {} timed out and was stopped", spec.name);
                Err(Lost::Failed(HelperError::new("timeout")))
            }
            // It ended before it had the whole line, which it then does
            // not act on.
            Err(RecvTimeoutError::Disconnected) if written.is_none() => Err(Lost::Unsent),
            Err(RecvTimeoutError::Disconnected) => {
                tracing::warn!("kept helper {} ended mid-request", spec.name);
                Err(Lost::Failed(HelperError::new("helper_failed")))
            }
        }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + WATCH_EXIT_GRACE;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `{"version":1,"result":{"serving":true}}`, the answer to `serve`.
fn is_ready(reply: &Object) -> bool {
    reply.get("version").and_then(Value::as_u64) == Some(PROTOCOL_VERSION)
        && reply
            .get("result")
            .and_then(|result| result.get("serving"))
            .and_then(Value::as_bool)
            == Some(true)
}

/// The helper's lines into `tx`, each a JSON object, until it ends, a line
/// holds more than `cap` bytes or not an object, or the receiver has gone. The
/// reply is not checked here: [`super::exchange`] does that, as for a
/// one-shot run.
fn read_lines(
    stdout: std::process::ChildStdout,
    cap: usize,
    tx: &Sender<Result<Object, HelperError>>,
) {
    let mut reader = std::io::BufReader::new(stdout);
    loop {
        let mut line = Vec::new();
        let read = (&mut reader)
            .take(cap as u64 + 2)
            .read_until(b'\n', &mut line);
        let parsed = match read {
            Ok(0) => return,
            Err(_) => Err(HelperError::new("helper_failed")),
            Ok(_) if line.strip_suffix(b"\n").unwrap_or(&line).len() > cap => {
                Err(HelperError::new("response_too_large"))
            }
            Ok(_) if line.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(_) => match serde_json::from_slice(&line) {
                Ok(Value::Object(object)) => Ok(object),
                _ => Err(HelperError::new("invalid_response")),
            },
        };
        let last = parsed.is_err();
        if tx.send(parsed).is_err() || last {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
