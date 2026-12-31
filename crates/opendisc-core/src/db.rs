use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, Transaction, TransactionBehavior};

/// Minimum linked SQLite that includes the WAL-reset fix.
const MIN_SQLITE_VERSION: i32 = 3_051_003;
/// Busy wait stays under the API request timeout of 1 second.
const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS external_logins (
    provider TEXT NOT NULL,
    subject TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id),
    PRIMARY KEY (provider, subject)
);
CREATE TABLE IF NOT EXISTS sessions (
    verifier TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id),
    created_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    absolute_expires_at INTEGER NOT NULL,
    csrf_token TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS courses (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS layouts (
    id TEXT PRIMARY KEY NOT NULL,
    course_id TEXT NOT NULL REFERENCES courses(id),
    name TEXT NOT NULL,
    hole_count INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rounds (
    id TEXT PRIMARY KEY NOT NULL,
    creator_user_id TEXT NOT NULL REFERENCES users(id),
    scorekeeper_user_id TEXT NOT NULL REFERENCES users(id),
    course_id TEXT NOT NULL REFERENCES courses(id),
    layout_id TEXT NOT NULL REFERENCES layouts(id),
    hole_count INTEGER NOT NULL,
    status TEXT NOT NULL,
    rules_agreement TEXT,
    scorekeeping_mode TEXT NOT NULL,
    scoring_mode TEXT NOT NULL,
    two_meter_rule INTEGER NOT NULL,
    join_code TEXT NOT NULL,
    revision INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS round_players (
    id TEXT PRIMARY KEY NOT NULL,
    round_id TEXT NOT NULL REFERENCES rounds(id),
    display_name TEXT NOT NULL,
    scored INTEGER NOT NULL,
    user_id TEXT REFERENCES users(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS round_players_linked_user
    ON round_players(round_id, user_id) WHERE user_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS hole_scores (
    round_id TEXT NOT NULL REFERENCES rounds(id),
    hole_number INTEGER NOT NULL,
    player_id TEXT NOT NULL REFERENCES round_players(id),
    strokes INTEGER NOT NULL,
    PRIMARY KEY (round_id, hole_number, player_id)
);
CREATE TABLE IF NOT EXISTS idempotency_keys (
    user_id TEXT NOT NULL REFERENCES users(id),
    key TEXT NOT NULL,
    route TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    response_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, key)
);
INSERT OR IGNORE INTO courses (id, name) VALUES ('crs_lilla_vik', 'Lilla Vik');
INSERT OR IGNORE INTO layouts (id, course_id, name, hole_count)
    VALUES ('lay_full_18', 'crs_lilla_vik', 'Full 18', 18);
INSERT OR IGNORE INTO layouts (id, course_id, name, hole_count)
    VALUES ('lay_front_9', 'crs_lilla_vik', 'Front 9', 9);
";

/// Failures while opening or inspecting the embedded database.
#[derive(Debug)]
pub enum Error {
    /// The linked SQLite library is older than 3.51.3.
    SqliteTooOld { version: String },
    /// SQLite rejected an open, pragma, or query.
    Sqlite(rusqlite::Error),
    /// SQLite reported a busy timeout that cannot be a duration.
    InvalidBusyTimeout { millis: i64 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SqliteTooOld { version } => {
                write!(f, "linked sqlite {version} is older than 3.51.3")
            }
            Self::Sqlite(err) => write!(f, "{err}"),
            Self::InvalidBusyTimeout { millis } => {
                write!(f, "sqlite busy_timeout {millis} is not a valid duration")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SqliteTooOld { .. } | Self::InvalidBusyTimeout { .. } => None,
            Self::Sqlite(err) => Some(err),
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err)
    }
}

/// An open SQLite connection with OpenDisc defaults applied.
#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Database").finish_non_exhaustive()
    }
}

impl Database {
    /// Open `path` with WAL, foreign keys, a busy timeout, and the auth schema.
    pub fn open(path: &Path) -> Result<Self, Error> {
        ensure_sqlite_version()?;
        let conn = Connection::open(path)?;
        configure_connection(&conn)?;
        migrate(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Current `PRAGMA journal_mode` value.
    pub fn journal_mode(&self) -> Result<String, Error> {
        let conn = self.lock();
        let mode = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        Ok(mode)
    }

    /// Whether `PRAGMA foreign_keys` is on.
    pub fn foreign_keys_enabled(&self) -> Result<bool, Error> {
        let conn = self.lock();
        let enabled: i64 = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
        Ok(enabled == 1)
    }

    /// Current busy timeout.
    pub fn busy_timeout(&self) -> Result<Duration, Error> {
        let conn = self.lock();
        let millis: i64 = conn.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        duration_from_busy_timeout_millis(millis)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn immediate_transaction(conn: &mut Connection) -> Result<Transaction<'_>, Error> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Ok(tx)
    }
}

fn duration_from_busy_timeout_millis(millis: i64) -> Result<Duration, Error> {
    let millis_u64 = u64::try_from(millis).map_err(|_| Error::InvalidBusyTimeout { millis })?;
    Ok(Duration::from_millis(millis_u64))
}

fn ensure_sqlite_version() -> Result<(), Error> {
    ensure_sqlite_version_at(rusqlite::version_number(), rusqlite::version())
}

fn ensure_sqlite_version_at(version_number: i32, version: &str) -> Result<(), Error> {
    if version_number < MIN_SQLITE_VERSION {
        return Err(Error::SqliteTooOld {
            version: version.to_owned(),
        });
    }
    Ok(())
}

fn configure_connection(conn: &Connection) -> Result<(), Error> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    Ok(())
}

fn migrate(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(SCHEMA)?;
    ensure_session_csrf_column(conn)?;
    Ok(())
}

fn ensure_session_csrf_column(conn: &Connection) -> Result<(), Error> {
    let mut stmt = conn.prepare("PRAGMA table_info(sessions)")?;
    let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for name in names {
        if name? == "csrf_token" {
            return Ok(());
        }
    }
    conn.execute(
        "ALTER TABLE sessions ADD COLUMN csrf_token TEXT NOT NULL DEFAULT ''",
        [],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn rejects_sqlite_older_than_wal_fix() {
        let err = ensure_sqlite_version_at(3_051_002, "3.51.2").expect_err("old sqlite");
        assert!(matches!(err, Error::SqliteTooOld { .. }));
        assert_eq!(err.to_string(), "linked sqlite 3.51.2 is older than 3.51.3");
        assert!(err.source().is_none());
    }

    #[test]
    fn accepts_sqlite_with_wal_fix() {
        ensure_sqlite_version_at(3_051_003, "3.51.3").expect("current sqlite");
    }

    #[test]
    fn sqlite_error_display_and_source() {
        let err = Error::from(rusqlite::Error::InvalidQuery);
        assert!(!err.to_string().is_empty());
        assert!(err.source().is_some());
    }

    #[test]
    fn invalid_busy_timeout_display() {
        let err = Error::InvalidBusyTimeout { millis: -1 };
        assert_eq!(
            err.to_string(),
            "sqlite busy_timeout -1 is not a valid duration"
        );
        assert!(err.source().is_none());
    }

    #[test]
    fn rejects_negative_busy_timeout() {
        let err = duration_from_busy_timeout_millis(-1).expect_err("negative timeout");
        assert!(matches!(err, Error::InvalidBusyTimeout { millis: -1 }));
    }

    #[test]
    fn debug_does_not_print_connection_state() {
        let file = tempfile::NamedTempFile::new().expect("temp database file");
        let db = Database::open(file.path()).expect("open database");
        let debug = format!("{db:?}");
        assert!(debug.contains("Database"));
    }

    #[test]
    fn migrates_sessions_table_without_csrf_token() {
        let file = tempfile::NamedTempFile::new().expect("temp database file");
        {
            let conn = rusqlite::Connection::open(file.path()).expect("raw sqlite");
            conn.execute_batch(
                "CREATE TABLE sessions (
                    verifier TEXT PRIMARY KEY NOT NULL,
                    user_id TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    last_seen_at INTEGER NOT NULL,
                    absolute_expires_at INTEGER NOT NULL
                );",
            )
            .expect("old sessions table");
        }
        let db = Database::open(file.path()).expect("migrate");
        let conn = db.lock();
        let mut stmt = conn
            .prepare("PRAGMA table_info(sessions)")
            .expect("table info");
        let names: Vec<String> = stmt
            .query_map([], |row| row.get(1))
            .expect("names")
            .map(|name| name.expect("name"))
            .collect();
        assert!(names.iter().any(|name| name == "csrf_token"));
    }
}
