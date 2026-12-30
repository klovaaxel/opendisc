use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use opendisc_api::{ApiConfig, serve_with_config};
use serde::Serialize;
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const CLIENT_ID: &str = "client_test";
const ISSUER: &str = "https://issuer.test";
const KID: &str = "test-key";
const API_KEY: &str = "sk_test_login";
const PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQCnUx+rJyJW1Fyp
UqOSJS19RIDJ0e1iqj6hPqso5Rf3eS+vFitCOfhQLS3+1MMlVxPMOYJEDBVVwauQ
TNyVIoz0Y1w1wBLB82/zFz/1vWXTc9jFi49biTk1XEOHadzpbKuupa/syvVwArxT
1PSd9/bDVjmcXn6y/GnB+METfiIr8wJSLwduVvgbfkiLDfjqbAc4alP5+zvRYmAI
8VfIF91lJrc4v7ocwZHzhuhWCa+Va4ulguZePGW/sST0MQSCp5FKmgg1VZGyXmWE
KesdegPokZpWDZE3xgL5OOrKKnjUVgJt6wBK51RouS48NjZROTb0ogb1x06ntgVg
vDy5+fPpAgMBAAECggEAHI42kt6AYUInuCvmx2u52i2FLyw474QvYRRRYI7MassP
RLmrU0eSZZh4R4um7CnysoFEBnnrcDG3pk4/vOHjHVgRpgisCtaRTfKzUyxqAs67
+WaqZgxCq6Udzy/VaC7IE+up3Ob8QQvueP4Yaxck0UxXU6TayZADOnvJ85osmcQ9
/xUS6kkqzs91Wpr/59MltT+JzNCqgtJqB02RNx2vxAs1nV+Nnaeoo32bNCcwSlUT
aZjBnQBA1yhR2otVmoGAwbsGvHBsvuJ6OXx0yw1W1rApmnRR/5J659DCujfiK9SM
zbTp5Y8l8UHDZf6TCBB17qH52ovcVw8rINobpMisgwKBgQDU1mTYGm6nEi1daRSB
l6uXepqh/tS80LdeO+CIzHvT5oOubpMaqzjjJgb9Qg40lK6JYpyLdD/hIOEXtTtu
/LVxkTjMEJ2TOM0hAVhD5k94D72V26hAWH5si5EhasrHtu5VeVitSKM3DnmpgnYV
BHMBl1MTlRbGUZZFPNn2ccEc2wKBgQDJQecAgB2H6bBoKVM8XZx6NymFdEdeUVGG
0H8tkRNkv0OVlqLjvSzYnf/xQ3e457w/dkr1SCGUJBohkwaQbyJ4dXB33HR9nXyB
RSzb1jHWwAFXlbFDGHfE4sj/T39z3vWPch+LwDgnvBrEU+VYwZ8xzZphkF+fiTwM
XAZWAluriwKBgQCbaQktuu89U0qIwKfWkNccvsuWqirQzF54kqQ7f4STj+hrQBZu
DMR3KFdGKiuRPVfMvZKtSW8zhfyWgSEqw6ABkxaz+xX0YC94gDDhM5SniGbYvBG5
GmUGAUsx6Xa0KeERzI9xyG5VT16K5dYvNpZ7fPGOhPiiSwS8/dfx2dI2rQKBgAmO
f5Geg8h4aFAJ5lHvgAatp+MWam0oH17vd5qKUQlvq53m0UVPLln65rRmJ8E3/9Bj
pZuQGUgXjsYZXS5umIxvxy9p4H42hDr/NeoaebNg2q92BDzTZJyMyE6XT84IwFBX
cvgH4KLCY+L+uN1GFHEg+ju3x1KkCZ3soMBkzEWRAoGBAIZymrt7soJ3qhdZrTkK
T8huF5Yt4+i+WnpyLpH9KAGK2dQKwd3Yy302m2W3EF48tJBkKrjPbJZQB79P1Et5
/KmtYol2w2CjfYun64QT3yhVCxmLDnuGb/YVxYetCehnxiXGCdelkt09LvSLuR/1
VUM0k+DEXOlD/1RACB9Day9p
-----END PRIVATE KEY-----
";

#[derive(Clone)]
struct FakeWorkOs {
    authenticate_status: StatusCode,
    authenticate_body: Value,
    hits: Arc<AtomicUsize>,
}

