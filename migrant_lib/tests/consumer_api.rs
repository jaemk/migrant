//! Compile-level checks of the public API as a downstream crate uses it.
#![cfg(feature = "sqlite")]

use migrant_lib::*;

/// A glob import must leave a two-argument `Result` usable.
fn parse_port(s: &str) -> Result<u16, std::num::ParseIntError> {
    s.parse()
}

/// The crate's own one-argument form still defaults to `migrant_lib::Error`.
fn memory_settings() -> Result<Settings> {
    Settings::configure_sqlite().memory().build()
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
    let settings = Settings::configure_postgres()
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
        "postgres://app_user:secret@db.internal:5432/app"
    );

    Settings::configure_mysql()
        .database_name("app")
        .database_user("app_user")
        .database_password("secret")
        .build()
        .unwrap();

    let _: fn(&std::path::Path) -> SettingsFileInitializer = |dir| Config::init_in(dir);
}

#[test]
fn a_config_exposes_its_settings() {
    let settings = Settings::from_url("postgres://me:hunter2@db/app").unwrap();
    let config = Config::with_settings(settings);
    let settings: &Settings = config.settings();
    assert_eq!(settings.database_type(), DbKind::Postgres);
    assert_eq!(settings.database_host(), Some("db"));
    assert_eq!(settings.database_port(), Some(5432));
    assert_eq!(settings.ssl_cert_file(), None);
    assert_eq!(settings.database_params().count(), 0);
    assert!(!format!("{config:?}").contains("hunter2"));

    let url = "postgres://me@db/app?sslrootcert=certs/ca.pem&sslmode=require&application_name=app";
    let settings = Settings::from_url(url).unwrap();
    let cert = std::path::Path::new("certs/ca.pem");
    assert_eq!(settings.ssl_cert_file(), Some(cert), "as it was set");
    assert_eq!(
        settings.database_params().collect::<Vec<_>>(),
        [("application_name", "app"), ("sslmode", "require")]
    );

    let settings = memory_settings().unwrap();
    assert_eq!(settings.ssl_cert_file(), None);
    assert_eq!(settings.database_params().count(), 0);
}

#[test]
fn migrations_have_accessors() {
    // Not through `Migratable`, whose methods the glob import brings in.
    let embedded = EmbeddedMigration::with_tag("a").up("select 1;");
    assert_eq!(EmbeddedMigration::tag(&embedded), "a");
    assert_eq!(embedded.up_sql(), Some("select 1;"));
    assert_eq!(embedded.down_sql(), None);
    let embedded = embedded.down(String::from("select 2;"));
    assert_eq!(embedded.down_sql(), Some("select 2;"));

    let function = FnMigration::with_tag("b").up(noop);
    assert_eq!(FnMigration::tag(&function), "b");
}

#[test]
fn a_relative_ssl_cert_file_resolves_against_the_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Migrant.toml");
    let absolute = dir.path().join("abs.pem");
    for (cert, expected) in [
        ("certs/ca.pem", dir.path().join("certs/ca.pem")),
        (absolute.to_str().unwrap(), absolute.clone()),
    ] {
        // a literal string, for the backslashes in a Windows path
        std::fs::write(
            &path,
            format!("database_url = \"mysql://me@db/app\"\nssl_cert_file = '{cert}'\n"),
        )
        .unwrap();
        let config = Config::from_settings_file(&path).unwrap();
        assert_eq!(config.ssl_cert_file(), Some(expected));
    }
}

#[test]
fn a_relative_settings_path_gives_absolute_paths() {
    // Tests share the current directory, so this one uses a tracked file.
    let config = Config::from_settings_file("Migrant.toml").unwrap();
    assert!(config.migration_location().unwrap().is_absolute());
}

#[test]
fn directions_parse_and_print() {
    for direction in [Direction::Up, Direction::Down] {
        assert_eq!(
            direction.to_string().parse::<Direction>().unwrap(),
            direction
        );
    }
    assert_eq!("down".parse::<Direction>().unwrap(), Direction::Down);
    assert!("sideways".parse::<Direction>().unwrap_err().is_config());
}

#[test]
fn database_kinds_parse_and_print() {
    for kind in [DbKind::Sqlite, DbKind::Postgres, DbKind::MySql] {
        assert_eq!(kind.to_string().parse::<DbKind>().unwrap(), kind);
    }
    assert_eq!("MySQL".parse::<DbKind>().unwrap(), DbKind::MySql);
    let err = "oracle".parse::<DbKind>().unwrap_err();
    assert!(err.is_invalid_db_kind(), "{err:?}");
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

#[test]
fn initializer_writes_without_prompting() {
    let dir = tempfile::tempdir().unwrap();
    let initializer = Config::init_in(dir.path());
    assert_eq!(initializer.database_type(), None);
    let err = initializer.initialize().unwrap_err();
    assert!(err.is_config(), "{err:?}");
    assert!(!dir.path().join("Migrant.toml").exists());

    let initializer = Config::init_in(dir.path())
        .with_sqlite_options(Settings::configure_sqlite().database_path("db.sqlite"));
    assert_eq!(initializer.database_type(), Some(DbKind::Sqlite));
    let path = initializer.initialize().unwrap();
    assert_eq!(path, initializer.path());
    assert_eq!(path, dir.path().join("Migrant.toml"));

    let config = Config::from_settings_file(&path).unwrap();
    config.setup().unwrap();
    assert!(dir.path().join("db.sqlite").is_file());
}

#[test]
fn discover_migrations_lists_file_migrations() {
    let dir = tempfile::tempdir().unwrap();
    for (folder, down) in [
        ("20260102000000_second", false),
        ("20260101000000_first", true),
    ] {
        let d = dir.path().join(folder);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("up.sql"), "select 1;").unwrap();
        if down {
            std::fs::write(d.join("down.sql"), "select 1;").unwrap();
        }
    }

    let migrations = discover_migrations(dir.path()).unwrap();
    let tags = migrations.iter().map(|m| m.tag()).collect::<Vec<_>>();
    assert_eq!(tags, ["20260101000000_first", "20260102000000_second"]);
    let first = &migrations[0];
    assert_eq!(
        first.up_path(),
        Some(dir.path().join("20260101000000_first/up.sql").as_path())
    );
    assert!(first.down_path().is_some());
    assert_eq!(migrations[1].down_path(), None);
}
