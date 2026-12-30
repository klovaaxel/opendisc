//! Test-only AuthKit login screen.
//!
//! These routes sit outside `/v1` because a live WorkOS code exchange can take
//! longer than the `/v1` one-second timeout. They exist so a person can try the
//! existing `/v1/login` contract. They are not a product UI.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use opendisc_core::{OsRandom, Random};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Default WorkOS API origin used by the test login screen.
pub const DEFAULT_WORKOS_API_BASE: &str = "https://api.workos.com";

/// Cookie that binds an AuthKit callback to the browser that started login.
pub const STATE_COOKIE: &str = "opendisc_test_login";

const PENDING_TTL: Duration = Duration::from_secs(600);
const WORKOS_HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Configuration for the test login screen.
#[derive(Clone)]
pub struct TestLoginConfig {
    /// WorkOS client id.
    pub client_id: Option<String>,
    /// WorkOS API key used for the authorization-code exchange.
    pub api_key: Option<String>,
    /// WorkOS API origin.
    pub api_base: String,
    /// Redirect URI registered with WorkOS.
    pub redirect_uri: String,
    /// CSPRNG used for `state` and PKCE values.
    pub random: Arc<dyn Random>,
}

impl TestLoginConfig {
    /// Build test-login configuration from process settings and the public origin.
    #[must_use]
    pub fn from_api(
        client_id: Option<String>,
        api_key: Option<String>,
        api_base: Option<String>,
        redirect_uri: Option<String>,
        public_base: &str,
    ) -> Self {
        Self {
            client_id,
            api_key,
            api_base: api_base
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| DEFAULT_WORKOS_API_BASE.to_owned()),
            redirect_uri: redirect_uri
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| format!("{public_base}/test/login/callback")),
            random: Arc::new(OsRandom),
        }
    }
}

#[derive(Clone)]
struct TestLoginState {
    config: TestLoginConfig,
    pending: Arc<Mutex<HashMap<String, PendingLogin>>>,
    http: reqwest::Client,
}

struct PendingLogin {
    verifier: String,
    created: Instant,
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AuthenticateResponse {
    access_token: Option<String>,
}

/// Build the test login router. These routes are not part of `/v1`.
pub fn router(config: TestLoginConfig) -> Router {
    let http = reqwest::Client::builder()
        .timeout(WORKOS_HTTP_TIMEOUT)
        .build()
        .unwrap_or_default();
    Router::new()
        .route("/test/login", get(login_page))
        .route("/test/login/start", get(start_login))
        .route("/test/login/callback", get(callback))
        .with_state(TestLoginState {
            config,
            pending: Arc::new(Mutex::new(HashMap::new())),
            http,
        })
}

async fn login_page() -> Html<String> {
    Html(render_page(None, None))
}

async fn start_login(State(state): State<TestLoginState>) -> Response {
    let Some(client_id) = state.config.client_id.as_deref() else {
        return error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            "Set WORKOS_CLIENT_ID before using the test login screen.",
        );
    };
    if state.config.api_key.as_deref().is_none_or(str::is_empty) {
        return error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            "Set WORKOS_API_KEY before using the test login screen.",
        );
    }
    let Ok(oauth_state) = random_token(state.config.random.as_ref()) else {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not start AuthKit login.",
        );
    };
    let Ok(verifier) = random_token(state.config.random.as_ref()) else {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not start AuthKit login.",
        );
    };
    store_pending(&state, oauth_state.clone(), verifier.clone());
    let challenge = pkce_challenge(&verifier);
    let location = authorization_url(
        &state.config.api_base,
        client_id,
        &state.config.redirect_uri,
        &oauth_state,
        &challenge,
    );
    let mut response = Redirect::temporary(&location).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie_header(&state_cookie(&oauth_state)),
    );
    response
}