#[derive(Serialize)]
struct Claims {
    sub: String,
    iss: String,
    client_id: String,
    exp: u64,
    iat: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

fn signed_token() -> String {
    let issued = now();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(KID.to_owned());
    encode(
        &header,
        &Claims {
            sub: "user_workos_1".to_owned(),
            iss: ISSUER.to_owned(),
            client_id: CLIENT_ID.to_owned(),
            exp: issued + 300,
            iat: issued,
        },
        &EncodingKey::from_rsa_pem(PRIVATE_PEM.as_bytes()).expect("rsa pem"),
    )
    .expect("sign jwt")
}

fn jwks_body() -> Value {
    json!({
        "keys": [{
            "kty": "RSA",
            "kid": KID,
            "use": "sig",
            "alg": "RS256",
            "n": "p1MfqyciVtRcqVKjkiUtfUSAydHtYqo-oT6rKOUX93kvrxYrQjn4UC0t_tTDJVcTzDmCRAwVVcGrkEzclSKM9GNcNcASwfNv8xc_9b1l03PYxYuPW4k5NVxDh2nc6WyrrqWv7Mr1cAK8U9T0nff2w1Y5nF5-svxpwfjBE34iK_MCUi8Hblb4G35Iiw346mwHOGpT-fs70WJgCPFXyBfdZSa3OL-6HMGR84boVgmvlWuLpYLmXjxlv7Ek9DEEgqeRSpoINVWRsl5lhCnrHXoD6JGaVg2RN8YC-Tjqyip41FYCbesASudUaLkuPDY2UTk29KIG9cdOp7YFYLw8ufnz6Q",
            "e": "AQAB"
        }]
    })
}

async fn spawn_fake_workos(fake: FakeWorkOs) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake");
    let addr = listener.local_addr().expect("fake addr");
    let app = Router::new()
        .route("/sso/jwks", get(|| async { Json(jwks_body()) }))
        .route("/user_management/authenticate", post(authenticate))
        .with_state(fake);
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("fake workos");
    });
    format!("http://{addr}")
}

async fn authenticate(
    State(fake): State<FakeWorkOs>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    fake.hits.fetch_add(1, Ordering::SeqCst);
    assert_eq!(
        body.get("grant_type").and_then(Value::as_str),
        Some("authorization_code")
    );
    assert_eq!(
        body.get("client_id").and_then(Value::as_str),
        Some(CLIENT_ID)
    );
    assert_eq!(
        body.get("client_secret").and_then(Value::as_str),
        Some(API_KEY)
    );
    assert!(
        body.get("code_verifier")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty())
    );
    (fake.authenticate_status, Json(fake.authenticate_body))
}

struct TestApi {
    addr: std::net::SocketAddr,
    stop: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
    _db: NamedTempFile,
}

impl TestApi {
    async fn start(api_base: String, jwks_url: String) -> Self {
        let db = NamedTempFile::new().expect("temp database file");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test listener");
        let addr = listener.local_addr().expect("listener addr");
        let (stop, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let config = ApiConfig {
            database_path: db.path().to_path_buf(),
            workos_client_id: Some(CLIENT_ID.to_owned()),
            workos_issuer: Some(ISSUER.to_owned()),
            workos_jwks_url: Some(jwks_url),
            workos_api_key: Some(API_KEY.to_owned()),
            workos_api_base: Some(api_base),
            workos_redirect_uri: Some(format!("http://{addr}/test/login/callback")),
        };
        let server = tokio::spawn(async move {
            serve_with_config(listener, config, async move {
                let _ = stop_rx.await;
            })
            .await
        });
        Self {
            addr,
            stop,
            server,
            _db: db,
        }
    }

    async fn shutdown(self) {
        let _ = self.stop.send(());
        self.server
            .await
            .expect("server task")
            .expect("server shutdown");
    }
}

struct HttpResponse {
    status: u16,
    headers: String,
    body: String,
}

async fn request(addr: std::net::SocketAddr, raw: &str) -> HttpResponse {
    let mut stream = connect_with_retry(addr).await;
    stream
        .write_all(raw.as_bytes())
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
    let (headers, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
    HttpResponse {
        status,
        headers: headers.to_owned(),
        body: body.to_owned(),
    }
}

async fn connect_with_retry(addr: std::net::SocketAddr) -> TcpStream {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        match TcpStream::connect(addr).await {
            Ok(stream) => return stream,
            Err(_) if std::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Err(_) => {
                return TcpStream::connect(addr)
                    .await
                    .expect("connect to test server");
            }
        }
    }
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then_some(value.trim())
    })
}

fn query_param(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    for part in query.split('&') {
        let (key, value) = part.split_once('=')?;
        if key == name {
            return Some(value.to_owned());
        }
    }
    None
}

