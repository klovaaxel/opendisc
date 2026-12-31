use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, Request, StatusCode, header};
use http_body_util::BodyExt;
use opendisc_core::{Clock, Core, OsRandom};
use opendisc_v1::{MAX_BODY_BYTES, TokenVerifier, VerifiedLogin, VerifyError, router};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use tower::ServiceExt;

struct FakeVerifier;

impl TokenVerifier for FakeVerifier {
    fn verify(
        &self,
        token: String,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedLogin, VerifyError>> + Send + '_>> {
        Box::pin(async move {
            match token.as_str() {
                "scorekeeper-token" => Ok(VerifiedLogin {
                    workos_user_id: "user_workos_scorekeeper".to_owned(),
                }),
                "member-token" => Ok(VerifiedLogin {
                    workos_user_id: "user_workos_member".to_owned(),
                }),
                "outsider-token" => Ok(VerifiedLogin {
                    workos_user_id: "user_workos_outsider".to_owned(),
                }),
                _ => Err(VerifyError::InvalidToken),
            }
        })
    }
}

fn test_app() -> (NamedTempFile, axum::Router) {
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    (file, router(core, Arc::new(FakeVerifier)))
}

async fn json_body(response: axum::http::Response<Body>) -> Value {
    let bytes = to_bytes(response.into_body(), MAX_BODY_BYTES)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("json body")
}

async fn login(app: &axum::Router, access_token: &str) -> (String, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"access_token":"{access_token}"}}"#
                )))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    (
        body.get("session")
            .and_then(Value::as_str)
            .expect("session")
            .to_owned(),
        body.get("user_id")
            .and_then(Value::as_str)
            .expect("user_id")
            .to_owned(),
    )
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    session: &str,
    body: Option<Value>,
    extra_headers: &[(&str, String)],
) -> axum::http::Response<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {session}"));
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    for (name, value) in extra_headers {
        builder = builder.header(*name, value);
    }
    let payload = match body {
        Some(value) => Body::from(value.to_string()),
        None => Body::empty(),
    };
    app.clone()
        .oneshot(builder.body(payload).expect("request"))
        .await
        .expect("response")
}

struct StartedRound {
    round_id: String,
    scorekeeper_player_id: String,
    member_player_id: String,
    revision: i64,
}

async fn start_default_round(
    app: &axum::Router,
    scorekeeper: &str,
    scorekeeper_user: &str,
    member: &str,
    member_user: &str,
) -> StartedRound {
    let created = send(
        app,
        "POST",
        "/v1/rounds",
        scorekeeper,
        Some(json!({
            "courseId": "crs_lilla_vik",
            "layoutId": "lay_full_18"
        })),
        &[("idempotency-key", "create-1".to_owned())],
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_body = json_body(created).await;
    assert_eq!(
        created_body.get("scorekeepingMode").and_then(Value::as_str),
        Some("one_scorekeeper")
    );
    assert_eq!(
        created_body.get("scoringMode").and_then(Value::as_str),
        Some("hole_done")
    );
    assert_eq!(
        created_body.get("twoMeterRule").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        created_body.get("status").and_then(Value::as_str),
        Some("setup")
    );
    let round_id = created_body
        .get("roundId")
        .and_then(Value::as_str)
        .expect("roundId")
        .to_owned();

    let grouped = send(
        app,
        "PUT",
        &format!("/v1/rounds/{round_id}/group"),
        scorekeeper,
        Some(json!({
            "players": [
                {
                    "displayName": "Anna",
                    "scored": true,
                    "userId": scorekeeper_user
                },
                {
                    "displayName": "Bo",
                    "scored": true,
                    "userId": member_user
                }
            ]
        })),
        &[("idempotency-key", "group-1".to_owned())],
    )
    .await;
    assert_eq!(grouped.status(), StatusCode::OK);
    let group_body = json_body(grouped).await;
    let players = group_body
        .get("players")
        .and_then(Value::as_array)
        .expect("players");
    let scorekeeper_player_id = players
        .iter()
        .find(|player| player.get("displayName").and_then(Value::as_str) == Some("Anna"))
        .and_then(|player| player.get("playerId"))
        .and_then(Value::as_str)
        .expect("anna")
        .to_owned();
    let member_player_id = players
        .iter()
        .find(|player| player.get("displayName").and_then(Value::as_str) == Some("Bo"))
        .and_then(|player| player.get("playerId"))
        .and_then(Value::as_str)
        .expect("bo")
        .to_owned();

    let setup = send(
        app,
        "PUT",
        &format!("/v1/rounds/{round_id}/setup"),
        scorekeeper,
        Some(json!({ "rulesAgreement": "pdga" })),
        &[("idempotency-key", "setup-1".to_owned())],
    )
    .await;
    assert_eq!(setup.status(), StatusCode::OK);

    let started = send(
        app,
        "POST",
        &format!("/v1/rounds/{round_id}/start"),
        scorekeeper,
        None,
        &[("idempotency-key", "start-1".to_owned())],
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started_body = json_body(started).await;
    assert_eq!(
        started_body.get("status").and_then(Value::as_str),
        Some("in_progress")
    );
    let revision = started_body
        .get("revision")
        .and_then(Value::as_i64)
        .expect("revision");

    let _ = member;
    StartedRound {
        round_id,
        scorekeeper_player_id,
        member_player_id,
        revision,
    }
}

#[tokio::test]
async fn signed_in_user_lists_and_reads_seeded_course() {
    let (_file, app) = test_app();
    let (session, _) = login(&app, "scorekeeper-token").await;

    let listed = send(&app, "GET", "/v1/courses", &session, None, &[]).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let list_body = json_body(listed).await;
    let courses = list_body
        .get("courses")
        .and_then(Value::as_array)
        .expect("courses");
    assert!(!courses.is_empty());
    let course_id = courses
        .first()
        .and_then(|course| course.get("courseId"))
        .and_then(Value::as_str)
        .expect("courseId");

    let read = send(
        &app,
        "GET",
        &format!("/v1/courses/{course_id}"),
        &session,
        None,
        &[],
    )
    .await;
    assert_eq!(read.status(), StatusCode::OK);
    let course = json_body(read).await;
    assert_eq!(
        course.get("courseId").and_then(Value::as_str),
        Some(course_id)
    );
    let layouts = course
        .get("layouts")
        .and_then(Value::as_array)
        .expect("layouts");
    assert!(!layouts.is_empty());
}

#[tokio::test]
async fn scorekeeper_saves_hole_and_member_reads_card() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let round =
        start_default_round(&app, &scorekeeper, &scorekeeper_user, &member, &member_user).await;

    let saved = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{}/holes/1/scores", round.round_id),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": round.scorekeeper_player_id, "strokes": 3 },
                { "playerId": round.member_player_id, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "hole-1".to_owned()),
            ("if-match", format!("\"{}\"", round.revision)),
        ],
    )
    .await;
    assert_eq!(saved.status(), StatusCode::OK);
    assert_eq!(
        saved
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok()),
        Some(format!("\"{}\"", round.revision + 1).as_str())
    );
    let card = json_body(saved).await;
    assert_eq!(
        card.get("revision").and_then(Value::as_i64),
        Some(round.revision + 1)
    );
    assert_eq!(card.get("lastSavedHole").and_then(Value::as_i64), Some(1));
    let hole = card
        .get("holes")
        .and_then(Value::as_array)
        .and_then(|holes| holes.first())
        .expect("hole 1");
    let scores = hole
        .get("scores")
        .and_then(Value::as_array)
        .expect("scores");
    assert!(scores.iter().any(|score| {
        score.get("playerId").and_then(Value::as_str) == Some(round.scorekeeper_player_id.as_str())
            && score.get("strokes").and_then(Value::as_i64) == Some(3)
    }));

    let member_card = send(
        &app,
        "GET",
        &format!("/v1/rounds/{}/card", round.round_id),
        &member,
        None,
        &[],
    )
    .await;
    assert_eq!(member_card.status(), StatusCode::OK);
    let member_body = json_body(member_card).await;
    assert_eq!(
        member_body.get("revision").and_then(Value::as_i64),
        Some(round.revision + 1)
    );
    let totals = member_body
        .get("players")
        .and_then(Value::as_array)
        .expect("players");
    assert!(totals.iter().any(|player| {
        player.get("playerId").and_then(Value::as_str) == Some(round.member_player_id.as_str())
            && player.get("total").and_then(Value::as_i64) == Some(4)
    }));
}

