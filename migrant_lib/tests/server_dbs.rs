//! End-to-end tests against server databases (postgres, mysql).
//!
//! These are skipped unless the corresponding connection string is provided:
//! `POSTGRES_TEST_CONN_STR` (e.g. `postgres://user:pass@localhost:5432/db`)
//! and `MYSQL_TEST_CONN_STR` (e.g. `mysql://user:pass@localhost:3306/db`).
#![cfg(any(feature = "postgres", feature = "mysql"))]

use migrant_lib::{Config, Direction, EmbeddedMigration, ForceMode, Migrator, Settings};

struct ConnParts {
    name: String,
    user: String,
    password: String,
    host: String,
    port: u16,
}

fn parse_conn_str(conn_str: &str, default_port: u16) -> ConnParts {
    let url = url::Url::parse(conn_str).expect("invalid test connection string");
    ConnParts {
        name: url.path().trim_start_matches('/').to_string(),
        user: url.username().to_string(),
        password: url.password().unwrap_or_default().to_string(),
        host: url.host_str().unwrap_or("localhost").to_string(),
        port: url.port().unwrap_or(default_port),
    }
}

fn apply_and_unapply(settings: &Settings) {
    // No `setup`: the migrations table is dropped before this phase, so the
    // first down run reverts nothing and the up run creates the table.
    let config = Config::with_settings(settings.clone());
    let config = config
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-users")
                .up("create table users (name varchar(64));")
                .down("drop table users;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-users")
                .up("insert into users (name) values ('james');")
                .down("delete from users where name = 'james';")
                .boxed(),
        ])
        .unwrap();

    // reset any state left over from a previous (failed) run
    let config = config.reload().unwrap();
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();

    let config = config.reload().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    let config = config.reload().unwrap();
    let statuses = config.migration_statuses().unwrap();
    assert_eq!(2, statuses.len());
    assert!(statuses.iter().all(|m| m.applied()));

    Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();

    let config = config.reload().unwrap();
    let statuses = config.migration_statuses().unwrap();
    assert!(statuses.iter().all(|m| !m.applied()));
}

/// An already-applied migration whose up-SQL later changes is detected as drift:
/// an up run aborts with `ChecksumMismatch` before applying, and
/// `allow_checksum_mismatch(true)` proceeds past it. The same SQL with other line
/// endings is not drift. Backend-agnostic, so it runs as a phase of both the
/// postgres and mysql end-to-end tests, sharing their database.
fn assert_checksum_drift_detected(settings: &Settings) {
    let config = Config::with_settings(settings.clone());
    config.setup().unwrap();
    // Saved by a Windows editor: a byte-order mark, which postgres itself
    // rejects, and `\r\n` line endings.
    let config = config
        .use_migrations(&[EmbeddedMigration::with_tag("drift-probe")
            .up("\u{feff}create table if not exists\r\ndrift_probe (x integer);\r\n")
            .down("drop table drift_probe;")
            .boxed()])
        .unwrap();
    let config = config.reload().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    // The same migration checked out with `\n` line endings is unchanged.
    let config = Config::with_settings(settings.clone())
        .use_migrations(&[EmbeddedMigration::with_tag("drift-probe")
            .up("create table if not exists\ndrift_probe (x integer);\n")
            .down("drop table drift_probe;")
            .boxed()])
        .unwrap();
    let report = Migrator::with_config(&config).apply().unwrap();
    assert!(report.is_empty());

    // Same tag, edited up-SQL: the recorded checksum no longer matches.
    let config = Config::with_settings(settings.clone())
        .use_migrations(&[EmbeddedMigration::with_tag("drift-probe")
            .up("create table if not exists drift_probe (x integer, y integer);")
            .down("drop table drift_probe;")
            .boxed()])
        .unwrap();
    let config = config.reload().unwrap();
    let err = Migrator::with_config(&config).all().apply().unwrap_err();
    assert!(
        err.is_checksum_mismatch(),
        "an edited already-applied migration must abort the run, got: {err:?}"
    );

    // Opting out bypasses the check; nothing is pending, so the run is a no-op.
    let report = Migrator::with_config(&config)
        .all()
        .allow_checksum_mismatch(true)
        .apply()
        .unwrap();
    assert!(report.is_empty());

    // Accepting the change clears it.
    let repairs = config.repairs().unwrap();
    assert_eq!(repairs.len(), 1, "{repairs:?}");
    let migrator = Migrator::with_config(&config);
    migrator.repair(&repairs).unwrap();
    assert!(migrator.repair(&repairs).unwrap_err().is_migration());
    assert!(migrator.apply().unwrap().is_empty());

    // Revert the probe migration so a re-run starts clean (Down does not run the
    // Up-only drift check; the opt-out is set only for symmetry).
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .allow_checksum_mismatch(true)
        .apply()
        .unwrap();
}

/// REPEAT-1/REPEAT-2/REPEAT-6: a repeatable migration re-runs when its up-SQL
/// changes (rather than aborting as drift), keeps a single bookkeeping row
/// updated in place, and is left alone by a `Down` run.
///
/// Backend-agnostic, so both the postgres and mysql end-to-end tests run it as
/// a phase against their own database.
#[cfg(any(feature = "postgres", feature = "mysql"))]
fn assert_repeatable_reruns_in_place(settings: &Settings) {
    fn config_with_seed(settings: &Settings, seed: &'static str) -> Config {
        Config::with_settings(settings.clone())
            .use_migrations(&[
                EmbeddedMigration::with_tag("create-roles")
                    .up("create table if not exists roles (name varchar(64));")
                    .down("drop table roles;")
                    .boxed(),
                EmbeddedMigration::with_tag("seed-roles")
                    .repeatable()
                    .up(seed)
                    .boxed(),
            ])
            .unwrap()
    }

    let config = config_with_seed(settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    let config = config.reload().unwrap();
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(report.tags(), ["create-roles", "seed-roles"]);
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);

    // Unchanged SQL: nothing re-runs.
    let config = config.reload().unwrap();
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert!(
        report.is_empty(),
        "an unchanged repeatable migration must not re-run"
    );

    // Changed SQL re-runs it instead of aborting with a checksum mismatch, with
    // the drift check left at its strict default.
    let changed = config_with_seed(settings, "insert into roles (name) values ('editor');")
        .reload()
        .unwrap();
    let report = Migrator::with_config(&changed)
        .all()
        .apply()
        .expect("a repeatable migration's changed checksum is not drift");
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);

    // A Down run reverts only the versioned migration, leaving the repeatable
    // row recorded.
    let changed = changed.reload().unwrap();
    let report = Migrator::with_config(&changed)
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["create-roles"]);
    assert!(report.repeatable_tags().is_empty());
    let changed = changed.reload().unwrap();
    let statuses = changed.migration_statuses().unwrap();
    let seed = statuses
        .iter()
        .find(|s| s.tag() == "seed-roles")
        .expect("the repeatable migration is still managed");
    assert!(
        seed.applied() && seed.repeatable(),
        "the repeatable row survives a full down run: {seed:?}"
    );
}

/// BACKEND-10: a run upgrades a migrations table created by an older version,
/// works with one a newer version added a column to, and concurrent `setup`
/// calls on a database without one all succeed. `execute` runs SQL on the same
/// database. Backend-agnostic, so it runs as a phase of both end-to-end tests.
fn assert_table_versions(settings: &Settings, mut execute: impl FnMut(&str)) {
    let config = Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("a")
                .up("select 1;")
                .down("select 1;")
                .boxed(),
            EmbeddedMigration::with_tag("b")
                .up("select 1;")
                .down("select 1;")
                .boxed(),
        ])
        .unwrap();

    // Mysql can answer with a deadlock, but not each time.
    for _ in 0..5 {
        let barrier = std::sync::Barrier::new(6);
        let created = std::thread::scope(|scope| {
            let setup = || {
                let config = Config::with_settings(settings.clone());
                // Connect first, so the calls overlap.
                config.migration_statuses().ok();
                barrier.wait();
                config.setup().unwrap()
            };
            let threads: Vec<_> = (0..6).map(|_| scope.spawn(setup)).collect();
            let created = threads.into_iter().map(|t| t.join().unwrap());
            created.filter(|&created| created).count()
        });
        assert_eq!(created, 1, "only one of them creates it");
        execute("drop table __migrant_migrations");
    }

    execute("create table __migrant_migrations(tag varchar(512) unique)");
    execute("insert into __migrant_migrations (tag) values ('a')");
    let err = config.migration_statuses().unwrap_err();
    assert!(err.to_string().contains("migrant setup"), "{err}");
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["b"]);

    execute("alter table __migrant_migrations add column added_in_1_x varchar(8) default 'x'");
    for direction in [Direction::Down, Direction::Up] {
        let report = Migrator::with_config(&config)
            .direction(direction)
            .apply()
            .unwrap();
        assert_eq!(report.tags(), ["b"]);
    }
}

