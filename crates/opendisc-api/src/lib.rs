//! OpenDisc API process wiring.

use std::future::Future;
use std::io;

use opendisc_core::Core;
use opendisc_v1::router;
use tokio::net::TcpListener;

/// Bind address used when `OPENDISC_BIND` is unset.
pub const DEFAULT_BIND: &str = "127.0.0.1:3000";

/// Serve until `shutdown` completes, then stop accepting new connections.
pub async fn serve_until(
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    axum::serve(listener, router(Core::new()))
        .with_graceful_shutdown(shutdown)
        .await
}

/// Read the bind address from `OPENDISC_BIND`, or [`DEFAULT_BIND`].
#[must_use]
pub fn bind_addr() -> String {
    bind_addr_from(std::env::var("OPENDISC_BIND").ok())
}

/// Choose a bind address from an optional override.
#[must_use]
pub fn bind_addr_from(value: Option<String>) -> String {
    value
        .filter(|addr| !addr.is_empty())
        .unwrap_or_else(|| DEFAULT_BIND.to_owned())
}
