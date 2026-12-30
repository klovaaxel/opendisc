use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use opendisc_core::Core;
use opendisc_v1::{MAX_BODY_BYTES, TokenVerifier, WorkOsVerifier, router};
use serde::Serialize;
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use tokio::net::TcpListener;
use tower::ServiceExt;

const CLIENT_ID: &str = "client_test";
const ISSUER: &str = "https://issuer.test";
const KID: &str = "test-key";
const PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQCnUx+rJyJW1Fyp
UqOSJS19RIDJ0e1iqj6hPqso5Rf3eS+vFitCOfhQLS3+1MMlVxPMOYJEDBVVwauQ
TNyVIoz0Y1w1wBLB82/zFz/1vWXTc9jFi49biTk1XEOHadzpbKuupa/syvVwArxT
1PSd9/bDVjmcXn6y/GnB+METfiIr8wJSLwduVvgbfkiLDfjqbAc4alP5+zvRYmAI
8VfIF91lJrc4v7ocwZHzhuhWCa+Va4ulguZePGW/sST0MQSCp5FKmgg1VZGyXmWE
KesdegPokZpWDZE3xgL5OOrKKnjUVgJt6wBK51RouS48NjZROTb0ogb1x06ntgVg
vDy5+fPpAgMBAAECggEAHI42kt6AYUInuCvmx2u52i2FLyw474QvYRRRYI7MassP
RLmrU0eSZZh4R4um7CnysoFEBnnrcDG3pk4/vOHjHVgRpgisCtaRTfKzUyxqAs67
+WaqZgxCq6Udzy/VaC7IE+up3Ob8QQvueP4Yaxck0UxXU6TayZADOnvJ85osmcQ9
/xUS6kkqzs91Wpr/59MltT+JzNCqgtJqB02RNx2vxAs1nV+Nnaeoo32bNCcwSlUT
aZjBnQBA1yhR2otVmoGAwbsGvHBsvuJ6OXx0yw1W1rApmnRR/5J659DCujfiK9SM
zbTp5Y8l8UHDZf6TCBB17qH52ovcVw8rINobpMisgwKBgQDU1mTYGm6nEi1daRSB
l6uXepqh/tS80LdeO+CIzHvT5oOubpMaqzjjJgb9Qg40lK6JYpyLdD/hIOEXtTtu
/LVxkTjMEJ2TOM0hAVhD5k94D72V26hAWH5si5EhasrHtu5VeVitSKM3DnmpgnYV
BHMBl1MTlRbGUZZFPNn2ccEc2wKBgQDJQecAgB2H6bBoKVM8XZx6NymFdEdeUVGG
0H8tkRNkv0OVlqLjvSzYnf/xQ3e457w/dkr1SCGUJBohkwaQbyJ4dXB33HR9nXyB
RSzb1jHWwAFXlbFDGHfE4sj/T39z3vWPch+LwDgnvBrEU+VYwZ8xzZphkF+fiTwM
XAZWAluriwKBgQCbaQktuu89U0qIwKfWkNccvsuWqirQzF54kqQ7f4STj+hrQBZu
DMR3KFdGKiuRPVfMvZKtSW8zhfyWgSEqw6ABkxaz+xX0YC94gDDhM5SniGbYvBG5
GmUGAUsx6Xa0KeERzI9xyG5VT16K5dYvNpZ7fPGOhPiiSwS8/dfx2dI2rQKBgAmO
f5Geg8h4aFAJ5lHvgAatp+MWam0oH17vd5qKUQlvq53m0UVPLln65rRmJ8E3/9Bj
pZuQGUgXjsYZXS5umIxvxy9p4H42hDr/NeoaebNg2q92BDzTZJyMyE6XT84IwFBX
cvgH4KLCY+L+uN1GFHEg+ju3x1KkCZ3soMBkzEWRAoGBAIZymrt7soJ3qhdZrTkK
T8huF5Yt4+i+WnpyLpH9KAGK2dQKwd3Yy302m2W3EF48tJBkKrjPbJZQB79P1Et5
/KmtYol2w2CjfYun64QT3yhVCxmLDnuGb/YVxYetCehnxiXGCdelkt09LvSLuR/1
VUM0k+DEXOlD/1RACB9Day9p
-----END PRIVATE KEY-----
";

#[derive(Clone)]
struct JwksState {
    body: Value,
    status: StatusCode,
    hits: Arc<AtomicUsize>,
}

