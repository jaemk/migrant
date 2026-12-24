//! The `*_async` methods of `Config` and `Migrator` from a tokio runtime.
#![cfg(all(feature = "tokio", feature = "sqlite"))]

use migrant_lib::{Config, Direction, EmbeddedMigration, Migrator, Settings};

fn migrations() -> Vec<Box<dyn migrant_lib::Migratable>> {
    vec![EmbeddedMigration::with_tag("async-create-widgets")
        .up("create table async_widgets (id integer primary key);")
        .down("drop table async_widgets;")
        .boxed()]
}

#[tokio::test(flavor = "current_thread")]
async fn sqlite_applies_and_reverts_from_a_runtime_thread() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(migrations())
        .unwrap();
    assert!(config.setup_async().await.unwrap());
    let plan = Migrator::with_config(&config).plan_async().await.unwrap();
    assert_eq!(plan.tags(), ["async-create-widgets"]);
    let down = Migrator::with_config(&config).direction(Direction::Down);
    let plan = down.plan_after_async(&plan).await.unwrap();
    assert_eq!(plan.tags(), ["async-create-widgets"]);
    let pending = config.pending_migrations_async().await.unwrap();
    assert_eq!(pending, ["async-create-widgets"]);

    let report = Migrator::with_config(&config).apply_async().await.unwrap();
    assert_eq!(report.tags(), ["async-create-widgets"]);
    // Reloading keeps the in-memory database.
    let config = config.reload_async().await.unwrap();
    assert!(config.migration_statuses_async().await.unwrap()[0].applied());
    let applied = config.applied_migrations_async().await.unwrap();
    assert_eq!(applied[0].tag(), "async-create-widgets");

    // The applied migration is gone.
    let empty = config.clone().use_migrations([]).unwrap();
    let repairs = empty.repairs_async().await.unwrap();
    assert_eq!(repairs[0].tag(), "async-create-widgets");
    let err = empty.check_async().await.unwrap_err();
    assert!(err.is_migration_not_found(), "{err:?}");

    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply_async()
        .await
        .unwrap();
    assert_eq!(report.tags(), ["async-create-widgets"]);

    // Nothing is recorded for the repair to forget any more.
    let migrator = Migrator::with_config(&empty);
    let err = migrator.clone().repair_async(&repairs).await.unwrap_err();
    assert!(err.is_migration(), "{err:?}");
    migrator.repair_async(&[]).await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn sqlite_repairs_from_a_runtime_thread() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(migrations())
        .unwrap();
    Migrator::with_config(&config).apply_async().await.unwrap();
    let config = config.use_migrations([]).unwrap();
    let repairs = config.repairs_async().await.unwrap();
    Migrator::with_config(&config)
        .repair_async(&repairs)
        .await
        .unwrap();
    assert!(config.applied_migrations_async().await.unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn a_panicking_migration_resumes_on_the_task() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let boom = migrant_lib::FnMigration::with_tag("async-boom")
        .up(|_: migrant_lib::ConnConfig| -> Result<(), migrant_lib::BoxError> { panic!("boom") });
    let config = Config::with_settings(settings)
        .use_migrations(&[boom.boxed()])
        .unwrap();
    config.setup_async().await.unwrap();
    let task = tokio::spawn(Migrator::with_config(&config).apply_async());
    let err = task.await.unwrap_err();
    assert!(err.is_panic(), "{err:?}");
}

/// The postgres driver runs its own runtime, so a blocking call from a runtime
/// thread panics; the async methods move it to the blocking pool. Needs
/// `POSTGRES_TEST_CONN_STR`.
#[cfg(feature = "postgres")]
#[tokio::test(flavor = "current_thread")]
async fn postgres_applies_from_a_runtime_thread() {
    let Ok(conn_str) = std::env::var("POSTGRES_TEST_CONN_STR") else {
        eprintln!("POSTGRES_TEST_CONN_STR not set, skipping");
        return;
    };
    let url = url::Url::parse(&conn_str).unwrap();
    let settings = Settings::configure_postgres()
        .database_name(url.path().trim_start_matches('/'))
        .database_user(url.username())
        .database_password(url.password().unwrap_or_default())
        .database_host(url.host_str().unwrap())
        .database_port(url.port().unwrap_or(5432))
        .build()
        .unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(migrations())
        .unwrap();
    config.setup_async().await.unwrap();

    // At the same time on one connection, which none of them closes on another.
    let status = |config: Config| async move { config.migration_statuses_async().await };
    let run = |direction| {
        Migrator::with_config(&config)
            .direction(direction)
            .only(["async-create-widgets"])
            .allow_unknown_tags(true)
            .apply_async()
    };
    for _ in 0..10 {
        let (a, b, c, d) = tokio::join!(
            run(Direction::Up),
            status(config.clone()),
            run(Direction::Up),
            status(config.clone()),
        );
        assert_eq!(a.unwrap().len() + c.unwrap().len(), 1);
        b.and(d).unwrap();
        assert_eq!(run(Direction::Down).await.unwrap().len(), 1);
    }

    // Other test binaries share the database and its migrations table.
    let applied = Migrator::with_config(&config)
        .allow_unknown_tags(true)
        .apply_async()
        .await;
    // Queried here, and checked once the migration is reverted.
    let queries = async {
        let config = config.reload_async().await?;
        let _ = config.check_async().await;
        // Of other test binaries' migrations, which are not to be repaired.
        config.repairs_async().await?;
        Migrator::with_config(&config).repair_async(&[]).await?;
        Migrator::with_config(&config)
            .allow_unknown_tags(true)
            .plan_async()
            .await?;
        Ok::<_, migrant_lib::Error>((
            config.applied_migrations_async().await?,
            config.migration_statuses_async().await?,
            config.pending_migrations_async().await?,
        ))
    }
    .await;
    let reverted = Migrator::with_config(&config)
        .direction(Direction::Down)
        .allow_unknown_tags(true)
        .apply_async()
        .await;
    assert_eq!(applied.unwrap().tags(), ["async-create-widgets"]);
    assert_eq!(reverted.unwrap().tags(), ["async-create-widgets"]);
    let (applied, statuses, pending) = queries.unwrap();
    assert!(applied.iter().any(|m| m.tag() == "async-create-widgets"));
    assert!(statuses[0].applied());
    assert!(pending.is_empty(), "{pending:?}");
}
