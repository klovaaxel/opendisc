use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use opendisc_core::Core;
use opendisc_v1::{REQUEST_TIMEOUT, UnconfiguredVerifier, router};
use tempfile::NamedTempFile;
use tower::ServiceExt;
use tower_http::timeout::TimeoutLayer;

fn test_router() -> (NamedTempFile, Router) {
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    let app = router(core, Arc::new(UnconfiguredVerifier));
    (file, app)
}

#[tokio::test]
async fn v1_health_returns_ok() {
    let (_file, app) = test_router();
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .expect("health request"),
        )
        .await
        .expect("health response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn request_timeout_returns_408() {
    let app = Router::new()
        .route("/slow", get(slow))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            Duration::from_millis(50),
        ));

    let response = app
        .oneshot(
            Request::builder()
                .uri("/slow")
                .body(Body::empty())
                .expect("slow request"),
        )
        .await
        .expect("timeout response");

    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
}

#[tokio::test]
async fn v1_health_finishes_within_request_timeout() {
    let (_file, app) = test_router();
    let started = Instant::now();
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .expect("health request"),
        )
        .await
        .expect("health response");

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        started.elapsed() < REQUEST_TIMEOUT,
        "health took {:?}, limit is {:?}",
        started.elapsed(),
        REQUEST_TIMEOUT
    );
}

async fn slow() -> &'static str {
    tokio::time::sleep(Duration::from_millis(200)).await;
    "late"
}