async fn callback(
    State(state): State<TestLoginState>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    if let Some(error) = query.error.as_deref().filter(|value| !value.is_empty()) {
        let detail = query
            .error_description
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or(error);
        return clear_cookie(error_page(
            StatusCode::BAD_REQUEST,
            &format!("AuthKit returned an error: {detail}"),
        ));
    }
    let Some(code) = query.code.as_deref().filter(|value| !value.is_empty()) else {
        return clear_cookie(error_page(
            StatusCode::BAD_REQUEST,
            "AuthKit callback is missing the authorization code.",
        ));
    };
    let Some(oauth_state) = query.state.as_deref().filter(|value| !value.is_empty()) else {
        return clear_cookie(error_page(
            StatusCode::BAD_REQUEST,
            "AuthKit callback is missing state.",
        ));
    };
    let cookie_state = cookie_value(&headers, STATE_COOKIE);
    if cookie_state.as_deref() != Some(oauth_state) {
        return clear_cookie(error_page(
            StatusCode::BAD_REQUEST,
            "AuthKit callback state did not match this browser.",
        ));
    }
    let Some(pending) = take_pending(&state, oauth_state) else {
        return clear_cookie(error_page(
            StatusCode::BAD_REQUEST,
            "AuthKit login expired or was already used.",
        ));
    };
    let client_id = state.config.client_id.as_deref().unwrap_or("");
    let api_key = state.config.api_key.as_deref().unwrap_or("");
    match exchange_code(
        &state.http,
        &state.config.api_base,
        client_id,
        api_key,
        code,
        &pending.verifier,
    )
    .await
    {
        Ok(access_token) => {
            clear_cookie(Html(render_page(Some(&access_token), None)).into_response())
        }
        Err(message) => clear_cookie(error_page(StatusCode::BAD_GATEWAY, &message)),
    }
}

async fn exchange_code(
    http: &reqwest::Client,
    api_base: &str,
    client_id: &str,
    api_key: &str,
    code: &str,
    verifier: &str,
) -> Result<String, String> {
    let url = format!(
        "{}/user_management/authenticate",
        api_base.trim_end_matches('/')
    );
    let response = http
        .post(url)
        .json(&serde_json::json!({
            "client_id": client_id,
            "client_secret": api_key,
            "grant_type": "authorization_code",
            "code": code,
            "code_verifier": verifier,
        }))
        .send()
        .await
        .map_err(|_| "WorkOS code exchange failed.".to_owned())?;
    if !response.status().is_success() {
        return Err("WorkOS rejected the authorization code.".to_owned());
    }
    let body = response
        .json::<AuthenticateResponse>()
        .await
        .map_err(|_| "WorkOS returned an unreadable authentication response.".to_owned())?;
    body.access_token
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "WorkOS authentication response did not include an access token.".to_owned())
}

fn store_pending(state: &TestLoginState, oauth_state: String, verifier: String) {
    let mut pending = state.pending.lock().unwrap_or_else(PoisonError::into_inner);
    pending.retain(|_, value| value.created.elapsed() < PENDING_TTL);
    pending.insert(
        oauth_state,
        PendingLogin {
            verifier,
            created: Instant::now(),
        },
    );
}

fn take_pending(state: &TestLoginState, oauth_state: &str) -> Option<PendingLogin> {
    let mut pending = state.pending.lock().unwrap_or_else(PoisonError::into_inner);
    pending.retain(|_, value| value.created.elapsed() < PENDING_TTL);
    pending.remove(oauth_state)
}

