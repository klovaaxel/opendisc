use opendisc_core::Database;
use tempfile::NamedTempFile;

#[test]
fn opened_connection_uses_wal_and_foreign_keys() {
    let file = NamedTempFile::new().expect("temp database file");
    let db = Database::open(file.path()).expect("open database");

    let journal_mode = db.journal_mode().expect("read journal_mode");
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    assert!(db.foreign_keys_enabled().expect("read foreign_keys"));
    assert_eq!(
        db.busy_timeout().expect("read busy_timeout"),
        std::time::Duration::from_millis(250)
    );
}

#[test]
fn open_fails_when_path_is_a_directory() {
    let dir = tempfile::tempdir().expect("temp directory");
    let err = Database::open(dir.path()).expect_err("directory is not a database file");
    assert!(!err.to_string().is_empty());
}
