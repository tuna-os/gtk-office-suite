// SPDX-License-Identifier: AGPL-3.0-or-later
//! OpenAI-compatible quick-reply transcription client.

use std::{
    fmt,
    io::Write as IoWrite,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

#[derive(Debug)]
pub(super) enum TranscribeError {
    Request,
    Response,
}

impl fmt::Display for TranscribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Request => "Could not reach the transcription server.",
            Self::Response => "The transcription server returned an invalid response.",
        })
    }
}

impl std::error::Error for TranscribeError {}

pub(super) fn transcribe(endpoint: &str, wav: &[u8]) -> Result<String, TranscribeError> {
    static NEXT_BOUNDARY: AtomicU64 = AtomicU64::new(0);
    let boundary = format!(
        "hylki-{}-{}",
        std::process::id(),
        NEXT_BOUNDARY.fetch_add(1, Ordering::Relaxed)
    );
    let mut body = Vec::with_capacity(wav.len() + 256);
    write!(
        &mut body,
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
    )
    .map_err(|_| TranscribeError::Request)?;
    body.extend_from_slice(wav);
    write!(&mut body, "\r\n--{boundary}--\r\n").map_err(|_| TranscribeError::Request)?;

    let url = transcription_url(endpoint);
    // No redirects: the loopback-only guard checks the configured URL, so a
    // 307 must not carry the recording to another host.
    let response = no_redirect_agent()
        .post(&url)
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .timeout(Duration::from_secs(60))
        .send_bytes(&body)
        .map_err(|_| TranscribeError::Request)?;
    if !(200..300).contains(&response.status()) {
        return Err(TranscribeError::Request);
    }
    let response: TranscriptionResponse = response
        .into_json()
        .map_err(|_| TranscribeError::Response)?;
    Ok(response.text)
}

fn no_redirect_agent() -> &'static crate::http::Agent {
    static AGENT: std::sync::OnceLock<crate::http::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| crate::http::AgentBuilder::new().redirects(0).build())
}

/// `<base>/audio/transcriptions`. A saved full transcription URL (the
/// earlier setting) is accepted as it is.
fn transcription_url(endpoint: &str) -> String {
    const PATH: &str = "/audio/transcriptions";
    let base = endpoint.trim().trim_end_matches('/');
    let base = base.strip_suffix(PATH).unwrap_or(base);
    format!("{base}{PATH}")
}

#[derive(serde::Deserialize)]
struct TranscriptionResponse {
    text: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        thread,
    };

    fn response(status: &'static str, body: &str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let body = body.to_owned();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
            request
        });
        (format!("http://{address}/v1/"), server)
    }

    fn read_request(stream: &mut TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let count = stream.read(&mut chunk).unwrap();
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..count]);
            if let Some(header_end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..header_end]);
                let length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap();
                if bytes.len() >= header_end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[test]
    fn sends_multipart_to_transcription_path_and_reads_text() {
        let (endpoint, server) = response("200 OK", r#"{"text":"Hello there"}"#);
        assert_eq!(transcribe(&endpoint, b"wave bytes").unwrap(), "Hello there");
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        assert!(request.contains("name=\"model\""));
        assert!(request.contains("whisper-1"));
        assert!(request.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(request
            .to_ascii_lowercase()
            .contains("content-type: audio/wav"));
        assert!(request.contains("wave bytes\r\n--"));
    }

    #[test]
    fn full_saved_url_is_not_doubled() {
        for e in [
            "http://h/v1",
            "http://h/v1/",
            "http://h/v1/audio/transcriptions",
            "http://h/v1/audio/transcriptions/",
        ] {
            assert_eq!(transcription_url(e), "http://h/v1/audio/transcriptions");
        }
    }

    #[test]
    fn rejects_error_status_even_with_text_field() {
        let (endpoint, server) = response("500 Internal Server Error", r#"{"text":"oops"}"#);
        assert!(transcribe(&endpoint, b"wav").is_err());
        server.join().unwrap();
    }

    #[test]
    fn does_not_follow_redirects() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let t = target.local_addr().unwrap();
        let (endpoint, server) = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                read_request(&mut stream);
                write!(
                    stream,
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{t}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            });
            (format!("http://{address}/v1"), server)
        };
        assert!(transcribe(&endpoint, b"wav").is_err());
        server.join().unwrap();
        assert!(
            target.accept().is_err(),
            "the redirect target was contacted"
        );
    }

    #[test]
    fn rejects_http_error() {
        let (endpoint, server) = response("500 Internal Server Error", r#"{"error":"failed"}"#);
        assert!(transcribe(&endpoint, b"wav").is_err());
        server.join().unwrap();
    }

    #[test]
    fn rejects_malformed_json() {
        let (endpoint, server) = response("200 OK", "not json");
        assert!(transcribe(&endpoint, b"wav").is_err());
        server.join().unwrap();
    }

    #[test]
    fn rejects_refused_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        assert!(transcribe(&format!("http://{address}/v1"), b"wav").is_err());
    }
}