#[tokio::test]
async fn outsider_card_read_returns_404() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let (outsider, _) = login(&app, "outsider-token").await;
    let round =
        start_default_round(&app, &scorekeeper, &scorekeeper_user, &member, &member_user).await;

    let denied = send(
        &app,
        "GET",
        &format!("/v1/rounds/{}/card", round.round_id),
        &outsider,
        None,
        &[],
    )
    .await;
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        denied
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
}

#[tokio::test]
async fn hole_save_retry_with_same_idempotency_key_does_not_bump_revision() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let round =
        start_default_round(&app, &scorekeeper, &scorekeeper_user, &member, &member_user).await;
    let body = json!({
        "scores": [
            { "playerId": round.scorekeeper_player_id, "strokes": 3 },
            { "playerId": round.member_player_id, "strokes": 4 }
        ]
    });
    let headers = [
        ("idempotency-key", "hole-retry".to_owned()),
        ("if-match", format!("\"{}\"", round.revision)),
    ];

    let first = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{}/holes/1/scores", round.round_id),
        &scorekeeper,
        Some(body.clone()),
        &headers,
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first_card = json_body(first).await;
    let revision = first_card
        .get("revision")
        .and_then(Value::as_i64)
        .expect("revision");

    let retry = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{}/holes/1/scores", round.round_id),
        &scorekeeper,
        Some(body),
        &headers,
    )
    .await;
    assert_eq!(retry.status(), StatusCode::OK);
    let retry_card = json_body(retry).await;
    assert_eq!(
        retry_card.get("revision").and_then(Value::as_i64),
        Some(revision)
    );
}

#[tokio::test]
async fn stale_hole_save_returns_412() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let round =
        start_default_round(&app, &scorekeeper, &scorekeeper_user, &member, &member_user).await;

    let first = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{}/holes/1/scores", round.round_id),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": round.scorekeeper_player_id, "strokes": 3 },
                { "playerId": round.member_player_id, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "hole-fresh".to_owned()),
            ("if-match", format!("\"{}\"", round.revision)),
        ],
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);

    let stale = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{}/holes/1/scores", round.round_id),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": round.scorekeeper_player_id, "strokes": 2 },
                { "playerId": round.member_player_id, "strokes": 2 }
            ]
        })),
        &[
            ("idempotency-key", "hole-stale".to_owned()),
            ("if-match", format!("\"{}\"", round.revision)),
        ],
    )
    .await;
    assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
    let problem = json_body(stale).await;
    assert_eq!(
        problem.get("type").and_then(Value::as_str),
        Some("https://opendisc.example/problems/card-revision-mismatch")
    );
    assert_eq!(
        problem.get("revision").and_then(Value::as_i64),
        Some(round.revision + 1)
    );
}

