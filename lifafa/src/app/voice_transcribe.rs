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

    let url = format!("{}/audio/transcriptions", endpoint.trim_end_matches('/'));
    let response = crate::http::post(&url)
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .timeout(Duration::from_secs(60))
        .send_bytes(&body)
        .map_err(|_| TranscribeError::Request)?;
    let response: TranscriptionResponse = response
        .into_json()
        .map_err(|_| TranscribeError::Response)?;
    Ok(response.text)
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