/// Drop the migration table so the next run starts from a clean database.
/// SQL that is blank, or only comments, applies and reverts, as does SQL with a
/// comment after its last statement.
fn assert_sql_without_statements_runs(settings: &Settings) {
    let mut failures = vec![];
    for sql in [
        "",
        "\n",
        " \r\n\t",
        "-- nothing to undo",
        "-- nothing to undo\n",
        "--\n-- two\n\n",
        "/* nothing\nto undo */\n",
        "select 1; -- done",
        "select 1;\n\n-- done\n",
    ] {
        let config = Config::with_settings(settings.clone())
            .use_migrations(&[EmbeddedMigration::with_tag("no-statements")
                .up(sql)
                .down(sql)
                .boxed()])
            .unwrap();
        for direction in [Direction::Up, Direction::Down] {
            let result = Migrator::with_config(&config)
                .direction(direction)
                .force(ForceMode::AcceptFailures)
                .allow_empty_up(true)
                .allow_empty_down(true)
                .apply();
            match result {
                Ok(report) if report.entries().iter().all(|e| e.error().is_none()) => {
                    assert_eq!(report.tags(), ["no-statements"], "{sql:?}");
                }
                other => failures.push((sql, direction, format!("{other:?}"))),
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[cfg(feature = "postgres")]
fn drop_pg_migration_table(conn_str: &str) {
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls)
        .expect("connect to drop postgres migration table");
    client
        .batch_execute("drop table if exists __migrant_migrations;")
        .expect("drop postgres migration table");
}

/// Drop the migration table so the next run starts from a clean database.
#[cfg(feature = "mysql")]
fn drop_mysql_migration_table(conn_str: &str) {
    use mysql::prelude::Queryable;
    let opts = mysql::Opts::from_url(conn_str).expect("parse mysql connection string");
    let mut conn = mysql::Conn::new(opts).expect("connect to drop mysql migration table");
    conn.query_drop("drop table if exists __migrant_migrations;")
        .expect("drop mysql migration table");
}

/// Drop the `roles` table the repeatable phase migrates, so it starts clean.
#[cfg(feature = "postgres")]
fn drop_pg_roles_table(conn_str: &str) {
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls)
        .expect("connect to drop postgres roles table");
    client
        .batch_execute("drop table if exists roles;")
        .expect("drop postgres roles table");
}

/// Drop the `roles` table the repeatable phase migrates, so it starts clean.
#[cfg(feature = "mysql")]
fn drop_mysql_roles_table(conn_str: &str) {
    use mysql::prelude::Queryable;
    let opts = mysql::Opts::from_url(conn_str).expect("parse mysql connection string");
    let mut conn = mysql::Conn::new(opts).expect("connect to drop mysql roles table");
    conn.query_drop("drop table if exists roles;")
        .expect("drop mysql roles table");
}

#[cfg(feature = "postgres")]
#[test]
fn postgres_end_to_end() {
    let conn_str = match std::env::var("POSTGRES_TEST_CONN_STR") {
        Ok(s) => s,
        Err(_) => {
            eprintln!("POSTGRES_TEST_CONN_STR not set, skipping");
            return;
        }
    };
    let parts = parse_conn_str(&conn_str, 5432);
    let settings = Settings::configure_postgres()
        .database_name(&parts.name)
        .database_user(&parts.user)
        .database_password(&parts.password)
        .database_host(&parts.host)
        .database_port(parts.port)
        .build()
        .unwrap();
    // drop any leftover table from an earlier interrupted run
    drop_pg_migration_table(&conn_str);
    apply_and_unapply(&settings);
    drop_pg_migration_table(&conn_str);
    // older and newer migrations tables phase, same database
    let mut client = postgres::Client::connect(&conn_str, postgres::NoTls).unwrap();
    assert_table_versions(&settings, |sql| client.batch_execute(sql).unwrap());
    drop_pg_migration_table(&conn_str);
    // schema (checksum/applied_at) + recorded-order phase, same database
    assert_pg_schema_records_checksum_and_order(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // atomic-rollback phase runs against the same database (see the helper doc)
    assert_failed_migration_rolls_back(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // force-past-failure phase, also against the same database
    assert_force_continues_holding_lock(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // synchronized(false) phase, also against the same database
    assert_unsynchronized_run_skips_lock(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // lock-timeout phase, also against the same database
    assert_pg_lock_timeout(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // lock-release and lost-connection phases, also against the same database
    assert_lock_ends_with_the_run(&settings);
    drop_pg_migration_table(&conn_str);
    assert_lost_connection_ends_the_run(
        &settings,
        "select pg_terminate_backend(pg_backend_pid());",
    );
    drop_pg_migration_table(&conn_str);
    // checksum-drift phase, also against the same database
    assert_checksum_drift_detected(&settings);
    assert_sql_without_statements_runs(&settings);
    drop_pg_migration_table(&conn_str);
    // repeatable re-run phase, also against the same database
    drop_pg_roles_table(&conn_str);
    assert_repeatable_reruns_in_place(&settings);
    drop_pg_roles_table(&conn_str);
    drop_pg_migration_table(&conn_str);
    // another schema's migrations table phase, also against the same database
    assert_pg_other_schema_table_is_ignored(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // driver-handle phase, also against the same database
    assert_pg_client_runs_in_the_migrators_transaction(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // the application's own connections, also against the same database
    assert_pg_connects_with_a_function(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // error-message phase, also against the same database
    assert_pg_errors_have_detail(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    // transaction-safety phases, also against the same database
    assert_pg_ended_transaction_fails(&conn_str, &settings);
    drop_pg_migration_table(&conn_str);
    assert_nested_use_and_handled_errors(&settings);
    drop_pg_migration_table(&conn_str);
    assert_open_transaction_is_noticed(&settings);
    drop_pg_migration_table(&conn_str);
    // several statements in one migration, and one that changes the search path
    assert_every_statement_is_checked(&settings);
    for change in [
        "select pg_catalog.set_config('search_path', '', false);",
        "set local search_path to pg_catalog;",
        "set role pg_monitor;",
        "set local role pg_monitor;",
    ] {
        drop_pg_migration_table(&conn_str);
        assert_session_scope_is_restored(&settings, change);
    }
    drop_pg_migration_table(&conn_str);
    // the same database through `Settings::from_url`
    apply_and_unapply(&Settings::from_url(&conn_str).unwrap());
    drop_pg_migration_table(&conn_str);
    // a parameter with a space in it
    for query in [
        "options=-c%20statement_timeout%3D54321",
        "options=-c+statement_timeout%3D54321",
    ] {
        let url = format!("{conn_str}?{query}&application_name=a%2Bb%20c");
        let config = Config::with_settings(Settings::from_url(&url).unwrap());
        let sql =
            "select current_setting('statement_timeout'), current_setting('application_name')";
        let row = config
            .with_postgres_client(|client| Ok(client.query_one(sql, &[])?))
            .unwrap();
        assert_eq!((row.get(0), row.get(1)), ("54321ms", "a+b c"));
    }
    // a schema-qualified `migrations_table`, also against the same database
    assert_pg_custom_migrations_table(&conn_str, &parts);
}

/// With `migrations_table("migrant_ops.schema_history")` the bookkeeping lands
/// in that schema and `__migrant_migrations` is never created.
#[cfg(feature = "postgres")]
fn assert_pg_custom_migrations_table(conn_str: &str, parts: &ConnParts) {
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    client
        .batch_execute(
            "drop schema if exists migrant_ops cascade;
             create schema migrant_ops;",
        )
        .unwrap();
    let settings = Settings::configure_postgres()
        .database_name(&parts.name)
        .database_user(&parts.user)
        .database_password(&parts.password)
        .database_host(&parts.host)
        .database_port(parts.port)
        .migrations_table("migrant_ops.schema_history")
        .build()
        .unwrap();
    apply_and_unapply(&settings);
    let exists = |client: &mut postgres::Client, name: &str| -> bool {
        client
            .query_one("select to_regclass($1) is not null", &[&name])
            .unwrap()
            .get(0)
    };
    assert!(exists(&mut client, "migrant_ops.schema_history"));
    assert!(!exists(&mut client, "__migrant_migrations"));
    client
        .batch_execute("drop schema migrant_ops cascade;")
        .unwrap();
}

/// `ConnConfig::with_postgres_client` hands an `in_transaction()` function
/// migration the migrator's own client, so a failure after its writes rolls
/// them back along with the bookkeeping row.
#[cfg(feature = "postgres")]
fn assert_pg_client_runs_in_the_migrators_transaction(conn_str: &str, settings: &Settings) {
    use migrant_lib::{BoxError, ConnConfig, FnMigration};

    fn seed(conn: ConnConfig) -> migrant_lib::Result<()> {
        conn.with_postgres_client(|client| {
            client.batch_execute("create table pg_handle (n integer);")?;
            client.execute("insert into pg_handle (n) values ($1)", &[&7i32])?;
            let n: i64 = client
                .query_one("select count(*) from pg_handle", &[])?
                .get(0);
            assert_eq!(n, 1);
            Ok(())
        })
    }
    fn seed_then_fail(conn: ConnConfig) -> Result<(), BoxError> {
        seed(conn)?;
        Err("boom".into())
    }

    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    client
        .batch_execute("drop table if exists pg_handle;")
        .unwrap();
    let table_exists = |client: &mut postgres::Client| -> bool {
        client
            .query_one("select to_regclass('pg_handle') is not null", &[])
            .unwrap()
            .get(0)
    };

    let failing = Config::with_settings(settings.clone())
        .use_migrations(&[FnMigration::with_tag("pg-handle")
            .up(seed_then_fail)
            .in_transaction()
            .boxed()])
        .unwrap();
    failing.setup().unwrap();
    Migrator::with_config(&failing).apply().unwrap_err();
    assert!(!table_exists(&mut client), "the failed work must roll back");

    let passing = Config::with_settings(settings.clone())
        .use_migrations(&[FnMigration::with_tag("pg-handle")
            .up(seed)
            .in_transaction()
            .boxed()])
        .unwrap();
    let report = Migrator::with_config(&passing).apply().unwrap();
    assert_eq!(report.tags(), ["pg-handle"]);
    assert!(table_exists(&mut client));
    client.batch_execute("drop table pg_handle;").unwrap();

    // Application code gets the same client, and a transaction it leaves
    // failed is rolled back.
    let begun =
        passing.with_postgres_client(|client| Ok(client.batch_execute("begin; select nope")?));
    begun.unwrap_err();
    let name: String = passing
        .with_postgres_client(|client| {
            Ok(client
                .query_one("select current_setting('application_name')", &[])?
                .get(0))
        })
        .unwrap();
    assert_eq!(name, "migrant");

    let mut url = url::Url::parse(conn_str).unwrap();
    url.query_pairs_mut().append_pair("application_name", "app");
    let named = Config::with_settings(Settings::from_url(url.as_str()).unwrap());
    let name: String = named
        .with_postgres_client(|client| {
            Ok(client
                .query_one("select current_setting('application_name')", &[])?
                .get(0))
        })
        .unwrap();
    assert_eq!(name, "app");
}

/// LIBRAR-20, LIBRAR-21: a run on clients that the application connects, and on
/// one that it had and takes back.
#[cfg(feature = "postgres")]
fn assert_pg_connects_with_a_function(conn_str: &str, settings: &Settings) {
    use postgres::{Client, NoTls};

    // The settings only have to be for postgres.
    let unused = Settings::from_url("postgres://nobody@localhost:1/nowhere").unwrap();
    let probe = || {
        lock_probe_config(&unused)
            .use_migrations([EmbeddedMigration::with_tag("lock-probe")
                .up("create table connected_with (n integer);")
                .down("drop table connected_with;")
                .boxed()])
            .unwrap()
    };
    let existing = |client: Client| {
        let mut client = Some(client);
        probe()
            .connect_postgres_with(move || client.take().ok_or("used up".into()))
            .unwrap()
    };
    let schema = "drop schema if exists connected cascade; create schema connected;
        set search_path to connected; set application_name to 'mine';";
    let name = |client: &mut Client| -> String {
        let sql = "select current_setting('application_name')";
        client.query_one(sql, &[]).unwrap().get(0)
    };

    let mut client = Client::connect(conn_str, NoTls).unwrap();
    client.batch_execute(schema).unwrap();
    let config = existing(client);
    assert!(config.take_postgres_client().unwrap().is_none());
    Migrator::with_config(&config).apply().unwrap();
    let nested = config
        .with_postgres_client(|_| Ok(config.take_postgres_client()?.is_some()))
        .unwrap_err();
    assert!(nested.is_config(), "{nested:?}");
    let mut client = config.clone().take_postgres_client().unwrap().unwrap();
    assert_eq!(name(&mut client), "mine");
    let sql = "select to_regclass('connected.connected_with') is not null
        and to_regclass('connected.__migrant_migrations') is not null
        and to_regclass('public.__migrant_migrations') is null";
    assert!(client.query_one(sql, &[]).unwrap().get::<_, bool>(0));
    let err = config.applied_migrations().unwrap_err();
    assert_eq!(err.to_string(), "used up", "it doesn't connect by itself");

    // One in a transaction is refused, with its work left to roll back.
    for sql in ["begin", "begin; create table begun (n integer)"] {
        let mut client = Client::connect(conn_str, NoTls).unwrap();
        client.batch_execute(sql).unwrap();
        let err = Migrator::with_config(&existing(client))
            .apply()
            .unwrap_err();
        assert!(err.is_config(), "{err:?}");
    }
    let begun = client
        .query_one("select to_regclass('public.begun') is null", &[])
        .unwrap();
    assert!(begun.get::<_, bool>(0));

    // A lost connection is made again the same way.
    let url = conn_str.to_owned();
    let config = probe()
        .connect_postgres_with(move || {
            let mut client = Client::connect(&url, NoTls)?;
            client.batch_execute("set search_path to connected; set application_name to 'mine'")?;
            Ok(client)
        })
        .unwrap();
    config
        .with_postgres_client(|client| {
            Ok(client.batch_execute("select pg_terminate_backend(pg_backend_pid())")?)
        })
        .unwrap_err();
    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["lock-probe"]);
    let connected = config.with_postgres_client(|client| Ok(name(client)));
    assert_eq!(connected.unwrap(), "mine");

    let url = conn_str.to_owned();
    assert_lost_connection_is_not_made_again(
        "select pg_terminate_backend(pg_backend_pid());",
        |config, count| {
            let connect = move || {
                count();
                Ok(Client::connect(&url, NoTls)?)
            };
            config.connect_postgres_with(connect).unwrap()
        },
        &unused,
    );

    // The driver's own error, with the reason.
    let refused = lock_probe_config(settings)
        .connect_postgres_with(|| Ok(Client::connect("postgres://a@localhost:1/a", NoTls)?))
        .unwrap();
    let err = refused.setup().unwrap_err();
    let driver = err.driver_error().unwrap();
    assert!(driver.downcast_ref::<postgres::Error>().is_some());
    client
        .batch_execute("drop schema connected cascade")
        .unwrap();
}

/// LIBRAR-20, LIBRAR-21: as with postgres
#[cfg(feature = "mysql")]
fn assert_mysql_connects_with_a_function(conn_str: &str) {
    use migrant_lib::mysql::prelude::Queryable;
    use mysql::{Conn, Opts, OptsBuilder};

    let unused = Settings::from_url("mysql://nobody@localhost:1/nowhere").unwrap();
    let existing = |conn: Conn| {
        let mut conn = Some(conn);
        lock_probe_config(&unused)
            .connect_mysql_with(move || conn.take().ok_or("used up".into()))
            .unwrap()
    };
    let opts = Opts::from_url(conn_str).unwrap();
    let connect = || Conn::new(opts.clone()).unwrap();

    let mut conn = connect();
    conn.query_drop("set @mine = 42, autocommit = 0").unwrap();
    let config = existing(conn);
    assert!(config.take_mysql_conn().unwrap().is_none());
    Migrator::with_config(&config).apply().unwrap();
    let mut conn = config.take_mysql_conn().unwrap().unwrap();
    let mine: Option<(i64, i64)> = conn.query_first("select @mine, @@autocommit").unwrap();
    assert_eq!(mine, Some((42, 1)));
    let recorded: Option<i64> = conn
        .query_first("select count(*) from __migrant_migrations")
        .unwrap();
    assert_eq!(recorded, Some(1));
    let err = config.applied_migrations().unwrap_err();
    assert_eq!(err.to_string(), "used up");

    for begin in [
        "start transaction",
        "set autocommit = 0; select * from __migrant_migrations",
    ] {
        let mut conn = connect();
        conn.query_drop(begin).unwrap();
        let err = existing(conn).setup().unwrap_err();
        assert!(err.is_config(), "{begin}: {err:?}");
        assert!(err.to_string().contains("transaction open"), "{err}");
    }
    let nowhere = OptsBuilder::from_opts(opts.clone()).db_name(None::<String>);
    let err = existing(Conn::new(nowhere).unwrap()).setup().unwrap_err();
    assert!(err.to_string().contains("no default database"), "{err}");

    assert_lost_connection_is_not_made_again(
        "kill connection_id();",
        |config, count| {
            let connect = move || {
                count();
                Ok(Conn::new(opts.clone())?)
            };
            config.connect_mysql_with(connect).unwrap()
        },
        &unused,
    );
}

/// ERRORH-6: a failed migration's message has what the server said about it,
/// whether the migrator or a function migration ran the SQL, and so does a
/// failed connection's.
#[cfg(feature = "postgres")]
fn assert_pg_errors_have_detail(conn_str: &str, settings: &Settings) {
    use migrant_lib::{ConnConfig, FnMigration, Migratable};

    let fail = |migration: Box<dyn Migratable>, force| {
        let config = Config::with_settings(settings.clone())
            .use_migrations(&[migration])
            .unwrap();
        Migrator::with_config(&config).force(force).apply()
    };
    let duplicate = "create temp table pg_detail (n integer primary key);\n\
                     insert into pg_detail values (1), (1);";
    let embedded = |sql| EmbeddedMigration::with_tag("bad").up(sql).boxed();

    let err = fail(
        embedded("-- \u{e9}\r\nselect 1;\nselect * fro pg_detail;"),
        ForceMode::Off,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "MigrationFailed: `bad` (Up): ERROR: syntax error at or near \"fro\" (line 3)"
    );
    let driver = err.driver_error().unwrap();
    assert!(driver.downcast_ref::<postgres::Error>().is_some());

    let err = fail(embedded(duplicate), ForceMode::Off).unwrap_err();
    let detail = "\nDETAIL: Key (n)=(1) already exists.";
    assert!(err.to_string().ends_with(detail), "{err}");
    let err = fail(
        embedded("do $$ begin raise exception 'no' using hint = 'try yes'; end $$;"),
        ForceMode::Off,
    )
    .unwrap_err();
    let context = "ERROR: no\nHINT: try yes\nCONTEXT: PL/pgSQL function";
    assert!(err.to_string().contains(context), "{err}");

    // the CLI looks for this, to say how to run it without one
    let err = fail(embedded("vacuum;"), ForceMode::Off).unwrap_err();
    let reason = "cannot run inside a transaction block";
    assert!(err.to_string().contains(reason), "{err}");

    // A driver's error from a function has the detail too.
    fn insert_duplicate(conn: ConnConfig) -> migrant_lib::Result<()> {
        conn.with_postgres_client(|client| {
            client.batch_execute("create temp table pg_detail (n integer primary key);")?;
            client.execute("insert into pg_detail values (1), (1)", &[])?;
            Ok(())
        })
    }
    let function = || {
        FnMigration::with_tag("bad")
            .up(insert_duplicate)
            .in_transaction()
            .boxed()
    };
    let err = fail(function(), ForceMode::Off).unwrap_err();
    assert!(err.to_string().ends_with(detail), "{err}");
    let report = fail(function(), ForceMode::AcceptFailures).unwrap();
    let message = report.entries()[0].error().unwrap();
    assert!(message.ends_with(detail), "{message}");

    let mut url = url::Url::parse(conn_str).unwrap();
    url.set_path("/no_such_db");
    let migration = EmbeddedMigration::with_tag("unused")
        .up("select 1;")
        .boxed();
    let config = Config::with_settings(Settings::from_url(url.as_str()).unwrap())
        .use_migrations(&[migration])
        .unwrap();
    let err = config.setup().unwrap_err();
    assert!(err.is_driver(), "{err:?}");
    // the CLI looks for this, to say how to create it
    let reason = "database \"no_such_db\" does not exist";
    assert!(err.to_string().contains(reason), "{err}");
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_driver(), "{err:?}");
    assert!(err.to_string().contains(reason), "{err}");
}

/// TXN-6, TXN-9: a migration that ends the migrator's transaction fails and
/// isn't recorded, even if it opens another, and one that fails at commit is a
/// failed migration. `reset all` doesn't disturb the check.
#[cfg(feature = "postgres")]
fn assert_pg_ended_transaction_fails(conn_str: &str, settings: &Settings) {
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    let drop_tables = "drop table if exists txn_child; drop table if exists txn_parent;";
    client.batch_execute(drop_tables).unwrap();
    let config = |sql: &'static str| {
        Config::with_settings(settings.clone())
            .use_migrations(&[EmbeddedMigration::with_tag("txn").up(sql).boxed()])
            .unwrap()
    };
    for sql in ["select 1; commit;", "select 1; commit; begin; select 2;"] {
        let config = config(sql);
        let err = Migrator::with_config(&config).apply().unwrap_err();
        assert_eq!(err.tag(), Some("txn"), "{err:?}");
        assert!(err.to_string().contains("migrant:no-transaction"), "{err}");
        assert!(!config.migration_statuses().unwrap()[0].applied());
    }

    let orphan = config(
        "create table txn_parent (id integer primary key);
         create table txn_child (id integer references txn_parent (id)
             deferrable initially deferred);
         insert into txn_child values (1);",
    );
    let err = Migrator::with_config(&orphan).apply().unwrap_err();
    assert!(err.is_migration_failed(), "{err:?}");
    assert!(err.driver_error().is_some());
    assert!(!orphan.migration_statuses().unwrap()[0].applied());

    let report = Migrator::with_config(&config("reset all; select 1;"))
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["txn"]);
    client.batch_execute(drop_tables).unwrap();
}

/// BACKEND-12: an error in any statement of a migration fails it, whatever the
/// statements before and after it return.
fn assert_every_statement_is_checked(settings: &Settings) {
    let create = "create table statements (n integer primary key);";
    let insert = "insert into statements values (1);";
    let fail = "insert into statements_missing values (1);";
    for (sql, statement) in [
        (format!("{create} {fail}"), 2),
        (
            format!("{create} {insert} select * from statements; {fail} {insert}"),
            4,
        ),
        (format!("{create} {insert} {insert}"), 3),
        (
            format!("{create} {insert} select n from statements; select nope from statements;"),
            4,
        ),
    ] {
        let config = Config::with_settings(settings.clone())
            .use_migrations([EmbeddedMigration::with_tag("statements")
                .up(sql.clone())
                .boxed()])
            .unwrap();
        let err = Migrator::with_config(&config).apply().unwrap_err();
        assert!(err.driver_error().is_some(), "{sql}: {err:?}");
        if config.database_type() == migrant_lib::DbKind::MySql {
            let statement = format!("(statement {statement})");
            assert!(err.to_string().ends_with(&statement), "{sql}: {err}");
        }
        assert!(!config.migration_statuses().unwrap()[0].applied(), "{sql}");
        // Mysql has committed the table.
        let cleanup = EmbeddedMigration::with_tag("cleanup")
            .up("drop table if exists statements;")
            .down("-- none")
            .boxed();
        let config = Config::with_settings(settings.clone())
            .use_migrations([cleanup])
            .unwrap();
        for direction in [Direction::Up, Direction::Down] {
            let migrator = Migrator::with_config(&config).direction(direction);
            assert_eq!(migrator.apply().unwrap().tags(), ["cleanup"]);
        }
    }
}

/// TXN-10: `change` moves where the session looks up tables. That ends with the
/// migration, whether it succeeds or fails, with and without a transaction.
fn assert_session_scope_is_restored(settings: &Settings, change: &str) {
    let migration = |tag: &str, sql: String| {
        EmbeddedMigration::with_tag(tag)
            .up(sql.clone())
            .down(sql)
            .boxed()
    };
    let config = Config::with_settings(settings.clone())
        .use_migrations([
            migration("changes", change.to_string()),
            migration("opted-out", format!("-- migrant:no-transaction\n{change}")),
            migration("fails", format!("{change} select * from nope;")),
            migration(
                "fails-opted-out",
                format!("-- migrant:no-transaction\n{change} select * from nope;"),
            ),
            EmbeddedMigration::with_tag("unqualified")
                .up("create table scope_check (n integer);")
                .down("drop table scope_check;")
                .boxed(),
        ])
        .unwrap();
    for direction in [Direction::Up, Direction::Down] {
        let report = Migrator::with_config(&config)
            .direction(direction)
            .all()
            .force(ForceMode::AcceptFailures)
            .apply()
            .unwrap();
        assert_eq!(report.tags().len(), 5);
        let failed = report.entries().iter().filter(|e| e.error().is_some());
        let failed: Vec<&str> = failed.map(|e| e.tag()).collect();
        assert_eq!(failed.len(), 2, "{report:?}");
        assert!(failed.iter().all(|tag| tag.starts_with("fails")));
    }
}

/// TXN-11: a migration that opts out of its transaction and leaves one of its own
/// open is not reported as applied and then lost with the session.
fn assert_open_transaction_is_noticed(settings: &Settings) {
    let config = || {
        Config::with_settings(settings.clone())
            .use_migrations([
                EmbeddedMigration::with_tag("create")
                    .up("create table left_open (n integer);")
                    .down("drop table left_open;")
                    .boxed(),
                EmbeddedMigration::with_tag("open")
                    .up("begin; insert into left_open values (1);")
                    .down("-- none")
                    .no_transaction()
                    .boxed(),
            ])
            .unwrap()
    };
    let result = Migrator::with_config(&config()).apply();
    let applied = config().migration_statuses().unwrap()[1].applied();
    if config().database_type() == migrant_lib::DbKind::MySql {
        // It can't tell, so it commits.
        assert_eq!(result.unwrap().tags(), ["create", "open"]);
        assert!(applied);
    } else {
        let err = result.unwrap_err();
        assert!(err.to_string().contains("transaction open"), "{err}");
        assert!(!applied);
    }
    Migrator::with_config(&config())
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();
}

/// BACKEND-13: a migration that turns autocommit off doesn't lose the work and
/// the record of the ones after it that run without a transaction.
#[cfg(feature = "mysql")]
fn assert_mysql_autocommit_is_restored(conn_str: &str, settings: &Settings) {
    use migrant_lib::{BoxError, ConnConfig, FnMigration};
    use mysql::prelude::Queryable;

    fn insert(conn: ConnConfig) -> Result<(), BoxError> {
        Ok(conn.execute("insert into autocommit_check values (3);")?)
    }
    let mut client = mysql::Conn::new(mysql::Opts::from_url(conn_str).unwrap()).unwrap();
    client
        .query_drop("drop table if exists autocommit_check")
        .unwrap();
    let embedded = |tag: &str, sql: &'static str| EmbeddedMigration::with_tag(tag).up(sql);
    let migrations = [
        embedded(
            "off",
            "set autocommit = 0; create table autocommit_check (n integer);
             insert into autocommit_check values (1);",
        )
        .boxed(),
        embedded(
            "opted-out",
            "set autocommit = 0; insert into autocommit_check values (2);",
        )
        .no_transaction()
        .boxed(),
        FnMigration::with_tag("function").up(insert).boxed(),
    ];
    {
        let config = Config::with_settings(settings.clone())
            .use_migrations(migrations.clone())
            .unwrap();
        let report = Migrator::with_config(&config).apply().unwrap();
        assert_eq!(report.tags(), ["off", "opted-out", "function"]);
    }
    let rows: Vec<i64> = client
        .query("select n from autocommit_check order by n")
        .unwrap();
    assert_eq!(rows, [1, 2, 3]);
    let config = Config::with_settings(settings.clone())
        .use_migrations(migrations)
        .unwrap();
    assert!(config.pending_migrations().unwrap().is_empty());
    client.query_drop("drop table autocommit_check").unwrap();
}

/// MIGTYPE-11, TXN-8: inside a driver closure another `ConnConfig` call is an
/// error instead of a deadlock, and a statement error the function handles
/// leaves its transaction open. Postgres refuses further statements in that
/// transaction, so only mysql continues.
fn assert_nested_use_and_handled_errors(settings: &Settings) {
    use migrant_lib::{BoxError, ConnConfig, FnMigration};

    fn nested(conn: ConnConfig) -> migrant_lib::Result<()> {
        let nested = || Ok(conn.execute("select 1;")?);
        match conn.database_type() {
            #[cfg(feature = "postgres")]
            migrant_lib::DbKind::Postgres => conn.with_postgres_client(|_| nested()),
            #[cfg(feature = "mysql")]
            migrant_lib::DbKind::MySql => conn.with_mysql_conn(|_| nested()),
            other => panic!("unexpected database: {other}"),
        }
    }
    fn handled(conn: ConnConfig) -> Result<(), BoxError> {
        conn.execute("insert into handled_errors values (1);")?;
        conn.execute("insert into does_not_exist values (1);")
            .unwrap_err();
        conn.execute("insert into handled_errors values (2);")?;
        Err("boom".into())
    }
    fn count_rows(conn: ConnConfig) -> Result<(), BoxError> {
        // Fails on a duplicate key if `handled` left its first row behind.
        conn.execute("insert into handled_errors values (1);")?;
        conn.execute("drop table handled_errors;")?;
        Ok(())
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let nested_settings = settings.clone();
    std::thread::spawn(move || {
        let config = Config::with_settings(nested_settings)
            .use_migrations(&[FnMigration::with_tag("nested").up(nested).boxed()])
            .unwrap();
        tx.send(Migrator::with_config(&config).apply()).unwrap();
    });
    let err = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("a nested use must not hang")
        .unwrap_err();
    assert!(err.to_string().contains("already in use"), "{err}");

    let create = EmbeddedMigration::with_tag("create-handled")
        .up("create table handled_errors (x integer primary key);")
        .boxed();
    let config = |up: fn(ConnConfig) -> Result<(), BoxError>| {
        Config::with_settings(settings.clone())
            .use_migrations(&[
                create.clone(),
                FnMigration::with_tag("handled")
                    .up(up)
                    .in_transaction()
                    .boxed(),
            ])
            .unwrap()
    };
    Migrator::with_config(&config(handled)).apply().unwrap_err();
    let report = Migrator::with_config(&config(count_rows)).apply().unwrap();
    assert_eq!(report.tags(), ["handled"]);
}

/// A `__migrant_migrations` table in another schema (one not on the session's
/// `search_path`) is not this database's migrations table: `setup` creates one
/// in the current schema and a run applies against it.
#[cfg(feature = "postgres")]
fn assert_pg_other_schema_table_is_ignored(conn_str: &str, settings: &Settings) {
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    client
        .batch_execute(
            "drop schema if exists migrant_other cascade;
             create schema migrant_other;
             create table migrant_other.__migrant_migrations (tag text unique not null);",
        )
        .unwrap();

    let config = Config::with_settings(settings.clone());
    assert!(
        config.setup().unwrap(),
        "setup must create the table in the current schema"
    );
    let config = config
        .use_migrations(&[EmbeddedMigration::with_tag("other-schema")
            .up("select 1;")
            .boxed()])
        .unwrap();
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["other-schema"]);

    client
        .batch_execute("drop schema migrant_other cascade;")
        .unwrap();
}

/// With `synchronized(false)` a run must not take the migration advisory lock:
/// it completes even while another session holds that lock. Shares the
/// postgres database with `postgres_end_to_end`, so it runs as one of its
/// phases.
#[cfg(feature = "postgres")]
fn assert_unsynchronized_run_skips_lock(conn_str: &str, settings: &Settings) {
    // Must match `ADVISORY_LOCK_KEY` in `src/drivers/pg.rs`.
    const ADVISORY_LOCK_KEY: i64 = 30_796_665_483_397_364;

    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    let got: bool = client
        .query_one("select pg_try_advisory_lock($1)", &[&ADVISORY_LOCK_KEY])
        .unwrap()
        .get(0);
    assert!(got, "test precondition: advisory lock must be acquirable");

    // Run the migrator on another thread so a regression (taking the lock and
    // blocking on it forever) fails the test instead of hanging it.
    let (tx, rx) = std::sync::mpsc::channel();
    let settings = settings.clone();
    std::thread::spawn(move || {
        let run = || -> Result<(), migrant_lib::Error> {
            let config = Config::with_settings(settings);
            let config = config.use_migrations(&[EmbeddedMigration::with_tag("unsync")
                .up("select 1;")
                .down("select 1;")
                .boxed()])?;
            config.setup()?;
            Migrator::with_config(&config).synchronized(false).apply()?;
            Ok(())
        };
        tx.send(run()).expect("send unsynchronized run result");
    });
    let res = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("unsynchronized run must not block on the held advisory lock");
    res.expect("unsynchronized run must apply cleanly");

    client
        .execute("select pg_advisory_unlock_all()", &[])
        .unwrap();
}

fn lock_probe_config(settings: &Settings) -> Config {
    Config::with_settings(settings.clone())
        .use_migrations(&[EmbeddedMigration::with_tag("lock-probe")
            .up("select 1;")
            .down("select 1;")
            .boxed()])
        .unwrap()
}

/// With the advisory lock held elsewhere, a run with a `lock_timeout` fails
/// with `LockTimeout` once it passes, having applied nothing. Backend-agnostic:
/// the caller holds the lock around this call.
fn assert_held_lock_times_out(settings: &Settings) {
    let config = lock_probe_config(settings);
    let timeout = std::time::Duration::from_millis(300);
    let started = std::time::Instant::now();
    let err = Migrator::with_config(&config)
        .lock_timeout(timeout)
        .apply()
        .unwrap_err();
    let waited = started.elapsed();
    assert!(err.is_lock_timeout(), "{err:?}");
    assert!(waited >= timeout, "gave up after {waited:?}");
    assert!(
        waited < std::time::Duration::from_secs(10),
        "waited {waited:?}"
    );
    assert!(config
        .migration_statuses()
        .unwrap()
        .iter()
        .all(|m| !m.applied()));
}

/// Once the lock is free, a run with a `lock_timeout` takes it and applies.
fn assert_free_lock_applies_within_timeout(settings: &Settings) {
    let config = lock_probe_config(settings);
    let report = Migrator::with_config(&config)
        .lock_timeout(std::time::Duration::from_secs(5))
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["lock-probe"]);
}

/// LOCK-2: the lock is free for another session once a run ends, whether it
/// succeeded or failed, while the `Config` that ran keeps its connection.
fn assert_lock_ends_with_the_run(settings: &Settings) {
    let other = lock_probe_config(settings);
    let run_other = |direction| {
        Migrator::with_config(&other)
            .direction(direction)
            .lock_timeout(std::time::Duration::from_secs(5))
            .apply()
            .unwrap()
    };
    let config = lock_probe_config(settings);
    Migrator::with_config(&config).apply().unwrap();
    assert_eq!(run_other(Direction::Down).tags(), ["lock-probe"]);

    let failing = config
        .clone()
        .use_migrations(&[EmbeddedMigration::with_tag("lock-probe")
            .up("select * from does_not_exist;")
            .boxed()])
        .unwrap();
    let err = Migrator::with_config(&failing).apply().unwrap_err();
    assert!(err.is_migration_failed(), "{err:?}");
    assert_eq!(run_other(Direction::Up).tags(), ["lock-probe"]);
    run_other(Direction::Down);
}

/// LOCK-6: a run whose connection dies has lost the lock, so it ends there even
/// if a `force` mode would continue past the failure. `kill` is SQL that ends its
/// own session.
fn assert_lost_connection_ends_the_run(settings: &Settings, kill: &'static str) {
    let config = Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("kill").up(kill).boxed(),
            EmbeddedMigration::with_tag("after").up("select 1;").boxed(),
        ])
        .unwrap();
    for force in [ForceMode::AcceptFailures, ForceMode::SkipFailures] {
        let err = Migrator::with_config(&config)
            .force(force)
            .allow_out_of_order(true)
            .apply()
            .unwrap_err();
        assert!(err.is_migration(), "{force}: {err:?}");
        assert!(
            err.to_string().contains("connection was lost mid-run"),
            "{force}: {err}"
        );
        // The next use connects again.
        let applied = config.applied_migrations().unwrap();
        assert!(applied.is_empty(), "{force}: {applied:?}");
    }
}

/// LOCK-6: a run whose connection dies doesn't connect again to clean up after
/// itself. `connect_with` makes a config connect to the database with a function
/// that calls the one it is given.
fn assert_lost_connection_is_not_made_again(
    kill: &'static str,
    connect_with: impl FnOnce(Config, Box<dyn Fn() + Send>) -> Config,
    settings: &Settings,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let config = Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("kill").up(kill).boxed(),
            EmbeddedMigration::with_tag("kill-alone")
                .up(kill)
                .no_transaction()
                .boxed(),
        ])
        .unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    let count = Box::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let config = connect_with(config, count);
    for (i, tag) in ["kill", "kill-alone"].into_iter().enumerate() {
        let err = Migrator::with_config(&config)
            .only([tag])
            .allow_unknown_tags(true)
            .apply()
            .unwrap_err();
        assert!(err.is_migration_failed(), "{tag}: {err:?}");
        assert_eq!(connections.load(Ordering::SeqCst), i + 1, "{tag}");
    }
}

/// LOCK-2: a run waits for the lock for longer than its session lets a statement
/// take, which `limit_statements` sets to 4 seconds: less than the wait, and enough
/// for the run's own statements on a busy machine. `release` frees the lock that
/// the caller holds.
fn assert_wait_outlasts_a_statement_limit(
    settings: &Settings,
    limit_statements: impl FnOnce(&Config),
    release: impl FnOnce(),
) {
    let config = lock_probe_config(settings);
    config.setup().unwrap();
    limit_statements(&config);
    let (tx, rx) = std::sync::mpsc::channel();
    let runner = config.clone();
    std::thread::spawn(move || tx.send(Migrator::with_config(&runner).apply()));
    let early = rx.recv_timeout(std::time::Duration::from_secs(5));
    assert!(early.is_err(), "must still be waiting: {early:?}");
    release();
    let report = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("must take the released lock")
        .unwrap();
    assert_eq!(report.tags(), ["lock-probe"]);
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
}

#[cfg(feature = "postgres")]
fn assert_pg_lock_timeout(conn_str: &str, settings: &Settings) {
    // Must match `ADVISORY_LOCK_KEY` in `src/drivers/pg.rs`.
    const ADVISORY_LOCK_KEY: i64 = 30_796_665_483_397_364;
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    let got: bool = client
        .query_one("select pg_try_advisory_lock($1)", &[&ADVISORY_LOCK_KEY])
        .unwrap()
        .get(0);
    assert!(got, "test precondition: advisory lock must be acquirable");
    assert_held_lock_times_out(settings);
    assert_wait_outlasts_a_statement_limit(
        settings,
        |config| {
            config
                .with_postgres_client(|client| {
                    Ok(client
                        .batch_execute("set statement_timeout = 4000; set lock_timeout = 4000")?)
                })
                .unwrap()
        },
        || {
            client
                .execute("select pg_advisory_unlock_all()", &[])
                .unwrap();
        },
    );
    assert_free_lock_applies_within_timeout(settings);
}

#[cfg(feature = "mysql")]
fn assert_mysql_lock_timeout(conn_str: &str, settings: &Settings) {
    use mysql::prelude::Queryable;
    use sha2::{Digest, Sha256};
    let opts = mysql::Opts::from_url(conn_str).unwrap();
    // Must match `lock_name` in `src/drivers/mysql.rs`.
    let identity = format!("{}\0__migrant_migrations", opts.get_db_name().unwrap());
    let id: String = Sha256::digest(identity.as_bytes())[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut client = mysql::Conn::new(opts).unwrap();
    let got: Option<i64> = client
        .exec_first(
            "select get_lock(?, 0)",
            (format!("__migrant_migrations:{id}"),),
        )
        .unwrap();
    assert_eq!(got, Some(1), "test precondition: lock must be acquirable");
    assert_held_lock_times_out(settings);
    assert_wait_outlasts_a_statement_limit(
        settings,
        |config| {
            config
                .with_mysql_conn(|conn| {
                    // mysql's name for it, and mariadb's
                    conn.query_drop("set max_execution_time = 4000")
                        .or_else(|_| conn.query_drop("set max_statement_time = 4"))?;
                    Ok(())
                })
                .unwrap()
        },
        || client.query_drop("select release_all_locks()").unwrap(),
    );
    assert_free_lock_applies_within_timeout(settings);
}

/// After applying two embedded migrations, the `__migrant_migrations` table on
/// postgres carries the new bookkeeping columns: `applied_at` is populated by
/// the column default, `checksum` holds the sha256 of each migration's up SQL,
/// and `order by id` reflects the recorded application order. Shares the
/// postgres database with `postgres_end_to_end`, so it runs as one of its phases.
#[cfg(feature = "postgres")]
fn assert_pg_schema_records_checksum_and_order(conn_str: &str, settings: &Settings) {
    use sha2::{Digest, Sha256};

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
    }

    let up_a = "create table users (name varchar(64));";
    let up_b = "insert into users (name) values ('james');";

    let config = Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-users")
                .up(up_a)
                .down("drop table users;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-users")
                .up(up_b)
                .down("delete from users where name = 'james';")
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();

    // The new columns exist.
    for col in ["id", "tag", "checksum", "applied_at", "is_repeatable"] {
        let exists: bool = client
            .query_one(
                "select exists(select 1 from information_schema.columns \
                 where table_name = '__migrant_migrations' and column_name = $1)",
                &[&col],
            )
            .unwrap()
            .get(0);
        assert!(
            exists,
            "column `{}` must exist on __migrant_migrations",
            col
        );
    }

    // Recorded order (order by id) matches application order, and checksums are
    // the sha256 of each up SQL.
    let rows = client
        .query(
            "select tag, checksum, applied_at is not null \
             from __migrant_migrations order by id",
            &[],
        )
        .unwrap();
    let recorded: Vec<(String, Option<String>, bool)> = rows
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    assert_eq!(
        vec![
            (
                "create-users".to_string(),
                Some(sha256_hex(up_a.as_bytes())),
                true
            ),
            (
                "seed-users".to_string(),
                Some(sha256_hex(up_b.as_bytes())),
                true
            ),
        ],
        recorded,
    );

    Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();
}

/// A migration whose SQL fails partway is rolled back atomically on postgres:
/// the partial DDL is undone and the bookkeeping row is never written.
///
/// Not a standalone `#[test]`: it shares the one postgres database (and the
/// single `__migrant_migrations` table) with `postgres_end_to_end`, so it runs
/// as a phase of that test rather than racing it under cargo's parallel runner.
#[cfg(feature = "postgres")]
fn assert_failed_migration_rolls_back(conn_str: &str, settings: &Settings) {
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    client.batch_execute("drop table if exists good;").unwrap();

    let config = Config::with_settings(settings.clone())
        .use_migrations(&[EmbeddedMigration::with_tag("bad")
            .up("create table good (x integer); insert into does_not_exist values (1);")
            .down("drop table good;")
            .boxed()])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    let res = Migrator::with_config(&config).apply();
    assert!(res.is_err(), "a migration with invalid sql must fail");

    let good_exists: bool = client
        .query_one(
            "select exists(select 1 from pg_tables where tablename = 'good')",
            &[],
        )
        .unwrap()
        .get(0);
    assert!(!good_exists, "partial DDL must be rolled back");

    let config = config.reload().unwrap();
    let statuses = config.migration_statuses().unwrap();
    assert!(
        statuses.iter().all(|m| !m.applied()),
        "the tag must not be recorded when the migration fails"
    );

    client.batch_execute("drop table if exists good;").unwrap();
}

/// A `force`d run continues past a failed migration and applies the rest on the
/// same locked session (the connection is recovered in place on the error, so
/// the advisory lock is never released mid-run). Shares the postgres database
/// with `postgres_end_to_end`, so it runs as one of its phases.
#[cfg(feature = "postgres")]
fn assert_force_continues_holding_lock(conn_str: &str, settings: &Settings) {
    let mut client = postgres::Client::connect(conn_str, postgres::NoTls).unwrap();
    client.batch_execute("drop table if exists later;").unwrap();

    let config = Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("bad")
                .up("insert into does_not_exist values (1);")
                .down("select 1;")
                .boxed(),
            EmbeddedMigration::with_tag("later")
                .up("create table later (x integer);")
                .down("drop table later;")
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    // force past the failing first migration; the run must continue and apply
    // the second on the same session that still holds the advisory lock.
    Migrator::with_config(&config)
        .all()
        .force(ForceMode::AcceptFailures)
        .apply()
        .unwrap();

    let later_exists: bool = client
        .query_one(
            "select exists(select 1 from pg_tables where tablename = 'later')",
            &[],
        )
        .unwrap()
        .get(0);
    assert!(
        later_exists,
        "force must continue past the failure and apply later migrations"
    );

    let config = config.reload().unwrap();
    let statuses = config.migration_statuses().unwrap();
    assert!(
        statuses.iter().all(|m| m.applied()),
        "force records every migration as applied, including the failed one"
    );

    client.batch_execute("drop table if exists later;").unwrap();
}

#[cfg(feature = "mysql")]
#[test]
fn mysql_end_to_end() {
    let conn_str = match std::env::var("MYSQL_TEST_CONN_STR") {
        Ok(s) => s,
        Err(_) => {
            eprintln!("MYSQL_TEST_CONN_STR not set, skipping");
            return;
        }
    };
    let parts = parse_conn_str(&conn_str, 3306);
    let settings = Settings::configure_mysql()
        .database_name(&parts.name)
        .database_user(&parts.user)
        .database_password(&parts.password)
        .database_host(&parts.host)
        .database_port(parts.port)
        .build()
        .unwrap();
    // drop any leftover table from an earlier interrupted run
    drop_mysql_migration_table(&conn_str);
    apply_and_unapply(&settings);
    drop_mysql_migration_table(&conn_str);
    // older and newer migrations tables phase, same database
    let mut client = mysql::Conn::new(mysql::Opts::from_url(&conn_str).unwrap()).unwrap();
    assert_table_versions(&settings, |sql| {
        mysql::prelude::Queryable::query_drop(&mut client, sql).unwrap()
    });
    drop_mysql_migration_table(&conn_str);
    // schema (checksum/applied_at) + recorded-order phase, same database
    assert_mysql_schema_records_checksum_and_order(&conn_str, &settings);
    drop_mysql_migration_table(&conn_str);
    // lock-timeout phase, also against the same database
    assert_mysql_lock_timeout(&conn_str, &settings);
    drop_mysql_migration_table(&conn_str);
    // lock-release and lost-connection phases, also against the same database
    assert_lock_ends_with_the_run(&settings);
    drop_mysql_migration_table(&conn_str);
    assert_lost_connection_ends_the_run(&settings, "kill connection_id();");
    drop_mysql_migration_table(&conn_str);
    // checksum-drift phase, also against the same database
    assert_checksum_drift_detected(&settings);
    assert_sql_without_statements_runs(&settings);
    drop_mysql_migration_table(&conn_str);
    // repeatable re-run phase, also against the same database
    drop_mysql_roles_table(&conn_str);
    assert_repeatable_reruns_in_place(&settings);
    drop_mysql_roles_table(&conn_str);
    drop_mysql_migration_table(&conn_str);
    // driver-handle phase, also against the same database
    assert_mysql_conn_is_the_migrators_connection(&conn_str, &settings);
    drop_mysql_migration_table(&conn_str);
    // the application's own connections, also against the same database
    assert_mysql_connects_with_a_function(&conn_str);
    drop_mysql_migration_table(&conn_str);
    // transaction-safety phase, also against the same database
    assert_nested_use_and_handled_errors(&settings);
    drop_mysql_migration_table(&conn_str);
    // several statements in one migration, and one that changes the database
    assert_every_statement_is_checked(&settings);
    drop_mysql_migration_table(&conn_str);
    assert_session_scope_is_restored(&settings, "use information_schema;");
    drop_mysql_migration_table(&conn_str);
    assert_open_transaction_is_noticed(&settings);
    drop_mysql_migration_table(&conn_str);
    assert_mysql_autocommit_is_restored(&conn_str, &settings);
    drop_mysql_migration_table(&conn_str);
    // the same database through `Settings::from_url`
    apply_and_unapply(&Settings::from_url(&conn_str).unwrap());
    drop_mysql_migration_table(&conn_str);
    // a database that doesn't exist, or that the user may not know about
    let mut url = url::Url::parse(&conn_str).unwrap();
    url.set_path("/no_such_db");
    let migration = EmbeddedMigration::with_tag("unused")
        .up("select 1;")
        .boxed();
    let config = Config::with_settings(Settings::from_url(url.as_str()).unwrap())
        .use_migrations(&[migration])
        .unwrap();
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_driver(), "{err:?}");
    assert!(err.to_string().contains("no_such_db"), "{err}");
    // a custom `migrations_table`, also against the same database
    assert_mysql_custom_migrations_table(&conn_str, &parts);
}

/// With `migrations_table("schema_history")` the bookkeeping lands in that
/// table and `__migrant_migrations` is never created.
#[cfg(feature = "mysql")]
fn assert_mysql_custom_migrations_table(conn_str: &str, parts: &ConnParts) {
    use mysql::prelude::Queryable;
    let mut client = mysql::Conn::new(mysql::Opts::from_url(conn_str).unwrap()).unwrap();
    client
        .query_drop("drop table if exists schema_history;")
        .unwrap();
    let settings = Settings::configure_mysql()
        .database_name(&parts.name)
        .database_user(&parts.user)
        .database_password(&parts.password)
        .database_host(&parts.host)
        .database_port(parts.port)
        .migrations_table("schema_history")
        .build()
        .unwrap();
    apply_and_unapply(&settings);
    let tables: Vec<String> = client
        .query(
            "select table_name from information_schema.tables \
             where table_schema = database() \
             and table_name in ('schema_history', '__migrant_migrations')",
        )
        .unwrap();
    assert_eq!(tables, ["schema_history"]);
    client.query_drop("drop table schema_history;").unwrap();
}

/// `ConnConfig::with_mysql_conn` hands a function migration the migrator's own
/// connection: a session variable it sets is visible to a later `execute`.
#[cfg(feature = "mysql")]
fn assert_mysql_conn_is_the_migrators_connection(conn_str: &str, settings: &Settings) {
    use migrant_lib::mysql::prelude::Queryable;
    use migrant_lib::{BoxError, ConnConfig, FnMigration};

    fn up(conn: ConnConfig) -> Result<(), BoxError> {
        conn.with_mysql_conn(|c| Ok(c.query_drop("set @migrant_handle = 42")?))?;
        conn.execute("create table mysql_handle (n integer);")?;
        conn.execute("insert into mysql_handle (n) select @migrant_handle;")?;
        let n: Option<i64> =
            conn.with_mysql_conn(|c| Ok(c.query_first("select n from mysql_handle")?))?;
        assert_eq!(n, Some(42));
        Ok(())
    }

    let mut client = mysql::Conn::new(mysql::Opts::from_url(conn_str).unwrap()).unwrap();
    client
        .query_drop("drop table if exists mysql_handle")
        .unwrap();

    let config = Config::with_settings(settings.clone())
        .use_migrations(&[FnMigration::with_tag("mysql-handle").up(up).boxed()])
        .unwrap();
    config.setup().unwrap();
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["mysql-handle"]);

    let n: Option<i64> = client.query_first("select n from mysql_handle").unwrap();
    assert_eq!(n, Some(42));
    client.query_drop("drop table mysql_handle").unwrap();

    // Application code gets the same connection.
    let n: Option<i64> = config
        .with_mysql_conn(|conn| Ok(conn.query_first("select @migrant_handle")?))
        .unwrap();
    assert_eq!(n, Some(42));
}

