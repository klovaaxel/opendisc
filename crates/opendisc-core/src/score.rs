//! Live-score domain: prerecorded courses, rounds, hole scores, and cards.

use std::fmt;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::auth::{Core, Random};
use crate::db::{Database, Error as DbError};

const ID_BYTES: usize = 16;
const JOIN_CODE_LEN: usize = 6;
const JOIN_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// In-process notice that a card revision moved.
#[derive(Debug)]
pub(crate) struct EventBus {
    generation: Mutex<u64>,
    changed: Condvar,
}

impl EventBus {
    pub(crate) fn new() -> Self {
        Self {
            generation: Mutex::new(0),
            changed: Condvar::new(),
        }
    }

    fn notify(&self) {
        let mut generation = self
            .generation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *generation = generation.saturating_add(1);
        self.changed.notify_all();
    }

    fn wait(&self, timeout: Duration) {
        let generation = self
            .generation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seen = *generation;
        let deadline = Instant::now() + timeout;
        let mut generation = generation;
        while *generation == seen {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            let waited = self
                .changed
                .wait_timeout(generation, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            generation = waited.0;
            if waited.1.timed_out() {
                break;
            }
        }
    }
}

/// Failures while reading or writing live-score state.
#[derive(Debug)]
pub enum ScoreError {
    /// SQLite rejected a read or write.
    Database(DbError),
    /// JSON for an idempotent replay could not be stored or loaded.
    Codec,
    /// The CSPRNG failed.
    Random,
    /// The course, round, or card is missing or not visible to this user.
    NotFound,
    /// The caller is signed in and can see the round, but may not write.
    Forbidden,
    /// The round is not in `setup`.
    RoundNotSetup,
    /// The round is not `in_progress`.
    RoundNotInProgress,
    /// Start was requested before the group answered the rules question.
    RulesUnanswered,
    /// Start was requested with no scored player.
    NoScoredPlayers,
    /// The hole number is not on this round's routing.
    InvalidHole,
    /// The hole save omitted a scored player, repeated a player, or named a walker.
    IncompleteHoleScores,
    /// A hole score was missing or less than 1.
    InvalidHoleScore,
    /// `If-Match` did not equal the stored card revision.
    CardRevisionMismatch {
        /// Current card revision.
        revision: i64,
        /// Latest committed card.
        card: Box<Card>,
    },
    /// The idempotency key was reused with a different route or body.
    IdempotencyKeyReuse,
    /// A setup, group, or create payload was rejected.
    InvalidRequest,
    /// Finish was requested before every hole had a score for every scored player.
    IncompleteCard,
}

impl fmt::Display for ScoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(err) => write!(f, "{err}"),
            Self::Codec => write!(f, "score json failed"),
            Self::Random => write!(f, "csprng failed"),
            Self::NotFound => write!(f, "not found"),
            Self::Forbidden => write!(f, "forbidden"),
            Self::RoundNotSetup => write!(f, "round is not in setup"),
            Self::RoundNotInProgress => write!(f, "round is not in progress"),
            Self::RulesUnanswered => write!(f, "rules unanswered"),
            Self::NoScoredPlayers => write!(f, "no scored players"),
            Self::InvalidHole => write!(f, "invalid hole"),
            Self::IncompleteHoleScores => write!(f, "incomplete hole scores"),
            Self::InvalidHoleScore => write!(f, "invalid hole score"),
            Self::CardRevisionMismatch { revision, .. } => {
                write!(f, "card revision mismatch at {revision}")
            }
            Self::IdempotencyKeyReuse => write!(f, "idempotency key reuse"),
            Self::InvalidRequest => write!(f, "invalid request"),
            Self::IncompleteCard => write!(f, "incomplete card"),
        }
    }
}

impl std::error::Error for ScoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(err) => Some(err),
            Self::Codec
            | Self::Random
            | Self::NotFound
            | Self::Forbidden
            | Self::RoundNotSetup
            | Self::RoundNotInProgress
            | Self::RulesUnanswered
            | Self::NoScoredPlayers
            | Self::InvalidHole
            | Self::IncompleteHoleScores
            | Self::InvalidHoleScore
            | Self::CardRevisionMismatch { .. }
            | Self::IdempotencyKeyReuse
            | Self::InvalidRequest
            | Self::IncompleteCard => None,
        }
    }
}

impl From<DbError> for ScoreError {
    fn from(err: DbError) -> Self {
        Self::Database(err)
    }
}

impl From<rusqlite::Error> for ScoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Database(DbError::from(err))
    }
}

/// Round status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundStatus {
    /// Group, rules, and course can still change.
    Setup,
    /// Hole scores may be saved.
    InProgress,
    /// The group confirmed the card.
    Finished,
}

impl RoundStatus {
    fn parse(value: &str) -> Result<Self, ScoreError> {
        match value {
            "setup" => Ok(Self::Setup),
            "in_progress" => Ok(Self::InProgress),
            "finished" => Ok(Self::Finished),
            _ => Err(ScoreError::InvalidRequest),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::InProgress => "in_progress",
            Self::Finished => "finished",
        }
    }
}

/// Who may write scores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScorekeepingMode {
    /// One scorekeeper writes the shared card.
    OneScorekeeper,
}

impl ScorekeepingMode {
    fn parse(value: &str) -> Result<Self, ScoreError> {
        match value {
            "one_scorekeeper" => Ok(Self::OneScorekeeper),
            _ => Err(ScoreError::InvalidRequest),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::OneScorekeeper => "one_scorekeeper",
        }
    }
}

/// When scores are registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoringMode {
    /// Register each player when the hole is done.
    HoleDone,
    /// Record throws as they happen. Throw writes are later work.
    TapByTap,
}

impl ScoringMode {
    fn parse(value: &str) -> Result<Self, ScoreError> {
        match value {
            "hole_done" => Ok(Self::HoleDone),
            "tap_by_tap" => Ok(Self::TapByTap),
            _ => Err(ScoreError::InvalidRequest),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::HoleDone => "hole_done",
            Self::TapByTap => "tap_by_tap",
        }
    }
}

/// The group's answer to which rules they are playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RulesAgreement {
    /// Official PDGA rules.
    Pdga,
    /// The group's own rules.
    GroupRules,
}

impl RulesAgreement {
    fn parse(value: &str) -> Result<Self, ScoreError> {
        match value {
            "pdga" => Ok(Self::Pdga),
            "group_rules" => Ok(Self::GroupRules),
            _ => Err(ScoreError::InvalidRequest),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Pdga => "pdga",
            Self::GroupRules => "group_rules",
        }
    }
}

/// Posted routing on a prerecorded course.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    /// Layout id.
    pub layout_id: String,
    /// Posted name, such as Full 18.
    pub name: String,
    /// Hole count on this routing.
    pub hole_count: i64,
}

/// Prerecorded course and its layouts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Course {
    /// Course id.
    pub course_id: String,
    /// Course name.
    pub name: String,
    /// Posted layouts.
    pub layouts: Vec<Layout>,
}

/// One layout on a course, returned with the parent course id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CourseLayout {
    /// Course id.
    pub course_id: String,
    /// Layout.
    pub layout: Layout,
}

/// Create-round payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRound {
    /// Prerecorded course id.
    pub course_id: String,
    /// Layout id on that course.
    pub layout_id: String,
}

/// Setup fields that may change while the round is in `setup`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRoundSetup {
    /// Replacement course id.
    pub course_id: Option<String>,
    /// Replacement layout id.
    pub layout_id: Option<String>,
    /// Rules answer.
    pub rules_agreement: Option<RulesAgreement>,
    /// Scorekeeping mode.
    pub scorekeeping_mode: Option<ScorekeepingMode>,
    /// Scoring mode.
    pub scoring_mode: Option<ScoringMode>,
    /// Two-meter rule. Off unless the group turns it on.
    pub two_meter_rule: Option<bool>,
}

/// One group member in a replace-group write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupPlayer {
    /// Display name on the card.
    pub display_name: String,
    /// Whether this member is scored.
    pub scored: bool,
    /// Linked OpenDisc user, when known.
    pub user_id: Option<String>,
}

/// One scored player's hole result. Penalties are already in `strokes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoleScore {
    /// Group player id.
    pub player_id: String,
    /// Whole-number score, at least 1.
    pub strokes: i64,
}

/// Whole-hole save payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveHoleScores {
    /// One score for every scored player.
    pub scores: Vec<HoleScore>,
}

/// Assign or hand off the round scorekeeper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScorekeeper {
    /// OpenDisc user who should keep score. Must be a linked group member.
    pub user_id: String,
}

/// Idempotency and concurrency metadata for a scoring write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteMeta {
    /// Client-generated key for this intent.
    pub idempotency_key: String,
    /// Route identity stored with the key.
    pub route: String,
    /// Hash of the request body.
    pub request_hash: String,
    /// Expected card revision, when the write requires `If-Match`.
    pub if_match: Option<i64>,
}

/// Group member as stored on a round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundPlayer {
    /// Player id.
    pub player_id: String,
    /// Display name.
    pub display_name: String,
    /// Whether this member is scored.
    pub scored: bool,
    /// Linked OpenDisc user, if any.
    pub user_id: Option<String>,
}

/// Round metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Round {
    /// Round id.
    pub round_id: String,
    /// Status.
    pub status: RoundStatus,
    /// Card revision.
    pub revision: i64,
    /// Course id.
    pub course_id: String,
    /// Layout id.
    pub layout_id: String,
    /// Hole count.
    pub hole_count: i64,
    /// Scorekeeping mode.
    pub scorekeeping_mode: ScorekeepingMode,
    /// Scoring mode.
    pub scoring_mode: ScoringMode,
    /// Rules answer, if the group has answered.
    pub rules_agreement: Option<RulesAgreement>,
    /// Two-meter rule.
    pub two_meter_rule: bool,
    /// Current scorekeeper.
    pub scorekeeper_user_id: String,
    /// Creator.
    pub creator_user_id: String,
    /// Join code, present for the creator and scorekeeper.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub join_code: Option<String>,
    /// Group members.
    pub players: Vec<RoundPlayer>,
    /// Last update, Unix seconds.
    pub updated_at: i64,
}

/// One player's score on a hole, or `None` when unsaved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerScore {
    /// Player id.
    pub player_id: String,
    /// Saved strokes, or `None` when the hole is unsaved for this player.
    pub strokes: Option<i64>,
}

/// One hole on the card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardHole {
    /// 1-based hole number.
    pub hole_number: i64,
    /// Scores for scored players.
    pub scores: Vec<PlayerScore>,
}

/// Scored player on the card, with running total.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardPlayer {
    /// Player id.
    pub player_id: String,
    /// Display name.
    pub display_name: String,
    /// Sum of saved hole scores.
    pub total: i64,
}

