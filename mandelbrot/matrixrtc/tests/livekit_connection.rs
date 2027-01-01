// SPDX-License-Identifier: GPL-3.0-or-later

//! The reply of a JWT service is read up to a limit: the service is the one
//! a call membership names, which any room member can write, so how much it
//! sends is not its own to decide.
//!
//! `livekit_connection` needs the `livekit` feature, which the app builds
//! with (`calls-media`); without it this file is empty.

#![cfg(feature = "livekit")]

use std::{
    io::{Read, Write},
    net::TcpListener,
    thread::JoinHandle,
};

use mandelbrot_matrixrtc::livekit_connection::{
    LivekitError, MAX_JWT_SERVICE_REPLY_BYTES, OpenIdToken, SfuConfig, fetch_sfu_config,
    jwt_service_http_client,
};

/// What a JWT service answers with.
const CONFIG: &str = r#"{"url":"wss://sfu.example.org","jwt":"token"}"#;

/// The size of the blocks of spaces a test service pads its reply with.
const BLOCK: usize = 64 * 1024;

/// A JWT service on loopback that answers one request with `status`,
/// then `blocks` blocks of spaces, then `tail`. Spaces are JSON
/// whitespace, so the padded reply still parses.
///
/// Returns its URL and a handle giving how many bytes of padding it
/// could send before the client hung up.
fn jwt_service(
    status: &'static str,
    blocks: usize,
    tail: &'static str,
) -> (String, JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    let service = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);

        // No `Content-Length`: the reply ends when the connection does.
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n"
        );
        if stream.write_all(head.as_bytes()).is_err() {
            return 0;
        }

        let block = vec![b' '; BLOCK];
        let mut sent = 0;
        for _ in 0..blocks {
            if stream.write_all(&block).is_err() {
                return sent;
            }
            sent += BLOCK;
        }
        let _ = stream.write_all(tail.as_bytes());
        sent
    });

    (url, service)
}

/// Read a whole request, so that closing the connection later does not
/// reset it under the client.
fn read_request(stream: &mut impl Read) {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let read = stream.read(&mut buffer).unwrap_or(0);
        request.extend_from_slice(&buffer[..read]);

        let text = String::from_utf8_lossy(&request);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if body.len() >= length {
                return;
            }
        }
        if read == 0 {
            return;
        }
    }
}

/// Wait for the service to be done, and return what it sent.
///
/// Not on the runtime's thread: closing a connection whose reply was
/// given up on is a task of that runtime, and the service only finishes
/// once the connection is closed.
async fn sent_by(service: JoinHandle<usize>) -> usize {
    tokio::task::spawn_blocking(move || service.join().unwrap())
        .await
        .unwrap()
}

/// Ask the service at `url` for the SFU configuration.
async fn fetch(url: &str) -> Result<SfuConfig, LivekitError> {
    let token = OpenIdToken {
        access_token: "openid".to_owned(),
        token_type: "Bearer".to_owned(),
        matrix_server_name: "example.org".to_owned(),
        expires_in: 3600,
    };
    let http = jwt_service_http_client().unwrap();
    fetch_sfu_config(&http, url, "!room:example.org", "DEVICE", &token).await
}

#[tokio::test]
async fn reads_the_configuration_from_a_reply_within_the_limit() {
    let (url, service) = jwt_service("200 OK", 0, CONFIG);

    let config = fetch(&url).await.unwrap();

    assert_eq!(config.url, "wss://sfu.example.org");
    assert_eq!(config.jwt, "token");
    sent_by(service).await;
}

/// A reply one configuration longer than the limit, and valid JSON all
/// the same.
#[tokio::test]
async fn refuses_a_reply_longer_than_the_limit() {
    assert_eq!(BLOCK, MAX_JWT_SERVICE_REPLY_BYTES);
    let (url, service) = jwt_service("200 OK", 1, CONFIG);

    let error = fetch(&url).await.unwrap_err();

    assert!(
        error.to_string().contains("longer than 65536 bytes"),
        "{error}"
    );
    sent_by(service).await;
}

/// A service that would send 256 MiB is hung up on long before that:
/// what it gets to send is the limit and what the sockets buffer.
#[tokio::test]
async fn stops_reading_a_reply_at_the_limit() {
    let blocks = 256 * 1024 * 1024 / BLOCK;
    let (url, service) = jwt_service("200 OK", blocks, CONFIG);

    fetch(&url).await.unwrap_err();

    let sent = sent_by(service).await;
    assert!(sent < 64 * 1024 * 1024, "the service sent {sent} bytes");
}

/// The status of a failed request is reported whatever comes with it,
/// and the error carries none of an overlong body.
#[tokio::test]
async fn reports_the_status_of_a_failure_with_an_overlong_body() {
    let (url, service) = jwt_service("403 Forbidden", 1, "no");

    let error = fetch(&url).await.unwrap_err().to_string();

    assert!(error.contains("403 Forbidden"), "{error}");
    assert!(error.len() < 200, "the error is {} bytes", error.len());
    sent_by(service).await;
}

#[tokio::test]
async fn reports_the_body_of_a_failure() {
    let (url, service) = jwt_service("403 Forbidden", 0, "not in the room");

    let error = fetch(&url).await.unwrap_err().to_string();

    assert!(error.contains("403 Forbidden: not in the room"), "{error}");
    sent_by(service).await;
}
