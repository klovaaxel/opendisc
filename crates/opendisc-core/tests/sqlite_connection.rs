use opendisc_core::Database;
use tempfile::NamedTempFile;

#[test]
fn opened_connection_uses_wal_and_foreign_keys() {
    let file = NamedTempFile::new().expect("temp database file");
    let db = Database::open(file.path()).expect("open database");

    let journal_mode = db.journal_mode().expect("read journal_mode");
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    assert!(db.foreign_keys_enabled().expect("read foreign_keys"));
}