#[tokio::test]
async fn test_login_page_is_served_outside_v1() {
    let fake = spawn_fake_workos(FakeWorkOs {
        authenticate_status: StatusCode::OK,
        authenticate_body: json!({ "access_token": "unused" }),
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let api = TestApi::start(fake.clone(), format!("{fake}/sso/jwks")).await;
    let response = request(
        api.addr,
        &format!(
            "GET /test/login HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(response.status, 200);
    assert!(response.body.contains("Test screen only"));
    api.shutdown().await;
}

#[tokio::test]
async fn authkit_callback_exchanges_code_and_v1_login_accepts_token() {
    let token = signed_token();
    let hits = Arc::new(AtomicUsize::new(0));
    let fake = spawn_fake_workos(FakeWorkOs {
        authenticate_status: StatusCode::OK,
        authenticate_body: json!({ "access_token": token }),
        hits: hits.clone(),
    })
    .await;
    let api = TestApi::start(fake.clone(), format!("{fake}/sso/jwks")).await;

    let start = request(
        api.addr,
        &format!(
            "GET /test/login/start HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(start.status, 307);
    let location = header_value(&start.headers, "location").expect("location");
    assert!(location.contains("/user_management/authorize"));
    assert!(location.contains("provider=authkit"));
    let state = query_param(location, "state").expect("state");
    let cookie = header_value(&start.headers, "set-cookie").expect("cookie");
    assert!(cookie.contains("opendisc_test_login="));

    let callback = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login={state}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(callback.status, 200);
    assert!(callback.body.contains(&token));
    assert!(callback.body.contains("/v1/login"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let login = request(
        api.addr,
        &format!(
            "POST /v1/login HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{{\"access_token\":\"{token}\"}}",
            api.addr,
            token.len() + 19
        ),
    )
    .await;
    assert_eq!(login.status, 200);
    assert!(login.body.contains("user_id"));
    api.shutdown().await;
}

#[tokio::test]
async fn callback_rejects_workos_and_browser_errors() {
    let fake = spawn_fake_workos(FakeWorkOs {
        authenticate_status: StatusCode::BAD_REQUEST,
        authenticate_body: json!({ "error": "invalid_grant" }),
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let api = TestApi::start(fake.clone(), format!("{fake}/sso/jwks")).await;

    let missing_code = request(
        api.addr,
        &format!(
            "GET /test/login/callback?state=abc HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(missing_code.status, 400);

    let missing_state = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=abc HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(missing_state.status, 400);

    let workos_error = request(
        api.addr,
        &format!(
            "GET /test/login/callback?error=access_denied&error_description=nope HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(workos_error.status, 400);
    assert!(workos_error.body.contains("nope"));

    let start = request(
        api.addr,
        &format!(
            "GET /test/login/start HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    let location = header_value(&start.headers, "location").expect("location");
    let state = query_param(location, "state").expect("state");

    let mismatch = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login=other\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(mismatch.status, 400);

    let rejected = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login={state}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(rejected.status, 502);

    let reused = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login={state}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(reused.status, 400);
    api.shutdown().await;
}

#[tokio::test]
async fn callback_maps_unreadable_and_empty_workos_responses() {
    let fake = spawn_fake_workos(FakeWorkOs {
        authenticate_status: StatusCode::OK,
        authenticate_body: json!({ "not": "a token" }),
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let api = TestApi::start(fake.clone(), format!("{fake}/sso/jwks")).await;
    let start = request(
        api.addr,
        &format!(
            "GET /test/login/start HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    let state = query_param(
        header_value(&start.headers, "location").expect("location"),
        "state",
    )
    .expect("state");
    let missing_token = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login={state}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(missing_token.status, 502);
    api.shutdown().await;

    let fake = spawn_fake_workos(FakeWorkOs {
        authenticate_status: StatusCode::OK,
        authenticate_body: json!({ "access_token": "" }),
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let api = TestApi::start(fake.clone(), format!("{fake}/sso/jwks")).await;
    let start = request(
        api.addr,
        &format!(
            "GET /test/login/start HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    let state = query_param(
        header_value(&start.headers, "location").expect("location"),
        "state",
    )
    .expect("state");
    let empty_token = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login={state}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(empty_token.status, 502);
    api.shutdown().await;
}

#[tokio::test]
async fn callback_maps_unreachable_workos() {
    let db_api_base = "http://127.0.0.1:9".to_owned();
    let api = TestApi::start(db_api_base, "http://127.0.0.1:9/jwks".to_owned()).await;
    let start = request(
        api.addr,
        &format!(
            "GET /test/login/start HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    let state = query_param(
        header_value(&start.headers, "location").expect("location"),
        "state",
    )
    .expect("state");
    let failed = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login={state}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(failed.status, 502);
    api.shutdown().await;
}

#[tokio::test]
async fn callback_maps_non_json_workos_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake");
    let addr = listener.local_addr().expect("fake addr");
    let app = Router::new().route(
        "/user_management/authenticate",
        post(|| async { (StatusCode::OK, "not-json") }),
    );
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("fake workos");
    });
    let api = TestApi::start(format!("http://{addr}"), format!("http://{addr}/jwks")).await;
    let start = request(
        api.addr,
        &format!(
            "GET /test/login/start HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    let state = query_param(
        header_value(&start.headers, "location").expect("location"),
        "state",
    )
    .expect("state");
    let failed = request(
        api.addr,
        &format!(
            "GET /test/login/callback?code=auth-code&state={state} HTTP/1.1\r\nHost: {}\r\nCookie: opendisc_test_login={state}\r\nConnection: close\r\n\r\n",
            api.addr
        ),
    )
    .await;
    assert_eq!(failed.status, 502);
    api.shutdown().await;
}
