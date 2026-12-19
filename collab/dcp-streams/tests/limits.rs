//! A server that offers more than the client's limits: the client stops and says so.
//! A mock HTTP/1.1 server; no Durable Streams server needed.

use dcp_streams::http::{Http, HttpError, START};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Answers every request with `status`, `headers` and `body`, then closes.
async fn serve(status: &'static str, headers: &'static str, body: Vec<u8>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/stream/", l.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\n{headers}connection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    url
}

#[tokio::test]
async fn one_reply_longer_than_the_limit_is_refused() {
    let url = serve("200 OK", "stream-next-offset: 1\r\nstream-up-to-date: true\r\n", vec![b'x'; 10_000]).await;
    let http = Http::new(&url);
    let r = http.read_chunk_limited("s", START, false, 1_000).await;
    assert!(matches!(r, Err(HttpError::Protocol(_))), "{r:?}");
    let r = http.read_chunk_limited("s", START, false, 10_000).await.unwrap();
    assert_eq!(r.len, 10_000);
}

#[tokio::test]
async fn an_error_reply_is_cut_short() {
    let url = serve("500 Internal Server Error", "", vec![b'e'; 1 << 20]).await;
    match Http::new(&url).delete("s").await {
        Err(HttpError::Status(500, text)) => assert_eq!(text.len(), dcp_streams::http::MAX_ERROR_BYTES),
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn a_server_that_always_has_more_is_read_to_a_total_and_no_further() {
    // Every reply carries a new offset... here the same one, so vary nothing but
    // make each reply progress by echoing a fresh offset per request.
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/stream/", l.local_addr().unwrap());
    let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n = served.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let body = vec![b'x'; 1000];
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: 1000\r\nstream-next-offset: {}\r\nconnection: close\r\n\r\n",
                    i + 1
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    let http = Http::new(&url);
    let r = http.read_bytes("s", 5_000).await;
    assert!(matches!(r, Err(HttpError::Protocol(_))), "{r:?}");
    assert!(served.load(std::sync::atomic::Ordering::SeqCst) <= 7);
}