/// Shared scorecard. This is the live-score source of truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    /// Round id.
    pub round_id: String,
    /// Status.
    pub status: RoundStatus,
    /// Card revision.
    pub revision: i64,
    /// Course id.
    pub course_id: String,
    /// Layout id.
    pub layout_id: String,
    /// Scorekeeping mode.
    pub scorekeeping_mode: ScorekeepingMode,
    /// Scoring mode.
    pub scoring_mode: ScoringMode,
    /// Rules answer, if any.
    pub rules_agreement: Option<RulesAgreement>,
    /// Two-meter rule.
    pub two_meter_rule: bool,
    /// Current scorekeeper.
    pub scorekeeper_user_id: String,
    /// Hole count.
    pub hole_count: i64,
    /// Highest hole with a complete save, or `None`.
    pub last_saved_hole: Option<i64>,
    /// Last update, Unix seconds.
    pub updated_at: i64,
    /// Scored players and totals.
    pub players: Vec<CardPlayer>,
    /// Every hole on the routing.
    pub holes: Vec<CardHole>,
}

/// Live-channel notice. Readers then pull [`Card`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRevisionNotice {
    /// Event type. Always `card_revision`.
    #[serde(rename = "type")]
    pub event_type: String,
    /// Round id.
    pub round_id: String,
    /// Current card revision.
    pub revision: i64,
}

struct RoundRow {
    round_id: String,
    creator_user_id: String,
    scorekeeper_user_id: String,
    course_id: String,
    layout_id: String,
    hole_count: i64,
    status: RoundStatus,
    rules_agreement: Option<RulesAgreement>,
    scorekeeping_mode: ScorekeepingMode,
    scoring_mode: ScoringMode,
    two_meter_rule: bool,
    join_code: String,
    revision: i64,
    updated_at: i64,
}

impl Core {
    /// List prerecorded courses for a signed-in user.
    pub fn list_courses(&self, user_id: &str) -> Result<Vec<Course>, ScoreError> {
        let conn = self.db.lock();
        require_user(&conn, user_id)?;
        let mut stmt = conn.prepare("SELECT id, name FROM courses ORDER BY name, id")?;
        let course_rows = stmt.query_map([], course_name_from_row)?;
        let mut courses = Vec::new();
        for course_row in course_rows {
            let (course_id, name) = course_row?;
            let layouts = load_layouts(&conn, &course_id)?;
            courses.push(Course {
                course_id,
                name,
                layouts,
            });
        }
        Ok(courses)
    }

    /// Read one prerecorded course.
    pub fn get_course(&self, user_id: &str, course_id: &str) -> Result<Course, ScoreError> {
        let conn = self.db.lock();
        require_user(&conn, user_id)?;
        load_course(&conn, course_id)
    }