#[tokio::test]
async fn member_events_notice_revision_and_outsider_is_denied() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let (outsider, _) = login(&app, "outsider-token").await;
    let round =
        start_default_round(&app, &scorekeeper, &scorekeeper_user, &member, &member_user).await;

    let denied = send(
        &app,
        "GET",
        &format!("/v1/rounds/{}/events", round.round_id),
        &outsider,
        None,
        &[],
    )
    .await;
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);

    let events = send(
        &app,
        "GET",
        &format!("/v1/rounds/{}/events", round.round_id),
        &member,
        None,
        &[],
    )
    .await;
    assert_eq!(events.status(), StatusCode::OK);
    assert_eq!(
        events
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.starts_with("text/event-stream")),
        Some(true)
    );

    let save = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{}/holes/1/scores", round.round_id),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": round.scorekeeper_player_id, "strokes": 3 },
                { "playerId": round.member_player_id, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "hole-live".to_owned()),
            ("if-match", format!("\"{}\"", round.revision)),
        ],
    )
    .await;
    assert_eq!(save.status(), StatusCode::OK);

    let mut body = events.into_body();
    let collected = tokio::time::timeout(Duration::from_secs(2), async {
        let mut buf = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.expect("sse frame");
            if let Some(data) = frame.data_ref() {
                buf.extend_from_slice(data);
            }
            let text = String::from_utf8_lossy(&buf);
            if text.matches("card_revision").count() >= 1
                && text.contains(&format!("\"revision\":{}", round.revision + 1))
            {
                break;
            }
        }
        buf
    })
    .await
    .expect("sse payload");
    let text = String::from_utf8_lossy(&collected);
    assert!(text.contains("card_revision"));
}

