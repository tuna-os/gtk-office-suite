//! The kept helper against shell scripts standing in for one.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::*;
use crate::worker::helper::test_support::{script, FakeHelper};

const SPEC: HelperSpec = HelperSpec {
    name: "hylki-test-helper",
    codes: &["session_revoked"],
    max_response_bytes: 1000,
    timeout: Duration::from_secs(20),
    rotates_sessions: false,
};

const OK: &str = r#"{"version":1,"result":{"ok":true}}"#;

/// A helper that knows `serve`, as tuta-unofficial-sdk#94 made it: every
/// start is noted in `runs`, each served line in `served`, each one-shot
/// request in `oneshot`. A served line holding `slow` takes a second,
/// `hang` five, and `crash` ends it before any answer.
fn serving_helper() -> FakeHelper {
    script(
        r#"echo run >> "$dir/runs"
IFS= read -r first
case "$first" in
  *'"op":"serve"'*)
    echo '{"version":1,"result":{"serving":true}}'
    while IFS= read -r line; do
      echo "$line" >> "$dir/served"
      case "$line" in *crash*) exit 3;; esac
      case "$line" in *slow*) sleep 1;; esac
      case "$line" in *hang*) sleep 5;; esac
      cat "$dir/reply"; echo
    done
    echo ended > "$dir/ended";;
  *)
    echo "$first" >> "$dir/oneshot"
    cat > /dev/null
    cat "$dir/reply";;
esac
"#,
        OK,
    )
}

/// A helper from before `serve`: it reads its request until stdin closes,
/// and answers `serve` as a request it does not know.
fn old_helper() -> FakeHelper {
    script(
        r#"echo run >> "$dir/runs"
input=$(cat)
case "$input" in
  *'"op":"serve"'*) echo '{"version":1,"error":{"code":"unsupported_operation"}}';;
  *) cat "$dir/reply";;
esac
"#,
        OK,
    )
}

fn transport(helper: &FakeHelper, spec: HelperSpec) -> Transport {
    let path: PathBuf = helper.path();
    serving_transport_with(spec, move || Ok(path.clone()))
}

fn lines(helper: &FakeHelper, file: &str) -> usize {
    std::fs::read_to_string(helper.dir().join(file))
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn ask(transport: &Transport, op: &str) -> Result<Object, HelperError> {
    transport(&json!({"version": 1, "op": op, "session": {"access_token": "TOKEN-SECRET"}}))
}

#[test]
fn one_kept_helper_answers_request_after_request() {
    let helper = serving_helper();
    let transport = transport(&helper, SPEC);
    for _ in 0..3 {
        let reply = ask(&transport, "list").unwrap();
        assert_eq!(
            Value::Object(reply),
            serde_json::from_str::<Value>(OK).unwrap()
        );
    }
    assert_eq!(lines(&helper, "runs"), 1);
    assert_eq!(lines(&helper, "served"), 3);
    assert_eq!(lines(&helper, "oneshot"), 0);
    // Each request went whole on its own line, the session in it.
    let served = std::fs::read_to_string(helper.dir().join("served")).unwrap();
    let first: Value = serde_json::from_str(served.lines().next().unwrap()).unwrap();
    assert_eq!(first["op"], "list");
    assert_eq!(first["session"]["access_token"], "TOKEN-SECRET");
    // Dropping the transport closes stdin, and the helper leaves.
    drop(transport);
    assert!(helper.ended());
}

#[test]
fn a_helper_from_before_serve_runs_once_per_request() {
    let helper = old_helper();
    let transport = transport(&helper, SPEC);
    assert!(ask(&transport, "list").is_ok());
    assert!(ask(&transport, "list").is_ok());
    // One start that offered `serve`, then a run per request, with no
    // second offer.
    assert_eq!(lines(&helper, "runs"), 3);
}

#[test]
fn a_kept_helper_that_ends_mid_request_fails_it_and_the_next_starts_another() {
    let helper = serving_helper();
    let transport = transport(&helper, SPEC);
    assert!(ask(&transport, "list").is_ok());
    let err = ask(&transport, "crash").unwrap_err();
    assert_eq!(err.code, "helper_failed");
    assert!(ask(&transport, "list").is_ok());
    assert_eq!(lines(&helper, "runs"), 2);
    assert_eq!(lines(&helper, "oneshot"), 0);
}

#[test]
fn a_kept_helper_that_overruns_is_stopped() {
    let helper = serving_helper();
    let spec = HelperSpec {
        timeout: Duration::from_secs(1),
        ..SPEC
    };
    let transport = transport(&helper, spec);
    let err = ask(&transport, "hang").unwrap_err();
    assert_eq!(err.code, "timeout");
    assert!(ask(&transport, "list").is_ok());
    assert_eq!(lines(&helper, "runs"), 2);
}

#[test]
fn a_request_while_the_kept_helper_is_busy_runs_beside_it() {
    let helper = serving_helper();
    let transport = transport(&helper, SPEC);
    assert!(ask(&transport, "list").is_ok());
    let slow = {
        let transport = Arc::clone(&transport);
        std::thread::spawn(move || ask(&transport, "slow"))
    };
    std::thread::sleep(Duration::from_millis(300));
    assert!(ask(&transport, "list").is_ok());
    assert!(slow.join().unwrap().is_ok());
    assert_eq!(lines(&helper, "oneshot"), 1);
    assert_eq!(lines(&helper, "served"), 2);
}

#[test]
fn error_replies_keep_the_helper_and_reach_the_caller() {
    let helper = serving_helper();
    std::fs::write(
        helper.dir().join("reply"),
        r#"{"version":1,"error":{"code":"session_revoked"}}"#,
    )
    .unwrap();
    let transport = transport(&helper, SPEC);
    let reply = ask(&transport, "list").unwrap();
    assert_eq!(reply["error"]["code"], "session_revoked");
    let err = crate::worker::helper::request(&transport, SPEC, "list", Object::new()).unwrap_err();
    assert_eq!(err.code, "session_revoked");
    assert_eq!(lines(&helper, "runs"), 1);
}

#[test]
fn an_oversized_or_garbled_line_fails_the_request() {
    for reply in [
        format!("{{\"version\":1,\"result\":\"{}\"}}", "a".repeat(1000)),
        "not json".to_string(),
    ] {
        let helper = serving_helper();
        std::fs::write(helper.dir().join("reply"), &reply).unwrap();
        let transport = transport(&helper, SPEC);
        let err = ask(&transport, "list").unwrap_err();
        assert!(
            ["response_too_large", "invalid_response"].contains(&err.code.as_str()),
            "{}",
            err.code
        );
    }
}

#[test]
fn readiness_is_only_the_serving_result() {
    let ready = |text: &str| {
        is_ready(
            serde_json::from_str::<Value>(text)
                .unwrap()
                .as_object()
                .unwrap(),
        )
    };
    assert!(ready(r#"{"version":1,"result":{"serving":true}}"#));
    assert!(!ready(r#"{"version":2,"result":{"serving":true}}"#));
    assert!(!ready(r#"{"version":1,"result":{"serving":"yes"}}"#));
    assert!(!ready(
        r#"{"version":1,"error":{"code":"unsupported_operation"}}"#
    ));
}