/// After applying two embedded migrations, the `__migrant_migrations` table on
/// mysql carries the new bookkeeping columns: `applied_at` is populated by the
/// column default, `checksum` holds the sha256 of each migration's up SQL, and
/// `order by id` reflects the recorded application order. Shares the mysql
/// database with `mysql_end_to_end`, so it runs as one of its phases.
#[cfg(feature = "mysql")]
fn assert_mysql_schema_records_checksum_and_order(conn_str: &str, settings: &Settings) {
    use mysql::prelude::Queryable;
    use sha2::{Digest, Sha256};

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
    }

    let up_a = "create table users (name varchar(64));";
    let up_b = "insert into users (name) values ('james');";

    let config = Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-users")
                .up(up_a)
                .down("drop table users;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-users")
                .up(up_b)
                .down("delete from users where name = 'james';")
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    let opts = mysql::Opts::from_url(conn_str).unwrap();
    let mut conn = mysql::Conn::new(opts).unwrap();

    // The new columns exist.
    for col in ["id", "tag", "checksum", "applied_at", "is_repeatable"] {
        let exists: Option<i64> = conn
            .exec_first(
                "select count(*) from information_schema.columns \
                 where table_name = '__migrant_migrations' \
                 and table_schema = database() and column_name = ?",
                (col,),
            )
            .unwrap();
        assert_eq!(Some(1), exists, "column `{}` must exist", col);
    }

    // Recorded order (order by id) matches application order, and checksums are
    // the sha256 of each up SQL.
    let recorded: Vec<(String, Option<String>, i64)> = conn
        .query(
            "select tag, checksum, (applied_at is not null) \
             from __migrant_migrations order by id",
        )
        .unwrap();
    assert_eq!(
        vec![
            (
                "create-users".to_string(),
                Some(sha256_hex(up_a.as_bytes())),
                1
            ),
            (
                "seed-users".to_string(),
                Some(sha256_hex(up_b.as_bytes())),
                1
            ),
        ],
        recorded,
    );

    Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();
}
