use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::NamedTempFile;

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

    let started = Instant::now();
    let response = get_health(&bind);
    let pid = child.id().to_string();
    let _ = Command::new("kill").args(["-INT", &pid]).status();
    let _ = child.wait();

    assert_eq!(response.status, 200);
    assert_eq!(response.body, "ok");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "health took {:?}",
        started.elapsed()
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

fn get_health(bind: &str) -> HttpResponse {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut stream = loop {
        match TcpStream::connect(bind) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Err(err) => {
                let _ = err;
                break TcpStream::connect(bind).expect("connect to api binary");
            }
        }
    };
    write!(
        stream,
        "GET /v1/health HTTP/1.1\r\nHost: {bind}\r\nConnection: close\r\n\r\n"
    )
    .expect("write request");
    let mut buf = String::new();
    stream.read_to_string(&mut buf).expect("read response");
    let status = buf
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_owned();
    HttpResponse { status, body }
}
