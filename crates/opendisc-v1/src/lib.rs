//! OpenDisc `/v1` HTTP adapter.
//!
//! Handlers parse HTTP and call [`opendisc_core::Core`]. Every request is bounded
//! by [`REQUEST_TIMEOUT`] and [`MAX_BODY_BYTES`]. Live-score handlers stay thin:
//! they load the OpenDisc session and call the domain core.

mod problem;
mod score;
mod verify;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use opendisc_core::{AuthError, Core, IssuedSession, SessionUser, WORKOS_PROVIDER};
use serde::{Deserialize, Serialize};
use tower_http::timeout::TimeoutLayer;

pub use problem::{Problem, ProblemBody};
pub use verify::{TokenVerifier, UnconfiguredVerifier, VerifiedLogin, VerifyError, WorkOsVerifier};

/// Maximum time the API may spend on one request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

/// Maximum request body the `/v1` adapter accepts.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) core: Core,
    verifier: Arc<dyn TokenVerifier>,
}

/// Build the `/v1` router.
pub fn router(core: Core, verifier: Arc<dyn TokenVerifier>) -> Router {
    Router::new()
        .nest(
            "/v1",
            Router::new()
                .route("/health", get(health))
                .route("/login", post(login))
                .route("/session", get(session))
                .route("/logout", post(logout))
                .route("/courses", get(score::list_courses))
                .route("/courses/{course_id}", get(score::get_course))
                .route("/rounds", post(score::create_round))
                .route("/rounds/{round_id}", get(score::get_round))
                .route("/rounds/{round_id}/setup", put(score::set_setup))
                .route("/rounds/{round_id}/group", put(score::replace_group))
                .route("/rounds/{round_id}/join", post(score::join_round))
                .route("/rounds/{round_id}/start", post(score::start_round))
                .route(
                    "/rounds/{round_id}/holes/{hole_number}/scores",
                    put(score::save_hole_scores),
                )
                .route("/rounds/{round_id}/card", get(score::get_card))
                .route("/rounds/{round_id}/events", get(score::get_events)),
        )
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .with_state(AppState { core, verifier })
}

async fn health(State(_state): State<AppState>) -> &'static str {
    "ok"
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    access_token: String,
}

#[derive(Debug, Serialize)]
struct LoginResponse {
    session: String,
    user_id: String,
}

#[derive(Debug, Serialize)]
struct SessionResponse {
    user_id: String,
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<LoginRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, Problem> {
    require_json(&headers)?;
    let Json(payload) = body.map_err(map_json_rejection)?;
    if payload.access_token.is_empty() {
        return Err(Problem::unauthorized("Invalid login token"));
    }
    let verified = state
        .verifier
        .verify(payload.access_token)
        .await
        .map_err(map_verify_error)?;
    let core = state.core.clone();
    let issued = spawn_login(core, verified.workos_user_id).await?;
    Ok((
        StatusCode::OK,
        Json(LoginResponse {
            session: issued.session,
            user_id: issued.user_id,
        }),
    ))
}

async fn session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Problem> {
    let token = bearer_token(&headers)?;
    let user = spawn_session(state.core.clone(), token).await?;
    Ok(Json(SessionResponse {
        user_id: user.user_id,
    }))
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Problem> {
    let token = bearer_token(&headers)?;
    spawn_logout(state.core.clone(), token).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn require_json(headers: &HeaderMap) -> Result<(), Problem> {
    let Some(value) = headers.get(header::CONTENT_TYPE) else {
        return Err(Problem::unsupported_media_type());
    };
    let Ok(content_type) = value.to_str() else {
        return Err(Problem::unsupported_media_type());
    };
    if content_type
        .split(';')
        .next()
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
    {
        Ok(())
    } else {
        Err(Problem::unsupported_media_type())
    }
}

pub(crate) fn bearer_token(headers: &HeaderMap) -> Result<String, Problem> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Err(Problem::unauthorized("Missing session"));
    };
    let Ok(header) = value.to_str() else {
        return Err(Problem::unauthorized("Missing session"));
    };
    let Some(token) = header.strip_prefix("Bearer ") else {
        return Err(Problem::unauthorized("Missing session"));
    };
    if token.is_empty() {
        return Err(Problem::unauthorized("Missing session"));
    }
    Ok(token.to_owned())
}

pub(crate) fn map_json_rejection(err: axum::extract::rejection::JsonRejection) -> Problem {
    if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
        Problem::payload_too_large()
    } else {
        Problem::bad_request("Request body must be JSON")
    }
}

