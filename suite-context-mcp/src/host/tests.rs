use super::*;
use crate::{relay, DocumentContext};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::time::Duration;

const GET_CONTEXT: &str = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"office_get_context\"}}\n";

struct Fixed(DocumentContext);
impl ContextSource for Fixed {
    fn current(&self) -> Option<DocumentContext> {
        Some(self.0.clone())
    }
}

struct Doc {
    dir: tempfile::TempDir,
    grant: Grant,
    path: PathBuf,
}

fn doc() -> Doc {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().canonicalize().unwrap().join("a.odt");
    std::fs::write(&path, b"x").unwrap();
    let grant = Grant::new(&path).unwrap();
    Doc { dir, grant, path }
}

fn enabled() -> Config {
    Config { enabled: true, ..Config::default() }
}

fn start(d: &Doc, socket: &Path) -> std::io::Result<Share> {
    let context = DocumentContext { path: Some(d.path.clone()), text: "shared text".into(), ..Default::default() };
    Share::start(socket, enabled(), d.grant.clone(), move || Fixed(context.clone()))
}

#[test]
fn a_client_reads_through_the_relay() {
    let d = doc();
    let socket = d.dir.path().join("app/context-mcp/context.sock");
    let _share = start(&d, &socket).unwrap();
    let mut out = Vec::new();
    relay(&socket, std::io::Cursor::new(GET_CONTEXT), &mut out).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("shared text"));
    let mode = std::fs::metadata(socket.parent().unwrap()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn an_existing_directory_is_restricted() {
    let d = doc();
    let parent = d.dir.path().join("open");
    std::fs::create_dir(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _share = start(&d, &parent.join("context.sock")).unwrap();
    assert_eq!(std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777, 0o700);
}

#[test]
fn a_symlinked_directory_is_refused() {
    let d = doc();
    std::fs::create_dir(d.dir.path().join("real")).unwrap();
    symlink(d.dir.path().join("real"), d.dir.path().join("link")).unwrap();
    assert!(start(&d, &d.dir.path().join("link/context.sock")).is_err());
    assert!(!d.dir.path().join("real/context.sock").exists());
}

#[test]
fn stop_revokes_closes_an_idle_client_and_unlinks() {
    let d = doc();
    let socket = d.dir.path().join("s/context.sock");
    let mut share = start(&d, &socket).unwrap();
    let mut client = UnixStream::connect(&socket).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    // A reply proves the connection was accepted before the stop.
    client.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n").unwrap();
    let mut replies = BufReader::new(client);
    let mut line = String::new();
    replies.read_line(&mut line).unwrap();
    share.stop();
    line.clear();
    assert_eq!(replies.read_line(&mut line).unwrap(), 0, "the idle connection is closed");
    assert!(d.grant.is_revoked());
    assert!(!socket.exists());
    assert!(UnixStream::connect(&socket).is_err());
}

#[test]
fn drop_stops_the_share() {
    let d = doc();
    let socket = d.dir.path().join("s/context.sock");
    drop(start(&d, &socket).unwrap());
    assert!(d.grant.is_revoked());
    assert!(!socket.exists());
}

#[test]
fn stop_leaves_a_socket_it_did_not_make() {
    let d = doc();
    let socket = d.dir.path().join("context.sock");
    let mut share = start(&d, &socket).unwrap();
    // Moved, not removed, so its inode cannot be given to the next one.
    std::fs::rename(&socket, d.dir.path().join("old.sock")).unwrap();
    let _other = UnixListener::bind(&socket).unwrap();
    share.stop();
    assert!(UnixStream::connect(&socket).is_ok());
}

#[test]
fn a_stale_socket_is_replaced() {
    let d = doc();
    let socket = d.dir.path().join("context.sock");
    drop(UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    let _share = start(&d, &socket).unwrap();
    assert!(UnixStream::connect(&socket).is_ok());
}

#[test]
fn a_live_socket_is_left_alone() {
    let d = doc();
    let socket = d.dir.path().join("context.sock");
    let other = UnixListener::bind(&socket).unwrap();
    let err = start(&d, &socket).err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    assert!(UnixStream::connect(&socket).is_ok());
    drop(other);
}

#[test]
fn a_path_that_is_not_a_socket_is_left_alone() {
    let d = doc();
    let socket = d.dir.path().join("context.sock");
    std::fs::write(&socket, b"keep").unwrap();
    assert!(start(&d, &socket).is_err());
    assert_eq!(std::fs::read(&socket).unwrap(), b"keep");
}

#[test]
fn a_disabled_config_does_not_listen() {
    let d = doc();
    let socket = d.dir.path().join("s/context.sock");
    let context = DocumentContext::default();
    assert!(Share::start(&socket, Config::default(), d.grant.clone(), move || Fixed(context.clone())).is_err());
    assert!(!socket.exists());
}
