use std::fmt;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

/// Minimum linked SQLite that includes the WAL-reset fix.
const MIN_SQLITE_VERSION: i32 = 3_051_003;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Failures while opening or inspecting the embedded database.
#[derive(Debug)]
pub enum Error {
    /// The linked SQLite library is older than 3.51.3.
    SqliteTooOld { version: String },
    /// SQLite rejected an open, pragma, or query.
    Sqlite(rusqlite::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SqliteTooOld { version } => {
                write!(f, "linked sqlite {version} is older than 3.51.3")
            }
            Self::Sqlite(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SqliteTooOld { .. } => None,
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
}

fn ensure_sqlite_version() -> Result<(), Error> {
    if rusqlite::version_number() < MIN_SQLITE_VERSION {
        return Err(Error::SqliteTooOld {
            version: rusqlite::version().to_owned(),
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
