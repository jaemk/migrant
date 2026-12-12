//! Compile-level checks of the public API as a downstream crate uses it.
#![cfg(feature = "sqlite")]

use migrant_lib::*;

/// A glob import must leave a two-argument `Result` usable.
fn parse_port(s: &str) -> Result<u16, std::num::ParseIntError> {
    s.parse()
}

/// The crate's own one-argument form still defaults to `migrant_lib::Error`.
fn memory_settings() -> Result<Settings> {
    SqliteSettingsBuilder::empty().memory().build()
}

#[test]
fn glob_import_keeps_two_argument_result() {
    assert_eq!(parse_port("5432").unwrap(), 5432);
}

#[test]
fn builders_are_reachable_from_the_root_and_take_owned_strings() {
    let name = String::from("app");
    let user = String::from("app_user");
    let password = String::from("secret");
    let host = String::from("db.internal");
    let settings = PostgresSettingsBuilder::empty()
        .database_name(name)
        .database_user(user)
        .database_password(password)
        .database_host(host)
        .database_port(5432)
        .build()
        .unwrap();
    let config = Config::with_settings(settings);
    // Every component is percent-encoded; the drivers decode it.
    assert_eq!(
        config.connect_string().unwrap(),
        "postgres://app%5Fuser:secret@db%2Einternal:5432/app"
    );

    MySqlSettingsBuilder::empty()
        .database_name("app")
        .database_user("app_user")
        .database_password("secret")
        .build()
        .unwrap();

    let _: fn(&std::path::Path) -> SettingsFileInitializer = |dir| Config::init_in(dir);
}

#[test]
fn config_setters_chain_onto_construction() {
    let config = Config::with_settings(memory_settings().unwrap())
        .use_cli_compatible_tags(true)
        .use_migrations(&[EmbeddedMigration::with_tag("20260101000000_create-users")
            .up("create table users (id integer primary key);")
            .down("drop table users;")
            .boxed()])
        .unwrap();
    assert!(config.is_cli_compatible());
    assert!(config.is_explicit());
    config.setup().unwrap();
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["20260101000000_create-users"]);
}
