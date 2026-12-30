use std::time::{Duration, Instant};

use opendisc_api::{ApiConfig, serve_with_config};
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
async fn health_over_tcp_returns_ok_within_timeout() {
    let db = NamedTempFile::new().expect("temp database file");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener");
    let addr = listener.local_addr().expect("listener addr");
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let config = ApiConfig {
        database_path: db.path().to_path_buf(),
        workos_client_id: None,
        workos_issuer: None,
        workos_jwks_url: None,
        workos_api_key: None,
        workos_api_base: None,
        workos_redirect_uri: None,
    };

    let server = tokio::spawn(async move {
        serve_with_config(listener, config, async move {
            let _ = stop_rx.await;
        })
        .await
    });

    let started = Instant::now();
    let response = get_health(addr).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "ok");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "health took {:?}",
        started.elapsed()
    );

    let _ = stop_tx.send(());
    server.await.expect("server task").expect("server shutdown");
}

#[tokio::test]
async fn serve_fails_when_database_path_is_a_directory() {
    let dir = tempfile::tempdir().expect("temp directory");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener");
    let config = ApiConfig {
        database_path: dir.path().to_path_buf(),
        workos_client_id: None,
        workos_issuer: None,
        workos_jwks_url: None,
        workos_api_key: None,
        workos_api_base: None,
        workos_redirect_uri: None,
    };
    let err = serve_with_config(listener, config, async {})
        .await
        .expect_err("directory is not a database");
    assert!(!err.to_string().is_empty());
}

struct HttpResponse {
    status: u16,
    body: String,
}

async fn get_health(addr: std::net::SocketAddr) -> HttpResponse {
    let mut stream = connect_with_retry(addr).await;
    let request = format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buf = String::new();
    stream
        .read_to_string(&mut buf)
        .await
        .expect("read response");
    let status = buf
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_owned();
    HttpResponse { status, body }
}

async fn connect_with_retry(addr: std::net::SocketAddr) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match TcpStream::connect(addr).await {
            Ok(stream) => return stream,
            Err(err) if Instant::now() < deadline => {
                let _ = err;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(_) => {
                return TcpStream::connect(addr)
                    .await
                    .expect("connect to test server");
            }
        }
    }
}
