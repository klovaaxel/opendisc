use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;

/// Verified WorkOS login mapped from an AuthKit access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedLogin {
    /// WorkOS user id from the token `sub` claim.
    pub workos_user_id: String,
}

/// Failures while verifying an AuthKit access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    /// Token is missing, malformed, expired, or fails claim checks.
    InvalidToken,
    /// JWKS or issuer configuration is missing or unreachable.
    Unavailable,
}

/// Boundary that verifies an AuthKit access token.
pub trait TokenVerifier: Send + Sync {
    /// Verify `token` and return the WorkOS user id.
    fn verify(
        &self,
        token: String,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, VerifyError>> + Send + '_>>;
}

/// WorkOS AuthKit JWT verifier using JWKS from configuration.
#[derive(Clone, Debug)]
pub struct WorkOsVerifier {
    client_id: String,
    issuer: String,
    jwks_url: String,
    http: reqwest::Client,
    cache: Arc<Mutex<Option<JwkSet>>>,
}

impl WorkOsVerifier {
    /// Build a verifier from client id, issuer, and JWKS URL.
    pub fn new(client_id: String, issuer: String, jwks_url: String) -> Result<Self, VerifyError> {
        if client_id.is_empty() || issuer.is_empty() || jwks_url.is_empty() {
            return Err(VerifyError::Unavailable);
        }
        Ok(Self {
            client_id,
            issuer,
            jwks_url,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_millis(800))
                .build()
                .unwrap_or_default(),
            cache: Arc::new(Mutex::new(None)),
        })
    }

    /// Default JWKS URL for a WorkOS client id.
    #[must_use]
    pub fn default_jwks_url(client_id: &str) -> String {
        format!("https://api.workos.com/sso/jwks/{client_id}")
    }

    /// Default issuer for a WorkOS client id.
    #[must_use]
    pub fn default_issuer(client_id: &str) -> String {
        format!("https://api.workos.com/user_management/{client_id}")
    }

    async fn jwks(&self, refresh: bool) -> Result<JwkSet, VerifyError> {
        if !refresh {
            let cache = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(jwks) = cache.as_ref() {
                return Ok(jwks.clone());
            }
        }
        let response = self
            .http
            .get(&self.jwks_url)
            .send()
            .await
            .map_err(|_| VerifyError::Unavailable)?;
        if !response.status().is_success() {
            return Err(VerifyError::Unavailable);
        }
        let jwks = response
            .json::<JwkSet>()
            .await
            .map_err(|_| VerifyError::Unavailable)?;
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *cache = Some(jwks.clone());
        Ok(jwks)
    }

    async fn verify_token(&self, token: &str) -> Result<VerifiedLogin, VerifyError> {
        if token.is_empty() {
            return Err(VerifyError::InvalidToken);
        }
        let header = decode_header(token).map_err(|_| VerifyError::InvalidToken)?;
        if header.alg != Algorithm::RS256 {
            return Err(VerifyError::InvalidToken);
        }
        let mut jwks = self.jwks(false).await?;
        let jwk = match select_jwk(&jwks, header.kid.as_deref()) {
            Some(jwk) => jwk.clone(),
            None => {
                jwks = self.jwks(true).await?;
                select_jwk(&jwks, header.kid.as_deref())
                    .cloned()
                    .ok_or(VerifyError::InvalidToken)?
            }
        };
        let key = DecodingKey::from_jwk(&jwk).map_err(|_| VerifyError::InvalidToken)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_required_spec_claims(&["exp", "iss", "sub"]);
        validation.validate_aud = false;
        validation.leeway = 0;
        let data = decode::<WorkOsClaims>(token, &key, &validation)
            .map_err(|_| VerifyError::InvalidToken)?;
        if data.claims.client_id != self.client_id {
            return Err(VerifyError::InvalidToken);
        }
        if data.claims.sub.is_empty() {
            return Err(VerifyError::InvalidToken);
        }
        Ok(VerifiedLogin {
            workos_user_id: data.claims.sub,
        })
    }
}

impl TokenVerifier for WorkOsVerifier {
    fn verify(
        &self,
        token: String,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, VerifyError>> + Send + '_>> {
        Box::pin(async move { self.verify_token(&token).await })
    }
}

/// Verifier used when WorkOS environment is not configured.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredVerifier;

impl TokenVerifier for UnconfiguredVerifier {
    fn verify(
        &self,
        _token: String,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, VerifyError>> + Send + '_>> {
        Box::pin(async { Err(VerifyError::Unavailable) })
    }
}

#[derive(Debug, Deserialize)]
struct WorkOsClaims {
    sub: String,
    client_id: String,
}

fn select_jwk<'a>(jwks: &'a JwkSet, kid: Option<&str>) -> Option<&'a jsonwebtoken::jwk::Jwk> {
    match kid {
        Some(kid) => jwks.find(kid),
        None if jwks.keys.len() == 1 => jwks.keys.first(),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_workos_config() {
        let err = WorkOsVerifier::new(
            String::new(),
            "iss".to_owned(),
            "https://example.test".to_owned(),
        )
        .expect_err("empty client id");
        assert_eq!(err, VerifyError::Unavailable);
        assert!(
            WorkOsVerifier::new(
                "client".to_owned(),
                String::new(),
                "https://example.test".to_owned()
            )
            .is_err()
        );
        assert!(WorkOsVerifier::new("client".to_owned(), "iss".to_owned(), String::new()).is_err());
    }

    #[test]
    fn default_workos_urls_include_client_id() {
        assert_eq!(
            WorkOsVerifier::default_jwks_url("client_123"),
            "https://api.workos.com/sso/jwks/client_123"
        );
        assert_eq!(
            WorkOsVerifier::default_issuer("client_123"),
            "https://api.workos.com/user_management/client_123"
        );
    }

    #[tokio::test]
    async fn unconfigured_verifier_is_unavailable() {
        let err = UnconfiguredVerifier
            .verify("token".to_owned())
            .await
            .expect_err("unconfigured");
        assert_eq!(err, VerifyError::Unavailable);
    }
}
