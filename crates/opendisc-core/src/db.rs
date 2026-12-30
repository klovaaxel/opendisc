use std::fmt;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

/// Minimum linked SQLite that includes the WAL-reset fix.
const MIN_SQLITE_VERSION: i32 = 3_051_003;
/// Busy wait stays under the API request timeout of 1 second.
const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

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
#[derive(Debug)]
pub struct Database {
    conn: Connection,
}

impl Database {
    /// Open `path` with WAL, foreign keys, and a busy timeout.
    pub fn open(path: &Path) -> Result<Self, Error> {
        ensure_sqlite_version()?;
        let conn = Connection::open(path)?;
        configure_connection(&conn)?;
        Ok(Self { conn })
    }

    /// Current `PRAGMA journal_mode` value.
    pub fn journal_mode(&self) -> Result<String, Error> {
        let mode = self
            .conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        Ok(mode)
    }

    /// Whether `PRAGMA foreign_keys` is on.
    pub fn foreign_keys_enabled(&self) -> Result<bool, Error> {
        let enabled: i64 = self
            .conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
        Ok(enabled == 1)
    }

    /// Current busy timeout.
    pub fn busy_timeout(&self) -> Result<Duration, Error> {
        let millis: i64 = self
            .conn
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        duration_from_busy_timeout_millis(millis)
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
}
