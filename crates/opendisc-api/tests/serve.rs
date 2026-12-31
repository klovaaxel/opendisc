use std::time::{Duration, Instant};

use opendisc_api::{ApiConfig, serve_with_config};
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Wait until the server answers before timing the health request.
/// The `/v1` one-second budget applies to that request.
const STARTUP_LIMIT: Duration = Duration::from_secs(10);
const REQUEST_LIMIT: Duration = Duration::from_secs(1);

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

    wait_until_serving(addr).await;

    let started = Instant::now();
    let response = get_health(addr).await;
    let elapsed = started.elapsed();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "ok");
    assert!(
        elapsed < REQUEST_LIMIT,
        "health took {elapsed:?}, limit is {REQUEST_LIMIT:?}"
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

async fn wait_until_serving(addr: std::net::SocketAddr) {
    let deadline = Instant::now() + STARTUP_LIMIT;
    loop {
        if let Ok(response) = try_health(addr).await
            && response.status == 200
            && response.body == "ok"
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "test server did not serve health within {STARTUP_LIMIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn get_health(addr: std::net::SocketAddr) -> HttpResponse {
    try_health(addr).await.expect("health request")
}

async fn try_health(addr: std::net::SocketAddr) -> std::io::Result<HttpResponse> {
    let mut stream = TcpStream::connect(addr).await?;
    let request = format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    tokio::time::timeout(REQUEST_LIMIT, stream.write_all(request.as_bytes()))
        .await
        .map_err(|_| std::io::Error::other("health write timed out"))??;
    let mut buf = String::new();
    tokio::time::timeout(REQUEST_LIMIT, stream.read_to_string(&mut buf))
        .await
        .map_err(|_| std::io::Error::other("health read timed out"))??;
    let status = buf
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("health response missing status"))?
        .parse()
        .map_err(std::io::Error::other)?;
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_owned();
    Ok(HttpResponse { status, body })
}