#[tokio::test]
async fn scoring_routes_cover_auth_headers_and_error_mapping() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;

    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/courses")
                .body(Body::empty())
                .expect("courses request"),
        )
        .await
        .expect("courses response");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let missing_course = send(&app, "GET", "/v1/courses/missing", &scorekeeper, None, &[]).await;
    assert_eq!(missing_course.status(), StatusCode::NOT_FOUND);

    let unknown_course = send(
        &app,
        "POST",
        "/v1/rounds",
        &scorekeeper,
        Some(json!({
            "courseId": "crs_missing",
            "layoutId": "lay_full_18"
        })),
        &[("idempotency-key", "http-missing-course".to_owned())],
    )
    .await;
    assert_eq!(unknown_course.status(), StatusCode::NOT_FOUND);

    let created = send(
        &app,
        "POST",
        "/v1/rounds",
        &scorekeeper,
        Some(json!({
            "courseId": "crs_lilla_vik",
            "layoutId": "lay_front_9"
        })),
        &[("idempotency-key", "http-create".to_owned())],
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_body = json_body(created).await;
    let round_id = created_body
        .get("roundId")
        .and_then(Value::as_str)
        .expect("roundId")
        .to_owned();
    let join_code = created_body
        .get("joinCode")
        .and_then(Value::as_str)
        .expect("joinCode")
        .to_owned();

    let round = send(
        &app,
        "GET",
        &format!("/v1/rounds/{round_id}"),
        &scorekeeper,
        None,
        &[],
    )
    .await;
    assert_eq!(round.status(), StatusCode::OK);

    let no_key = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/setup"),
        &scorekeeper,
        Some(json!({ "rulesAgreement": "pdga" })),
        &[],
    )
    .await;
    assert_eq!(no_key.status(), StatusCode::BAD_REQUEST);

    let empty_key = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/setup"),
        &scorekeeper,
        Some(json!({ "rulesAgreement": "pdga" })),
        &[("idempotency-key", String::new())],
    )
    .await;
    assert_eq!(empty_key.status(), StatusCode::BAD_REQUEST);

    let grouped = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/group"),
        &scorekeeper,
        Some(json!({
            "players": [
                { "displayName": "Anna", "scored": true, "userId": scorekeeper_user },
                { "displayName": "Bo", "scored": true }
            ]
        })),
        &[("idempotency-key", "http-group".to_owned())],
    )
    .await;
    assert_eq!(grouped.status(), StatusCode::OK);
    let group_body = json_body(grouped).await;
    let bo = group_body
        .get("players")
        .and_then(Value::as_array)
        .and_then(|players| {
            players
                .iter()
                .find(|player| player.get("displayName").and_then(Value::as_str) == Some("Bo"))
        })
        .and_then(|player| player.get("playerId"))
        .and_then(Value::as_str)
        .expect("bo")
        .to_owned();

    let joined = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/join"),
        &member,
        Some(json!({ "joinCode": join_code })),
        &[("idempotency-key", "http-join".to_owned())],
    )
    .await;
    assert_eq!(joined.status(), StatusCode::OK);
    let _ = member_user;

    let unanswered = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/start"),
        &scorekeeper,
        None,
        &[("idempotency-key", "http-start-early".to_owned())],
    )
    .await;
    assert_eq!(unanswered.status(), StatusCode::CONFLICT);

    let setup = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/setup"),
        &scorekeeper,
        Some(json!({
            "rulesAgreement": "group_rules",
            "scoringMode": "tap_by_tap",
            "twoMeterRule": true
        })),
        &[("idempotency-key", "http-setup".to_owned())],
    )
    .await;
    assert_eq!(setup.status(), StatusCode::OK);

    let started = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/start"),
        &scorekeeper,
        None,
        &[("idempotency-key", "http-start".to_owned())],
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started_body = json_body(started).await;
    let revision = started_body
        .get("revision")
        .and_then(Value::as_i64)
        .expect("revision");
    let anna = started_body
        .get("players")
        .and_then(Value::as_array)
        .and_then(|players| {
            players
                .iter()
                .find(|player| player.get("displayName").and_then(Value::as_str) == Some("Anna"))
        })
        .and_then(|player| player.get("playerId"))
        .and_then(Value::as_str)
        .expect("anna")
        .to_owned();

    let late_setup = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/setup"),
        &scorekeeper,
        Some(json!({ "rulesAgreement": "pdga" })),
        &[("idempotency-key", "http-setup-late".to_owned())],
    )
    .await;
    assert_eq!(late_setup.status(), StatusCode::CONFLICT);

    let member_write = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &member,
        Some(json!({
            "scores": [
                { "playerId": anna, "strokes": 3 },
                { "playerId": bo, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "http-member-write".to_owned()),
            ("if-match", format!("\"{revision}\"")),
        ],
    )
    .await;
    assert_eq!(member_write.status(), StatusCode::FORBIDDEN);

    let missing_match = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": anna, "strokes": 3 },
                { "playerId": bo, "strokes": 4 }
            ]
        })),
        &[("idempotency-key", "http-no-match".to_owned())],
    )
    .await;
    assert_eq!(missing_match.status(), StatusCode::BAD_REQUEST);

    let bad_hole = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/99/scores"),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": anna, "strokes": 3 },
                { "playerId": bo, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "http-bad-hole".to_owned()),
            ("if-match", format!("\"{revision}\"")),
        ],
    )
    .await;
    assert_eq!(bad_hole.status(), StatusCode::BAD_REQUEST);

    let incomplete = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({ "scores": [{ "playerId": anna, "strokes": 3 }] })),
        &[
            ("idempotency-key", "http-incomplete".to_owned()),
            ("if-match", format!("\"{revision}\"")),
        ],
    )
    .await;
    assert_eq!(incomplete.status(), StatusCode::BAD_REQUEST);

    let zero = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": anna, "strokes": 0 },
                { "playerId": bo, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "http-zero".to_owned()),
            ("if-match", format!("\"{revision}\"")),
        ],
    )
    .await;
    assert_eq!(zero.status(), StatusCode::BAD_REQUEST);

    let saved = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": anna, "strokes": 3 },
                { "playerId": bo, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "http-save".to_owned()),
            ("if-match", format!("\"{revision}\"")),
        ],
    )
    .await;
    assert_eq!(saved.status(), StatusCode::OK);

    let reused = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": anna, "strokes": 5 },
                { "playerId": bo, "strokes": 5 }
            ]
        })),
        &[
            ("idempotency-key", "http-save".to_owned()),
            ("if-match", format!("\"{revision}\"")),
        ],
    )
    .await;
    assert_eq!(reused.status(), StatusCode::CONFLICT);

    let cached = send(
        &app,
        "GET",
        &format!("/v1/rounds/{round_id}/card"),
        &member,
        None,
        &[("if-none-match", format!("\"{}\"", revision + 1))],
    )
    .await;
    assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);

    let bad_json = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/rounds")
                .header(header::AUTHORIZATION, format!("Bearer {scorekeeper}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("idempotency-key", "bad-json")
                .body(Body::from("not-json"))
                .expect("bad json"),
        )
        .await
        .expect("bad json response");
    assert_eq!(bad_json.status(), StatusCode::BAD_REQUEST);

    let no_json = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/rounds")
                .header(header::AUTHORIZATION, format!("Bearer {scorekeeper}"))
                .header("idempotency-key", "no-json")
                .body(Body::from(
                    r#"{"courseId":"crs_lilla_vik","layoutId":"lay_front_9"}"#,
                ))
                .expect("no json"),
        )
        .await
        .expect("no json response");
    assert_eq!(no_json.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

struct PanicClock;

impl Clock for PanicClock {
    #[allow(clippy::panic)]
    fn unix_seconds(&self) -> i64 {
        panic!("clock failed");
    }
}

struct AfterSessionPanic {
    calls: std::sync::atomic::AtomicUsize,
}

impl Clock for AfterSessionPanic {
    #[allow(clippy::panic)]
    fn unix_seconds(&self) -> i64 {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if call == 0 {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(0))
                .unwrap_or(0)
        } else {
            panic!("clock failed");
        }
    }
}

