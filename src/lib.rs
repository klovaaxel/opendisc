//! OpenDisc domain core.
//!
//! The Rust process owns scoring logic. Persistence is embedded SQLite.

mod db;

pub use db::{Database, Error};
