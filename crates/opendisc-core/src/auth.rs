use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::db::{Database, Error as DbError};

/// External login provider name stored for WorkOS AuthKit users.
pub const WORKOS_PROVIDER: &str = "workos";

/// Idle timeout for an OpenDisc session, in seconds (7 days).
pub const IDLE_TIMEOUT_SECS: i64 = 7 * 24 * 60 * 60;

/// Absolute timeout for an OpenDisc session, in seconds (30 days).
pub const ABSOLUTE_TIMEOUT_SECS: i64 = 30 * 24 * 60 * 60;

const SESSION_SECRET_BYTES: usize = 32;
const USER_ID_BYTES: usize = 16;

/// Clock used for session idle and absolute timeouts.
pub trait Clock: Send + Sync {
    /// Seconds since the Unix epoch.
    fn unix_seconds(&self) -> i64;
}

/// Wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_seconds(&self) -> i64 {
        unix_seconds_from(SystemTime::now())
    }
}

fn unix_seconds_from(now: SystemTime) -> i64 {
    match now.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Fill a buffer with CSPRNG bytes.
pub trait Random: Send + Sync {
    /// Fill `buf` with random bytes.
    fn fill(&self, buf: &mut [u8]) -> Result<(), AuthError>;
}

/// Operating-system CSPRNG.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsRandom;

impl Random for OsRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), AuthError> {
        getrandom::fill(buf).map_err(|_| AuthError::Random)
    }
}

/// Failures while creating or reading OpenDisc users and sessions.
#[derive(Debug)]
pub enum AuthError {
    /// SQLite rejected a read or write.
    Database(DbError),
    /// The CSPRNG failed.
    Random,
    /// The presented session is missing, expired, or unknown.
    InvalidSession,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(err) => write!(f, "{err}"),
            Self::Random => write!(f, "csprng failed"),
            Self::InvalidSession => write!(f, "invalid session"),
        }
    }
}

impl std::error::Error for AuthError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(err) => Some(err),
            Self::Random | Self::InvalidSession => None,
        }
    }
}

impl From<DbError> for AuthError {
    fn from(err: DbError) -> Self {
        Self::Database(err)
    }
}

impl From<rusqlite::Error> for AuthError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Database(DbError::from(err))
    }
}

/// OpenDisc user returned for a live session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionUser {
    /// OpenDisc user id. This is not the WorkOS user id.
    pub user_id: String,
}

/// Session issued after a successful login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedSession {
    /// Opaque session secret for the client. The server stores only a verifier.
    pub session: String,
    /// OpenDisc user id.
    pub user_id: String,
    /// CSRF token for cookie-authenticated writes.
    pub csrf_token: String,
}

/// Domain handle for users, sessions, and scoring.
#[derive(Clone)]
pub struct Core {
    pub(crate) db: Database,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) random: Arc<dyn Random>,
    pub(crate) events: Arc<crate::score::EventBus>,
}

impl fmt::Debug for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Core").finish_non_exhaustive()
    }
}