#[tokio::test]
async fn cookie_write_maps_csrf_database_failure_to_500() {
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    let issued = core
        .login_with_external("workos", "user_workos_scorekeeper")
        .expect("seed session");
    {
        let conn = rusqlite::Connection::open(file.path()).expect("second connection");
        conn.execute_batch("DROP TABLE sessions")
            .expect("drop sessions");
    }
    let app = router(core, Arc::new(FakeVerifier));
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/rounds")
                .header(
                    header::COOKIE,
                    format!("__Host-opendisc_session={}", issued.session),
                )
                .header("x-csrf-token", issued.csrf_token)
                .header(header::CONTENT_TYPE, "application/json")
                .header("idempotency-key", "csrf-db")
                .body(Body::from(
                    r#"{"courseId":"crs_lilla_vik","layoutId":"lay_front_9"}"#,
                ))
                .expect("create request"),
        )
        .await
        .expect("create response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn cookie_write_maps_csrf_panic_to_500() {
    let file = NamedTempFile::new().expect("temp database file");
    let issuer = Core::open(file.path()).expect("open issuer");
    let issued = issuer
        .login_with_external("workos", "user_workos_scorekeeper")
        .expect("seed session");
    let reader = Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom))
        .expect("open reader");
    let app = router(reader, Arc::new(FakeVerifier));
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/rounds")
                .header(
                    header::COOKIE,
                    format!("__Host-opendisc_session={}", issued.session),
                )
                .header("x-csrf-token", issued.csrf_token)
                .header(header::CONTENT_TYPE, "application/json")
                .header("idempotency-key", "csrf-join-panic")
                .body(Body::from(
                    r#"{"courseId":"crs_lilla_vik","layoutId":"lay_front_9"}"#,
                ))
                .expect("create request"),
        )
        .await
        .expect("create response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn cookie_write_maps_csrf_after_session_panic_to_500() {
    let file = NamedTempFile::new().expect("temp database file");
    let issuer = Core::open(file.path()).expect("open issuer");
    let issued = issuer
        .login_with_external("workos", "user_workos_scorekeeper")
        .expect("seed session");
    let reader = Core::open_with(
        file.path(),
        Arc::new(AfterSessionPanic {
            calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        Arc::new(OsRandom),
    )
    .expect("open reader");
    let app = router(reader, Arc::new(FakeVerifier));
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/rounds")
                .header(
                    header::COOKIE,
                    format!("__Host-opendisc_session={}", issued.session),
                )
                .header("x-csrf-token", issued.csrf_token)
                .header(header::CONTENT_TYPE, "application/json")
                .header("idempotency-key", "csrf-panic")
                .body(Body::from(
                    r#"{"courseId":"crs_lilla_vik","layoutId":"lay_front_9"}"#,
                ))
                .expect("create request"),
        )
        .await
        .expect("create response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn scoring_maps_core_task_panic_to_500() {
    let file = NamedTempFile::new().expect("temp database file");
    let issuer = Core::open(file.path()).expect("open issuer");
    let issued = issuer
        .login_with_external("workos", "user_workos_scorekeeper")
        .expect("seed session");
    let reader = Core::open_with(file.path(), Arc::new(PanicClock), Arc::new(OsRandom))
        .expect("open reader");
    let app = router(reader, Arc::new(FakeVerifier));
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/courses")
                .header(header::AUTHORIZATION, format!("Bearer {}", issued.session))
                .body(Body::empty())
                .expect("courses request"),
        )
        .await
        .expect("courses response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn scoring_maps_database_failure_to_500() {
    let file = NamedTempFile::new().expect("temp database file");
    let core = Core::open(file.path()).expect("open core");
    let issued = core
        .login_with_external("workos", "user_workos_scorekeeper")
        .expect("seed session");
    {
        let conn = rusqlite::Connection::open(file.path()).expect("second connection");
        conn.execute_batch("DROP TABLE layouts; DROP TABLE courses;")
            .expect("drop courses");
    }
    let app = router(core, Arc::new(FakeVerifier));
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/courses")
                .header(header::AUTHORIZATION, format!("Bearer {}", issued.session))
                .body(Body::empty())
                .expect("courses request"),
        )
        .await
        .expect("courses response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn scoring_maps_handler_task_panic_to_500() {
    let file = NamedTempFile::new().expect("temp database file");
    let issuer = Core::open(file.path()).expect("open issuer");
    let issued = issuer
        .login_with_external("workos", "user_workos_scorekeeper")
        .expect("seed session");
    let reader = Core::open_with(
        file.path(),
        Arc::new(AfterSessionPanic {
            calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        Arc::new(OsRandom),
    )
    .expect("open reader");
    let app = router(reader, Arc::new(FakeVerifier));
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/rounds")
                .header(header::AUTHORIZATION, format!("Bearer {}", issued.session))
                .header(header::CONTENT_TYPE, "application/json")
                .header("idempotency-key", "panic-create")
                .body(Body::from(
                    r#"{"courseId":"crs_lilla_vik","layoutId":"lay_front_9"}"#,
                ))
                .expect("create request"),
        )
        .await
        .expect("create response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn scoring_covers_remaining_http_error_paths() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, _) = login(&app, "member-token").await;

    let created = send(
        &app,
        "POST",
        "/v1/rounds",
        &scorekeeper,
        Some(json!({
            "courseId": "crs_lilla_vik",
            "layoutId": "lay_front_9"
        })),
        &[("idempotency-key", "err-create".to_owned())],
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_body = json_body(created).await;
    let round_id = created_body
        .get("roundId")
        .and_then(Value::as_str)
        .expect("roundId")
        .to_owned();

    let no_group_key = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/group"),
        &scorekeeper,
        Some(json!({
            "players": [{ "displayName": "Anna", "scored": true, "userId": scorekeeper_user }]
        })),
        &[],
    )
    .await;
    assert_eq!(no_group_key.status(), StatusCode::BAD_REQUEST);

    let empty_group = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/group"),
        &scorekeeper,
        Some(json!({ "players": [] })),
        &[("idempotency-key", "err-empty-group".to_owned())],
    )
    .await;
    assert_eq!(empty_group.status(), StatusCode::BAD_REQUEST);

    let no_join_key = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/join"),
        &member,
        Some(json!({ "joinCode": "AAAAAA" })),
        &[],
    )
    .await;
    assert_eq!(no_join_key.status(), StatusCode::BAD_REQUEST);

    let empty_join = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/join"),
        &member,
        Some(json!({ "joinCode": "" })),
        &[("idempotency-key", "err-empty-join".to_owned())],
    )
    .await;
    assert_eq!(empty_join.status(), StatusCode::BAD_REQUEST);

    let walkers = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/group"),
        &scorekeeper,
        Some(json!({
            "players": [{ "displayName": "Walker", "scored": false, "userId": scorekeeper_user }]
        })),
        &[("idempotency-key", "err-walkers".to_owned())],
    )
    .await;
    assert_eq!(walkers.status(), StatusCode::OK);

    let setup = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/setup"),
        &scorekeeper,
        Some(json!({ "rulesAgreement": "pdga" })),
        &[("idempotency-key", "err-setup".to_owned())],
    )
    .await;
    assert_eq!(setup.status(), StatusCode::OK);

    let no_scored = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/start"),
        &scorekeeper,
        None,
        &[("idempotency-key", "err-no-scored".to_owned())],
    )
    .await;
    assert_eq!(no_scored.status(), StatusCode::CONFLICT);

    let grouped = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/group"),
        &scorekeeper,
        Some(json!({
            "players": [{ "displayName": "Anna", "scored": true, "userId": scorekeeper_user }]
        })),
        &[("idempotency-key", "err-group".to_owned())],
    )
    .await;
    assert_eq!(grouped.status(), StatusCode::OK);
    let group_body = json_body(grouped).await;
    let anna = group_body
        .get("players")
        .and_then(Value::as_array)
        .and_then(|players| players.first())
        .and_then(|player| player.get("playerId"))
        .and_then(Value::as_str)
        .expect("anna")
        .to_owned();
    let setup_revision = group_body
        .get("revision")
        .and_then(Value::as_i64)
        .expect("revision");

    let save_in_setup = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({ "scores": [{ "playerId": anna, "strokes": 3 }] })),
        &[
            ("idempotency-key", "err-setup-save".to_owned()),
            ("if-match", format!("\"{setup_revision}\"")),
        ],
    )
    .await;
    assert_eq!(save_in_setup.status(), StatusCode::CONFLICT);

    let no_save_key = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/v1/rounds/{round_id}/holes/1/scores"))
                .header(header::AUTHORIZATION, format!("Bearer {scorekeeper}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, format!("\"{setup_revision}\""))
                .body(Body::from(format!(
                    r#"{{"scores":[{{"playerId":"{anna}","strokes":3}}]}}"#
                )))
                .expect("save without key"),
        )
        .await
        .expect("save without key response");
    assert_eq!(no_save_key.status(), StatusCode::BAD_REQUEST);

    let bad_key = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/v1/rounds/{round_id}/setup"))
                .header(header::AUTHORIZATION, format!("Bearer {scorekeeper}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    "idempotency-key",
                    HeaderValue::from_bytes(&[0xff]).expect("bytes"),
                )
                .body(Body::from(r#"{"rulesAgreement":"pdga"}"#))
                .expect("non utf8 key"),
        )
        .await
        .expect("non utf8 key response");
    assert_eq!(bad_key.status(), StatusCode::BAD_REQUEST);

    let bad_match = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/v1/rounds/{round_id}/holes/1/scores"))
                .header(header::AUTHORIZATION, format!("Bearer {scorekeeper}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("idempotency-key", "err-bad-match")
                .header(
                    header::IF_MATCH,
                    HeaderValue::from_bytes(&[0xff]).expect("bytes"),
                )
                .body(Body::from(format!(
                    r#"{{"scores":[{{"playerId":"{anna}","strokes":3}}]}}"#
                )))
                .expect("non utf8 match"),
        )
        .await
        .expect("non utf8 match response");
    assert_eq!(bad_match.status(), StatusCode::BAD_REQUEST);

    let unparsable_match = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({ "scores": [{ "playerId": anna, "strokes": 3 }] })),
        &[
            ("idempotency-key", "err-unparsable-match".to_owned()),
            ("if-match", "nope".to_owned()),
        ],
    )
    .await;
    assert_eq!(unparsable_match.status(), StatusCode::BAD_REQUEST);

    let started = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/start"),
        &scorekeeper,
        None,
        &[("idempotency-key", "err-start".to_owned())],
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);

    let cached_bad = app
        .oneshot(
            Request::builder()
                .uri(format!("/v1/rounds/{round_id}/card"))
                .header(header::AUTHORIZATION, format!("Bearer {scorekeeper}"))
                .header(
                    header::IF_NONE_MATCH,
                    HeaderValue::from_bytes(&[0xff]).expect("bytes"),
                )
                .body(Body::empty())
                .expect("non utf8 none match"),
        )
        .await
        .expect("non utf8 none match response");
    assert_eq!(cached_bad.status(), StatusCode::OK);
}