#[derive(Serialize)]
struct Claims {
    sub: String,
    iss: String,
    client_id: String,
    exp: u64,
    iat: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

fn jwks_body() -> Value {
    json!({
        "keys": [{
            "kty": "RSA",
            "kid": KID,
            "use": "sig",
            "alg": "RS256",
            "n": "p1MfqyciVtRcqVKjkiUtfUSAydHtYqo-oT6rKOUX93kvrxYrQjn4UC0t_tTDJVcTzDmCRAwVVcGrkEzclSKM9GNcNcASwfNv8xc_9b1l03PYxYuPW4k5NVxDh2nc6WyrrqWv7Mr1cAK8U9T0nff2w1Y5nF5-svxpwfjBE34iK_MCUi8Hblb4G35Iiw346mwHOGpT-fs70WJgCPFXyBfdZSa3OL-6HMGR84boVgmvlWuLpYLmXjxlv7Ek9DEEgqeRSpoINVWRsl5lhCnrHXoD6JGaVg2RN8YC-Tjqyip41FYCbesASudUaLkuPDY2UTk29KIG9cdOp7YFYLw8ufnz6Q",
            "e": "AQAB"
        }]
    })
}

fn sign(kid: Option<&str>, claims: &Claims) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = kid.map(ToOwned::to_owned);
    encode(
        &header,
        claims,
        &EncodingKey::from_rsa_pem(PRIVATE_PEM.as_bytes()).expect("rsa pem"),
    )
    .expect("sign jwt")
}

fn valid_claims() -> Claims {
    let issued = now();
    Claims {
        sub: "user_workos_1".to_owned(),
        iss: ISSUER.to_owned(),
        client_id: CLIENT_ID.to_owned(),
        exp: issued + 300,
        iat: issued,
    }
}

async fn spawn_jwks(state: JwksState) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind jwks");
    let addr = listener.local_addr().expect("jwks addr");
    let app = Router::new()
        .route("/jwks", get(jwks_handler))
        .with_state(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("jwks server");
    });
    format!("http://{addr}/jwks")
}

async fn jwks_handler(State(state): State<JwksState>) -> (StatusCode, Json<Value>) {
    state.hits.fetch_add(1, Ordering::SeqCst);
    (state.status, Json(state.body))
}

fn make_verifier(jwks_url: String) -> WorkOsVerifier {
    WorkOsVerifier::new(CLIENT_ID.to_owned(), ISSUER.to_owned(), jwks_url).expect("verifier")
}

