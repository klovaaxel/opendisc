//! OpenDisc API process. Wires the `/v1` adapter to the domain core.

use std::io;

use opendisc_api::{bind_addr, serve_until};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> io::Result<()> {
    let listener = TcpListener::bind(bind_addr()).await?;
    serve_until(listener, shutdown_signal()).await
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