#[tokio::test]
async fn events_stream_idles_then_stops_when_the_reader_leaves() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let round =
        start_default_round(&app, &scorekeeper, &scorekeeper_user, &member, &member_user).await;

    let events = send(
        &app,
        "GET",
        &format!("/v1/rounds/{}/events", round.round_id),
        &member,
        None,
        &[],
    )
    .await;
    assert_eq!(events.status(), StatusCode::OK);
    let mut body = events.into_body();
    let first = tokio::time::timeout(Duration::from_secs(2), body.frame())
        .await
        .expect("first sse frame")
        .expect("sse frame")
        .expect("sse data");
    assert!(first.data_ref().is_some());
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(body);
    tokio::time::sleep(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn events_stream_stops_when_the_channel_closes_during_send() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let round =
        start_default_round(&app, &scorekeeper, &scorekeeper_user, &member, &member_user).await;

    let events = send(
        &app,
        "GET",
        &format!("/v1/rounds/{}/events", round.round_id),
        &member,
        None,
        &[],
    )
    .await;
    assert_eq!(events.status(), StatusCode::OK);

    let mut revision = round.revision;
    for hole in 1..=9 {
        let saved = send(
            &app,
            "PUT",
            &format!("/v1/rounds/{}/holes/{hole}/scores", round.round_id),
            &scorekeeper,
            Some(json!({
                "scores": [
                    { "playerId": round.scorekeeper_player_id, "strokes": 3 },
                    { "playerId": round.member_player_id, "strokes": 4 }
                ]
            })),
            &[
                ("idempotency-key", format!("fill-{hole}")),
                ("if-match", format!("\"{revision}\"")),
            ],
        )
        .await;
        assert_eq!(saved.status(), StatusCode::OK);
        revision = json_body(saved)
            .await
            .get("revision")
            .and_then(Value::as_i64)
            .expect("revision");
    }
    drop(events);
    tokio::time::sleep(Duration::from_millis(500)).await;
}

