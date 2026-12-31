use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::NamedTempFile;

/// Wait for the binary to serve before timing the health request.
/// The `/v1` one-second budget applies to that request.
const STARTUP_LIMIT: Duration = Duration::from_secs(10);
const REQUEST_LIMIT: Duration = Duration::from_secs(1);

#[test]
fn binary_serves_health_within_timeout() {
    let db = NamedTempFile::new().expect("temp database file");
    let port = free_port();
    let bind = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_opendisc-api"))
        .env("OPENDISC_BIND", &bind)
        .env("OPENDISC_DATABASE", db.path())
        .env_remove("WORKOS_CLIENT_ID")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start opendisc-api");

    wait_until_serving(&bind);

    let started = Instant::now();
    let response = get_health(&bind);
    let elapsed = started.elapsed();

    let pid = child.id().to_string();
    let _ = Command::new("kill").args(["-INT", &pid]).status();
    let _ = child.wait();

    assert_eq!(response.status, 200);
    assert_eq!(response.body, "ok");
    assert!(
        elapsed < REQUEST_LIMIT,
        "health took {elapsed:?}, limit is {REQUEST_LIMIT:?}"
    );
}

struct HttpResponse {
    status: u16,
    body: String,
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind free port")
        .local_addr()
        .expect("free port addr")
        .port()
}

fn wait_until_serving(bind: &str) {
    let deadline = Instant::now() + STARTUP_LIMIT;
    loop {
        if let Ok(response) = try_health(bind)
            && response.status == 200
            && response.body == "ok"
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "api binary did not serve health within {STARTUP_LIMIT:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn get_health(bind: &str) -> HttpResponse {
    try_health(bind).expect("health request")
}

fn try_health(bind: &str) -> std::io::Result<HttpResponse> {
    let mut stream = TcpStream::connect(bind)?;
    stream.set_read_timeout(Some(REQUEST_LIMIT))?;
    stream.set_write_timeout(Some(REQUEST_LIMIT))?;
    write!(
        stream,
        "GET /v1/health HTTP/1.1\r\nHost: {bind}\r\nConnection: close\r\n\r\n"
    )?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf)?;
    let status = buf
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("health response missing status"))?
        .parse()
        .map_err(std::io::Error::other)?;
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_owned();
    Ok(HttpResponse { status, body })
}
