use axum::body::Body;
use axum::http::{Request, StatusCode};
use opendisc_core::Core;
use opendisc_v1::router;
use tower::ServiceExt;

#[tokio::test]
async fn v1_health_returns_ok() {
    let response = router(Core::new())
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
