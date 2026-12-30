//! OpenDisc `/v1` HTTP adapter.
//!
//! Handlers parse HTTP and call [`opendisc_core::Core`]. Scoring and auth routes
//! are not implemented yet. Every request is bounded by [`REQUEST_TIMEOUT`] and
//! [`MAX_BODY_BYTES`].

use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::get;
use opendisc_core::Core;
use tower_http::timeout::TimeoutLayer;

/// Maximum time the API may spend on one request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

/// Maximum request body the `/v1` adapter accepts.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Build the `/v1` router. Product routes land here later.
pub fn router(core: Core) -> Router {
    Router::new()
        .nest("/v1", Router::new().route("/health", get(health)))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .with_state(core)
}

async fn health(State(_core): State<Core>) -> &'static str {
    "ok"
}