impl Core {
    /// Open the domain core on `path` with the system clock and OS CSPRNG.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        Ok(Self {
            db: Database::open(path)?,
            clock: Arc::new(SystemClock),
            random: Arc::new(OsRandom),
            events: Arc::new(crate::score::EventBus::new()),
        })
    }

    /// Open the domain core with injected clock and RNG, for tests.
    pub fn open_with(
        path: &Path,
        clock: Arc<dyn Clock>,
        random: Arc<dyn Random>,
    ) -> Result<Self, DbError> {
        Ok(Self {
            db: Database::open(path)?,
            clock,
            random,
            events: Arc::new(crate::score::EventBus::new()),
        })
    }

    /// Borrow the embedded database.
    #[must_use]
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Find or create the OpenDisc user for a verified external login, then issue a session.
    pub fn login_with_external(
        &self,
        provider: &str,
        subject: &str,
    ) -> Result<IssuedSession, AuthError> {
        if subject.is_empty() {
            return Err(AuthError::InvalidSession);
        }
        let now = self.clock.unix_seconds();
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        let user_id = match lookup_user_id(&tx, provider, subject)? {
            Some(user_id) => user_id,
            None => create_user_for_login(&tx, provider, subject, now, self.random.as_ref())?,
        };
        let issued = insert_session(&tx, &user_id, now, self.random.as_ref())?;
        tx.commit()?;
        Ok(issued)
    }

    /// Return the session user when `session` is a live OpenDisc session.
    pub fn session_user(&self, session: &str) -> Result<SessionUser, AuthError> {
        if session.is_empty() {
            return Err(AuthError::InvalidSession);
        }
        let now = self.clock.unix_seconds();
        let verifier = session_verifier(session);
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        let row = tx
            .query_row(
                "SELECT user_id, last_seen_at, absolute_expires_at FROM sessions WHERE verifier = ?1",
                params![verifier],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((user_id, last_seen_at, absolute_expires_at)) = row else {
            return Err(AuthError::InvalidSession);
        };
        if session_expired(now, last_seen_at, absolute_expires_at) {
            tx.execute(
                "DELETE FROM sessions WHERE verifier = ?1",
                params![verifier],
            )?;
            tx.commit()?;
            return Err(AuthError::InvalidSession);
        }
        tx.execute(
            "UPDATE sessions SET last_seen_at = ?1 WHERE verifier = ?2",
            params![now, verifier],
        )?;
        tx.commit()?;
        Ok(SessionUser { user_id })
    }

    /// Return the CSRF token stored for a live session.
    ///
    /// Sessions created before CSRF tokens were stored have an empty value.
    /// The first lookup mints and stores a token so those sessions keep working.
    pub fn session_csrf_token(&self, session: &str) -> Result<String, AuthError> {
        if session.is_empty() {
            return Err(AuthError::InvalidSession);
        }
        let verifier = session_verifier(session);
        let token: Option<String> = {
            let conn = self.db.lock();
            conn.query_row(
                "SELECT csrf_token FROM sessions WHERE verifier = ?1",
                params![verifier],
                |row| row.get(0),
            )
            .optional()?
        };
        match token {
            Some(token) if !token.is_empty() => {
                self.session_user(session)?;
                Ok(token)
            }
            Some(_) => {
                self.session_user(session)?;
                let csrf_token = random_session_secret(self.random.as_ref())?;
                let conn = self.db.lock();
                conn.execute(
                    "UPDATE sessions SET csrf_token = ?1 WHERE verifier = ?2 AND csrf_token = ''",
                    params![csrf_token, verifier],
                )?;
                let stored: String = conn.query_row(
                    "SELECT csrf_token FROM sessions WHERE verifier = ?1",
                    params![verifier],
                    |row| row.get(0),
                )?;
                if stored.is_empty() {
                    Err(AuthError::InvalidSession)
                } else {
                    Ok(stored)
                }
            }
            None => Err(AuthError::InvalidSession),
        }
    }

    /// Accept `csrf` when it matches the live session's stored CSRF token.
    pub fn verify_csrf(&self, session: &str, csrf: &str) -> Result<(), AuthError> {
        if csrf.is_empty() {
            return Err(AuthError::InvalidSession);
        }
        let stored = self.session_csrf_token(session)?;
        if stored == csrf {
            Ok(())
        } else {
            Err(AuthError::InvalidSession)
        }
    }

    /// Delete the server-side session for `session`.
    pub fn logout(&self, session: &str) -> Result<(), AuthError> {
        if session.is_empty() {
            return Err(AuthError::InvalidSession);
        }
        let _ = self.clock.unix_seconds();
        let verifier = session_verifier(session);
        let mut conn = self.db.lock();
        let tx = Database::immediate_transaction(&mut conn)?;
        let deleted = tx.execute(
            "DELETE FROM sessions WHERE verifier = ?1",
            params![verifier],
        )?;
        tx.commit()?;
        if deleted == 0 {
            return Err(AuthError::InvalidSession);
        }
        Ok(())
    }
}