#[tokio::test]
async fn workos_verifier_accepts_local_jwks_token() {
    let hits = Arc::new(AtomicUsize::new(0));
    let url = spawn_jwks(JwksState {
        body: jwks_body(),
        status: StatusCode::OK,
        hits: hits.clone(),
    })
    .await;
    let verifier = make_verifier(url);
    let token = sign(Some(KID), &valid_claims());
    let verified = verifier.verify(token.clone()).await.expect("verify");
    assert_eq!(verified.workos_user_id, "user_workos_1");
    verifier.verify(token).await.expect("cached jwks");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn workos_verifier_rejects_bad_claims_and_tokens() {
    let url = spawn_jwks(JwksState {
        body: jwks_body(),
        status: StatusCode::OK,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let verifier = make_verifier(url);

    assert!(verifier.verify(String::new()).await.is_err());
    assert!(verifier.verify("not-a-jwt".to_owned()).await.is_err());

    let mut claims = valid_claims();
    claims.iss = "https://other.test".to_owned();
    assert!(verifier.verify(sign(Some(KID), &claims)).await.is_err());

    let mut claims = valid_claims();
    claims.client_id = "other_client".to_owned();
    assert!(verifier.verify(sign(Some(KID), &claims)).await.is_err());

    let mut claims = valid_claims();
    claims.sub = String::new();
    assert!(verifier.verify(sign(Some(KID), &claims)).await.is_err());

    let mut claims = valid_claims();
    claims.exp = now().saturating_sub(120);
    assert!(verifier.verify(sign(Some(KID), &claims)).await.is_err());

    assert!(
        verifier
            .verify(sign(Some("missing-kid"), &valid_claims()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn workos_verifier_refresh_failure_is_unavailable() {
    let hits = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind jwks");
    let addr = listener.local_addr().expect("jwks addr");
    let hits_for_server = hits.clone();
    let app = Router::new().route(
        "/jwks",
        get(move || {
            let hits = hits_for_server.clone();
            async move {
                let hit = hits.fetch_add(1, Ordering::SeqCst);
                if hit == 0 {
                    (StatusCode::OK, Json(json!({"keys": []})))
                } else {
                    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"keys": []})))
                }
            }
        }),
    );
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("jwks server");
    });
    let verifier = make_verifier(format!("http://{addr}/jwks"));
    let err = verifier
        .verify(sign(Some(KID), &valid_claims()))
        .await
        .expect_err("refresh failed");
    assert_eq!(err, opendisc_v1::VerifyError::Unavailable);
}

#[tokio::test]
async fn workos_verifier_rejects_undecodable_jwk() {
    let url = spawn_jwks(JwksState {
        body: json!({
            "keys": [{
                "kty": "RSA",
                "kid": KID,
                "use": "sig",
                "alg": "RS256",
                "n": "%%",
                "e": "AQAB"
            }]
        }),
        status: StatusCode::OK,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let verifier = make_verifier(url);
    assert!(
        verifier
            .verify(sign(Some(KID), &valid_claims()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn workos_verifier_accepts_single_key_without_kid() {
    let url = spawn_jwks(JwksState {
        body: jwks_body(),
        status: StatusCode::OK,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let verifier = make_verifier(url);
    let verified = verifier
        .verify(sign(None, &valid_claims()))
        .await
        .expect("single key");
    assert_eq!(verified.workos_user_id, "user_workos_1");
}

#[tokio::test]
async fn workos_verifier_rejects_missing_kid_when_multiple_keys() {
    let mut body = jwks_body();
    body.get_mut("keys")
        .and_then(Value::as_array_mut)
        .expect("keys")
        .push(json!({
            "kty": "RSA",
            "kid": "other-key",
            "use": "sig",
            "alg": "RS256",
            "n": "p1MfqyciVtRcqVKjkiUtfUSAydHtYqo-oT6rKOUX93kvrxYrQjn4UC0t_tTDJVcTzDmCRAwVVcGrkEzclSKM9GNcNcASwfNv8xc_9b1l03PYxYuPW4k5NVxDh2nc6WyrrqWv7Mr1cAK8U9T0nff2w1Y5nF5-svxpwfjBE34iK_MCUi8Hblb4G35Iiw346mwHOGpT-fs70WJgCPFXyBfdZSa3OL-6HMGR84boVgmvlWuLpYLmXjxlv7Ek9DEEgqeRSpoINVWRsl5lhCnrHXoD6JGaVg2RN8YC-Tjqyip41FYCbesASudUaLkuPDY2UTk29KIG9cdOp7YFYLw8ufnz6Q",
            "e": "AQAB"
        }));
    let url = spawn_jwks(JwksState {
        body,
        status: StatusCode::OK,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let verifier = make_verifier(url);
    assert!(verifier.verify(sign(None, &valid_claims())).await.is_err());
}

#[tokio::test]
async fn workos_verifier_unavailable_when_jwks_fails() {
    let url = spawn_jwks(JwksState {
        body: json!({"keys": []}),
        status: StatusCode::INTERNAL_SERVER_ERROR,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let verifier = make_verifier(url);
    let err = verifier
        .verify(sign(Some(KID), &valid_claims()))
        .await
        .expect_err("jwks down");
    assert_eq!(err, opendisc_v1::VerifyError::Unavailable);

    let verifier = make_verifier("http://127.0.0.1:1/jwks".to_owned());
    let err = verifier
        .verify(sign(Some(KID), &valid_claims()))
        .await
        .expect_err("jwks unreachable");
    assert_eq!(err, opendisc_v1::VerifyError::Unavailable);

    let url = spawn_jwks(JwksState {
        body: json!({"not": "jwks"}),
        status: StatusCode::OK,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let verifier = make_verifier(url);
    let err = verifier
        .verify(sign(Some(KID), &valid_claims()))
        .await
        .expect_err("bad jwks json");
    assert_eq!(err, opendisc_v1::VerifyError::Unavailable);
}

#[tokio::test]
async fn workos_verifier_rejects_non_rs256() {
    let url = spawn_jwks(JwksState {
        body: jwks_body(),
        status: StatusCode::OK,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let verifier = make_verifier(url);
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some(KID.to_owned());
    let token = encode(
        &header,
        &valid_claims(),
        &EncodingKey::from_secret(b"secret").expect("hmac key"),
    )
    .expect("hs256");
    assert!(verifier.verify(token).await.is_err());
}

#[tokio::test]
async fn login_with_workos_verifier_and_local_jwks() {
    let url = spawn_jwks(JwksState {
        body: jwks_body(),
        status: StatusCode::OK,
        hits: Arc::new(AtomicUsize::new(0)),
    })
    .await;
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    let app = router(core, Arc::new(make_verifier(url)));
    let token = sign(Some(KID), &valid_claims());
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"access_token":"{token}"}}"#)))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), MAX_BODY_BYTES)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    assert_ne!(
        body.get("user_id").and_then(Value::as_str),
        Some("user_workos_1")
    );
}