fn map_verify_error(err: VerifyError) -> Problem {
    match err {
        VerifyError::InvalidToken => Problem::unauthorized("Invalid login token"),
        VerifyError::Unavailable => Problem::unavailable("Login verification is unavailable"),
    }
}

fn map_auth_error(err: AuthError) -> Problem {
    match err {
        AuthError::InvalidSession => Problem::unauthorized("Invalid session"),
        AuthError::Database(_) | AuthError::Random => Problem::internal(),
    }
}

async fn spawn_login(core: Core, subject: String) -> Result<IssuedSession, Problem> {
    match tokio::task::spawn_blocking(move || core.login_with_external(WORKOS_PROVIDER, &subject))
        .await
    {
        Ok(Ok(issued)) => Ok(issued),
        Ok(Err(err)) => Err(map_auth_error(err)),
        Err(_) => Err(Problem::internal()),
    }
}

pub(crate) async fn spawn_session(core: Core, token: String) -> Result<SessionUser, Problem> {
    match tokio::task::spawn_blocking(move || core.session_user(&token)).await {
        Ok(Ok(user)) => Ok(user),
        Ok(Err(err)) => Err(map_auth_error(err)),
        Err(_) => Err(Problem::internal()),
    }
}

async fn spawn_logout(core: Core, token: String) -> Result<(), Problem> {
    match tokio::task::spawn_blocking(move || core.logout(&token)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(map_auth_error(err)),
        Err(_) => Err(Problem::internal()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::VerifyError;
    use opendisc_core::{Clock, OsRandom};
    use std::future::Future;
    use std::pin::Pin;

    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tempfile::NamedTempFile;
    use tower::ServiceExt;

    struct UnitFakeVerifier;

    impl TokenVerifier for UnitFakeVerifier {
        fn verify(
            &self,
            token: String,
        ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, VerifyError>> + Send + '_>> {
            Box::pin(async move {
                if token == "good-token" {
                    Ok(VerifiedLogin {
                        workos_user_id: "user_workos_unit".to_owned(),
                    })
                } else {
                    Err(VerifyError::InvalidToken)
                }
            })
        }
    }

    #[test]
    fn maps_verify_and_auth_errors() {
        assert_eq!(
            map_verify_error(VerifyError::InvalidToken),
            Problem::unauthorized("Invalid login token")
        );
        assert_eq!(
            map_verify_error(VerifyError::Unavailable),
            Problem::unavailable("Login verification is unavailable")
        );
        assert_eq!(
            map_auth_error(AuthError::InvalidSession),
            Problem::unauthorized("Invalid session")
        );
        assert_eq!(map_auth_error(AuthError::Random), Problem::internal());
    }

    #[test]
    fn require_json_accepts_charset() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            "application/json; charset=utf-8".parse().expect("header"),
        );
        require_json(&headers).expect("json with charset");
    }

    #[test]
    fn require_json_rejects_missing_and_wrong_type() {
        assert!(require_json(&HeaderMap::new()).is_err());
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, "text/plain".parse().expect("header"));
        assert!(require_json(&headers).is_err());
    }

    #[test]
    fn bearer_token_rejects_non_utf8_and_wrong_scheme() {
        assert!(bearer_token(&HeaderMap::new()).is_err());

        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            axum::http::HeaderValue::from_bytes(&[0xff]).expect("bytes"),
        );
        assert!(bearer_token(&headers).is_err());

        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Basic abc".parse().expect("header"));
        assert!(bearer_token(&headers).is_err());

        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer ".parse().expect("header"));
        assert!(bearer_token(&headers).is_err());
    }

    #[test]
    fn require_json_rejects_non_utf8_content_type() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_bytes(&[0xff]).expect("bytes"),
        );
        assert!(require_json(&headers).is_err());
    }

    struct PanicClock;

    impl Clock for PanicClock {
        #[allow(clippy::panic)]
        fn unix_seconds(&self) -> i64 {
            panic!("clock failed");
        }
    }

    #[tokio::test]
    async fn login_maps_core_task_panic_to_500() {
        let file = NamedTempFile::new().expect("temp database file");
        let core = Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom))
            .expect("open core");
        let app = router(core, Arc::new(UnitFakeVerifier));
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"access_token":"good-token"}"#))
                    .expect("login request"),
            )
            .await
            .expect("login response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn session_maps_core_task_panic_to_500() {
        let file = NamedTempFile::new().expect("temp database file");
        let issuer = Core::open(file.path()).expect("open issuer");
        let issued = issuer
            .login_with_external("workos", "user_workos_unit")
            .expect("seed session");
        let reader = Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom))
            .expect("open reader");
        let app = router(reader, Arc::new(UnitFakeVerifier));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/session")
                    .header(header::AUTHORIZATION, format!("Bearer {}", issued.session))
                    .body(Body::empty())
                    .expect("session request"),
            )
            .await
            .expect("session response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn logout_maps_core_task_panic_to_500() {
        let file = NamedTempFile::new().expect("temp database file");
        let issuer = Core::open(file.path()).expect("open issuer");
        let issued = issuer
            .login_with_external("workos", "user_workos_unit")
            .expect("seed session");
        let reader = Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom))
            .expect("open reader");
        let app = router(reader, Arc::new(UnitFakeVerifier));
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/logout")
                    .header(header::AUTHORIZATION, format!("Bearer {}", issued.session))
                    .body(Body::empty())
                    .expect("logout request"),
            )
            .await
            .expect("logout response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn unit_router_covers_login_session_and_logout() {
        let file = NamedTempFile::new().expect("temp database file");
        let core = Core::open(file.path()).expect("open core");
        let app = router(core, Arc::new(UnitFakeVerifier));

        let health = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/health")
                    .body(Body::empty())
                    .expect("health request"),
            )
            .await
            .expect("health response");
        assert_eq!(health.status(), StatusCode::OK);

        let bad_json = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("not-json"))
                    .expect("bad json request"),
            )
            .await
            .expect("bad json response");
        assert_eq!(bad_json.status(), StatusCode::BAD_REQUEST);

        let empty = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"access_token":""}"#))
                    .expect("empty login request"),
            )
            .await
            .expect("empty login response");
        assert_eq!(empty.status(), StatusCode::UNAUTHORIZED);

        let oversized = "a".repeat(MAX_BODY_BYTES + 1);
        let too_large = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(oversized))
                    .expect("oversized login request"),
            )
            .await
            .expect("oversized login response");
        assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let invalid = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"access_token":"bad-token"}"#))
                    .expect("invalid login request"),
            )
            .await
            .expect("invalid login response");
        assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);

        let login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"access_token":"good-token"}"#))
                    .expect("login request"),
            )
            .await
            .expect("login response");
        assert_eq!(login.status(), StatusCode::OK);
        let bytes = to_bytes(login.into_body(), MAX_BODY_BYTES)
            .await
            .expect("login body");
        let body: serde_json::Value = serde_json::from_slice(&bytes).expect("login json");
        let session = body
            .get("session")
            .and_then(serde_json::Value::as_str)
            .expect("session")
            .to_owned();

        let session_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/session")
                    .header(header::AUTHORIZATION, format!("Bearer {session}"))
                    .body(Body::empty())
                    .expect("session request"),
            )
            .await
            .expect("session response");
        assert_eq!(session_response.status(), StatusCode::OK);

        let logout = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/logout")
                    .header(header::AUTHORIZATION, format!("Bearer {session}"))
                    .body(Body::empty())
                    .expect("logout request"),
            )
            .await
            .expect("logout response");
        assert_eq!(logout.status(), StatusCode::NO_CONTENT);

        let missing_session = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/session")
                    .header(header::AUTHORIZATION, "Bearer missing-session")
                    .body(Body::empty())
                    .expect("missing session request"),
            )
            .await
            .expect("missing session response");
        assert_eq!(missing_session.status(), StatusCode::UNAUTHORIZED);

        let missing_logout = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/logout")
                    .header(header::AUTHORIZATION, "Bearer missing-session")
                    .body(Body::empty())
                    .expect("missing logout request"),
            )
            .await
            .expect("missing logout response");
        assert_eq!(missing_logout.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn unit_login_maps_database_failure_to_500() {
        let file = NamedTempFile::new().expect("temp database file");
        let core = Core::open(file.path()).expect("open core");
        {
            let conn = rusqlite::Connection::open(file.path()).expect("second connection");
            conn.execute_batch(
                "DROP TABLE sessions; DROP TABLE external_logins; DROP TABLE users;",
            )
            .expect("drop schema");
        }
        let app = router(core, Arc::new(UnitFakeVerifier));
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"access_token":"good-token"}"#))
                    .expect("login request"),
            )
            .await
            .expect("login response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