fn lookup_user_id(
    tx: &rusqlite::Transaction<'_>,
    provider: &str,
    subject: &str,
) -> Result<Option<String>, AuthError> {
    let user_id = tx
        .query_row(
            "SELECT user_id FROM external_logins WHERE provider = ?1 AND subject = ?2",
            params![provider, subject],
            |row| row.get(0),
        )
        .optional()?;
    Ok(user_id)
}

fn create_user_for_login(
    tx: &rusqlite::Transaction<'_>,
    provider: &str,
    subject: &str,
    now: i64,
    random: &dyn Random,
) -> Result<String, AuthError> {
    let user_id = random_hex(random, USER_ID_BYTES)?;
    tx.execute(
        "INSERT INTO users (id, created_at) VALUES (?1, ?2)",
        params![user_id, now],
    )?;
    match tx.execute(
        "INSERT INTO external_logins (provider, subject, user_id) VALUES (?1, ?2, ?3)",
        params![provider, subject, user_id],
    ) {
        Ok(_) => Ok(user_id),
        Err(err) if is_constraint(&err) => {
            tx.execute("DELETE FROM users WHERE id = ?1", params![user_id])?;
            match lookup_user_id(tx, provider, subject)? {
                Some(existing) => Ok(existing),
                None => Err(err.into()),
            }
        }
        Err(err) => Err(err.into()),
    }
}

fn insert_session(
    tx: &rusqlite::Transaction<'_>,
    user_id: &str,
    now: i64,
    random: &dyn Random,
) -> Result<IssuedSession, AuthError> {
    let session = random_session_secret(random)?;
    let csrf_token = random_session_secret(random)?;
    let verifier = session_verifier(&session);
    tx.execute(
        "INSERT INTO sessions (verifier, user_id, created_at, last_seen_at, absolute_expires_at, csrf_token)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            verifier,
            user_id,
            now,
            now,
            now.saturating_add(ABSOLUTE_TIMEOUT_SECS),
            csrf_token
        ],
    )?;
    Ok(IssuedSession {
        session,
        user_id: user_id.to_owned(),
        csrf_token,
    })
}

fn session_expired(now: i64, last_seen_at: i64, absolute_expires_at: i64) -> bool {
    now >= absolute_expires_at || now.saturating_sub(last_seen_at) >= IDLE_TIMEOUT_SECS
}

fn session_verifier(session: &str) -> String {
    hex::encode(Sha256::digest(session.as_bytes()))
}