fn authorization_url(
    api_base: &str,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> String {
    let base = api_base.trim_end_matches('/');
    format!(
        "{base}/user_management/authorize?response_type=code&client_id={}&redirect_uri={}&provider=authkit&state={}&code_challenge={}&code_challenge_method=S256",
        pct(client_id),
        pct(redirect_uri),
        pct(state),
        pct(challenge),
    )
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn random_token(random: &dyn Random) -> Result<String, ()> {
    let mut bytes = [0_u8; 32];
    random.fill(&mut bytes).map_err(|_| ())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn pct(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let header = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in header.split(';') {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key == name {
            return Some(value.to_owned());
        }
    }
    None
}

fn state_cookie(state: &str) -> String {
    format!("{STATE_COOKIE}={state}; HttpOnly; SameSite=Lax; Path=/test/login; Max-Age=600")
}

fn cookie_header(value: &str) -> HeaderValue {
    HeaderValue::from_str(value)
        .unwrap_or_else(|_| HeaderValue::from_static("opendisc_test_login="))
}

fn clear_cookie(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie_header(&format!(
            "{STATE_COOKIE}=; HttpOnly; SameSite=Lax; Path=/test/login; Max-Age=0"
        )),
    );
    response
}

fn error_page(status: StatusCode, message: &str) -> Response {
    (status, Html(render_page(None, Some(message)))).into_response()
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_page(access_token: Option<&str>, error: Option<&str>) -> String {
    let error_html = error.map_or_else(String::new, |message| {
        format!(
            "<p class=\"error\" role=\"alert\">{}</p>",
            html_escape(message)
        )
    });
    let token_json = access_token.map_or_else(
        || "null".to_owned(),
        |token| serde_json::json!({ "access_token": token }).to_string(),
    );
    include_str!("test_login.html")
        .replace("<!--ERROR_HTML-->", &error_html)
        .replace("<!--TOKEN_JSON-->", &token_json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use opendisc_core::AuthError;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tower::ServiceExt;

    struct FailingRandom;

    impl Random for FailingRandom {
        fn fill(&self, _buf: &mut [u8]) -> Result<(), AuthError> {
            Err(AuthError::Random)
        }
    }

    fn config() -> TestLoginConfig {
        TestLoginConfig {
            client_id: Some("client_test".to_owned()),
            api_key: Some("sk_test".to_owned()),
            api_base: "http://127.0.0.1:9".to_owned(),
            redirect_uri: "http://127.0.0.1:3000/test/login/callback".to_owned(),
            random: Arc::new(OsRandom),
        }
    }

    #[test]
    fn helpers_encode_escape_and_read_cookies() {
        assert_eq!(pct("a b"), "a%20b");
        assert_eq!(html_escape("<x>&\""), "&lt;x&gt;&amp;&quot;");
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "other=1; opendisc_test_login=abc".parse().expect("cookie"),
        );
        assert_eq!(cookie_value(&headers, STATE_COOKIE).as_deref(), Some("abc"));
        headers.insert(
            header::COOKIE,
            axum::http::HeaderValue::from_bytes(&[0xff]).expect("bytes"),
        );
        assert!(cookie_value(&headers, STATE_COOKIE).is_none());
        headers.insert(header::COOKIE, "novalue".parse().expect("cookie"));
        assert!(cookie_value(&headers, STATE_COOKIE).is_none());
        assert!(cookie_value(&HeaderMap::new(), STATE_COOKIE).is_none());
        assert_eq!(
            cookie_header("bad\ncookie"),
            HeaderValue::from_static("opendisc_test_login=")
        );
        let challenge = pkce_challenge("verifier");
        assert!(!challenge.is_empty());
        let url = authorization_url(
            "https://api.workos.com/",
            "client_test",
            "http://127.0.0.1:3000/test/login/callback",
            "st",
            "ch",
        );
        assert!(url.contains("provider=authkit"));
        assert!(url.starts_with("https://api.workos.com/user_management/authorize?"));
    }

    #[test]
    fn from_api_defaults_redirect_and_origin() {
        let config = TestLoginConfig::from_api(
            Some("client".to_owned()),
            Some("sk".to_owned()),
            None,
            None,
            "http://127.0.0.1:3000",
        );
        assert_eq!(config.api_base, DEFAULT_WORKOS_API_BASE);
        assert_eq!(
            config.redirect_uri,
            "http://127.0.0.1:3000/test/login/callback"
        );
        let empty = TestLoginConfig::from_api(
            None,
            None,
            Some(String::new()),
            Some(String::new()),
            "http://127.0.0.1:3000",
        );
        assert_eq!(empty.api_base, DEFAULT_WORKOS_API_BASE);
        assert_eq!(
            empty.redirect_uri,
            "http://127.0.0.1:3000/test/login/callback"
        );
        let overridden = TestLoginConfig::from_api(
            Some("client".to_owned()),
            Some("sk".to_owned()),
            Some("http://127.0.0.1:9".to_owned()),
            Some("http://127.0.0.1:3000/custom-callback".to_owned()),
            "http://127.0.0.1:3000",
        );
        assert_eq!(overridden.api_base, "http://127.0.0.1:9");
        assert_eq!(
            overridden.redirect_uri,
            "http://127.0.0.1:3000/custom-callback"
        );
    }

    #[tokio::test]
    async fn start_requires_client_id_and_api_key() {
        let mut missing_client = config();
        missing_client.client_id = None;
        let response = router(missing_client)
            .oneshot(
                Request::builder()
                    .uri("/test/login/start")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

        let mut missing_key = config();
        missing_key.api_key = None;
        let response = router(missing_key)
            .oneshot(
                Request::builder()
                    .uri("/test/login/start")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

        let mut empty_key = config();
        empty_key.api_key = Some(String::new());
        let response = router(empty_key)
            .oneshot(
                Request::builder()
                    .uri("/test/login/start")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn start_fails_when_random_fails() {
        let mut failing = config();
        failing.random = Arc::new(FailingRandom);
        let response = router(failing)
            .oneshot(
                Request::builder()
                    .uri("/test/login/start")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    struct SecondCallFails {
        calls: Mutex<u8>,
    }

    impl Random for SecondCallFails {
        fn fill(&self, buf: &mut [u8]) -> Result<(), AuthError> {
            let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            *calls += 1;
            if *calls > 1 {
                return Err(AuthError::Random);
            }
            OsRandom.fill(buf)
        }
    }

    #[tokio::test]
    async fn start_fails_when_second_random_fails() {
        let mut failing = config();
        failing.random = Arc::new(SecondCallFails {
            calls: Mutex::new(0),
        });
        let response = router(failing)
            .oneshot(
                Request::builder()
                    .uri("/test/login/start")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn login_page_is_html() {
        let response = router(config())
            .oneshot(
                Request::builder()
                    .uri("/test/login")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        let html = String::from_utf8(bytes.to_vec()).expect("utf8");
        assert!(html.contains("Test screen only"));
        assert!(html.contains("/v1/login"));
    }

    #[test]
    fn expired_pending_login_is_dropped() {
        let state = TestLoginState {
            config: config(),
            pending: Arc::new(Mutex::new(HashMap::new())),
            http: reqwest::Client::new(),
        };
        store_pending(&state, "old".to_owned(), "verifier".to_owned());
        {
            let mut pending = state.pending.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = pending.get_mut("old").expect("pending");
            entry.created = Instant::now()
                .checked_sub(PENDING_TTL + Duration::from_secs(1))
                .expect("expired instant");
        }
        store_pending(&state, "new".to_owned(), "verifier".to_owned());
        assert!(take_pending(&state, "old").is_none());
        assert!(take_pending(&state, "new").is_some());
    }

    #[tokio::test]
    async fn callback_error_query_uses_error_code_when_description_missing() {
        let response = router(config())
            .oneshot(
                Request::builder()
                    .uri("/test/login/callback?error=access_denied")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        let html = String::from_utf8(bytes.to_vec()).expect("utf8");
        assert!(html.contains("access_denied"));
    }

    async fn spawn_authenticate(status: StatusCode, body: Value) -> String {
        spawn_http(status, "application/json", body.to_string()).await
    }

    async fn spawn_raw_authenticate(body: &'static str) -> String {
        spawn_http(StatusCode::OK, "text/plain", body.to_owned()).await
    }

    async fn spawn_http(status: StatusCode, content_type: &'static str, body: String) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake");
        let addr = listener.local_addr().expect("fake addr");
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0_u8; 4096];
            let _ = stream.read(&mut buf).await;
            let reason = status.canonical_reason().unwrap_or("OK");
            let response = format!(
                "HTTP/1.1 {} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                status.as_u16(),
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("write fake response");
        });
        format!("http://{addr}")
    }

    async fn oneshot(app: axum::Router, uri: &str, cookie: Option<&str>) -> Response {
        let mut builder = Request::builder().uri(uri);
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        app.oneshot(builder.body(Body::empty()).expect("request"))
            .await
            .expect("response")
    }

    async fn body_text(response: Response) -> String {
        let bytes = to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        String::from_utf8(bytes.to_vec()).expect("utf8")
    }

    fn cookie_from_start(response: &Response) -> String {
        response
            .headers()
            .get(header::SET_COOKIE)
            .expect("cookie")
            .to_str()
            .expect("cookie str")
            .split(';')
            .next()
            .expect("cookie pair")
            .to_owned()
    }

    fn state_from_start(response: &Response) -> String {
        let location = response
            .headers()
            .get(header::LOCATION)
            .expect("location")
            .to_str()
            .expect("location str");
        location
            .split("state=")
            .nth(1)
            .expect("state")
            .split('&')
            .next()
            .expect("state value")
            .to_owned()
    }

    #[tokio::test]
    async fn start_redirects_to_authkit_and_sets_state_cookie() {
        let response = oneshot(router(config()), "/test/login/start", None).await;
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        let location = response
            .headers()
            .get(header::LOCATION)
            .expect("location")
            .to_str()
            .expect("location str");
        assert!(location.contains("/user_management/authorize"));
        assert!(location.contains("provider=authkit"));
        assert!(location.contains("code_challenge_method=S256"));
        let cookie = cookie_from_start(&response);
        assert!(cookie.starts_with("opendisc_test_login="));
        assert!(
            state_cookie("abc").contains("opendisc_test_login=abc"),
            "state cookie helper"
        );
    }

    #[tokio::test]
    async fn callback_exchanges_code_against_local_workos() {
        let api_base =
            spawn_authenticate(StatusCode::OK, json!({ "access_token": "tok_unit" })).await;
        let mut cfg = config();
        cfg.api_base = api_base;
        let app = router(cfg);
        let start = oneshot(app.clone(), "/test/login/start", None).await;
        let state = state_from_start(&start);
        let cookie = cookie_from_start(&start);
        let callback = oneshot(
            app,
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some(&cookie),
        )
        .await;
        assert_eq!(callback.status(), StatusCode::OK);
        let html = body_text(callback).await;
        assert!(html.contains("tok_unit"));
        assert!(html.contains("/v1/login"));
    }

    #[tokio::test]
    async fn callback_unit_paths_cover_query_cookie_and_exchange_errors() {
        let app = router(config());
        let empty_error = oneshot(app.clone(), "/test/login/callback?error=", None).await;
        assert_eq!(empty_error.status(), StatusCode::BAD_REQUEST);
        let empty_code = oneshot(app.clone(), "/test/login/callback?code=&state=abc", None).await;
        assert_eq!(empty_code.status(), StatusCode::BAD_REQUEST);
        let missing_state = oneshot(app.clone(), "/test/login/callback?code=abc", None).await;
        assert_eq!(missing_state.status(), StatusCode::BAD_REQUEST);
        let empty_state = oneshot(app.clone(), "/test/login/callback?code=abc&state=", None).await;
        assert_eq!(empty_state.status(), StatusCode::BAD_REQUEST);

        let start = oneshot(app.clone(), "/test/login/start", None).await;
        let state = state_from_start(&start);
        let mismatch = oneshot(
            app.clone(),
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some("opendisc_test_login=other"),
        )
        .await;
        assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);

        let unreachable = oneshot(
            app.clone(),
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some(&cookie_from_start(&start)),
        )
        .await;
        assert_eq!(unreachable.status(), StatusCode::BAD_GATEWAY);

        let reused = oneshot(
            app,
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some(&format!("opendisc_test_login={state}")),
        )
        .await;
        assert_eq!(reused.status(), StatusCode::BAD_REQUEST);

        let rejected_base =
            spawn_authenticate(StatusCode::BAD_REQUEST, json!({ "error": "invalid_grant" })).await;
        let mut rejected_cfg = config();
        rejected_cfg.api_base = rejected_base;
        let rejected_app = router(rejected_cfg);
        let start = oneshot(rejected_app.clone(), "/test/login/start", None).await;
        let state = state_from_start(&start);
        let rejected = oneshot(
            rejected_app,
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some(&cookie_from_start(&start)),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::BAD_GATEWAY);

        let missing_token_base =
            spawn_authenticate(StatusCode::OK, json!({ "not": "token" })).await;
        let mut missing_cfg = config();
        missing_cfg.api_base = missing_token_base;
        let missing_app = router(missing_cfg);
        let start = oneshot(missing_app.clone(), "/test/login/start", None).await;
        let state = state_from_start(&start);
        let missing_token = oneshot(
            missing_app,
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some(&cookie_from_start(&start)),
        )
        .await;
        assert_eq!(missing_token.status(), StatusCode::BAD_GATEWAY);

        let empty_token_base =
            spawn_authenticate(StatusCode::OK, json!({ "access_token": "" })).await;
        let mut empty_cfg = config();
        empty_cfg.api_base = empty_token_base;
        let empty_app = router(empty_cfg);
        let start = oneshot(empty_app.clone(), "/test/login/start", None).await;
        let state = state_from_start(&start);
        let empty_token = oneshot(
            empty_app,
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some(&cookie_from_start(&start)),
        )
        .await;
        assert_eq!(empty_token.status(), StatusCode::BAD_GATEWAY);

        let raw_base = spawn_raw_authenticate("not-json").await;
        let mut raw_cfg = config();
        raw_cfg.api_base = raw_base;
        let raw_app = router(raw_cfg);
        let start = oneshot(raw_app.clone(), "/test/login/start", None).await;
        let state = state_from_start(&start);
        let raw = oneshot(
            raw_app,
            &format!("/test/login/callback?code=auth-code&state={state}"),
            Some(&cookie_from_start(&start)),
        )
        .await;
        assert_eq!(raw.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn exchange_code_reads_access_token_from_local_server() {
        let api_base =
            spawn_authenticate(StatusCode::OK, json!({ "access_token": "direct" })).await;
        let token = exchange_code(
            &reqwest::Client::new(),
            &api_base,
            "client_test",
            "sk_test",
            "auth-code",
            "verifier",
        )
        .await
        .expect("token");
        assert_eq!(token, "direct");
    }
}
