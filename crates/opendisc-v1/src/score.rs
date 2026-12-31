//! `/v1` live-score handlers. Domain rules stay in [`opendisc_core::Core`].

use std::convert::Infallible;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use opendisc_core::{
    Card, CardRevisionNotice, CreateRound, GroupPlayer, SaveHoleScores, ScoreError, SetRoundSetup,
    SetScorekeeper, WriteMeta, request_hash,
};
use serde::Deserialize;
use serde_json::Value;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

use crate::problem::Problem;
use crate::{
    AppState, map_json_rejection, presented_session, require_csrf, require_json, spawn_session,
};

const EVENT_WAIT: Duration = Duration::from_millis(400);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateRoundBody {
    course_id: String,
    layout_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GroupBody {
    players: Vec<GroupPlayer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JoinBody {
    join_code: String,
    player_id: Option<String>,
}

pub(crate) async fn list_courses(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Problem> {
    let user = session_user(&state, &headers, false).await?;
    let core = state.core.clone();
    let courses = spawn_score(move || core.list_courses(&user.user_id)).await?;
    Ok(Json(serde_json::json!({ "courses": courses })))
}

pub(crate) async fn get_course(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(course_id): Path<String>,
) -> Result<impl IntoResponse, Problem> {
    let user = session_user(&state, &headers, false).await?;
    let core = state.core.clone();
    let course = spawn_score(move || core.get_course(&user.user_id, &course_id)).await?;
    Ok(Json(course))
}

pub(crate) async fn list_rounds(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Problem> {
    let user = session_user(&state, &headers, false).await?;
    let core = state.core.clone();
    let rounds = spawn_score(move || core.list_readable_rounds(&user.user_id)).await?;
    Ok(Json(serde_json::json!({ "rounds": rounds })))
}

pub(crate) async fn create_round(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CreateRoundBody>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, Problem> {
    require_json(&headers)?;
    let Json(payload) = body.map_err(map_json_rejection)?;
    let user = session_user(&state, &headers, true).await?;
    let encoded = json_bytes(serde_json::json!({
        "courseId": &payload.course_id,
        "layoutId": &payload.layout_id,
    }));
    let meta = write_meta(&headers, "POST /v1/rounds", &encoded, None)?;
    let input = CreateRound {
        course_id: payload.course_id,
        layout_id: payload.layout_id,
    };
    let core = state.core.clone();
    let user_id = user.user_id;
    let round = spawn_score(move || core.create_round(&user_id, &input, &meta)).await?;
    Ok((StatusCode::CREATED, Json(round)))
}

pub(crate) async fn get_round(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
) -> Result<impl IntoResponse, Problem> {
    let user = session_user(&state, &headers, false).await?;
    let core = state.core.clone();
    let round = spawn_score(move || core.get_round(&user.user_id, &round_id)).await?;
    Ok(Json(round))
}

pub(crate) async fn set_setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
    body: Result<Json<SetRoundSetup>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, Problem> {
    require_json(&headers)?;
    let Json(payload) = body.map_err(map_json_rejection)?;
    let user = session_user(&state, &headers, true).await?;
    let route = format!("PUT /v1/rounds/{round_id}/setup");
    let encoded = json_bytes(serde_json::json!(payload));
    let meta = write_meta(&headers, &route, &encoded, None)?;
    let core = state.core.clone();
    let user_id = user.user_id;
    let round =
        spawn_score(move || core.set_round_setup(&user_id, &round_id, &payload, &meta)).await?;
    Ok(Json(round))
}

pub(crate) async fn replace_group(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
    body: Result<Json<GroupBody>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, Problem> {
    require_json(&headers)?;
    let Json(payload) = body.map_err(map_json_rejection)?;
    let user = session_user(&state, &headers, true).await?;
    let route = format!("PUT /v1/rounds/{round_id}/group");
    let encoded = json_bytes(serde_json::json!(payload.players));
    let meta = write_meta(&headers, &route, &encoded, None)?;
    let core = state.core.clone();
    let user_id = user.user_id;
    let round =
        spawn_score(move || core.replace_group(&user_id, &round_id, &payload.players, &meta))
            .await?;
    Ok(Json(round))
}

pub(crate) async fn join_round(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
    body: Result<Json<JoinBody>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, Problem> {
    require_json(&headers)?;
    let Json(payload) = body.map_err(map_json_rejection)?;
    let user = session_user(&state, &headers, true).await?;
    let route = format!("POST /v1/rounds/{round_id}/join");
    let encoded = json_bytes(serde_json::json!({
        "joinCode": &payload.join_code,
        "playerId": &payload.player_id,
    }));
    let meta = write_meta(&headers, &route, &encoded, None)?;
    let core = state.core.clone();
    let user_id = user.user_id;
    let join_code = payload.join_code;
    let player_id = payload.player_id;
    let round = spawn_score(move || {
        core.join_round(&user_id, &round_id, &join_code, player_id.as_deref(), &meta)
    })
    .await?;
    Ok(Json(round))
}

pub(crate) async fn set_scorekeeper(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
    body: Result<Json<SetScorekeeper>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, Problem> {
    require_json(&headers)?;
    let Json(payload) = body.map_err(map_json_rejection)?;
    let user = session_user(&state, &headers, true).await?;
    let route = format!("PUT /v1/rounds/{round_id}/scorekeeper");
    let encoded = json_bytes(serde_json::json!(payload));
    let meta = write_meta(&headers, &route, &encoded, None)?;
    let core = state.core.clone();
    let user_id = user.user_id;
    let round =
        spawn_score(move || core.set_scorekeeper(&user_id, &round_id, &payload, &meta)).await?;
    Ok(Json(round))
}

pub(crate) async fn start_round(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
) -> Result<impl IntoResponse, Problem> {
    let user = session_user(&state, &headers, true).await?;
    let route = format!("POST /v1/rounds/{round_id}/start");
    let meta = write_meta(&headers, &route, b"", None)?;
    let core = state.core.clone();
    let user_id = user.user_id;
    let round = spawn_score(move || core.start_round(&user_id, &round_id, &meta)).await?;
    Ok(Json(round))
}

pub(crate) async fn finish_round(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
) -> Result<Response, Problem> {
    let user = session_user(&state, &headers, true).await?;
    let route = format!("POST /v1/rounds/{round_id}/finish");
    let meta = write_meta(&headers, &route, b"", None)?;
    let core = state.core.clone();
    let user_id = user.user_id;
    let card = spawn_score(move || core.finish_round(&user_id, &round_id, &meta)).await?;
    card_response(card, None)
}

pub(crate) async fn save_hole_scores(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((round_id, hole_number)): Path<(String, i64)>,
    body: Result<Json<SaveHoleScores>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, Problem> {
    require_json(&headers)?;
    let Json(payload) = body.map_err(map_json_rejection)?;
    let user = session_user(&state, &headers, true).await?;
    let if_match = parse_if_match(&headers)?;
    let route = format!("PUT /v1/rounds/{round_id}/holes/{hole_number}/scores");
    let encoded = json_bytes(serde_json::json!(payload));
    let meta = write_meta(&headers, &route, &encoded, Some(if_match))?;
    let core = state.core.clone();
    let user_id = user.user_id;
    let card = spawn_score(move || {
        core.save_hole_scores(&user_id, &round_id, hole_number, &payload, &meta)
    })
    .await?;
    card_response(card, None)
}

pub(crate) async fn get_card(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
) -> Result<Response, Problem> {
    let user = session_user(&state, &headers, false).await?;
    let core = state.core.clone();
    let card = spawn_score(move || core.get_card(&user.user_id, &round_id)).await?;
    card_response(card, if_none_match(&headers))
}

pub(crate) async fn get_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(round_id): Path<String>,
) -> Result<Response, Problem> {
    let user = session_user(&state, &headers, false).await?;
    let core = state.core.clone();
    let user_id = user.user_id.clone();
    let notice_round = round_id.clone();
    let first = spawn_score(move || core.card_revision_notice(&user_id, &notice_round)).await?;
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let _ = tx.try_send(first.clone());
    let stream_core = state.core.clone();
    tokio::task::spawn_blocking(move || {
        let mut seen = first.revision;
        while let Ok(notice) =
            stream_core.wait_for_card_revision(&user.user_id, &round_id, seen, EVENT_WAIT)
        {
            if tx.is_closed() {
                break;
            }
            if notice.revision > seen {
                seen = notice.revision;
                if tx.blocking_send(notice).is_err() {
                    break;
                }
            }
        }
    });
    let stream = ReceiverStream::new(rx).map(|notice| {
        let data = serialize_notice(&notice);
        Ok::<_, Infallible>(Event::default().data(data))
    });
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response())
}

fn card_response(card: Card, cached: Option<i64>) -> Result<Response, Problem> {
    if cached == Some(card.revision) {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        response
            .headers_mut()
            .insert(header::ETAG, quoted_revision_etag(card.revision));
        return Ok(response);
    }
    let revision = card.revision;
    let mut response = Json(card).into_response();
    response
        .headers_mut()
        .insert(header::ETAG, quoted_revision_etag(revision));
    Ok(response)
}

fn quoted_revision_etag(revision: i64) -> HeaderValue {
    let digits = HeaderValue::from(revision);
    let mut quoted = Vec::with_capacity(digits.as_bytes().len().saturating_add(2));
    quoted.push(b'"');
    quoted.extend_from_slice(digits.as_bytes());
    quoted.push(b'"');
    HeaderValue::from_bytes(&quoted).expect("quoted card revision is a valid ETag")
}

fn serialize_notice(notice: &CardRevisionNotice) -> String {
    serde_json::json!({
        "type": notice.event_type,
        "roundId": notice.round_id,
        "revision": notice.revision,
    })
    .to_string()
}

async fn session_user(
    state: &AppState,
    headers: &HeaderMap,
    write: bool,
) -> Result<opendisc_core::SessionUser, Problem> {
    let presented = presented_session(headers)?;
    if write && presented.cookie {
        require_csrf(state, headers, &presented.token).await?;
    }
    spawn_session(state.core.clone(), presented.token).await
}

fn write_meta(
    headers: &HeaderMap,
    route: &str,
    body: &[u8],
    if_match: Option<i64>,
) -> Result<WriteMeta, Problem> {
    let Some(value) = headers.get("idempotency-key") else {
        return Err(Problem::bad_request("Idempotency-Key is required"));
    };
    let Ok(key) = value.to_str() else {
        return Err(Problem::bad_request("Idempotency-Key is required"));
    };
    if key.is_empty() {
        return Err(Problem::bad_request("Idempotency-Key is required"));
    }
    Ok(WriteMeta {
        idempotency_key: key.to_owned(),
        route: route.to_owned(),
        request_hash: request_hash(body),
        if_match,
    })
}

fn parse_if_match(headers: &HeaderMap) -> Result<i64, Problem> {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return Err(Problem::bad_request("If-Match is required"));
    };
    let Ok(raw) = value.to_str() else {
        return Err(Problem::bad_request("If-Match is required"));
    };
    parse_revision_token(raw).ok_or_else(|| Problem::bad_request("If-Match is required"))
}

fn if_none_match(headers: &HeaderMap) -> Option<i64> {
    let value = headers.get(header::IF_NONE_MATCH)?;
    let raw = value.to_str().ok()?;
    parse_revision_token(raw)
}

fn parse_revision_token(raw: &str) -> Option<i64> {
    let trimmed = raw.trim().trim_matches('"');
    trimmed.parse().ok()
}

fn json_bytes(value: Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

pub(crate) fn map_score_error(err: ScoreError) -> Problem {
    match err {
        ScoreError::NotFound => Problem::not_found(
            "https://opendisc.example/problems/round-not-readable",
            "Not Found",
            "The requested resource was not found",
        ),
        ScoreError::Forbidden => Problem::forbidden(
            "https://opendisc.example/problems/not-scorekeeper",
            "Forbidden",
            "Only the current scorekeeper may write this card",
        ),
        ScoreError::RoundNotSetup => Problem::conflict(
            "https://opendisc.example/problems/round-not-setup",
            "Conflict",
            "The round is not in setup",
        ),
        ScoreError::RoundNotInProgress => Problem::conflict(
            "https://opendisc.example/problems/round-not-in-progress",
            "Conflict",
            "The round is not in progress",
        ),
        ScoreError::RulesUnanswered => Problem::conflict(
            "https://opendisc.example/problems/rules-unanswered",
            "Conflict",
            "The group has not answered which rules they are playing",
        ),
        ScoreError::NoScoredPlayers => Problem::conflict(
            "https://opendisc.example/problems/no-scored-players",
            "Conflict",
            "The round has no scored players",
        ),
        ScoreError::InvalidHole => Problem::bad_request("Hole number is not on this routing"),
        ScoreError::IncompleteHoleScores => {
            Problem::bad_request("The hole save must include every scored player once")
        }
        ScoreError::InvalidHoleScore => {
            Problem::bad_request("Each hole score must be a whole number of at least 1")
        }
        ScoreError::CardRevisionMismatch { revision, card } => {
            Problem::revision_mismatch(revision, *card)
        }
        ScoreError::IdempotencyKeyReuse => Problem::conflict(
            "https://opendisc.example/problems/idempotency-key-reuse",
            "Conflict",
            "This Idempotency-Key was already used with a different request",
        ),
        ScoreError::InvalidRequest => Problem::bad_request("The request could not be accepted"),
        ScoreError::IncompleteCard => Problem::conflict(
            "https://opendisc.example/problems/incomplete-card",
            "Conflict",
            "Every hole needs a score for every scored player before the round can finish",
        ),
        ScoreError::Database(_) | ScoreError::Codec | ScoreError::Random => Problem::internal(),
    }
}

async fn spawn_score<T, F>(work: F) -> Result<T, Problem>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ScoreError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(map_score_error(err)),
        Err(_) => Err(Problem::internal()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_revision_etag_wraps_the_revision() {
        assert_eq!(quoted_revision_etag(4), "\"4\"");
    }

    #[test]
    fn json_bytes_encodes_value() {
        assert_eq!(json_bytes(serde_json::json!({"a": 1})), br#"{"a":1}"#);
    }

    #[test]
    fn serialize_notice_emits_card_revision_json() {
        let notice = CardRevisionNotice {
            event_type: "card_revision".to_owned(),
            round_id: "rnd_1".to_owned(),
            revision: 2,
        };
        assert_eq!(
            serialize_notice(&notice),
            r#"{"revision":2,"roundId":"rnd_1","type":"card_revision"}"#
        );
    }
}
