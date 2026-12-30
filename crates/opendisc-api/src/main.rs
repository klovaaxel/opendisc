//! OpenDisc API process. Wires the `/v1` adapter to the domain core.

use std::io;
use std::net::SocketAddr;

use opendisc_core::Core;
use opendisc_v1::router;

#[tokio::main]
async fn main() -> io::Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], 3000));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(Core::new())).await
}
