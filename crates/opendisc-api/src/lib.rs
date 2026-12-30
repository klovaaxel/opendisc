//! OpenDisc API process wiring.

mod test_login;

use std::fmt;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use opendisc_core::Core;
use opendisc_v1::{TokenVerifier, UnconfiguredVerifier, WorkOsVerifier, router};
use tokio::net::TcpListener;

pub use test_login::{DEFAULT_WORKOS_API_BASE, STATE_COOKIE, TestLoginConfig};

/// Bind address used when `OPENDISC_BIND` is unset.
pub const DEFAULT_BIND: &str = "127.0.0.1:3000";

/// Default SQLite path used when `OPENDISC_DATABASE` is unset.
pub const DEFAULT_DATABASE: &str = "opendisc.db";

/// Process configuration for bind address, database, and WorkOS verification.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiConfig {
    /// SQLite database path.
    pub database_path: PathBuf,
    /// WorkOS client id, when login verification is configured.
    pub workos_client_id: Option<String>,
    /// WorkOS issuer override.
    pub workos_issuer: Option<String>,
    /// WorkOS JWKS URL override.
    pub workos_jwks_url: Option<String>,
    /// WorkOS API key used only by the test login screen code exchange.
    pub workos_api_key: Option<String>,
    /// WorkOS API origin override for the test login screen.
    pub workos_api_base: Option<String>,
    /// Redirect URI registered with WorkOS for the test login screen.
    pub workos_redirect_uri: Option<String>,
}

impl fmt::Debug for ApiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiConfig")
            .field("database_path", &self.database_path)
            .field("workos_client_id", &self.workos_client_id)
            .field("workos_issuer", &self.workos_issuer)
            .field("workos_jwks_url", &self.workos_jwks_url)
            .field(
                "workos_api_key",
                &self.workos_api_key.as_ref().map(|_| "<redacted>"),
            )
            .field("workos_api_base", &self.workos_api_base)
            .field("workos_redirect_uri", &self.workos_redirect_uri)
            .finish()
    }
}

impl ApiConfig {
    /// Read process configuration from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        let mut config = Self::from_vars(
            std::env::var("OPENDISC_DATABASE").ok(),
            std::env::var("WORKOS_CLIENT_ID").ok(),
            std::env::var("WORKOS_ISSUER").ok(),
            std::env::var("WORKOS_JWKS_URL").ok(),
        );
        config.workos_api_key = nonempty(std::env::var("WORKOS_API_KEY").ok());
        config.workos_api_base = nonempty(std::env::var("WORKOS_API_BASE").ok());
        config.workos_redirect_uri = nonempty(std::env::var("WORKOS_REDIRECT_URI").ok());
        config
    }

    /// Build configuration from optional environment values.
    #[must_use]
    pub fn from_vars(
        database: Option<String>,
        client_id: Option<String>,
        issuer: Option<String>,
        jwks_url: Option<String>,
    ) -> Self {
        Self {
            database_path: PathBuf::from(
                database
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| DEFAULT_DATABASE.to_owned()),
            ),
            workos_client_id: client_id.filter(|value| !value.is_empty()),
            workos_issuer: issuer.filter(|value| !value.is_empty()),
            workos_jwks_url: jwks_url.filter(|value| !value.is_empty()),
            workos_api_key: None,
            workos_api_base: None,
            workos_redirect_uri: None,
        }
    }
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|item| !item.is_empty())
}

/// Public origin for a bound listener, falling back to [`DEFAULT_BIND`].
#[must_use]
pub fn public_base_from_addr(addr: io::Result<SocketAddr>) -> String {
    match addr {
        Ok(addr) => format!("http://{addr}"),
        Err(_) => format!("http://{DEFAULT_BIND}"),
    }
}

/// Serve until `shutdown` completes, then stop accepting new connections.
pub async fn serve_until(
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    serve_with_config(listener, ApiConfig::from_env(), shutdown).await
}

