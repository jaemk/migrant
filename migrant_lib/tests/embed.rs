//! `embed_migrations!` against an in-memory sqlite database.
#![cfg(all(feature = "embed", feature = "sqlite"))]

use migrant_lib::{
    discover_migrations, embed_migrations, Config, Direction, Migratable, Migrator, Settings,
};

fn memory_settings() -> Settings {
    Settings::configure_sqlite().memory().build().unwrap()
}

#[test]
fn embedded_directory_applies_like_the_files_on_disk() {
    let config = Config::with_settings(memory_settings())
        .use_cli_compatible_tags(true)
        .use_migrations(&embed_migrations!("tests/embed_migrations"))
        .unwrap();

    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(
        report.tags(),
        [
            "20240101000000_create-users",
            "20240102000000_users_name_index",
            "20240103000000_seed-users",
        ]
    );
    assert_eq!(report.repeatable_tags(), ["20240103000000_seed-users"]);
    let users: i64 = {
        let handle = config.sqlite_connection().unwrap();
        let conn = handle.lock().unwrap();
        conn.query_row("select count(*) from users", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(users, 1);

    // The same directory read at runtime is the same migration set: nothing
    // pending and no checksum drift against what the embedded run recorded.
    let files: Vec<Box<dyn Migratable>> = discover_migrations("tests/embed_migrations")
        .unwrap()
        .into_iter()
        .map(|m| m.boxed())
        .collect();
    let on_disk = config.clone().use_migrations(&files).unwrap();
    let statuses = on_disk.migration_statuses().unwrap();
    assert_eq!(statuses.len(), 3);
    assert!(statuses.iter().all(|s| s.applied() && !s.drifted()));
    assert!(statuses[2].repeatable());
}

/// docs/src/recipes.md: testing an application's migrations
#[test]
fn recipe_applying_and_reverting_embedded_migrations() -> migrant_lib::Result<()> {
    let config = Config::with_settings(Settings::configure_sqlite().memory().build()?)
        .use_cli_compatible_tags(true)
        .use_migrations(embed_migrations!("tests/embed_migrations"))?;
    Migrator::with_config(&config).apply()?;
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()?;
    let report = Migrator::with_config(&config).apply()?;
    assert_eq!(report.tags().len(), 2);
    Ok(())
}

/// docs/src/recipes.md: applying embedded migrations when an application starts
#[cfg(feature = "tokio")]
#[test]
fn recipe_applying_embedded_migrations_at_startup() {
    async fn migrate(database_url: &str) -> migrant_lib::Result<()> {
        let config = Config::with_settings(Settings::from_url(database_url)?)
            .use_cli_compatible_tags(true)
            .use_migrations(embed_migrations!("tests/embed_migrations"))?;
        Migrator::with_config(&config).apply_async().await?;
        Ok(())
    }
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(migrate("sqlite::memory:"))
        .unwrap();
}

#[test]
fn embedded_directives_and_optional_down_apply() {
    let migrations = embed_migrations!("tests/embed_migrations");
    let tags: Vec<&str> = migrations.iter().map(|m| m.tag()).collect();
    assert_eq!(
        tags,
        [
            "20240101000000_create-users",
            "20240102000000_users_name_index",
            "20240103000000_seed-users",
        ]
    );
    assert!(migrations[0].use_transaction(Direction::Up));
    assert!(!migrations[1].use_transaction(Direction::Up));
    assert!(migrations[1].use_transaction(Direction::Down));
    assert!(migrations[2].is_repeatable());
    assert!(!migrations[2].defines_down());
    assert_eq!(
        migrations[0].checksum(),
        discover_migrations("tests/embed_migrations").unwrap()[0].checksum()
    );
}
