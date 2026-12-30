use opendisc_api::{ApiConfig, DEFAULT_BIND, DEFAULT_DATABASE, bind_addr, bind_addr_from};

#[test]
fn bind_addr_defaults_when_unset() {
    if std::env::var_os("OPENDISC_BIND").is_none() {
        assert_eq!(bind_addr(), DEFAULT_BIND);
    }
}

#[test]
fn bind_addr_from_uses_override_or_default() {
    assert_eq!(bind_addr_from(None), DEFAULT_BIND);
    assert_eq!(bind_addr_from(Some(String::new())), DEFAULT_BIND);
    assert_eq!(
        bind_addr_from(Some("127.0.0.1:3456".to_owned())),
        "127.0.0.1:3456"
    );
}

#[test]
fn api_config_from_env_reads_database_default() {
    if std::env::var_os("OPENDISC_DATABASE").is_none() {
        assert_eq!(
            ApiConfig::from_env().database_path,
            std::path::PathBuf::from(DEFAULT_DATABASE)
        );
    }
}
