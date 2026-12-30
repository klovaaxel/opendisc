//! OpenDisc `/v1` HTTP adapter.
//!
//! Handlers parse HTTP and call [`opendisc_core::Core`]. Scoring and auth routes
//! are not implemented yet.

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use opendisc_core::Core;

/// Build the `/v1` router. Product routes land here later.
pub fn router(core: Core) -> Router {
    Router::new()
        .nest("/v1", Router::new().route("/health", get(health)))
        .with_state(core)
}

async fn health(State(_core): State<Core>) -> &'static str {
    "ok"
}