fn cookie_pair(response: &axum::http::Response<Body>, name: &str) -> String {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with(&format!("{name}=")))
        .and_then(|value| value.split(';').next())
        .expect("cookie")
        .to_owned()
}

async fn login_with_cookies(app: &axum::Router, access_token: &str) -> (String, String, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"access_token":"{access_token}"}}"#
                )))
                .expect("login request"),
        )
        .await
        .expect("login response");
    assert_eq!(response.status(), StatusCode::OK);
    let session_cookie = cookie_pair(&response, "__Host-opendisc_session");
    let csrf_cookie = cookie_pair(&response, "__Host-opendisc_csrf");
    let set_cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("Secure"));
    assert!(set_cookie.contains("SameSite=Strict"));
    let body = json_body(response).await;
    let csrf = body
        .get("csrf_token")
        .and_then(Value::as_str)
        .expect("csrf_token")
        .to_owned();
    assert!(csrf_cookie.ends_with(&csrf));
    (
        body.get("session")
            .and_then(Value::as_str)
            .expect("session")
            .to_owned(),
        session_cookie,
        csrf,
    )
}

async fn send_cookie(
    app: &axum::Router,
    method: &str,
    uri: &str,
    session_cookie: &str,
    csrf: Option<&str>,
    body: Option<Value>,
    extra_headers: &[(&str, String)],
) -> axum::http::Response<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, session_cookie);
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(csrf) = csrf {
        builder = builder.header("x-csrf-token", csrf);
    }
    for (name, value) in extra_headers {
        builder = builder.header(*name, value);
    }
    let payload = match body {
        Some(value) => Body::from(value.to_string()),
        None => Body::empty(),
    };
    app.clone()
        .oneshot(builder.body(payload).expect("request"))
        .await
        .expect("response")
}

