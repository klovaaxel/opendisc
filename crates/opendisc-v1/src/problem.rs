use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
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
}

/// HTTP error mapped to `application/problem+json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    status: StatusCode,
    title: &'static str,
    detail: &'static str,
}

impl Problem {
    /// 400 Bad Request.
    #[must_use]
    pub const fn bad_request(detail: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            title: "Bad Request",
            detail,
        }
    }

    /// 401 Unauthorized.
    #[must_use]
    pub const fn unauthorized(detail: &'static str) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            title: "Unauthorized",
            detail,
        }
    }

    /// 413 Payload Too Large.
    #[must_use]
    pub const fn payload_too_large() -> Self {
        Self {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            title: "Payload Too Large",
            detail: "Request body exceeds 64 KiB",
        }
    }

    /// 415 Unsupported Media Type.
    #[must_use]
    pub const fn unsupported_media_type() -> Self {
        Self {
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            title: "Unsupported Media Type",
            detail: "Content-Type must be application/json",
        }
    }

    /// 500 Internal Server Error.
    #[must_use]
    pub const fn internal() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            title: "Internal Server Error",
            detail: "The request could not be completed",
        }
    }

    /// 503 Service Unavailable.
    #[must_use]
    pub const fn unavailable(detail: &'static str) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            title: "Service Unavailable",
            detail,
        }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let body = ProblemBody {
            type_uri: "about:blank",
            title: self.title,
            status: self.status.as_u16(),
            detail: self.detail,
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
    }
}