/// Serve with explicit configuration until `shutdown` completes.
pub async fn serve_with_config(
    listener: TcpListener,
    config: ApiConfig,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let public_base = public_base_from_addr(listener.local_addr());
    let core = Core::open(&config.database_path).map_err(io::Error::other)?;
    let verifier = verifier_from_config(&config);
    let test_login = TestLoginConfig::from_api(
        config.workos_client_id.clone(),
        config.workos_api_key.clone(),
        config.workos_api_base.clone(),
        config.workos_redirect_uri.clone(),
        &public_base,
    );
    axum::serve(
        listener,
        router(core, verifier).merge(test_login::router(test_login)),
    )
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

fn verifier_from_config(config: &ApiConfig) -> Arc<dyn TokenVerifier> {
    let Some(client_id) = config.workos_client_id.clone() else {
        return Arc::new(UnconfiguredVerifier);
    };
    let issuer = config
        .workos_issuer
        .clone()
        .unwrap_or_else(|| WorkOsVerifier::default_issuer(&client_id));
    let jwks_url = config
        .workos_jwks_url
        .clone()
        .unwrap_or_else(|| WorkOsVerifier::default_jwks_url(&client_id));
    match WorkOsVerifier::new(client_id, issuer, jwks_url) {
        Ok(verifier) => Arc::new(verifier),
        Err(_) => Arc::new(UnconfiguredVerifier),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_from_vars_defaults_and_overrides() {
        let defaults = ApiConfig::from_vars(None, None, None, None);
        assert_eq!(defaults.database_path, PathBuf::from(DEFAULT_DATABASE));
        assert!(defaults.workos_client_id.is_none());

        let empty = ApiConfig::from_vars(
            Some(String::new()),
            Some(String::new()),
            Some(String::new()),
            Some(String::new()),
        );
        assert_eq!(empty.database_path, PathBuf::from(DEFAULT_DATABASE));
        assert!(empty.workos_client_id.is_none());

        let filled = ApiConfig::from_vars(
            Some("custom.db".to_owned()),
            Some("client_123".to_owned()),
            Some("https://issuer.test".to_owned()),
            Some("https://jwks.test".to_owned()),
        );
        assert_eq!(filled.database_path, PathBuf::from("custom.db"));
        assert_eq!(filled.workos_client_id.as_deref(), Some("client_123"));
        assert_eq!(filled.workos_issuer.as_deref(), Some("https://issuer.test"));
        assert_eq!(filled.workos_jwks_url.as_deref(), Some("https://jwks.test"));
        assert!(filled.workos_api_key.is_none());
    }

    #[test]
    fn debug_redacts_workos_api_key() {
        let config = ApiConfig {
            database_path: PathBuf::from(DEFAULT_DATABASE),
            workos_client_id: Some("client_123".to_owned()),
            workos_issuer: None,
            workos_jwks_url: None,
            workos_api_key: Some("sk_secret_value".to_owned()),
            workos_api_base: None,
            workos_redirect_uri: None,
        };
        let rendered = format!("{config:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("sk_secret_value"));
    }

    #[test]
    fn public_base_falls_back_when_local_addr_fails() {
        let addr = "127.0.0.1:3456".parse().expect("addr");
        assert_eq!(public_base_from_addr(Ok(addr)), "http://127.0.0.1:3456");
        assert_eq!(
            public_base_from_addr(Err(io::Error::other("no addr"))),
            format!("http://{DEFAULT_BIND}")
        );
    }

    #[test]
    fn nonempty_filters_missing_and_empty_values() {
        assert!(nonempty(None).is_none());
        assert!(nonempty(Some(String::new())).is_none());
        assert_eq!(
            nonempty(Some("sk_test".to_owned())).as_deref(),
            Some("sk_test")
        );
        let rendered = format!(
            "{:?}",
            ApiConfig {
                database_path: PathBuf::from(DEFAULT_DATABASE),
                workos_client_id: None,
                workos_issuer: None,
                workos_jwks_url: None,
                workos_api_key: None,
                workos_api_base: None,
                workos_redirect_uri: None,
            }
        );
        assert!(rendered.contains("workos_api_key: None"));
    }

    #[test]
    fn verifier_from_config_without_client_is_unconfigured() {
        let verifier = verifier_from_config(&ApiConfig::from_vars(None, None, None, None));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let err = runtime
            .block_on(verifier.verify("token".to_owned()))
            .expect_err("unconfigured");
        assert_eq!(err, opendisc_v1::VerifyError::Unavailable);
    }

    #[test]
    fn verifier_from_config_builds_workos_verifier() {
        let verifier = verifier_from_config(&ApiConfig::from_vars(
            None,
            Some("client_123".to_owned()),
            None,
            Some("http://127.0.0.1:9/jwks".to_owned()),
        ));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let err = runtime
            .block_on(verifier.verify("not-a-jwt".to_owned()))
            .expect_err("invalid token");
        assert_eq!(err, opendisc_v1::VerifyError::InvalidToken);
    }

    #[test]
    fn verifier_from_config_uses_default_jwks_url() {
        let verifier = verifier_from_config(&ApiConfig::from_vars(
            None,
            Some("client_123".to_owned()),
            None,
            None,
        ));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let err = runtime
            .block_on(verifier.verify("not-a-jwt".to_owned()))
            .expect_err("invalid token");
        assert_eq!(err, opendisc_v1::VerifyError::InvalidToken);
    }

    #[test]
    fn verifier_from_config_falls_back_when_issuer_empty() {
        let verifier = verifier_from_config(&ApiConfig {
            database_path: PathBuf::from(DEFAULT_DATABASE),
            workos_client_id: Some("client_123".to_owned()),
            workos_issuer: Some(String::new()),
            workos_jwks_url: Some("http://127.0.0.1:9/jwks".to_owned()),
            workos_api_key: None,
            workos_api_base: None,
            workos_redirect_uri: None,
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let err = runtime
            .block_on(verifier.verify("token".to_owned()))
            .expect_err("unconfigured");
        assert_eq!(err, opendisc_v1::VerifyError::Unavailable);
    }
}