fn random_session_secret(random: &dyn Random) -> Result<String, AuthError> {
    let mut bytes = [0_u8; SESSION_SECRET_BYTES];
    random.fill(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn random_hex(random: &dyn Random, len: usize) -> Result<String, AuthError> {
    let mut bytes = vec![0_u8; len];
    random.fill(&mut bytes)?;
    Ok(hex::encode(bytes))
}

fn is_constraint(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    use tempfile::NamedTempFile;

    struct FakeClock {
        now: AtomicI64,
    }

    impl FakeClock {
        fn new(now: i64) -> Self {
            Self {
                now: AtomicI64::new(now),
            }
        }

        fn set(&self, now: i64) {
            self.now.store(now, Ordering::SeqCst);
        }
    }

    impl Clock for FakeClock {
        fn unix_seconds(&self) -> i64 {
            self.now.load(Ordering::SeqCst)
        }
    }

    struct FailingRandom;

    impl Random for FailingRandom {
        fn fill(&self, _buf: &mut [u8]) -> Result<(), AuthError> {
            Err(AuthError::Random)
        }
    }

    fn open_core() -> (NamedTempFile, Core, Arc<FakeClock>) {
        let file = NamedTempFile::new().expect("temp database file");
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let core = Core::open_with(file.path(), clock.clone(), Arc::new(OsRandom)).expect("core");
        (file, core, clock)
    }

    #[test]
    fn login_creates_opendisc_user_not_workos_id() {
        let (file, core, _clock) = open_core();
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        assert_ne!(issued.user_id, "user_workos_1");
        assert!(!issued.session.is_empty());
        assert!(!issued.csrf_token.is_empty());
        let user = core.session_user(&issued.session).expect("session");
        assert_eq!(user.user_id, issued.user_id);
        assert_eq!(
            core.session_csrf_token(&issued.session).expect("csrf"),
            issued.csrf_token
        );
        core.verify_csrf(&issued.session, &issued.csrf_token)
            .expect("csrf matches");
        assert!(matches!(
            core.verify_csrf(&issued.session, "wrong"),
            Err(AuthError::InvalidSession)
        ));
        assert!(matches!(
            core.verify_csrf(&issued.session, ""),
            Err(AuthError::InvalidSession)
        ));
        assert!(matches!(
            core.session_csrf_token(""),
            Err(AuthError::InvalidSession)
        ));
        assert!(matches!(
            core.session_csrf_token("missing-session"),
            Err(AuthError::InvalidSession)
        ));
        {
            let conn = rusqlite::Connection::open(file.path()).expect("second connection");
            conn.execute("UPDATE sessions SET csrf_token = ''", [])
                .expect("clear csrf");
        }
        let minted = core
            .session_csrf_token(&issued.session)
            .expect("mint csrf for a migrated session");
        assert!(!minted.is_empty());
        assert_ne!(minted, issued.csrf_token);
        assert_eq!(
            core.session_csrf_token(&issued.session).expect("csrf"),
            minted
        );
        core.verify_csrf(&issued.session, &minted)
            .expect("minted csrf matches");
        {
            let conn = rusqlite::Connection::open(file.path()).expect("second connection");
            conn.execute("UPDATE sessions SET csrf_token = ''", [])
                .expect("clear csrf again");
        }
        let failing = Core::open_with(
            file.path(),
            Arc::new(FakeClock::new(1_700_000_000)),
            Arc::new(FailingRandom),
        )
        .expect("core with failing random");
        assert!(matches!(
            failing.session_csrf_token(&issued.session),
            Err(AuthError::Random)
        ));
        {
            let conn = rusqlite::Connection::open(file.path()).expect("second connection");
            conn.execute_batch(
                "CREATE TRIGGER clear_minted_csrf AFTER UPDATE OF csrf_token ON sessions
                 WHEN NEW.csrf_token != ''
                 BEGIN
                   UPDATE sessions SET csrf_token = '' WHERE verifier = NEW.verifier;
                 END;",
            )
            .expect("csrf wipe trigger");
        }
        assert!(matches!(
            core.session_csrf_token(&issued.session),
            Err(AuthError::InvalidSession)
        ));
        {
            let conn = rusqlite::Connection::open(file.path()).expect("second connection");
            conn.execute_batch(
                "DROP TRIGGER clear_minted_csrf;
                 UPDATE sessions SET csrf_token = '';
                 CREATE TRIGGER drop_session_after_csrf AFTER UPDATE OF csrf_token ON sessions
                 BEGIN
                   DELETE FROM sessions WHERE verifier = NEW.verifier;
                 END;",
            )
            .expect("csrf delete trigger");
        }
        assert!(matches!(
            core.session_csrf_token(&issued.session),
            Err(AuthError::Database(_))
        ));
        {
            let conn = core.database().lock();
            conn.execute_batch("ALTER TABLE sessions DROP COLUMN csrf_token")
                .expect("drop csrf column");
        }
        assert!(matches!(
            core.session_csrf_token(&issued.session),
            Err(AuthError::Database(_))
        ));
    }

    #[test]
    fn second_login_reuses_opendisc_user() {
        let (_file, core, _clock) = open_core();
        let first = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("first login");
        let second = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("second login");
        assert_eq!(first.user_id, second.user_id);
        assert_ne!(first.session, second.session);
    }

    #[test]
    fn logout_deletes_server_side_session() {
        let (_file, core, _clock) = open_core();
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        core.logout(&issued.session).expect("logout");
        let err = core
            .session_user(&issued.session)
            .expect_err("session gone");
        assert!(matches!(err, AuthError::InvalidSession));
    }

    #[test]
    fn rejects_empty_subject_and_session() {
        let (_file, core, _clock) = open_core();
        assert!(matches!(
            core.login_with_external(WORKOS_PROVIDER, ""),
            Err(AuthError::InvalidSession)
        ));
        assert!(matches!(
            core.session_user(""),
            Err(AuthError::InvalidSession)
        ));
        assert!(matches!(core.logout(""), Err(AuthError::InvalidSession)));
        assert!(matches!(
            core.logout("missing"),
            Err(AuthError::InvalidSession)
        ));
    }

    #[test]
    fn idle_timeout_expires_session() {
        let (_file, core, clock) = open_core();
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        clock.set(1_700_000_000 + IDLE_TIMEOUT_SECS);
        let err = core
            .session_user(&issued.session)
            .expect_err("idle timeout");
        assert!(matches!(err, AuthError::InvalidSession));
    }

    #[test]
    fn absolute_timeout_expires_session() {
        let (_file, core, clock) = open_core();
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        clock.set(1_700_000_000 + ABSOLUTE_TIMEOUT_SECS);
        let err = core
            .session_user(&issued.session)
            .expect_err("absolute timeout");
        assert!(matches!(err, AuthError::InvalidSession));
    }

    #[test]
    fn session_lookup_refreshes_idle_timer() {
        let (_file, core, clock) = open_core();
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        clock.set(1_700_000_000 + IDLE_TIMEOUT_SECS - 1);
        core.session_user(&issued.session).expect("still live");
        clock.set(1_700_000_000 + IDLE_TIMEOUT_SECS - 1 + IDLE_TIMEOUT_SECS - 1);
        core.session_user(&issued.session)
            .expect("idle timer slid forward");
    }

    #[test]
    fn stores_verifier_not_raw_session() {
        let (_file, core, _clock) = open_core();
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        let conn = core.database().lock();
        let stored: String = conn
            .query_row("SELECT verifier FROM sessions", [], |row| row.get(0))
            .expect("verifier");
        assert_ne!(stored, issued.session);
        assert_eq!(stored, session_verifier(&issued.session));
        let raw_hits: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE verifier = ?1",
                params![issued.session],
                |row| row.get(0),
            )
            .expect("raw lookup");
        assert_eq!(raw_hits, 0);
    }

    #[test]
    fn random_failure_surfaces() {
        let file = NamedTempFile::new().expect("temp database file");
        let core = Core::open_with(
            file.path(),
            Arc::new(FakeClock::new(1)),
            Arc::new(FailingRandom),
        )
        .expect("core");
        let err = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect_err("random");
        assert!(matches!(err, AuthError::Random));
        assert_eq!(err.to_string(), "csprng failed");
        assert!(std::error::Error::source(&err).is_none());
    }

    #[test]
    fn sqlite_error_after_schema_drop() {
        let (_file, core, _clock) = open_core();
        {
            let conn = core.database().lock();
            conn.execute_batch(
                "DROP TABLE sessions; DROP TABLE external_logins; DROP TABLE users;",
            )
            .expect("drop schema");
        }
        let err = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect_err("missing table");
        assert!(matches!(err, AuthError::Database(_)));
        assert!(!err.to_string().is_empty());
        assert!(std::error::Error::source(&err).is_some());

        let err = core.session_user("abc").expect_err("missing table");
        assert!(matches!(err, AuthError::Database(_)));
        let err = core.logout("abc").expect_err("missing table");
        assert!(matches!(err, AuthError::Database(_)));
    }

    #[test]
    fn constraint_retry_loads_existing_user() {
        let (_file, core, _clock) = open_core();
        let first = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        let mut conn = core.database().lock();
        let tx = Database::immediate_transaction(&mut conn).expect("tx");
        let user_id = create_user_for_login(
            &tx,
            WORKOS_PROVIDER,
            "user_workos_1",
            1_700_000_000,
            &OsRandom,
        )
        .expect("constraint retry");
        tx.commit().expect("commit");
        assert_eq!(user_id, first.user_id);
    }

    #[test]
    fn constraint_without_existing_login_returns_database_error() {
        let (_file, core, _clock) = open_core();
        let mut conn = core.database().lock();
        conn.execute_batch(
            "CREATE TRIGGER fail_login BEFORE INSERT ON external_logins
             BEGIN
               SELECT RAISE(ABORT, 'forced constraint');
             END;",
        )
        .expect("trigger");
        let tx = Database::immediate_transaction(&mut conn).expect("tx");
        let err = create_user_for_login(&tx, WORKOS_PROVIDER, "boom", 1, &OsRandom)
            .expect_err("forced constraint");
        assert!(matches!(err, AuthError::Database(_)));
    }

    #[test]
    fn system_clock_and_os_random_work() {
        let now = SystemClock.unix_seconds();
        assert!(now > 0);
        let mut buf = [0_u8; 8];
        OsRandom.fill(&mut buf).expect("os random");
        let file = NamedTempFile::new().expect("temp database file");
        let core = Core::open(file.path()).expect("open");
        let issued = core
            .login_with_external(WORKOS_PROVIDER, "user_workos_1")
            .expect("login");
        core.session_user(&issued.session).expect("session");
        let debug = format!("{core:?}");
        assert!(debug.contains("Core"));
        assert_eq!(
            core.database()
                .journal_mode()
                .expect("wal")
                .to_ascii_lowercase(),
            "wal"
        );
    }

    #[test]
    fn unix_seconds_from_handles_pre_epoch() {
        let before_epoch = UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(1))
            .expect("pre-epoch");
        assert_eq!(unix_seconds_from(before_epoch), 0);
        assert!(unix_seconds_from(SystemTime::now()) > 0);
    }

    #[test]
    fn auth_error_from_db_error() {
        let err = AuthError::from(DbError::InvalidBusyTimeout { millis: -1 });
        assert!(matches!(err, AuthError::Database(_)));
    }

    #[test]
    fn create_user_surfaces_non_constraint_insert_error() {
        let (_file, core, _clock) = open_core();
        let mut conn = core.database().lock();
        conn.execute_batch("DROP TABLE external_logins")
            .expect("drop logins");
        let tx = Database::immediate_transaction(&mut conn).expect("tx");
        let err = create_user_for_login(&tx, WORKOS_PROVIDER, "user_workos_1", 1, &OsRandom)
            .expect_err("missing table");
        assert!(matches!(err, AuthError::Database(_)));
    }

    #[test]
    fn invalid_session_display() {
        let err = AuthError::InvalidSession;
        assert_eq!(err.to_string(), "invalid session");
        assert!(std::error::Error::source(&err).is_none());
    }

    #[test]
    fn is_constraint_detects_unique_violation() {
        let file = NamedTempFile::new().expect("temp database file");
        let db = Database::open(file.path()).expect("db");
        let conn = db.lock();
        conn.execute("INSERT INTO users (id, created_at) VALUES ('u1', 1)", [])
            .expect("insert");
        let err = conn
            .execute("INSERT INTO users (id, created_at) VALUES ('u1', 1)", [])
            .expect_err("duplicate");
        assert!(is_constraint(&err));
        assert!(!is_constraint(&rusqlite::Error::InvalidQuery));
    }
}
