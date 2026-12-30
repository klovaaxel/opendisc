//! OpenDisc domain core.
//!
//! Scoring, accounts, and authorization live here. HTTP adapters call this crate.
//! Persistence is embedded SQLite.

mod auth;
mod db;

pub use auth::{
    ABSOLUTE_TIMEOUT_SECS, AuthError, Clock, Core, IDLE_TIMEOUT_SECS, IssuedSession, OsRandom,
    Random, SessionUser, SystemClock, WORKOS_PROVIDER,
};
pub use db::{Database, Error};