    /// Create a round in `setup` from a prerecorded course and layout.
    pub fn create_round(
        &self,
        user_id: &str,
        input: &CreateRound,
        meta: &WriteMeta,
    ) -> Result<Round, ScoreError> {
        if input.course_id.is_empty() || input.layout_id.is_empty() {
            return Err(ScoreError::InvalidRequest);
        }
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Round>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let layout = load_layout_for_course(&tx, &input.course_id, &input.layout_id)?;
        let round_id = prefixed_id("rnd", self.random.as_ref())?;
        let player_id = prefixed_id("plr", self.random.as_ref())?;
        let join_code = unique_join_code(&tx, self.random.as_ref())?;
        let insert_round = "INSERT INTO rounds (
                id, creator_user_id, scorekeeper_user_id, course_id, layout_id, hole_count,
                status, rules_agreement, scorekeeping_mode, scoring_mode, two_meter_rule,
                join_code, revision, created_at, updated_at
             ) VALUES (?1, ?2, ?2, ?3, ?4, ?5, 'setup', NULL, 'one_scorekeeper', 'hole_done', 0, ?6, 1, ?7, ?7)";
        match db_exec(
            &tx,
            insert_round,
            params![
                round_id,
                user_id,
                input.course_id,
                input.layout_id,
                layout.hole_count,
                join_code,
                now
            ],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let insert_player = "INSERT INTO round_players (id, round_id, display_name, scored, user_id) VALUES (?1, ?2, 'Player', 1, ?3)";
        db_exec(&tx, insert_player, params![player_id, round_id, user_id])?;
        let round = load_round_for_user(&tx, user_id, &round_id)?;
        store_write(&tx, user_id, meta, &round, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(round)
    }

    /// Read round metadata when the caller may see the round.
    pub fn get_round(&self, user_id: &str, round_id: &str) -> Result<Round, ScoreError> {
        let conn = self.db.lock();
        require_user(&conn, user_id)?;
        load_round_for_user(&conn, user_id, round_id)
    }

    /// List rounds this user can read that are still `setup` or `in_progress`.
    pub fn list_readable_rounds(&self, user_id: &str) -> Result<Vec<Round>, ScoreError> {
        let conn = self.db.lock();
        require_user(&conn, user_id)?;
        let list_sql = "SELECT DISTINCT rounds.id FROM rounds
             LEFT JOIN round_players
               ON round_players.round_id = rounds.id AND round_players.user_id = ?1
             WHERE rounds.status IN ('setup', 'in_progress')
               AND (
                 rounds.creator_user_id = ?1
                 OR rounds.scorekeeper_user_id = ?1
                 OR round_players.user_id IS NOT NULL
               )
             ORDER BY rounds.updated_at DESC, rounds.id";
        let mut stmt = db_prepare(&conn, list_sql)?;
        let rows = stmt.query_map(params![user_id], |row| row.get::<_, String>(0))?;
        let mut round_ids = Vec::new();
        for row in rows {
            round_ids.push(row?);
        }
        let mut rounds = Vec::new();
        for round_id in round_ids {
            rounds.push(load_round_for_user(&conn, user_id, &round_id)?);
        }
        Ok(rounds)
    }

    /// Change setup choices while the round is in `setup`.
    pub fn set_round_setup(
        &self,
        user_id: &str,
        round_id: &str,
        input: &SetRoundSetup,
        meta: &WriteMeta,
    ) -> Result<Round, ScoreError> {
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Round>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let row = load_round_row(&tx, round_id)?;
        require_setup_writer(&tx, user_id, &row)?;
        if row.status != RoundStatus::Setup {
            return Err(ScoreError::RoundNotSetup);
        }
        let mut course_id = row.course_id.clone();
        let mut layout_id = row.layout_id.clone();
        let mut hole_count = row.hole_count;
        if input.course_id.is_some() || input.layout_id.is_some() {
            course_id = input
                .course_id
                .clone()
                .unwrap_or_else(|| row.course_id.clone());
            layout_id = input
                .layout_id
                .clone()
                .unwrap_or_else(|| row.layout_id.clone());
            let layout = load_layout_for_course(&tx, &course_id, &layout_id)?;
            hole_count = layout.hole_count;
        }
        let rules = match input.rules_agreement {
            Some(value) => Some(value),
            None => row.rules_agreement,
        };
        let scorekeeping = input.scorekeeping_mode.unwrap_or(row.scorekeeping_mode);
        let scoring = input.scoring_mode.unwrap_or(row.scoring_mode);
        let two_meter = input.two_meter_rule.unwrap_or(row.two_meter_rule);
        let revision = row.revision.saturating_add(1);
        let update_setup = "UPDATE rounds SET course_id = ?1, layout_id = ?2, hole_count = ?3, rules_agreement = ?4,
                scorekeeping_mode = ?5, scoring_mode = ?6, two_meter_rule = ?7, revision = ?8, updated_at = ?9
             WHERE id = ?10";
        match db_exec(
            &tx,
            update_setup,
            params![
                course_id,
                layout_id,
                hole_count,
                rules.map(RulesAgreement::as_str),
                scorekeeping.as_str(),
                scoring.as_str(),
                i64::from(two_meter),
                revision,
                now,
                round_id
            ],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let round = load_round_for_user(&tx, user_id, round_id)?;
        store_write(&tx, user_id, meta, &round, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(round)
    }

    /// Replace group membership while the round is in `setup`.
    pub fn replace_group(
        &self,
        user_id: &str,
        round_id: &str,
        players: &[GroupPlayer],
        meta: &WriteMeta,
    ) -> Result<Round, ScoreError> {
        if players.is_empty() {
            return Err(ScoreError::InvalidRequest);
        }
        let mut seen_users = Vec::new();
        for player in players {
            if player.display_name.trim().is_empty() {
                return Err(ScoreError::InvalidRequest);
            }
            if let Some(linked) = &player.user_id {
                if linked.is_empty() || seen_users.iter().any(|seen| seen == linked) {
                    return Err(ScoreError::InvalidRequest);
                }
                seen_users.push(linked.clone());
            }
        }
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Round>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let row = load_round_row(&tx, round_id)?;
        require_setup_writer(&tx, user_id, &row)?;
        if row.status != RoundStatus::Setup {
            return Err(ScoreError::RoundNotSetup);
        }
        for linked in &seen_users {
            require_user(&tx, linked)?;
        }
        match db_exec(
            &tx,
            "DELETE FROM hole_scores WHERE round_id = ?1",
            params![round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        match db_exec(
            &tx,
            "DELETE FROM round_players WHERE round_id = ?1",
            params![round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        for player in players {
            let player_id = prefixed_id("plr", self.random.as_ref())?;
            let insert_group = "INSERT INTO round_players (id, round_id, display_name, scored, user_id) VALUES (?1, ?2, ?3, ?4, ?5)";
            match db_exec(
                &tx,
                insert_group,
                params![
                    player_id,
                    round_id,
                    player.display_name.trim(),
                    i64::from(player.scored),
                    player.user_id
                ],
            ) {
                Ok(_) => {}
                Err(err) => return Err(err),
            }
        }
        let revision = row.revision.saturating_add(1);
        match db_exec(
            &tx,
            "UPDATE rounds SET revision = ?1, updated_at = ?2 WHERE id = ?3",
            params![revision, now, round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let round = load_round_for_user(&tx, user_id, round_id)?;
        store_write(&tx, user_id, meta, &round, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(round)
    }

    /// Link the caller to an unlinked group player with the round join code.
    pub fn join_round(
        &self,
        user_id: &str,
        round_id: &str,
        join_code: &str,
        player_id: Option<&str>,
        meta: &WriteMeta,
    ) -> Result<Round, ScoreError> {
        if join_code.is_empty() {
            return Err(ScoreError::InvalidRequest);
        }
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Round>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let row = load_round_row(&tx, round_id)?;
        if row.join_code != join_code {
            return Err(ScoreError::NotFound);
        }
        if linked_player_id(&tx, round_id, user_id)?.is_some() {
            let round = load_round_for_user(&tx, user_id, round_id)?;
            store_write(&tx, user_id, meta, &round, now)?;
            tx.commit()?;
            return Ok(round);
        }
        let target = match player_id {
            Some(id) => id.to_owned(),
            None => first_unlinked_player(&tx, round_id)?.ok_or(ScoreError::InvalidRequest)?,
        };
        let link_player = "UPDATE round_players SET user_id = ?1
             WHERE id = ?2 AND round_id = ?3 AND user_id IS NULL";
        let updated = db_exec(&tx, link_player, params![user_id, target, round_id])?;
        if updated == 0 {
            return Err(ScoreError::InvalidRequest);
        }
        let revision = row.revision.saturating_add(1);
        match db_exec(
            &tx,
            "UPDATE rounds SET revision = ?1, updated_at = ?2 WHERE id = ?3",
            params![revision, now, round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let round = load_round_for_user(&tx, user_id, round_id)?;
        store_write(&tx, user_id, meta, &round, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(round)
    }

    /// Move a round from `setup` to `in_progress`.
    pub fn start_round(
        &self,
        user_id: &str,
        round_id: &str,
        meta: &WriteMeta,
    ) -> Result<Round, ScoreError> {
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Round>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let row = load_round_row(&tx, round_id)?;
        require_setup_writer(&tx, user_id, &row)?;
        if row.status != RoundStatus::Setup {
            return Err(ScoreError::RoundNotSetup);
        }
        if row.rules_agreement.is_none() {
            return Err(ScoreError::RulesUnanswered);
        }
        if scored_players(&tx, round_id)?.is_empty() {
            return Err(ScoreError::NoScoredPlayers);
        }
        let revision = row.revision.saturating_add(1);
        match db_exec(
            &tx,
            "UPDATE rounds SET status = ?1, revision = ?2, updated_at = ?3 WHERE id = ?4",
            params![RoundStatus::InProgress.as_str(), revision, now, round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let round = load_round_for_user(&tx, user_id, round_id)?;
        store_write(&tx, user_id, meta, &round, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(round)
    }

    /// Assign the scorekeeper in `setup`, or hand the role off while `in_progress`.
    pub fn set_scorekeeper(
        &self,
        user_id: &str,
        round_id: &str,
        input: &SetScorekeeper,
        meta: &WriteMeta,
    ) -> Result<Round, ScoreError> {
        if input.user_id.is_empty() {
            return Err(ScoreError::InvalidRequest);
        }
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Round>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let row = load_round_row(&tx, round_id)?;
        if !can_read_round(&tx, user_id, &row)? {
            return Err(ScoreError::NotFound);
        }
        match row.status {
            RoundStatus::Setup => {
                if row.creator_user_id != user_id {
                    return Err(ScoreError::Forbidden);
                }
            }
            RoundStatus::InProgress => {
                if row.scorekeeper_user_id != user_id {
                    return Err(ScoreError::Forbidden);
                }
            }
            RoundStatus::Finished => return Err(ScoreError::RoundNotInProgress),
        }
        require_user(&tx, &input.user_id)?;
        if linked_player_id(&tx, round_id, &input.user_id)?.is_none() {
            return Err(ScoreError::InvalidRequest);
        }
        let revision = row.revision.saturating_add(1);
        match db_exec(
            &tx,
            "UPDATE rounds SET scorekeeper_user_id = ?1, revision = ?2, updated_at = ?3 WHERE id = ?4",
            params![input.user_id, revision, now, round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let round = load_round_for_user(&tx, user_id, round_id)?;
        store_write(&tx, user_id, meta, &round, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(round)
    }

    /// Move a round from `in_progress` to `finished` after every hole is scored.
    pub fn finish_round(
        &self,
        user_id: &str,
        round_id: &str,
        meta: &WriteMeta,
    ) -> Result<Card, ScoreError> {
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Card>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let row = load_round_row(&tx, round_id)?;
        if !can_read_round(&tx, user_id, &row)? {
            return Err(ScoreError::NotFound);
        }
        if row.scorekeeper_user_id != user_id {
            return Err(ScoreError::Forbidden);
        }
        if row.status != RoundStatus::InProgress {
            return Err(ScoreError::RoundNotInProgress);
        }
        if !card_complete(&tx, &row)? {
            return Err(ScoreError::IncompleteCard);
        }
        let revision = row.revision.saturating_add(1);
        match db_exec(
            &tx,
            "UPDATE rounds SET status = ?1, revision = ?2, updated_at = ?3 WHERE id = ?4",
            params![RoundStatus::Finished.as_str(), revision, now, round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let updated = load_round_row(&tx, round_id)?;
        let card = load_card(&tx, &updated)?;
        store_write(&tx, user_id, meta, &card, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(card)
    }

    /// Save or correct one hole. Penalties are already in the numbers.
    pub fn save_hole_scores(
        &self,
        user_id: &str,
        round_id: &str,
        hole_number: i64,
        input: &SaveHoleScores,
        meta: &WriteMeta,
    ) -> Result<Card, ScoreError> {
        let Some(expected) = meta.if_match else {
            return Err(ScoreError::InvalidRequest);
        };
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        require_user(&tx, user_id)?;
        if let Some(replay) = replay_write::<Card>(&tx, user_id, meta)? {
            tx.commit()?;
            return Ok(replay);
        }
        let row = match load_round_row(&tx, round_id) {
            Ok(row) => row,
            Err(ScoreError::NotFound) => return Err(ScoreError::NotFound),
            Err(err) => return Err(err),
        };
        if !can_read_round(&tx, user_id, &row)? {
            return Err(ScoreError::NotFound);
        }
        if row.scorekeeper_user_id != user_id {
            return Err(ScoreError::Forbidden);
        }
        if row.status != RoundStatus::InProgress {
            return Err(ScoreError::RoundNotInProgress);
        }
        if hole_number < 1 || hole_number > row.hole_count {
            return Err(ScoreError::InvalidHole);
        }
        if row.revision != expected {
            let card = load_card(&tx, &row)?;
            return Err(ScoreError::CardRevisionMismatch {
                revision: row.revision,
                card: Box::new(card),
            });
        }
        let scored = scored_players(&tx, round_id)?;
        validate_hole_scores(&scored, input)?;
        match db_exec(
            &tx,
            "DELETE FROM hole_scores WHERE round_id = ?1 AND hole_number = ?2",
            params![round_id, hole_number],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        for score in &input.scores {
            let insert_score = "INSERT INTO hole_scores (round_id, hole_number, player_id, strokes) VALUES (?1, ?2, ?3, ?4)";
            match db_exec(
                &tx,
                insert_score,
                params![round_id, hole_number, score.player_id, score.strokes],
            ) {
                Ok(_) => {}
                Err(err) => return Err(err),
            }
        }
        let revision = row.revision.saturating_add(1);
        match db_exec(
            &tx,
            "UPDATE rounds SET revision = ?1, updated_at = ?2 WHERE id = ?3",
            params![revision, now, round_id],
        ) {
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        let updated = load_round_row(&tx, round_id)?;
        let card = load_card(&tx, &updated)?;
        store_write(&tx, user_id, meta, &card, now)?;
        tx.commit()?;
        self.events.notify();
        Ok(card)
    }

    /// Read the latest committed card.
    pub fn get_card(&self, user_id: &str, round_id: &str) -> Result<Card, ScoreError> {
        let conn = self.db.lock();
        require_user(&conn, user_id)?;
        let row = load_round_row(&conn, round_id)?;
        if !can_read_round(&conn, user_id, &row)? {
            return Err(ScoreError::NotFound);
        }
        load_card(&conn, &row)
    }

    /// Current card revision notice for a signed-in group reader.
    pub fn card_revision_notice(
        &self,
        user_id: &str,
        round_id: &str,
    ) -> Result<CardRevisionNotice, ScoreError> {
        let card = self.get_card(user_id, round_id)?;
        Ok(CardRevisionNotice {
            event_type: "card_revision".to_owned(),
            round_id: card.round_id,
            revision: card.revision,
        })
    }

    /// Wait until the card revision moves past `seen`, or `timeout` elapses.
    pub fn wait_for_card_revision(
        &self,
        user_id: &str,
        round_id: &str,
        seen: i64,
        timeout: Duration,
    ) -> Result<CardRevisionNotice, ScoreError> {
        let deadline = Instant::now() + timeout;
        loop {
            let notice = self.card_revision_notice(user_id, round_id)?;
            if notice.revision > seen {
                return Ok(notice);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(notice);
            }
            self.events.wait(deadline.saturating_duration_since(now));
        }
    }
}

/// Hash a request body for idempotency.
#[must_use]
pub fn request_hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn db_exec(
    conn: &rusqlite::Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<usize, ScoreError> {
    conn.execute(sql, params).map_err(ScoreError::from)
}

fn db_prepare<'conn>(
    conn: &'conn rusqlite::Connection,
    sql: &str,
) -> Result<rusqlite::Statement<'conn>, ScoreError> {
    conn.prepare(sql).map_err(ScoreError::from)
}

fn require_user(conn: &rusqlite::Connection, user_id: &str) -> Result<(), ScoreError> {
    if user_id.is_empty() {
        return Err(ScoreError::NotFound);
    }
    let found: Option<String> = conn
        .query_row(
            "SELECT id FROM users WHERE id = ?1",
            params![user_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(ScoreError::from)?;
    if found.is_none() {
        return Err(ScoreError::NotFound);
    }
    Ok(())
}

fn load_course(conn: &rusqlite::Connection, course_id: &str) -> Result<Course, ScoreError> {
    let row = conn
        .query_row(
            "SELECT id, name FROM courses WHERE id = ?1",
            params![course_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(ScoreError::from)?;
    let Some((course_id, name)) = row else {
        return Err(ScoreError::NotFound);
    };
    Ok(Course {
        layouts: load_layouts(conn, &course_id)?,
        course_id,
        name,
    })
}

fn course_name_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((row.get(0)?, row.get(1)?))
}

fn layout_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Layout> {
    Ok(Layout {
        layout_id: row.get(0)?,
        name: row.get(1)?,
        hole_count: row.get(2)?,
    })
}

fn player_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoundPlayer> {
    Ok(RoundPlayer {
        player_id: row.get(0)?,
        display_name: row.get(1)?,
        scored: row.get::<_, i64>(2)? != 0,
        user_id: row.get(3)?,
    })
}

fn load_layouts(conn: &rusqlite::Connection, course_id: &str) -> Result<Vec<Layout>, ScoreError> {
    let layout_sql = "SELECT id, name, hole_count FROM layouts WHERE course_id = ?1 ORDER BY hole_count DESC, id";
    let mut stmt = db_prepare(conn, layout_sql)?;
    let rows = stmt.query_map(params![course_id], layout_from_row)?;
    let mut layouts = Vec::new();
    for row in rows {
        layouts.push(row?);
    }
    Ok(layouts)
}

fn load_layout_for_course(
    conn: &rusqlite::Connection,
    course_id: &str,
    layout_id: &str,
) -> Result<Layout, ScoreError> {
    load_course(conn, course_id)?;
    let layout = conn
        .query_row(
            "SELECT id, name, hole_count FROM layouts WHERE id = ?1 AND course_id = ?2",
            params![layout_id, course_id],
            |row| {
                Ok(Layout {
                    layout_id: row.get(0)?,
                    name: row.get(1)?,
                    hole_count: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(ScoreError::from)?;
    layout.ok_or(ScoreError::NotFound)
}

fn load_round_row(conn: &rusqlite::Connection, round_id: &str) -> Result<RoundRow, ScoreError> {
    let row = conn
        .query_row(
            "SELECT id, creator_user_id, scorekeeper_user_id, course_id, layout_id, hole_count,
                    status, rules_agreement, scorekeeping_mode, scoring_mode, two_meter_rule,
                    join_code, revision, updated_at
             FROM rounds WHERE id = ?1",
            params![round_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, i64>(13)?,
                ))
            },
        )
        .optional()
        .map_err(ScoreError::from)?;
    let Some((
        round_id,
        creator_user_id,
        scorekeeper_user_id,
        course_id,
        layout_id,
        hole_count,
        status,
        rules_agreement,
        scorekeeping_mode,
        scoring_mode,
        two_meter_rule,
        join_code,
        revision,
        updated_at,
    )) = row
    else {
        return Err(ScoreError::NotFound);
    };
    Ok(RoundRow {
        round_id,
        creator_user_id,
        scorekeeper_user_id,
        course_id,
        layout_id,
        hole_count,
        status: RoundStatus::parse(&status)?,
        rules_agreement: match rules_agreement {
            Some(value) => Some(RulesAgreement::parse(&value)?),
            None => None,
        },
        scorekeeping_mode: ScorekeepingMode::parse(&scorekeeping_mode)?,
        scoring_mode: ScoringMode::parse(&scoring_mode)?,
        two_meter_rule: two_meter_rule != 0,
        join_code,
        revision,
        updated_at,
    })
}

fn load_players(
    conn: &rusqlite::Connection,
    round_id: &str,
) -> Result<Vec<RoundPlayer>, ScoreError> {
    let player_sql = "SELECT id, display_name, scored, user_id FROM round_players WHERE round_id = ?1 ORDER BY id";
    let mut stmt = db_prepare(conn, player_sql)?;
    let rows = stmt.query_map(params![round_id], player_from_row)?;
    let mut players = Vec::new();
    for row in rows {
        players.push(row?);
    }
    Ok(players)
}

fn scored_players(
    conn: &rusqlite::Connection,
    round_id: &str,
) -> Result<Vec<RoundPlayer>, ScoreError> {
    Ok(load_players(conn, round_id)?
        .into_iter()
        .filter(|player| player.scored)
        .collect())
}

fn linked_player_id(
    conn: &rusqlite::Connection,
    round_id: &str,
    user_id: &str,
) -> Result<Option<String>, ScoreError> {
    let player_id = conn
        .query_row(
            "SELECT id FROM round_players WHERE round_id = ?1 AND user_id = ?2",
            params![round_id, user_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(ScoreError::from)?;
    Ok(player_id)
}

fn first_unlinked_player(
    conn: &rusqlite::Connection,
    round_id: &str,
) -> Result<Option<String>, ScoreError> {
    let player_id = conn
        .query_row(
            "SELECT id FROM round_players WHERE round_id = ?1 AND user_id IS NULL ORDER BY id LIMIT 1",
            params![round_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(ScoreError::from)?;
    Ok(player_id)
}

fn can_read_round(
    conn: &rusqlite::Connection,
    user_id: &str,
    row: &RoundRow,
) -> Result<bool, ScoreError> {
    if row.creator_user_id == user_id || row.scorekeeper_user_id == user_id {
        return Ok(true);
    }
    Ok(linked_player_id(conn, &row.round_id, user_id)?.is_some())
}

fn require_setup_writer(
    conn: &rusqlite::Connection,
    user_id: &str,
    row: &RoundRow,
) -> Result<(), ScoreError> {
    if !can_read_round(conn, user_id, row)? {
        return Err(ScoreError::NotFound);
    }
    if row.creator_user_id == user_id || row.scorekeeper_user_id == user_id {
        Ok(())
    } else {
        Err(ScoreError::Forbidden)
    }
}

fn load_round_for_user(
    conn: &rusqlite::Connection,
    user_id: &str,
    round_id: &str,
) -> Result<Round, ScoreError> {
    let row = load_round_row(conn, round_id)?;
    if !can_read_round(conn, user_id, &row)? {
        return Err(ScoreError::NotFound);
    }
    let show_join = row.creator_user_id == user_id || row.scorekeeper_user_id == user_id;
    Ok(Round {
        round_id: row.round_id.clone(),
        status: row.status,
        revision: row.revision,
        course_id: row.course_id,
        layout_id: row.layout_id,
        hole_count: row.hole_count,
        scorekeeping_mode: row.scorekeeping_mode,
        scoring_mode: row.scoring_mode,
        rules_agreement: row.rules_agreement,
        two_meter_rule: row.two_meter_rule,
        scorekeeper_user_id: row.scorekeeper_user_id,
        creator_user_id: row.creator_user_id,
        join_code: show_join.then_some(row.join_code),
        players: load_players(conn, round_id)?,
        updated_at: row.updated_at,
    })
}

fn load_card(conn: &rusqlite::Connection, row: &RoundRow) -> Result<Card, ScoreError> {
    let players = scored_players(conn, &row.round_id)?;
    let mut holes = Vec::new();
    let mut totals = vec![0_i64; players.len()];
    let mut last_saved_hole = None;
    for hole_number in 1..=row.hole_count {
        let mut scores = Vec::new();
        let mut complete = !players.is_empty();
        for (player, total) in players.iter().zip(totals.iter_mut()) {
            let strokes: Option<i64> = conn
                .query_row(
                    "SELECT strokes FROM hole_scores
                     WHERE round_id = ?1 AND hole_number = ?2 AND player_id = ?3",
                    params![row.round_id, hole_number, player.player_id],
                    |score_row| score_row.get(0),
                )
                .optional()
                .map_err(ScoreError::from)?;
            if let Some(value) = strokes {
                *total = total.saturating_add(value);
            } else {
                complete = false;
            }
            scores.push(PlayerScore {
                player_id: player.player_id.clone(),
                strokes,
            });
        }
        if complete {
            last_saved_hole = Some(hole_number);
        }
        holes.push(CardHole {
            hole_number,
            scores,
        });
    }
    let card_players = players
        .iter()
        .zip(totals.iter())
        .map(|(player, total)| CardPlayer {
            player_id: player.player_id.clone(),
            display_name: player.display_name.clone(),
            total: *total,
        })
        .collect();
    Ok(Card {
        round_id: row.round_id.clone(),
        status: row.status,
        revision: row.revision,
        course_id: row.course_id.clone(),
        layout_id: row.layout_id.clone(),
        scorekeeping_mode: row.scorekeeping_mode,
        scoring_mode: row.scoring_mode,
        rules_agreement: row.rules_agreement,
        two_meter_rule: row.two_meter_rule,
        scorekeeper_user_id: row.scorekeeper_user_id.clone(),
        hole_count: row.hole_count,
        last_saved_hole,
        updated_at: row.updated_at,
        players: card_players,
        holes,
    })
}

fn card_complete(conn: &rusqlite::Connection, row: &RoundRow) -> Result<bool, ScoreError> {
    let scored = scored_players(conn, &row.round_id)?;
    if scored.is_empty() {
        return Ok(false);
    }
    for hole_number in 1..=row.hole_count {
        for player in &scored {
            let strokes: Option<i64> = conn
                .query_row(
                    "SELECT strokes FROM hole_scores
                     WHERE round_id = ?1 AND hole_number = ?2 AND player_id = ?3",
                    params![row.round_id, hole_number, player.player_id],
                    |score_row| score_row.get(0),
                )
                .optional()
                .map_err(ScoreError::from)?;
            if strokes.is_none() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn validate_hole_scores(scored: &[RoundPlayer], input: &SaveHoleScores) -> Result<(), ScoreError> {
    if input.scores.len() != scored.len() {
        return Err(ScoreError::IncompleteHoleScores);
    }
    let mut seen = Vec::new();
    for score in &input.scores {
        if score.strokes < 1 {
            return Err(ScoreError::InvalidHoleScore);
        }
        if seen.iter().any(|player_id| player_id == &score.player_id) {
            return Err(ScoreError::IncompleteHoleScores);
        }
        if !scored
            .iter()
            .any(|player| player.player_id == score.player_id)
        {
            return Err(ScoreError::IncompleteHoleScores);
        }
        seen.push(score.player_id.clone());
    }
    Ok(())
}

fn replay_write<T: for<'de> Deserialize<'de>>(
    tx: &Transaction<'_>,
    user_id: &str,
    meta: &WriteMeta,
) -> Result<Option<T>, ScoreError> {
    if meta.idempotency_key.is_empty() {
        return Err(ScoreError::InvalidRequest);
    }
    let stored = tx
        .query_row(
            "SELECT route, request_hash, response_json FROM idempotency_keys
             WHERE user_id = ?1 AND key = ?2",
            params![user_id, meta.idempotency_key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(ScoreError::from)?;
    let Some((route, request_hash, response_json)) = stored else {
        return Ok(None);
    };
    if route != meta.route || request_hash != meta.request_hash {
        return Err(ScoreError::IdempotencyKeyReuse);
    }
    let value = serde_json::from_str(&response_json).map_err(|_| ScoreError::Codec)?;
    Ok(Some(value))
}

fn store_write<T: Serialize>(
    tx: &Transaction<'_>,
    user_id: &str,
    meta: &WriteMeta,
    value: &T,
    now: i64,
) -> Result<(), ScoreError> {
    let response_json = serde_json::to_string(value).map_err(|_| ScoreError::Codec)?;
    let insert_key = "INSERT INTO idempotency_keys (user_id, key, route, request_hash, response_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
    match db_exec(
        tx,
        insert_key,
        params![
            user_id,
            meta.idempotency_key,
            meta.route,
            meta.request_hash,
            response_json,
            now
        ],
    ) {
        Ok(_) => Ok(()),
        Err(err) => Err(err),
    }
}

fn prefixed_id(prefix: &str, random: &dyn Random) -> Result<String, ScoreError> {
    let mut bytes = vec![0_u8; ID_BYTES];
    random.fill(&mut bytes).map_err(|_| ScoreError::Random)?;
    Ok(format!("{prefix}_{}", hex::encode(bytes)))
}

fn unique_join_code(tx: &Transaction<'_>, random: &dyn Random) -> Result<String, ScoreError> {
    for _ in 0..8 {
        let code = join_code(random)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM rounds WHERE join_code = ?1",
                params![code],
                |row| row.get(0),
            )
            .optional()
            .map_err(ScoreError::from)?;
        if existing.is_none() {
            return Ok(code);
        }
    }
    Err(ScoreError::Random)
}

fn join_code(random: &dyn Random) -> Result<String, ScoreError> {
    let mut bytes = [0_u8; JOIN_CODE_LEN];
    random.fill(&mut bytes).map_err(|_| ScoreError::Random)?;
    let mut code = String::new();
    for byte in bytes {
        let index = usize::from(byte) % JOIN_ALPHABET.len();
        let ch = JOIN_ALPHABET.get(index).copied().unwrap_or(b'A');
        code.push(char::from(ch));
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Random;
    use crate::auth::{OsRandom, WORKOS_PROVIDER};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;
    use tempfile::NamedTempFile;

    fn open_core() -> (NamedTempFile, Core, String) {
        let file = NamedTempFile::new().expect("temp database file");
        let core = Core::open(file.path()).expect("core");
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_score")
            .expect("login");
        (file, core, issued.user_id)
    }

    fn meta(key: &str, route: &str, body: &str, if_match: Option<i64>) -> WriteMeta {
        WriteMeta {
            idempotency_key: key.to_owned(),
            route: route.to_owned(),
            request_hash: request_hash(body.as_bytes()),
            if_match,
        }
    }

    #[test]
    fn lists_seeded_course() {
        let (_file, core, user_id) = open_core();
        let courses = core.list_courses(&user_id).expect("courses");
        assert_eq!(
            courses.first().map(|course| course.course_id.as_str()),
            Some("crs_lilla_vik")
        );
        let course = core.get_course(&user_id, "crs_lilla_vik").expect("course");
        assert_eq!(course.layouts.len(), 2);
        assert!(matches!(
            core.get_course(&user_id, "missing"),
            Err(ScoreError::NotFound)
        ));
    }

    #[test]
    fn create_setup_start_and_save_hole() {
        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c1", "POST /v1/rounds", "{}", None),
            )
            .expect("create");
        assert_eq!(created.status, RoundStatus::Setup);
        assert_eq!(created.scoring_mode, ScoringMode::HoleDone);
        assert!(!created.two_meter_rule);
        let player_id = created.players.first().expect("player").player_id.clone();
        core.set_round_setup(
            &user_id,
            &created.round_id,
            &SetRoundSetup {
                rules_agreement: Some(RulesAgreement::Pdga),
                ..SetRoundSetup::default()
            },
            &meta("s1", "PUT setup", "{}", None),
        )
        .expect("setup");
        let started = core
            .start_round(
                &user_id,
                &created.round_id,
                &meta("st1", "POST start", "", None),
            )
            .expect("start");
        let card = core
            .save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id,
                        strokes: 3,
                    }],
                },
                &meta("h1", "PUT scores", "{}", Some(started.revision)),
            )
            .expect("save");
        assert_eq!(card.last_saved_hole, Some(1));
        assert_eq!(card.players.first().map(|player| player.total), Some(3));
    }

    #[test]
    fn score_error_display_and_source() {
        let err = ScoreError::NotFound;
        assert_eq!(err.to_string(), "not found");
        assert!(std::error::Error::source(&err).is_none());
        let db = ScoreError::from(DbError::InvalidBusyTimeout { millis: -1 });
        assert!(std::error::Error::source(&db).is_some());
        assert!(!db.to_string().is_empty());
        let sqlite = ScoreError::from(rusqlite::Error::InvalidQuery);
        assert!(matches!(sqlite, ScoreError::Database(_)));
        assert_eq!(ScoreError::Codec.to_string(), "score json failed");
        assert_eq!(ScoreError::Random.to_string(), "csprng failed");
        assert_eq!(ScoreError::Forbidden.to_string(), "forbidden");
        assert_eq!(
            ScoreError::RoundNotSetup.to_string(),
            "round is not in setup"
        );
        assert_eq!(
            ScoreError::RoundNotInProgress.to_string(),
            "round is not in progress"
        );
        assert_eq!(ScoreError::RulesUnanswered.to_string(), "rules unanswered");
        assert_eq!(ScoreError::NoScoredPlayers.to_string(), "no scored players");
        assert_eq!(ScoreError::InvalidHole.to_string(), "invalid hole");
        assert_eq!(
            ScoreError::IncompleteHoleScores.to_string(),
            "incomplete hole scores"
        );
        assert_eq!(
            ScoreError::InvalidHoleScore.to_string(),
            "invalid hole score"
        );
        assert_eq!(
            ScoreError::IdempotencyKeyReuse.to_string(),
            "idempotency key reuse"
        );
        assert_eq!(ScoreError::InvalidRequest.to_string(), "invalid request");
        assert_eq!(ScoreError::IncompleteCard.to_string(), "incomplete card");
        let mismatch = ScoreError::CardRevisionMismatch {
            revision: 2,
            card: Box::new(Card {
                round_id: "rnd".to_owned(),
                status: RoundStatus::InProgress,
                revision: 2,
                course_id: "crs".to_owned(),
                layout_id: "lay".to_owned(),
                scorekeeping_mode: ScorekeepingMode::OneScorekeeper,
                scoring_mode: ScoringMode::HoleDone,
                rules_agreement: Some(RulesAgreement::GroupRules),
                two_meter_rule: false,
                scorekeeper_user_id: "usr".to_owned(),
                hole_count: 1,
                last_saved_hole: None,
                updated_at: 1,
                players: Vec::new(),
                holes: Vec::new(),
            }),
        };
        assert!(mismatch.to_string().contains('2'));
        assert_eq!(RoundStatus::Finished.as_str(), "finished");
        assert!(RoundStatus::parse("nope").is_err());
        assert!(ScorekeepingMode::parse("nope").is_err());
        assert!(ScoringMode::parse("tap_by_tap").is_ok());
        assert!(ScoringMode::parse("nope").is_err());
        assert!(RulesAgreement::parse("group_rules").is_ok());
        assert!(RulesAgreement::parse("nope").is_err());
        let _ = CourseLayout {
            course_id: "crs".to_owned(),
            layout: Layout {
                layout_id: "lay".to_owned(),
                name: "Full 18".to_owned(),
                hole_count: 18,
            },
        };
    }

    struct FailingRandom;

    impl Random for FailingRandom {
        fn fill(&self, _buf: &mut [u8]) -> Result<(), crate::AuthError> {
            Err(crate::AuthError::Random)
        }
    }

    #[test]
    fn random_failure_surfaces_on_create() {
        let file = NamedTempFile::new().expect("temp database file");
        let issuer = Core::open(file.path()).expect("issuer");
        let issued = issuer
            .login_with_external(WORKOS_PROVIDER, "user_workos_score")
            .expect("login");
        let core = Core::open_with(
            file.path(),
            std::sync::Arc::new(crate::SystemClock),
            std::sync::Arc::new(FailingRandom),
        )
        .expect("core");
        let err = core
            .create_round(
                &issued.user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_full_18".to_owned(),
                },
                &meta("c1", "POST /v1/rounds", "{}", None),
            )
            .expect_err("random");
        assert!(matches!(err, ScoreError::Random));
        let _ = OsRandom;
    }

    fn login_user(core: &Core, subject: &str) -> String {
        core.login_with_external(WORKOS_PROVIDER, subject)
            .expect("login")
            .user_id
    }

    fn started_round(core: &Core, user_id: &str) -> (Round, String) {
        let created = core
            .create_round(
                user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c-start", "POST /v1/rounds", "start", None),
            )
            .expect("create");
        let player_id = created.players.first().expect("player").player_id.clone();
        core.set_round_setup(
            user_id,
            &created.round_id,
            &SetRoundSetup {
                rules_agreement: Some(RulesAgreement::GroupRules),
                scoring_mode: Some(ScoringMode::TapByTap),
                two_meter_rule: Some(true),
                layout_id: Some("lay_full_18".to_owned()),
                ..SetRoundSetup::default()
            },
            &meta("s-start", "PUT setup", "start", None),
        )
        .expect("setup");
        let started = core
            .start_round(
                user_id,
                &created.round_id,
                &meta("st-start", "POST start", "start", None),
            )
            .expect("start");
        (started, player_id)
    }

    #[test]
    fn covers_setup_join_and_error_paths() {
        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_other");
        let outsider = login_user(&core, "user_workos_out");
        assert!(matches!(core.list_courses(""), Err(ScoreError::NotFound)));
        assert!(matches!(
            core.list_courses("missing-user"),
            Err(ScoreError::NotFound)
        ));
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: String::new(),
                    layout_id: "lay_full_18".to_owned(),
                },
                &meta("bad", "POST /v1/rounds", "bad", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "missing".to_owned(),
                },
                &meta("bad-layout", "POST /v1/rounds", "bad-layout", None),
            ),
            Err(ScoreError::NotFound)
        ));
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_full_18".to_owned(),
                },
                &meta("c2", "POST /v1/rounds", "c2", None),
            )
            .expect("create");
        let replay = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_full_18".to_owned(),
                },
                &meta("c2", "POST /v1/rounds", "c2", None),
            )
            .expect("replay create");
        assert_eq!(replay.round_id, created.round_id);
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c2", "POST /v1/rounds", "other", None),
            ),
            Err(ScoreError::IdempotencyKeyReuse)
        ));
        core.get_round(&user_id, &created.round_id)
            .expect("creator reads round");
        assert!(matches!(
            core.get_round(&outsider, &created.round_id),
            Err(ScoreError::NotFound)
        ));
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[],
                &meta("g-empty", "PUT group", "empty", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[GroupPlayer {
                    display_name: " ".to_owned(),
                    scored: true,
                    user_id: None,
                }],
                &meta("g-blank", "PUT group", "blank", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[
                    GroupPlayer {
                        display_name: "Anna".to_owned(),
                        scored: true,
                        user_id: Some(user_id.clone()),
                    },
                    GroupPlayer {
                        display_name: "Also Anna".to_owned(),
                        scored: true,
                        user_id: Some(user_id.clone()),
                    },
                ],
                &meta("g-dup", "PUT group", "dup", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        let grouped = core
            .replace_group(
                &user_id,
                &created.round_id,
                &[
                    GroupPlayer {
                        display_name: "Anna".to_owned(),
                        scored: true,
                        user_id: Some(user_id.clone()),
                    },
                    GroupPlayer {
                        display_name: "Bo".to_owned(),
                        scored: true,
                        user_id: None,
                    },
                    GroupPlayer {
                        display_name: "Walker".to_owned(),
                        scored: false,
                        user_id: None,
                    },
                ],
                &meta("g2", "PUT group", "g2", None),
            )
            .expect("group");
        let bo = grouped
            .players
            .iter()
            .find(|player| player.display_name == "Bo")
            .expect("bo")
            .player_id
            .clone();
        let join_code = grouped.join_code.clone().expect("join code");
        assert!(matches!(
            core.join_round(
                &other,
                &created.round_id,
                "",
                None,
                &meta("j-empty", "POST join", "empty", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        assert!(matches!(
            core.join_round(
                &other,
                &created.round_id,
                "NOPE12",
                None,
                &meta("j-bad", "POST join", "bad", None),
            ),
            Err(ScoreError::NotFound)
        ));
        let joined = core
            .join_round(
                &other,
                &created.round_id,
                &join_code,
                Some(&bo),
                &meta("j1", "POST join", "j1", None),
            )
            .expect("join");
        assert!(joined.players.iter().any(|player| {
            player.player_id == bo && player.user_id.as_deref() == Some(other.as_str())
        }));
        let joined_again = core
            .join_round(
                &other,
                &created.round_id,
                &join_code,
                None,
                &meta("j2", "POST join", "j2", None),
            )
            .expect("already joined");
        assert_eq!(joined_again.round_id, created.round_id);
        assert!(matches!(
            core.start_round(
                &user_id,
                &created.round_id,
                &meta("st-early", "POST start", "early", None),
            ),
            Err(ScoreError::RulesUnanswered)
        ));
        core.set_round_setup(
            &user_id,
            &created.round_id,
            &SetRoundSetup {
                rules_agreement: Some(RulesAgreement::Pdga),
                course_id: Some("crs_lilla_vik".to_owned()),
                scorekeeping_mode: Some(ScorekeepingMode::OneScorekeeper),
                scoring_mode: Some(ScoringMode::HoleDone),
                two_meter_rule: Some(false),
                ..SetRoundSetup::default()
            },
            &meta("s2", "PUT setup", "s2", None),
        )
        .expect("setup");
        let started = core
            .start_round(
                &user_id,
                &created.round_id,
                &meta("st2", "POST start", "st2", None),
            )
            .expect("start");
        assert!(matches!(
            core.set_round_setup(
                &user_id,
                &created.round_id,
                &SetRoundSetup::default(),
                &meta("s-late", "PUT setup", "late", None),
            ),
            Err(ScoreError::RoundNotSetup)
        ));
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                }],
                &meta("g-late", "PUT group", "late", None),
            ),
            Err(ScoreError::RoundNotSetup)
        ));
        assert!(matches!(
            core.start_round(
                &user_id,
                &created.round_id,
                &meta("st-late", "POST start", "late", None),
            ),
            Err(ScoreError::RoundNotSetup)
        ));
        let anna = started
            .players
            .iter()
            .find(|player| player.display_name == "Anna")
            .expect("anna")
            .player_id
            .clone();
        assert!(matches!(
            core.save_hole_scores(
                &other,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna.clone(),
                            strokes: 3,
                        },
                        HoleScore {
                            player_id: bo.clone(),
                            strokes: 4,
                        },
                    ],
                },
                &meta("h-member", "PUT scores", "member", Some(started.revision)),
            ),
            Err(ScoreError::Forbidden)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &outsider,
                &created.round_id,
                1,
                &SaveHoleScores { scores: vec![] },
                &meta("h-out", "PUT scores", "out", Some(started.revision)),
            ),
            Err(ScoreError::NotFound)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                "missing-round",
                1,
                &SaveHoleScores { scores: vec![] },
                &meta("h-miss", "PUT scores", "miss", Some(1)),
            ),
            Err(ScoreError::NotFound)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores { scores: vec![] },
                &meta("h-nomatch", "PUT scores", "nomatch", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                99,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna.clone(),
                            strokes: 3,
                        },
                        HoleScore {
                            player_id: bo.clone(),
                            strokes: 4,
                        },
                    ],
                },
                &meta("h-hole", "PUT scores", "hole", Some(started.revision)),
            ),
            Err(ScoreError::InvalidHole)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id: anna.clone(),
                        strokes: 3,
                    }],
                },
                &meta("h-partial", "PUT scores", "partial", Some(started.revision)),
            ),
            Err(ScoreError::IncompleteHoleScores)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna.clone(),
                            strokes: 0,
                        },
                        HoleScore {
                            player_id: bo.clone(),
                            strokes: 4,
                        },
                    ],
                },
                &meta("h-zero", "PUT scores", "zero", Some(started.revision)),
            ),
            Err(ScoreError::InvalidHoleScore)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna.clone(),
                            strokes: 3,
                        },
                        HoleScore {
                            player_id: anna.clone(),
                            strokes: 4,
                        },
                    ],
                },
                &meta("h-dup", "PUT scores", "dup", Some(started.revision)),
            ),
            Err(ScoreError::IncompleteHoleScores)
        ));
        let walker = started
            .players
            .iter()
            .find(|player| player.display_name == "Walker")
            .expect("walker")
            .player_id
            .clone();
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna.clone(),
                            strokes: 3,
                        },
                        HoleScore {
                            player_id: walker,
                            strokes: 4,
                        },
                    ],
                },
                &meta("h-walk", "PUT scores", "walk", Some(started.revision)),
            ),
            Err(ScoreError::IncompleteHoleScores)
        ));
        let card = core
            .save_hole_scores(
                &user_id,
                &created.round_id,
                2,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna,
                            strokes: 3,
                        },
                        HoleScore {
                            player_id: bo,
                            strokes: 5,
                        },
                    ],
                },
                &meta("h-ok", "PUT scores", "ok", Some(started.revision)),
            )
            .expect("save hole 2");
        assert_eq!(card.last_saved_hole, Some(2));
        let notice = core
            .wait_for_card_revision(
                &other,
                &created.round_id,
                card.revision,
                Duration::from_millis(20),
            )
            .expect("wait timeout");
        assert_eq!(notice.revision, card.revision);
        let moved = core
            .wait_for_card_revision(&other, &created.round_id, 0, Duration::from_millis(20))
            .expect("already moved");
        assert!(moved.revision > 0);
        core.events.wait(Duration::ZERO);
        assert_eq!(RoundStatus::Setup.as_str(), "setup");
        assert_eq!(ScoringMode::HoleDone.as_str(), "hole_done");
        assert_eq!(ScoringMode::TapByTap.as_str(), "tap_by_tap");
        assert_eq!(RulesAgreement::Pdga.as_str(), "pdga");
        assert_eq!(RulesAgreement::GroupRules.as_str(), "group_rules");
        assert_eq!(
            RoundStatus::parse("finished").expect("finished"),
            RoundStatus::Finished
        );
        assert_eq!(
            RoundStatus::parse("in_progress").expect("in progress"),
            RoundStatus::InProgress
        );
        let _ = started_round(&core, &user_id);
    }

    #[test]
    fn start_requires_scored_player_and_setup_status_for_saves() {
        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c3", "POST /v1/rounds", "c3", None),
            )
            .expect("create");
        core.replace_group(
            &user_id,
            &created.round_id,
            &[GroupPlayer {
                display_name: "Walker".to_owned(),
                scored: false,
                user_id: Some(user_id.clone()),
            }],
            &meta("g-walk", "PUT group", "walk", None),
        )
        .expect("walkers only");
        core.set_round_setup(
            &user_id,
            &created.round_id,
            &SetRoundSetup {
                rules_agreement: Some(RulesAgreement::Pdga),
                ..SetRoundSetup::default()
            },
            &meta("s3", "PUT setup", "s3", None),
        )
        .expect("setup");
        assert!(matches!(
            core.start_round(
                &user_id,
                &created.round_id,
                &meta("st3", "POST start", "st3", None),
            ),
            Err(ScoreError::NoScoredPlayers)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores { scores: vec![] },
                &meta("h-setup", "PUT scores", "setup", Some(created.revision)),
            ),
            Err(ScoreError::RoundNotInProgress)
        ));
    }

    #[test]
    fn join_without_player_id_claims_unlinked_member() {
        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_join");
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c4", "POST /v1/rounds", "c4", None),
            )
            .expect("create");
        let grouped = core
            .replace_group(
                &user_id,
                &created.round_id,
                &[
                    GroupPlayer {
                        display_name: "Anna".to_owned(),
                        scored: true,
                        user_id: Some(user_id.clone()),
                    },
                    GroupPlayer {
                        display_name: "Bo".to_owned(),
                        scored: true,
                        user_id: None,
                    },
                ],
                &meta("g4", "PUT group", "g4", None),
            )
            .expect("group");
        let join_code = grouped.join_code.expect("code");
        core.join_round(
            &other,
            &created.round_id,
            &join_code,
            None,
            &meta("j4", "POST join", "j4", None),
        )
        .expect("join unlinked");
        assert!(matches!(
            core.join_round(
                &login_user(&core, "user_workos_late"),
                &created.round_id,
                &join_code,
                Some("missing-player"),
                &meta("j5", "POST join", "j5", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        let third = login_user(&core, "user_workos_none");
        assert!(matches!(
            core.join_round(
                &third,
                &created.round_id,
                &join_code,
                None,
                &meta("j6", "POST join", "j6", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
    }

    struct FixedRandom;

    impl Random for FixedRandom {
        fn fill(&self, buf: &mut [u8]) -> Result<(), crate::AuthError> {
            buf.fill(7);
            Ok(())
        }
    }

    #[test]
    fn join_code_collision_eventually_fails() {
        let file = NamedTempFile::new().expect("temp database file");
        let issuer = Core::open(file.path()).expect("issuer");
        let user_id = login_user(&issuer, "user_workos_fixed");
        let core = Core::open_with(
            file.path(),
            std::sync::Arc::new(crate::SystemClock),
            std::sync::Arc::new(FixedRandom),
        )
        .expect("core");
        core.create_round(
            &user_id,
            &CreateRound {
                course_id: "crs_lilla_vik".to_owned(),
                layout_id: "lay_front_9".to_owned(),
            },
            &meta("fixed-1", "POST /v1/rounds", "1", None),
        )
        .expect("first");
        let err = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("fixed-2", "POST /v1/rounds", "2", None),
            )
            .expect_err("collision");
        assert!(matches!(err, ScoreError::Random));
    }

    #[test]
    fn corrupt_idempotency_and_status_surface_errors() {
        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c5", "POST /v1/rounds", "c5", None),
            )
            .expect("create");
        {
            let conn = core.database().lock();
            conn.execute(
                "UPDATE idempotency_keys SET response_json = 'not-json' WHERE user_id = ?1",
                params![user_id],
            )
            .expect("corrupt");
        }
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c5", "POST /v1/rounds", "c5", None),
            ),
            Err(ScoreError::Codec)
        ));
        {
            let conn = core.database().lock();
            conn.execute(
                "UPDATE rounds SET status = 'nope' WHERE id = ?1",
                params![created.round_id],
            )
            .expect("bad status");
        }
        assert!(matches!(
            core.get_round(&user_id, &created.round_id),
            Err(ScoreError::InvalidRequest)
        ));
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("", "POST /v1/rounds", "empty-key", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        {
            let conn = core.database().lock();
            conn.execute_batch(
                "DROP TABLE hole_scores; DROP TABLE round_players; DROP TABLE idempotency_keys;
                 DROP TABLE rounds; DROP TABLE layouts; DROP TABLE courses;",
            )
            .expect("drop");
        }
        assert!(matches!(
            core.list_courses(&user_id),
            Err(ScoreError::Database(_))
        ));
    }

    #[test]
    fn linked_member_cannot_change_setup() {
        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_member_setup");
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c6", "POST /v1/rounds", "c6", None),
            )
            .expect("create");
        core.replace_group(
            &user_id,
            &created.round_id,
            &[
                GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                },
                GroupPlayer {
                    display_name: "Bo".to_owned(),
                    scored: true,
                    user_id: Some(other.clone()),
                },
            ],
            &meta("g6", "PUT group", "g6", None),
        )
        .expect("group");
        assert!(matches!(
            core.set_round_setup(
                &other,
                &created.round_id,
                &SetRoundSetup {
                    rules_agreement: Some(RulesAgreement::Pdga),
                    ..SetRoundSetup::default()
                },
                &meta("s-member", "PUT setup", "member", None),
            ),
            Err(ScoreError::Forbidden)
        ));
        let outsider = login_user(&core, "user_workos_setup_out");
        assert!(matches!(
            core.set_round_setup(
                &outsider,
                &created.round_id,
                &SetRoundSetup::default(),
                &meta("s-out", "PUT setup", "out", None),
            ),
            Err(ScoreError::NotFound)
        ));
        core.get_card(&other, &created.round_id)
            .expect("member card");
        let reader = core
            .get_round(&other, &created.round_id)
            .expect("member round");
        assert!(reader.join_code.is_none());
    }

    #[test]
    fn write_replays_and_setup_keeps_unanswered_rules() {
        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_replay");
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c-replay", "POST /v1/rounds", "c-replay", None),
            )
            .expect("create");
        let setup_meta = meta("s-replay", "PUT setup", "s-replay", None);
        let setup = core
            .set_round_setup(
                &user_id,
                &created.round_id,
                &SetRoundSetup {
                    scoring_mode: Some(ScoringMode::HoleDone),
                    ..SetRoundSetup::default()
                },
                &setup_meta,
            )
            .expect("setup without rules");
        assert!(setup.rules_agreement.is_none());
        let setup_replay = core
            .set_round_setup(
                &user_id,
                &created.round_id,
                &SetRoundSetup {
                    scoring_mode: Some(ScoringMode::HoleDone),
                    ..SetRoundSetup::default()
                },
                &setup_meta,
            )
            .expect("setup replay");
        assert_eq!(setup_replay.revision, setup.revision);
        let group_meta = meta("g-replay", "PUT group", "g-replay", None);
        let players = [
            GroupPlayer {
                display_name: "Anna".to_owned(),
                scored: true,
                user_id: Some(user_id.clone()),
            },
            GroupPlayer {
                display_name: "Bo".to_owned(),
                scored: true,
                user_id: None,
            },
        ];
        let grouped = core
            .replace_group(&user_id, &created.round_id, &players, &group_meta)
            .expect("group");
        let group_replay = core
            .replace_group(&user_id, &created.round_id, &players, &group_meta)
            .expect("group replay");
        assert_eq!(group_replay.revision, grouped.revision);
        let join_code = grouped.join_code.clone().expect("join code");
        let join_meta = meta("j-replay", "POST join", "j-replay", None);
        let joined = core
            .join_round(&other, &created.round_id, &join_code, None, &join_meta)
            .expect("join");
        let join_replay = core
            .join_round(&other, &created.round_id, &join_code, None, &join_meta)
            .expect("join replay");
        assert_eq!(join_replay.revision, joined.revision);
        core.set_round_setup(
            &user_id,
            &created.round_id,
            &SetRoundSetup {
                rules_agreement: Some(RulesAgreement::Pdga),
                ..SetRoundSetup::default()
            },
            &meta("s-rules", "PUT setup", "s-rules", None),
        )
        .expect("rules");
        let start_meta = meta("st-replay", "POST start", "st-replay", None);
        let started = core
            .start_round(&user_id, &created.round_id, &start_meta)
            .expect("start");
        let start_replay = core
            .start_round(&user_id, &created.round_id, &start_meta)
            .expect("start replay");
        assert_eq!(start_replay.revision, started.revision);
        {
            let conn = core.database().lock();
            conn.execute(
                "UPDATE rounds SET status = 'nope' WHERE id = ?1",
                params![created.round_id],
            )
            .expect("bad status");
        }
        let anna = started
            .players
            .iter()
            .find(|player| player.display_name == "Anna")
            .expect("anna")
            .player_id
            .clone();
        let bo = started
            .players
            .iter()
            .find(|player| player.display_name == "Bo")
            .expect("bo")
            .player_id
            .clone();
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna,
                            strokes: 3,
                        },
                        HoleScore {
                            player_id: bo,
                            strokes: 4,
                        },
                    ],
                },
                &meta("h-corrupt", "PUT scores", "corrupt", Some(started.revision)),
            ),
            Err(ScoreError::InvalidRequest)
        ));
    }

    fn raise_on(core: &Core, sql: &str) {
        let conn = core.database().lock();
        conn.execute_batch(sql).expect("trigger");
    }

    #[test]
    fn write_triggers_surface_database_errors() {
        let (_file, core, user_id) = open_core();
        raise_on(
            &core,
            "CREATE TRIGGER fail_round_insert BEFORE INSERT ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-create", "POST /v1/rounds", "trig-create", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        raise_on(
            &core,
            "CREATE TRIGGER fail_player_insert BEFORE INSERT ON round_players
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-player", "POST /v1/rounds", "trig-player", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-base", "POST /v1/rounds", "trig-base", None),
            )
            .expect("create");
        raise_on(
            &core,
            "CREATE TRIGGER fail_round_update BEFORE UPDATE ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.set_round_setup(
                &user_id,
                &created.round_id,
                &SetRoundSetup {
                    rules_agreement: Some(RulesAgreement::Pdga),
                    ..SetRoundSetup::default()
                },
                &meta("trig-setup", "PUT setup", "trig-setup", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-group", "POST /v1/rounds", "trig-group", None),
            )
            .expect("create");
        raise_on(
            &core,
            "CREATE TRIGGER fail_player_delete BEFORE DELETE ON round_players
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                }],
                &meta("trig-group-del", "PUT group", "trig-group-del", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-score-del", "POST /v1/rounds", "trig-score-del", None),
            )
            .expect("create");
        let player_id = created.players.first().expect("player").player_id.clone();
        {
            let conn = core.database().lock();
            conn.execute(
                "INSERT INTO hole_scores (round_id, hole_number, player_id, strokes) VALUES (?1, 1, ?2, 3)",
                params![created.round_id, player_id],
            )
            .expect("seed score");
        }
        raise_on(
            &core,
            "CREATE TRIGGER fail_score_delete BEFORE DELETE ON hole_scores
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                }],
                &meta("trig-score-del-g", "PUT group", "trig-score-del-g", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-group-ins", "POST /v1/rounds", "trig-group-ins", None),
            )
            .expect("create");
        raise_on(
            &core,
            "CREATE TRIGGER fail_group_insert BEFORE INSERT ON round_players
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                }],
                &meta("trig-group-ins-g", "PUT group", "trig-group-ins-g", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-group-upd", "POST /v1/rounds", "trig-group-upd", None),
            )
            .expect("create");
        raise_on(
            &core,
            "CREATE TRIGGER fail_group_round_update BEFORE UPDATE ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.replace_group(
                &user_id,
                &created.round_id,
                &[GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                }],
                &meta("trig-group-upd-g", "PUT group", "trig-group-upd-g", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_trig");
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-join", "POST /v1/rounds", "trig-join", None),
            )
            .expect("create");
        let grouped = core
            .replace_group(
                &user_id,
                &created.round_id,
                &[
                    GroupPlayer {
                        display_name: "Anna".to_owned(),
                        scored: true,
                        user_id: Some(user_id.clone()),
                    },
                    GroupPlayer {
                        display_name: "Bo".to_owned(),
                        scored: true,
                        user_id: None,
                    },
                ],
                &meta("trig-join-group", "PUT group", "trig-join-group", None),
            )
            .expect("group");
        let join_code = grouped.join_code.expect("code");
        raise_on(
            &core,
            "CREATE TRIGGER fail_player_update BEFORE UPDATE ON round_players
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.join_round(
                &other,
                &created.round_id,
                &join_code,
                None,
                &meta("trig-join-upd", "POST join", "trig-join-upd", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_trig_join_rev");
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-join-rev", "POST /v1/rounds", "trig-join-rev", None),
            )
            .expect("create");
        let grouped = core
            .replace_group(
                &user_id,
                &created.round_id,
                &[
                    GroupPlayer {
                        display_name: "Anna".to_owned(),
                        scored: true,
                        user_id: Some(user_id.clone()),
                    },
                    GroupPlayer {
                        display_name: "Bo".to_owned(),
                        scored: true,
                        user_id: None,
                    },
                ],
                &meta("trig-join-rev-g", "PUT group", "trig-join-rev-g", None),
            )
            .expect("group");
        let join_code = grouped.join_code.expect("code");
        raise_on(
            &core,
            "CREATE TRIGGER fail_join_round_update BEFORE UPDATE ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.join_round(
                &other,
                &created.round_id,
                &join_code,
                None,
                &meta("trig-join-rev-u", "POST join", "trig-join-rev-u", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-start", "POST /v1/rounds", "trig-start", None),
            )
            .expect("create");
        core.set_round_setup(
            &user_id,
            &created.round_id,
            &SetRoundSetup {
                rules_agreement: Some(RulesAgreement::Pdga),
                ..SetRoundSetup::default()
            },
            &meta("trig-start-setup", "PUT setup", "trig-start-setup", None),
        )
        .expect("setup");
        raise_on(
            &core,
            "CREATE TRIGGER fail_start_update BEFORE UPDATE ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.start_round(
                &user_id,
                &created.round_id,
                &meta("trig-start-go", "POST start", "trig-start-go", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let (started, player_id) = started_round(&core, &user_id);
        core.save_hole_scores(
            &user_id,
            &started.round_id,
            1,
            &SaveHoleScores {
                scores: vec![HoleScore {
                    player_id: player_id.clone(),
                    strokes: 3,
                }],
            },
            &meta(
                "trig-save-first",
                "PUT scores",
                "trig-save-first",
                Some(started.revision),
            ),
        )
        .expect("first save");
        raise_on(
            &core,
            "CREATE TRIGGER fail_hole_delete BEFORE DELETE ON hole_scores
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &started.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id: player_id.clone(),
                        strokes: 4,
                    }],
                },
                &meta(
                    "trig-save-del",
                    "PUT scores",
                    "trig-save-del",
                    Some(started.revision + 1),
                ),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let (started, player_id) = started_round(&core, &user_id);
        raise_on(
            &core,
            "CREATE TRIGGER fail_save_round_update BEFORE UPDATE ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &started.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id: player_id.clone(),
                        strokes: 3,
                    }],
                },
                &meta(
                    "trig-save-upd",
                    "PUT scores",
                    "trig-save-upd",
                    Some(started.revision),
                ),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let (started, player_id) = started_round(&core, &user_id);
        raise_on(
            &core,
            "CREATE TRIGGER fail_hole_insert BEFORE INSERT ON hole_scores
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &started.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id,
                        strokes: 3,
                    }],
                },
                &meta(
                    "trig-save",
                    "PUT scores",
                    "trig-save",
                    Some(started.revision)
                ),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        raise_on(
            &core,
            "CREATE TRIGGER fail_key_insert BEFORE INSERT ON idempotency_keys
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("trig-key", "POST /v1/rounds", "trig-key", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let (started, player_id) = started_round(&core, &user_id);
        raise_on(
            &core,
            "CREATE TRIGGER fail_card_key_insert BEFORE INSERT ON idempotency_keys
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &started.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id,
                        strokes: 3,
                    }],
                },
                &meta(
                    "trig-card-key",
                    "PUT scores",
                    "trig-card-key",
                    Some(started.revision),
                ),
            ),
            Err(ScoreError::Database(_))
        ));
    }

    #[test]
    fn hole_save_replay_stale_revision_and_outsider_card() {
        let (_file, core, user_id) = open_core();
        let outsider = login_user(&core, "user_workos_card_out");
        let (started, player_id) = started_round(&core, &user_id);
        assert!(matches!(
            core.get_card(&outsider, &started.round_id),
            Err(ScoreError::NotFound)
        ));
        let save_meta = meta("h-replay", "PUT scores", "h-replay", Some(started.revision));
        let saved = core
            .save_hole_scores(
                &user_id,
                &started.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id: player_id.clone(),
                        strokes: 3,
                    }],
                },
                &save_meta,
            )
            .expect("save");
        let replay = core
            .save_hole_scores(
                &user_id,
                &started.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![HoleScore {
                        player_id: player_id.clone(),
                        strokes: 3,
                    }],
                },
                &save_meta,
            )
            .expect("replay");
        assert_eq!(replay.revision, saved.revision);
        let stale = core.save_hole_scores(
            &user_id,
            &started.round_id,
            1,
            &SaveHoleScores {
                scores: vec![HoleScore {
                    player_id,
                    strokes: 4,
                }],
            },
            &meta("h-stale", "PUT scores", "h-stale", Some(started.revision)),
        );
        assert!(matches!(
            stale,
            Err(ScoreError::CardRevisionMismatch { revision, .. }) if revision == saved.revision
        ));
    }

    #[test]
    fn event_wait_returns_when_notified_before_timeout() {
        let (_file, core, user_id) = open_core();
        let (started, _) = started_round(&core, &user_id);
        let core = Arc::new(core);
        let waiter = Arc::clone(&core);
        let round_id = started.round_id.clone();
        let seen = started.revision;
        let handle = thread::spawn(move || {
            waiter.wait_for_card_revision(&user_id, &round_id, seen, Duration::from_millis(400))
        });
        thread::sleep(Duration::from_millis(40));
        core.events.notify();
        let notice = handle.join().expect("join").expect("wait");
        assert_eq!(notice.revision, started.revision);
    }

    #[test]
    fn lists_live_rounds_hands_off_scorekeeper_and_finishes() {
        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_member");
        let outsider = login_user(&core, "user_workos_out");
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c-live", "POST /v1/rounds", "c-live", None),
            )
            .expect("create");
        let listed = core.list_readable_rounds(&user_id).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed.first().map(|round| round.round_id.as_str()),
            Some(created.round_id.as_str())
        );
        assert!(
            core.list_readable_rounds(&outsider)
                .expect("outsider list")
                .is_empty()
        );
        assert!(matches!(
            core.list_readable_rounds(""),
            Err(ScoreError::NotFound)
        ));
        core.replace_group(
            &user_id,
            &created.round_id,
            &[
                GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                },
                GroupPlayer {
                    display_name: "Bo".to_owned(),
                    scored: true,
                    user_id: Some(other.clone()),
                },
            ],
            &meta("g-live", "PUT group", "g-live", None),
        )
        .expect("group");
        assert!(matches!(
            core.set_scorekeeper(
                &other,
                &created.round_id,
                &SetScorekeeper {
                    user_id: other.clone(),
                },
                &meta("sk-member", "PUT scorekeeper", "member", None),
            ),
            Err(ScoreError::Forbidden)
        ));
        assert!(matches!(
            core.set_scorekeeper(
                &outsider,
                &created.round_id,
                &SetScorekeeper {
                    user_id: other.clone(),
                },
                &meta("sk-out", "PUT scorekeeper", "out", None),
            ),
            Err(ScoreError::NotFound)
        ));
        assert!(matches!(
            core.set_scorekeeper(
                &user_id,
                &created.round_id,
                &SetScorekeeper {
                    user_id: String::new(),
                },
                &meta("sk-empty", "PUT scorekeeper", "empty", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        assert!(matches!(
            core.set_scorekeeper(
                &user_id,
                &created.round_id,
                &SetScorekeeper {
                    user_id: outsider.clone(),
                },
                &meta("sk-unlinked", "PUT scorekeeper", "unlinked", None),
            ),
            Err(ScoreError::InvalidRequest)
        ));
        let assigned = core
            .set_scorekeeper(
                &user_id,
                &created.round_id,
                &SetScorekeeper {
                    user_id: other.clone(),
                },
                &meta("sk-setup", "PUT scorekeeper", "setup", None),
            )
            .expect("assign");
        assert_eq!(assigned.scorekeeper_user_id, other);
        let replay = core
            .set_scorekeeper(
                &user_id,
                &created.round_id,
                &SetScorekeeper {
                    user_id: other.clone(),
                },
                &meta("sk-setup", "PUT scorekeeper", "setup", None),
            )
            .expect("replay assign");
        assert_eq!(replay.revision, assigned.revision);
        core.set_round_setup(
            &user_id,
            &created.round_id,
            &SetRoundSetup {
                rules_agreement: Some(RulesAgreement::Pdga),
                ..SetRoundSetup::default()
            },
            &meta("s-live", "PUT setup", "s-live", None),
        )
        .expect("setup");
        let started = core
            .start_round(
                &user_id,
                &created.round_id,
                &meta("st-live", "POST start", "st-live", None),
            )
            .expect("start");
        assert!(matches!(
            core.set_scorekeeper(
                &user_id,
                &created.round_id,
                &SetScorekeeper {
                    user_id: user_id.clone(),
                },
                &meta("sk-creator", "PUT scorekeeper", "creator", None),
            ),
            Err(ScoreError::Forbidden)
        ));
        let handed = core
            .set_scorekeeper(
                &other,
                &created.round_id,
                &SetScorekeeper {
                    user_id: user_id.clone(),
                },
                &meta("sk-hand", "PUT scorekeeper", "hand", None),
            )
            .expect("handoff");
        assert_eq!(handed.scorekeeper_user_id, user_id);
        assert!(handed.revision > started.revision);
        let players = core
            .get_round(&user_id, &created.round_id)
            .expect("round")
            .players;
        let anna = players
            .iter()
            .find(|player| player.display_name == "Anna")
            .expect("anna")
            .player_id
            .clone();
        let bo = players
            .iter()
            .find(|player| player.display_name == "Bo")
            .expect("bo")
            .player_id
            .clone();
        assert!(matches!(
            core.finish_round(
                &user_id,
                &created.round_id,
                &meta("fin-early", "POST finish", "early", None),
            ),
            Err(ScoreError::IncompleteCard)
        ));
        assert!(matches!(
            core.finish_round(
                &other,
                &created.round_id,
                &meta("fin-member", "POST finish", "member", None),
            ),
            Err(ScoreError::Forbidden)
        ));
        assert!(matches!(
            core.finish_round(
                &outsider,
                &created.round_id,
                &meta("fin-out", "POST finish", "out", None),
            ),
            Err(ScoreError::NotFound)
        ));
        let mut revision = handed.revision;
        for hole in 1..=9 {
            let card = core
                .save_hole_scores(
                    &user_id,
                    &created.round_id,
                    hole,
                    &SaveHoleScores {
                        scores: vec![
                            HoleScore {
                                player_id: anna.clone(),
                                strokes: 3,
                            },
                            HoleScore {
                                player_id: bo.clone(),
                                strokes: 4,
                            },
                        ],
                    },
                    &meta(
                        &format!("h-live-{hole}"),
                        "PUT scores",
                        &format!("hole-{hole}"),
                        Some(revision),
                    ),
                )
                .expect("save");
            revision = card.revision;
        }
        let finished = core
            .finish_round(
                &user_id,
                &created.round_id,
                &meta("fin-ok", "POST finish", "ok", None),
            )
            .expect("finish");
        assert_eq!(finished.status, RoundStatus::Finished);
        let replay_finish = core
            .finish_round(
                &user_id,
                &created.round_id,
                &meta("fin-ok", "POST finish", "ok", None),
            )
            .expect("replay finish");
        assert_eq!(replay_finish.revision, finished.revision);
        assert!(
            core.list_readable_rounds(&user_id)
                .expect("after finish")
                .is_empty()
        );
        assert!(matches!(
            core.finish_round(
                &user_id,
                &created.round_id,
                &meta("fin-again", "POST finish", "again", None),
            ),
            Err(ScoreError::RoundNotInProgress)
        ));
        assert!(matches!(
            core.set_scorekeeper(
                &user_id,
                &created.round_id,
                &SetScorekeeper { user_id: other },
                &meta("sk-done", "PUT scorekeeper", "done", None),
            ),
            Err(ScoreError::RoundNotInProgress)
        ));
        assert!(matches!(
            core.save_hole_scores(
                &user_id,
                &created.round_id,
                1,
                &SaveHoleScores {
                    scores: vec![
                        HoleScore {
                            player_id: anna,
                            strokes: 3,
                        },
                        HoleScore {
                            player_id: bo,
                            strokes: 4,
                        },
                    ],
                },
                &meta("h-done", "PUT scores", "done", Some(finished.revision)),
            ),
            Err(ScoreError::RoundNotInProgress)
        ));
        assert!(matches!(
            core.finish_round(
                &user_id,
                &created.round_id,
                &meta("fin-setup", "POST finish", "setup", None),
            ),
            Err(ScoreError::RoundNotInProgress)
        ));
        let setup_only = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c-setup-fin", "POST /v1/rounds", "setup-fin", None),
            )
            .expect("setup round");
        assert!(matches!(
            core.finish_round(
                &user_id,
                &setup_only.round_id,
                &meta("fin-setup-only", "POST finish", "setup-only", None),
            ),
            Err(ScoreError::RoundNotInProgress)
        ));

        let (_file, core, user_id) = open_core();
        let other = login_user(&core, "user_workos_trigger");
        let created = core
            .create_round(
                &user_id,
                &CreateRound {
                    course_id: "crs_lilla_vik".to_owned(),
                    layout_id: "lay_front_9".to_owned(),
                },
                &meta("c-trig-sk", "POST /v1/rounds", "trig-sk", None),
            )
            .expect("create");
        core.replace_group(
            &user_id,
            &created.round_id,
            &[
                GroupPlayer {
                    display_name: "Anna".to_owned(),
                    scored: true,
                    user_id: Some(user_id.clone()),
                },
                GroupPlayer {
                    display_name: "Bo".to_owned(),
                    scored: true,
                    user_id: Some(other.clone()),
                },
            ],
            &meta("g-trig-sk", "PUT group", "trig-sk", None),
        )
        .expect("group");
        raise_on(
            &core,
            "CREATE TRIGGER fail_scorekeeper BEFORE UPDATE OF scorekeeper_user_id ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.set_scorekeeper(
                &user_id,
                &created.round_id,
                &SetScorekeeper { user_id: other },
                &meta("sk-trig", "PUT scorekeeper", "trig", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let (started, player_id) = started_round(&core, &user_id);
        let mut revision = started.revision;
        for hole in 1..=started.hole_count {
            let card = core
                .save_hole_scores(
                    &user_id,
                    &started.round_id,
                    hole,
                    &SaveHoleScores {
                        scores: vec![HoleScore {
                            player_id: player_id.clone(),
                            strokes: 3,
                        }],
                    },
                    &meta(
                        &format!("h-trig-fin-{hole}"),
                        "PUT scores",
                        &format!("fin-{hole}"),
                        Some(revision),
                    ),
                )
                .expect("save");
            revision = card.revision;
        }
        raise_on(
            &core,
            "CREATE TRIGGER fail_finish BEFORE UPDATE OF status ON rounds
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        );
        assert!(matches!(
            core.finish_round(
                &user_id,
                &started.round_id,
                &meta("fin-trig", "POST finish", "trig", None),
            ),
            Err(ScoreError::Database(_))
        ));

        let (_file, core, user_id) = open_core();
        let (started, _) = started_round(&core, &user_id);
        {
            let conn = core.database().lock();
            conn.execute(
                "UPDATE round_players SET scored = 0 WHERE round_id = ?1",
                params![started.round_id],
            )
            .expect("unscore");
        }
        assert!(matches!(
            core.finish_round(
                &user_id,
                &started.round_id,
                &meta("fin-empty", "POST finish", "empty", None),
            ),
            Err(ScoreError::IncompleteCard)
        ));
    }
}
