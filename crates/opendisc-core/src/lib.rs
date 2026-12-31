//! OpenDisc domain core.
//!
//! Scoring, accounts, and authorization live here. HTTP adapters call this crate.
//! Persistence is embedded SQLite.

mod auth;
mod db;
mod score;

pub use auth::{
    ABSOLUTE_TIMEOUT_SECS, AuthError, Clock, Core, IDLE_TIMEOUT_SECS, IssuedSession, OsRandom,
    Random, SessionUser, SystemClock, WORKOS_PROVIDER,
};
pub use db::{Database, Error};
pub use score::{
    Card, CardHole, CardPlayer, CardRevisionNotice, Course, CourseLayout, CreateRound, GroupPlayer,
    HoleScore, Layout, PlayerScore, Round, RoundStatus, RulesAgreement, SaveHoleScores, ScoreError,
    ScorekeepingMode, ScoringMode, SetRoundSetup, SetScorekeeper, WriteMeta, request_hash,
};