#[tokio::test]
async fn cookie_session_lists_rounds_and_requires_csrf_on_writes() {
    let (_file, app) = test_app();
    let (_session, cookie, csrf) = login_with_cookies(&app, "scorekeeper-token").await;

    let listed = send_cookie(&app, "GET", "/v1/rounds", &cookie, None, None, &[]).await;
    assert_eq!(listed.status(), StatusCode::OK);

    let missing_csrf = send_cookie(
        &app,
        "POST",
        "/v1/rounds",
        &cookie,
        None,
        Some(json!({
            "courseId": "crs_lilla_vik",
            "layoutId": "lay_front_9"
        })),
        &[("idempotency-key", "cookie-no-csrf".to_owned())],
    )
    .await;
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    let wrong_csrf = send_cookie(
        &app,
        "POST",
        "/v1/rounds",
        &cookie,
        Some("wrong-csrf"),
        Some(json!({
            "courseId": "crs_lilla_vik",
            "layoutId": "lay_front_9"
        })),
        &[("idempotency-key", "cookie-wrong-csrf".to_owned())],
    )
    .await;
    assert_eq!(wrong_csrf.status(), StatusCode::FORBIDDEN);

    let created = send_cookie(
        &app,
        "POST",
        "/v1/rounds",
        &cookie,
        Some(&csrf),
        Some(json!({
            "courseId": "crs_lilla_vik",
            "layoutId": "lay_front_9"
        })),
        &[("idempotency-key", "cookie-create".to_owned())],
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);

    let listed = send_cookie(&app, "GET", "/v1/rounds", &cookie, None, None, &[]).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let list_body = json_body(listed).await;
    let rounds = list_body
        .get("rounds")
        .and_then(Value::as_array)
        .expect("rounds");
    assert_eq!(rounds.len(), 1);

    let session = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/session")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .expect("session request"),
        )
        .await
        .expect("session response");
    assert_eq!(session.status(), StatusCode::OK);
    let session_body = json_body(session).await;
    assert_eq!(
        session_body.get("csrf_token").and_then(Value::as_str),
        Some(csrf.as_str())
    );

    let logout_missing = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/logout")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .expect("logout request"),
        )
        .await
        .expect("logout response");
    assert_eq!(logout_missing.status(), StatusCode::FORBIDDEN);

    let logout = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/logout")
                .header(header::COOKIE, &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::empty())
                .expect("logout request"),
        )
        .await
        .expect("logout response");
    assert_eq!(logout.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn scorekeeper_handoff_and_finish_complete_card() {
    let (_file, app) = test_app();
    let (scorekeeper, scorekeeper_user) = login(&app, "scorekeeper-token").await;
    let (member, member_user) = login(&app, "member-token").await;
    let (outsider, _) = login(&app, "outsider-token").await;

    let created = send(
        &app,
        "POST",
        "/v1/rounds",
        &scorekeeper,
        Some(json!({
            "courseId": "crs_lilla_vik",
            "layoutId": "lay_front_9"
        })),
        &[("idempotency-key", "gap-create".to_owned())],
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_body = json_body(created).await;
    let round_id = created_body
        .get("roundId")
        .and_then(Value::as_str)
        .expect("roundId")
        .to_owned();

    let listed = send(&app, "GET", "/v1/rounds", &scorekeeper, None, &[]).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let outsider_list = send(&app, "GET", "/v1/rounds", &outsider, None, &[]).await;
    assert_eq!(outsider_list.status(), StatusCode::OK);
    let outsider_body = json_body(outsider_list).await;
    assert_eq!(
        outsider_body
            .get("rounds")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(0)
    );

    let grouped = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/group"),
        &scorekeeper,
        Some(json!({
            "players": [
                { "displayName": "Anna", "scored": true, "userId": scorekeeper_user },
                { "displayName": "Bo", "scored": true, "userId": member_user }
            ]
        })),
        &[("idempotency-key", "gap-group".to_owned())],
    )
    .await;
    assert_eq!(grouped.status(), StatusCode::OK);
    let group_body = json_body(grouped).await;
    let players = group_body
        .get("players")
        .and_then(Value::as_array)
        .expect("players");
    let anna = players
        .iter()
        .find(|player| player.get("displayName").and_then(Value::as_str) == Some("Anna"))
        .and_then(|player| player.get("playerId"))
        .and_then(Value::as_str)
        .expect("anna")
        .to_owned();
    let bo = players
        .iter()
        .find(|player| player.get("displayName").and_then(Value::as_str) == Some("Bo"))
        .and_then(|player| player.get("playerId"))
        .and_then(Value::as_str)
        .expect("bo")
        .to_owned();

    let assigned = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/scorekeeper"),
        &scorekeeper,
        Some(json!({ "userId": member_user })),
        &[("idempotency-key", "gap-assign".to_owned())],
    )
    .await;
    assert_eq!(assigned.status(), StatusCode::OK);

    let setup = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/setup"),
        &scorekeeper,
        Some(json!({ "rulesAgreement": "pdga" })),
        &[("idempotency-key", "gap-setup".to_owned())],
    )
    .await;
    assert_eq!(setup.status(), StatusCode::OK);

    let started = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/start"),
        &scorekeeper,
        None,
        &[("idempotency-key", "gap-start".to_owned())],
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    let mut revision = json_body(started)
        .await
        .get("revision")
        .and_then(Value::as_i64)
        .expect("revision");

    let old_writer = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/holes/1/scores"),
        &scorekeeper,
        Some(json!({
            "scores": [
                { "playerId": anna, "strokes": 3 },
                { "playerId": bo, "strokes": 4 }
            ]
        })),
        &[
            ("idempotency-key", "gap-old-writer".to_owned()),
            ("if-match", format!("\"{revision}\"")),
        ],
    )
    .await;
    assert_eq!(old_writer.status(), StatusCode::FORBIDDEN);

    let handed = send(
        &app,
        "PUT",
        &format!("/v1/rounds/{round_id}/scorekeeper"),
        &member,
        Some(json!({ "userId": scorekeeper_user })),
        &[("idempotency-key", "gap-hand".to_owned())],
    )
    .await;
    assert_eq!(handed.status(), StatusCode::OK);
    revision = json_body(handed)
        .await
        .get("revision")
        .and_then(Value::as_i64)
        .expect("revision");

    let incomplete = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/finish"),
        &scorekeeper,
        None,
        &[("idempotency-key", "gap-finish-early".to_owned())],
    )
    .await;
    assert_eq!(incomplete.status(), StatusCode::CONFLICT);

    for hole in 1..=9 {
        let saved = send(
            &app,
            "PUT",
            &format!("/v1/rounds/{round_id}/holes/{hole}/scores"),
            &scorekeeper,
            Some(json!({
                "scores": [
                    { "playerId": anna, "strokes": 3 },
                    { "playerId": bo, "strokes": 4 }
                ]
            })),
            &[
                ("idempotency-key", format!("gap-hole-{hole}")),
                ("if-match", format!("\"{revision}\"")),
            ],
        )
        .await;
        assert_eq!(saved.status(), StatusCode::OK);
        revision = json_body(saved)
            .await
            .get("revision")
            .and_then(Value::as_i64)
            .expect("revision");
    }

    let finished = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/finish"),
        &scorekeeper,
        None,
        &[("idempotency-key", "gap-finish".to_owned())],
    )
    .await;
    assert_eq!(finished.status(), StatusCode::OK);
    let card = json_body(finished).await;
    assert_eq!(card.get("status").and_then(Value::as_str), Some("finished"));

    let listed = send(&app, "GET", "/v1/rounds", &scorekeeper, None, &[]).await;
    let list_body = json_body(listed).await;
    assert_eq!(
        list_body
            .get("rounds")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(0)
    );

    let missing_key = send(
        &app,
        "POST",
        &format!("/v1/rounds/{round_id}/finish"),
        &scorekeeper,
        None,
        &[],
    )
    .await;
    assert_eq!(missing_key.status(), StatusCode::BAD_REQUEST);

    let bad_csrf = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/rounds")
                .header(header::COOKIE, "__Host-opendisc_session=missing")
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    "x-csrf-token",
                    HeaderValue::from_bytes(&[0xff]).expect("bytes"),
                )
                .header("idempotency-key", "bad-csrf")
                .body(Body::from(
                    r#"{"courseId":"crs_lilla_vik","layoutId":"lay_front_9"}"#,
                ))
                .expect("bad csrf"),
        )
        .await
        .expect("bad csrf response");
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);
}
