use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use opendisc_core::Card;
use serde::Serialize;

/// RFC 9457 problem details body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProblemBody {
    /// Problem type URI.
    #[serde(rename = "type")]
    pub type_uri: &'static str,
    /// Stable short summary.
    pub title: &'static str,
    /// HTTP status code.
    pub status: u16,
    /// Occurrence detail safe to show a client.
    pub detail: &'static str,
    /// Current card revision, when a stale write is rejected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
    /// Current card, when a stale write is rejected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<Box<Card>>,
}

/// HTTP error mapped to `application/problem+json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    status: StatusCode,
    type_uri: &'static str,
    title: &'static str,
    detail: &'static str,
    revision: Option<i64>,
    card: Option<Box<Card>>,
}

impl Problem {
    /// 400 Bad Request.
    #[must_use]
    pub const fn bad_request(detail: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            type_uri: "about:blank",
            title: "Bad Request",
            detail,
            revision: None,
            card: None,
        }
    }

    /// 401 Unauthorized.
    #[must_use]
    pub const fn unauthorized(detail: &'static str) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            type_uri: "about:blank",
            title: "Unauthorized",
            detail,
            revision: None,
            card: None,
        }
    }

    /// 403 Forbidden.
    #[must_use]
    pub const fn forbidden(
        type_uri: &'static str,
        title: &'static str,
        detail: &'static str,
    ) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            type_uri,
            title,
            detail,
            revision: None,
            card: None,
        }
    }

    /// 404 Not Found.
    #[must_use]
    pub const fn not_found(
        type_uri: &'static str,
        title: &'static str,
        detail: &'static str,
    ) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            type_uri,
            title,
            detail,
            revision: None,
            card: None,
        }
    }

    /// 409 Conflict.
    #[must_use]
    pub const fn conflict(
        type_uri: &'static str,
        title: &'static str,
        detail: &'static str,
    ) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            type_uri,
            title,
            detail,
            revision: None,
            card: None,
        }
    }

    /// 412 Precondition Failed, with the current card revision.
    #[must_use]
    pub fn revision_mismatch(revision: i64, card: Card) -> Self {
        Self {
            status: StatusCode::PRECONDITION_FAILED,
            type_uri: "https://opendisc.example/problems/card-revision-mismatch",
            title: "Card revision mismatch",
            detail: "The card changed after this save was prepared.",
            revision: Some(revision),
            card: Some(Box::new(card)),
        }
    }

    /// 413 Payload Too Large.
    #[must_use]
    pub const fn payload_too_large() -> Self {
        Self {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            type_uri: "about:blank",
            title: "Payload Too Large",
            detail: "Request body exceeds 64 KiB",
            revision: None,
            card: None,
        }
    }

    /// 415 Unsupported Media Type.
    #[must_use]
    pub const fn unsupported_media_type() -> Self {
        Self {
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            type_uri: "about:blank",
            title: "Unsupported Media Type",
            detail: "Content-Type must be application/json",
            revision: None,
            card: None,
        }
    }

    /// Whether this problem is an authentication failure.
    #[must_use]
    pub const fn is_unauthorized(&self) -> bool {
        matches!(self.status, StatusCode::UNAUTHORIZED)
    }

    /// 500 Internal Server Error.
    #[must_use]
    pub const fn internal() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            type_uri: "about:blank",
            title: "Internal Server Error",
            detail: "The request could not be completed",
            revision: None,
            card: None,
        }
    }

    /// 503 Service Unavailable.
    #[must_use]
    pub const fn unavailable(detail: &'static str) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            type_uri: "about:blank",
            title: "Service Unavailable",
            detail,
            revision: None,
            card: None,
        }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let body = ProblemBody {
            type_uri: self.type_uri,
            title: self.title,
            status: self.status.as_u16(),
            detail: self.detail,
            revision: self.revision,
            card: self.card,
        };
        let mut response = (self.status, Json(body)).into_response();
        response.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/problem+json"),
        );
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problem_constructors_set_status() {
        assert_eq!(Problem::bad_request("x").status, StatusCode::BAD_REQUEST);
        assert_eq!(Problem::unauthorized("x").status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            Problem::payload_too_large().status,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            Problem::unsupported_media_type().status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(
            Problem::internal().status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            Problem::unavailable("x").status,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            Problem::forbidden("t", "Forbidden", "x").status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            Problem::not_found("t", "Not Found", "x").status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            Problem::conflict("t", "Conflict", "x").status,
            StatusCode::CONFLICT
        );
        assert!(Problem::unauthorized("x").is_unauthorized());
        assert!(!Problem::forbidden("t", "Forbidden", "x").is_unauthorized());
    }
}
