use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use opendisc_core::{Clock, Core, OsRandom};
use opendisc_v1::{
    MAX_BODY_BYTES, TokenVerifier, UnconfiguredVerifier, VerifiedLogin, VerifyError, router,
};
use serde_json::Value;
use tempfile::NamedTempFile;
use tower::ServiceExt;

struct FakeVerifier;

impl TokenVerifier for FakeVerifier {
    fn verify(
        &self,
        token: String,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, VerifyError>> + Send + '_>> {
        Box::pin(async move {
            match token.as_str() {
                "good-token" => Ok(VerifiedLogin {
                    workos_user_id: "user_workos_1".to_owned(),
                }),
                "other-token" => Ok(VerifiedLogin {
                    workos_user_id: "user_workos_2".to_owned(),
                }),
                "slow-token" => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    Ok(VerifiedLogin {
                        workos_user_id: "user_workos_1".to_owned(),
                    })
                }
                _ => Err(VerifyError::InvalidToken),
            }
        })
    }
}

fn test_app() -> (NamedTempFile, axum::Router) {
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    (file, router(core, Arc::new(FakeVerifier)))
}

async fn json_body(response: axum::http::Response<Body>) -> Value {
    let bytes = to_bytes(response.into_body(), MAX_BODY_BYTES)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("json body")
}

#[tokio::test]
async fn login_success_issues_opendisc_session() {
    let (_file, app) = test_app();
    let response = app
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
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    let session = body
        .get("session")
        .and_then(Value::as_str)
        .expect("session");
    let user_id = body
        .get("user_id")
        .and_then(Value::as_str)
        .expect("user_id");
    assert_ne!(user_id, "user_workos_1");
    assert!(!session.is_empty());

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/session")
                .header(header::AUTHORIZATION, format!("Bearer {session}"))
                .body(Body::empty())
                .expect("session request"),
        )
        .await
        .expect("session response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body.get("user_id").and_then(Value::as_str), Some(user_id));
}

#[tokio::test]
async fn login_reuses_user_for_same_workos_id() {
    let (_file, app) = test_app();
    let first = app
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
    let first_body = json_body(first).await;
    let second = app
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
    let second_body = json_body(second).await;
    assert_eq!(first_body.get("user_id"), second_body.get("user_id"));
    assert_ne!(first_body.get("session"), second_body.get("session"));
}

#[tokio::test]
async fn login_rejects_invalid_token() {
    let (_file, app) = test_app();
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"access_token":"bad-token"}"#))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
}

#[tokio::test]
async fn login_rejects_empty_token_and_bad_json() {
    let (_file, app) = test_app();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"access_token":""}"#))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("not-json"))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from(r#"{"access_token":"good-token"}"#))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .body(Body::from(r#"{"access_token":"good-token"}"#))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(
                    header::CONTENT_TYPE,
                    axum::http::HeaderValue::from_bytes(&[0xff]).expect("bytes"),
                )
                .body(Body::from(r#"{"access_token":"good-token"}"#))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn session_and_logout_require_opendisc_session() {
    let (_file, app) = test_app();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/session")
                .body(Body::empty())
                .expect("session request"),
        )
        .await
        .expect("session response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let non_utf8 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/session")
                .header(
                    header::AUTHORIZATION,
                    axum::http::HeaderValue::from_bytes(&[0xff]).expect("bytes"),
                )
                .body(Body::empty())
                .expect("session request"),
        )
        .await
        .expect("session response");
    assert_eq!(non_utf8.status(), StatusCode::UNAUTHORIZED);

    let wrong_scheme = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/session")
                .header(header::AUTHORIZATION, "Basic abc")
                .body(Body::empty())
                .expect("session request"),
        )
        .await
        .expect("session response");
    assert_eq!(wrong_scheme.status(), StatusCode::UNAUTHORIZED);

    let empty_bearer = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/session")
                .header(header::AUTHORIZATION, "Bearer ")
                .body(Body::empty())
                .expect("session request"),
        )
        .await
        .expect("session response");
    assert_eq!(empty_bearer.status(), StatusCode::UNAUTHORIZED);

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
    let session = json_body(login)
        .await
        .get("session")
        .and_then(Value::as_str)
        .expect("session")
        .to_owned();

    let workos_as_session = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/session")
                .header(header::AUTHORIZATION, "Bearer good-token")
                .body(Body::empty())
                .expect("session request"),
        )
        .await
        .expect("session response");
    assert_eq!(workos_as_session.status(), StatusCode::UNAUTHORIZED);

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

    let after = app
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
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);

    let missing_logout = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/logout")
                .body(Body::empty())
                .expect("logout request"),
        )
        .await
        .expect("logout response");
    assert_eq!(missing_logout.status(), StatusCode::UNAUTHORIZED);

    let unknown_logout = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/logout")
                .header(header::AUTHORIZATION, "Bearer missing-session")
                .body(Body::empty())
                .expect("logout request"),
        )
        .await
        .expect("logout response");
    assert_eq!(unknown_logout.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn login_body_limit_still_applies() {
    let (_file, app) = test_app();
    let oversized = "a".repeat(MAX_BODY_BYTES + 1);
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(oversized))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn login_timeout_still_applies() {
    let (_file, app) = test_app();
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"access_token":"slow-token"}"#))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
}

#[tokio::test]
async fn login_without_workos_config_is_unavailable() {
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    let app = router(core, Arc::new(UnconfiguredVerifier));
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
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn login_maps_database_failure_to_500() {
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    {
        let conn = rusqlite::Connection::open(file.path()).expect("second connection");
        conn.execute_batch("DROP TABLE sessions; DROP TABLE external_logins; DROP TABLE users;")
            .expect("drop schema");
    }
    let app = router(core, Arc::new(FakeVerifier));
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
    let core =
        Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom)).expect("open core");
    let app = router(core, Arc::new(FakeVerifier));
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
        .login_with_external("workos", "user_workos_1")
        .expect("seed session");
    let reader = Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom))
        .expect("open reader");
    let app = router(reader, Arc::new(FakeVerifier));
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
        .login_with_external("workos", "user_workos_1")
        .expect("seed session");
    let reader = Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom))
        .expect("open reader");
    let app = router(reader, Arc::new(FakeVerifier));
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
