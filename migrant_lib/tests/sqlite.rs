//! End-to-end sqlite tests, covering in-memory databases where the
//! connection handle must be kept alive across all operations.
#![cfg(feature = "sqlite")]

use migrant_lib::{
    BoxError, Config, ConnConfig, Direction, EmbeddedMigration, FileMigration, FnMigration,
    ForceMode, Migratable, MigrationOutcome, Migrator, Repair, Settings,
};

fn seed_users(conn: ConnConfig) -> Result<(), BoxError> {
    let handle = conn.sqlite_connection()?;
    let conn = handle.lock().unwrap();
    conn.execute("insert into users (name) values (?1)", ["james"])?;
    Ok(())
}

fn unseed_users(conn: ConnConfig) -> Result<(), BoxError> {
    let handle = conn.sqlite_connection()?;
    let conn = handle.lock().unwrap();
    conn.execute("delete from users where name = ?1", ["james"])?;
    Ok(())
}

fn migrations_config(settings: &Settings) -> Config {
    Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-users")
                .up("create table users (id integer primary key, name text);")
                .down("drop table users;")
                .boxed(),
            FnMigration::with_tag("seed-users")
                .up(seed_users)
                .down(unseed_users)
                .boxed(),
        ])
        .unwrap()
}

fn user_count(config: &Config) -> i64 {
    let handle = config.sqlite_connection().unwrap();
    let conn = handle.lock().unwrap();
    conn.query_row("select count(*) from users", [], |row| row.get(0))
        .unwrap()
}

fn applied_tags(config: &Config) -> Vec<String> {
    config
        .migration_statuses()
        .unwrap()
        .into_iter()
        .filter(|m| m.applied())
        .map(|m| m.tag().to_string())
        .collect()
}

fn table_exists(config: &Config, name: &str) -> bool {
    let handle = config.sqlite_connection().unwrap();
    let conn = handle.lock().unwrap();
    conn.query_row(
        "select exists(select 1 from sqlite_master where type = 'table' and name = ?1)",
        [name],
        |row| row.get(0),
    )
    .unwrap()
}

/// Read the `(tag, checksum)` bookkeeping rows in recorded (`order by id`) order.
fn recorded_rows(config: &Config) -> Vec<(String, Option<String>)> {
    let handle = config.sqlite_connection().unwrap();
    let conn = handle.lock().unwrap();
    let mut stmt = conn
        .prepare("select tag, checksum from __migrant_migrations order by id")
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .unwrap();
    rows.collect::<Result<Vec<_>, _>>().unwrap()
}

/// Insert a raw bookkeeping tag directly (no checksum), simulating a tag the
/// database records that the running code does not manage.
fn raw_insert_tag(config: &Config, tag: &str) {
    let handle = config.sqlite_connection().unwrap();
    let conn = handle.lock().unwrap();
    conn.execute("insert into __migrant_migrations (tag) values (?1)", [tag])
        .unwrap();
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64
        && s.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Build an in-memory config with a single migration whose `up` creates a table
/// and then runs an invalid statement, so application fails partway through.
fn failing_migration_config(no_transaction: bool) -> Config {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let mut migration = EmbeddedMigration::with_tag("bad")
        .up("create table good (x integer); insert into does_not_exist values (1);")
        .down("drop table good;");
    if no_transaction {
        migration = migration.no_transaction();
    }
    Config::with_settings(settings)
        .use_migrations(&[migration.boxed()])
        .unwrap()
}

/// Build an in-memory config where the first migration fails and a second,
/// valid migration follows it -- the shape `force` runs care about.
fn failing_then_good_config() -> Config {
    let settings = Settings::configure_sqlite().memory().build().unwrap();

    Config::with_settings(settings)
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
        .unwrap()
}

#[test]
fn force_accept_failures_records_failed_migration() {
    let config = failing_then_good_config();
    config.setup().unwrap();

    let report = Migrator::with_config(&config)
        .all()
        .force(ForceMode::AcceptFailures)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["bad", "later"]);
    assert!(report.skipped_tags().is_empty());
    let outcomes = report
        .entries()
        .iter()
        .map(|e| (e.tag(), e.outcome(), e.error().is_some()))
        .collect::<Vec<_>>();
    assert_eq!(
        outcomes,
        [
            ("bad", MigrationOutcome::FailedRecorded, true),
            ("later", MigrationOutcome::Applied, false),
        ]
    );
    assert!(report.entries()[0]
        .error()
        .unwrap()
        .contains("does_not_exist"));
    let total = report.entries().iter().map(|e| e.duration()).sum();
    assert!(report.duration() >= total, "the run covers its migrations");

    let config = config.reload().unwrap();
    assert!(
        table_exists(&config, "later"),
        "the run must continue past the failure and apply later migrations"
    );
    assert_eq!(
        vec!["bad".to_string(), "later".to_string()],
        applied_tags(&config),
        "accept-failures records the failed migration as applied"
    );
}

#[test]
fn force_skip_failures_leaves_failed_migration_unrecorded() {
    let config = failing_then_good_config();
    config.setup().unwrap();

    let report = Migrator::with_config(&config)
        .all()
        .force(ForceMode::SkipFailures)
        .allow_out_of_order(true)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["later"]);
    assert_eq!(report.skipped_tags(), ["bad"]);
    let outcomes = report
        .entries()
        .iter()
        .map(|e| (e.tag(), e.outcome()))
        .collect::<Vec<_>>();
    assert_eq!(
        outcomes,
        [
            ("bad", MigrationOutcome::FailedSkipped),
            ("later", MigrationOutcome::Applied),
        ]
    );
    assert!(!report.entries()[0].outcome().is_recorded());
    assert!(report.entries()[0].outcome().is_failure());

    let config = config.reload().unwrap();
    assert!(
        table_exists(&config, "later"),
        "the run must continue past the failure and apply later migrations"
    );
    assert_eq!(
        vec!["later".to_string()],
        applied_tags(&config),
        "skip-failures must not record the failed migration"
    );

    // The skipped `bad` migration was left unrecorded, so `later` is now applied
    // ahead of the still-pending `bad`. Under the strict default a following run
    // surfaces that gap as an ordering error rather than silently proceeding.
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(
        err.is_migration_ordering(),
        "the unrecorded skipped migration leaves an out-of-order gap on the next run, got: {err:?}"
    );

    // Opting out of the ordering check retries the skipped `bad`, which fails
    // again without force.
    let res = Migrator::with_config(&config)
        .allow_out_of_order(true)
        .apply();
    assert!(
        res.is_err(),
        "the skipped migration must be selected and fail again on retry"
    );
}

#[test]
fn apply_refreshes_applied_state_without_manual_reload() {
    // Consumers are not required to call `Config::reload` before applying:
    // the migrator re-reads applied state itself, so back-to-back runs on the
    // same un-reloaded config must not re-apply migration 1.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();

    let first = Migrator::with_config(&config).step(1).apply().unwrap();
    assert_eq!(first.tags(), ["create-users"]);

    // On the same, never-reloaded config: must pick seed-users, not fail
    // re-running create-users.
    let second = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(second.tags(), ["seed-users"]);

    let config = config.reload().unwrap();
    assert_eq!(
        vec!["create-users".to_string(), "seed-users".to_string()],
        applied_tags(&config)
    );
    assert_eq!(1, user_count(&config));
}

#[test]
fn in_memory_database_end_to_end() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();
    let config = config.reload().unwrap();

    // apply everything
    Migrator::with_config(&config).all().apply().unwrap();

    // the same live connection sees the migrated schema and data
    let config = config.reload().unwrap();
    assert_eq!(
        vec!["create-users".to_string(), "seed-users".to_string()],
        applied_tags(&config)
    );
    assert_eq!(1, user_count(&config));

    // un-apply everything; the fn-migration's `down` runs on the same db
    Migrator::with_config(&config)
        .all()
        .direction(Direction::Down)
        .apply()
        .unwrap();

    let config = config.reload().unwrap();
    assert!(applied_tags(&config).is_empty());
}

#[test]
fn an_up_run_creates_a_missing_migrations_table() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    assert!(!table_exists(&config, "__migrant_migrations"));
    assert_eq!(
        config.pending_migrations().unwrap(),
        ["create-users", "seed-users"],
        "a database without the table has nothing applied"
    );
    assert!(
        !table_exists(&config, "__migrant_migrations"),
        "reading statuses does not create the table"
    );

    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["create-users", "seed-users"]);
    assert_eq!(applied_tags(&config), ["create-users", "seed-users"]);
    assert_eq!(1, user_count(&config));
}

#[test]
fn a_down_run_without_a_migrations_table_reverts_nothing() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);

    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert!(report.is_empty());
    assert!(
        !table_exists(&config, "__migrant_migrations"),
        "a down run does not create the table"
    );
}

#[test]
fn in_memory_database_shared_across_clones() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();

    let clone = config.clone();
    {
        let handle = config.sqlite_connection().unwrap();
        let conn = handle.lock().unwrap();
        conn.execute_batch("create table t(x integer); insert into t values (1);")
            .unwrap();
    }
    let handle = clone.sqlite_connection().unwrap();
    let conn = handle.lock().unwrap();
    let n: i64 = conn
        .query_row("select count(*) from t", [], |row| row.get(0))
        .unwrap();
    assert_eq!(1, n, "clones share the same in-memory database");
}

#[test]
fn failed_migration_rolls_back_atomically() {
    let config = failing_migration_config(false);
    config.setup().unwrap();
    let config = config.reload().unwrap();

    let res = Migrator::with_config(&config).apply();
    assert!(res.is_err(), "a migration with invalid sql must fail");

    let config = config.reload().unwrap();
    // The whole migration was wrapped in a transaction: the partial `create
    // table` is rolled back and the bookkeeping row is never written.
    assert!(
        !table_exists(&config, "good"),
        "partial DDL must be rolled back"
    );
    assert!(
        applied_tags(&config).is_empty(),
        "the tag must not be recorded when the migration fails"
    );
}

#[test]
fn no_transaction_migration_leaves_partial_state() {
    let config = failing_migration_config(true);
    config.setup().unwrap();
    let config = config.reload().unwrap();

    let res = Migrator::with_config(&config).apply();
    assert!(res.is_err(), "a migration with invalid sql must fail");

    let config = config.reload().unwrap();
    // With `no_transaction`, the earlier `create table` is not rolled back...
    assert!(
        table_exists(&config, "good"),
        "without a transaction the create persists"
    );
    // ...but a failed migration is still never recorded as applied.
    assert!(
        applied_tags(&config).is_empty(),
        "the tag must not be recorded when the migration fails"
    );
}

#[test]
fn embedded_directive_opts_up_out_of_transaction() {
    // `up` carries the `-- migrant:no-transaction` directive and fails partway.
    // Without a wrapping transaction the earlier `create table` persists,
    // proving the directive was read from the embedded up SQL.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[EmbeddedMigration::with_tag("bad-up")
            .up("-- migrant:no-transaction\ncreate table up_good (x integer); insert into nope values (1);")
            .down("select 1;")
            .boxed()])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    let res = Migrator::with_config(&config).apply();
    assert!(res.is_err(), "a migration with invalid sql must fail");

    let config = config.reload().unwrap();
    assert!(
        table_exists(&config, "up_good"),
        "the directive up must run without a transaction, leaving the partial create"
    );
    assert!(applied_tags(&config).is_empty());
}

#[test]
fn directive_applies_per_direction() {
    // `up` has no directive (transactional); `down` carries the directive
    // (non-transactional). Applying up succeeds; a failing down then leaves its
    // partial state behind, demonstrating the flag is resolved per direction.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[EmbeddedMigration::with_tag("thing")
            .up("create table thing (x integer);")
            .down("-- migrant:no-transaction\ncreate table down_good (x integer); insert into nope values (1);")
            .boxed()])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    Migrator::with_config(&config).apply().unwrap();
    let config = config.reload().unwrap();
    assert_eq!(vec!["thing".to_string()], applied_tags(&config));

    let res = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply();
    assert!(res.is_err(), "the failing down migration must error");

    let config = config.reload().unwrap();
    assert!(
        table_exists(&config, "down_good"),
        "the directive down must run without a transaction, leaving the partial create"
    );
}

#[test]
fn file_migration_reads_no_transaction_directive() {
    // The `migrant` CLI discovers file migrations, so the directive must be read
    // from the up.sql on disk (not only from an in-code builder call).
    let dir = tempfile::tempdir().unwrap();
    let up = dir.path().join("up.sql");
    let down = dir.path().join("down.sql");
    std::fs::write(
        &up,
        "-- migrant:no-transaction\ncreate table up_good (x integer); insert into nope values (1);",
    )
    .unwrap();
    std::fs::write(&down, "select 1;").unwrap();

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[FileMigration::with_tag("filed").up(&up).down(&down).boxed()])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    let res = Migrator::with_config(&config).apply();
    assert!(res.is_err(), "a migration with invalid sql must fail");

    let config = config.reload().unwrap();
    assert!(
        table_exists(&config, "up_good"),
        "the file directive must opt the up out of a transaction"
    );
    assert!(applied_tags(&config).is_empty());
}

// MIGTYPE-18
#[test]
fn an_unknown_directive_fails_before_the_sql_runs() {
    let typo = "-- migrant:no-transactions\ncreate table made (x integer);";
    let dir = tempfile::tempdir().unwrap();
    let up = dir.path().join("up.sql");
    std::fs::write(&up, typo).unwrap();
    for migration in [
        EmbeddedMigration::with_tag("typo").up(typo).boxed(),
        FileMigration::with_tag("typo").up(&up).boxed(),
    ] {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let config = Config::with_settings(settings)
            .use_migrations([migration])
            .unwrap();
        let err = Migrator::with_config(&config).apply().unwrap_err();
        assert_eq!(err.tag(), Some("typo"));
        assert!(err.to_string().contains("unknown directive"), "{err}");
        assert!(!table_exists(&config, "made"));
        assert!(applied_tags(&config.reload().unwrap()).is_empty());
    }
}

#[test]
fn file_database_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");
    let settings = Settings::configure_sqlite()
        .database_path(&db_path)
        .build()
        .unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();
    assert!(db_path.exists(), "setup creates the database file");

    let config = config.reload().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    let config = config.reload().unwrap();
    assert_eq!(2, applied_tags(&config).len());
    assert_eq!(1, user_count(&config));
}

#[test]
fn checksum_recorded_for_embedded_null_for_fn_and_ordered_by_id() {
    // `create-users` is an embedded (SQL) migration and gets a checksum;
    // `seed-users` is a function migration and stores NULL by design. The rows
    // come back in recorded application order via `order by id`.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();
    let config = config.reload().unwrap();

    Migrator::with_config(&config).all().apply().unwrap();

    let rows = recorded_rows(&config);
    assert_eq!(2, rows.len());
    assert_eq!("create-users", rows[0].0);
    assert_eq!("seed-users", rows[1].0);
    let embedded_sum = rows[0]
        .1
        .as_deref()
        .expect("embedded migration has a checksum");
    assert!(
        is_hex64(embedded_sum),
        "checksum must be 64 hex chars: {embedded_sum}"
    );
    assert_eq!(None, rows[1].1, "function migrations store NULL checksum");
}

#[test]
fn file_migration_checksum_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let up = dir.path().join("up.sql");
    let down = dir.path().join("down.sql");
    std::fs::write(&up, "create table filed (x integer);").unwrap();
    std::fs::write(&down, "drop table filed;").unwrap();

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[FileMigration::with_tag("filed").up(&up).down(&down).boxed()])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    Migrator::with_config(&config).apply().unwrap();

    let rows = recorded_rows(&config);
    assert_eq!(1, rows.len());
    let sum = rows[0].1.as_deref().expect("file migration has a checksum");
    assert!(is_hex64(sum), "checksum must be 64 hex chars: {sum}");
}

#[test]
fn down_reverts_last_applied_by_recorded_order() {
    // Recorded order is authoritative: a single Down after a full Up reverts the
    // most recently applied migration (`seed-users`), leaving the earlier one.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();
    let config = config.reload().unwrap();

    Migrator::with_config(&config).all().apply().unwrap();

    Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();

    let config = config.reload().unwrap();
    assert_eq!(vec!["create-users".to_string()], applied_tags(&config));
}

#[test]
fn unknown_applied_tag_errors_and_allow_unknown_tags_opts_out() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();
    let config = config.reload().unwrap();

    // Apply the first migration, then record a tag the code does not manage.
    Migrator::with_config(&config).step(1).apply().unwrap();
    raw_insert_tag(&config, "ghost");

    // A default Up run aborts on the unknown applied tag.
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(
        err.is_migration_not_found(),
        "unknown applied tag must raise MigrationNotFound, got: {err:?}"
    );

    // Opting out lets the run ignore `ghost` and apply the remaining migration.
    Migrator::with_config(&config)
        .allow_unknown_tags(true)
        .all()
        .apply()
        .unwrap();
    let config = config.reload().unwrap();
    let applied = applied_tags(&config);
    assert!(applied.contains(&"create-users".to_string()));
    assert!(applied.contains(&"seed-users".to_string()));
}

#[test]
fn same_second_file_migrations_apply_deterministically_under_strict_checks() {
    // Regression: file migrations sharing a timestamp second must have a total,
    // deterministic discovery order. The migrator re-runs discovery on every
    // step and treats the order as authoritative; without a stamp-tie tiebreak
    // the random HashMap order could differ between steps and the default strict
    // ordering check would spuriously abort a legitimate `apply` of same-second
    // migrations. A full apply must succeed and leave every migration applied.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Four migrations, all the same second, folder-creation order deliberately
    // unsorted relative to the resolved (tag-sorted) order.
    for (folder, tbl) in [
        ("20200101000000_delta", "t_delta"),
        ("20200101000000_alpha", "t_alpha"),
        ("20200101000000_charlie", "t_charlie"),
        ("20200101000000_bravo", "t_bravo"),
    ] {
        let d = root.join(folder);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("up.sql"), format!("create table {tbl} (x integer);")).unwrap();
        std::fs::write(d.join("down.sql"), format!("drop table {tbl};")).unwrap();
    }

    // In-memory database, migrations discovered from the on-disk location (so
    // `available_migrations` goes through `search_for_migrations`, not explicit
    // `use_migrations`).
    let settings = Settings::configure_sqlite()
        .memory()
        .migration_location(root)
        .build()
        .unwrap();
    let config = Config::with_settings(settings);
    config.setup().unwrap();
    let config = config.reload().unwrap();

    // Must not raise `MigrationOrdering` under the default strict checks.
    Migrator::with_config(&config)
        .all()
        .apply()
        .expect("same-second migrations must apply cleanly under strict ordering");

    let config = config.reload().unwrap();
    assert_eq!(
        vec![
            "20200101000000_alpha".to_string(),
            "20200101000000_bravo".to_string(),
            "20200101000000_charlie".to_string(),
            "20200101000000_delta".to_string(),
        ],
        applied_tags(&config),
        "applied in the deterministic tag-sorted order"
    );
    for tbl in ["t_alpha", "t_bravo", "t_charlie", "t_delta"] {
        assert!(table_exists(&config, tbl), "{tbl} must have been created");
    }
}

#[test]
fn out_of_order_applied_tag_errors_and_allow_out_of_order_opts_out() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            EmbeddedMigration::with_tag("a")
                .up("create table a (x integer);")
                .down("drop table a;")
                .boxed(),
            EmbeddedMigration::with_tag("b")
                .up("create table b (x integer);")
                .down("drop table b;")
                .boxed(),
            EmbeddedMigration::with_tag("c")
                .up("create table c (x integer);")
                .down("drop table c;")
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    // Apply `a`, then record `c` as applied while `b` is still pending: `c` is
    // out of order relative to definition order.
    Migrator::with_config(&config).step(1).apply().unwrap();
    raw_insert_tag(&config, "c");

    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(
        err.is_migration_ordering(),
        "out-of-order application must raise MigrationOrdering, got: {err:?}"
    );

    // Opting out applies the intervening `b`.
    Migrator::with_config(&config)
        .allow_out_of_order(true)
        .apply()
        .unwrap();
    assert!(
        table_exists(&config, "b"),
        "the intervening migration must run"
    );
}

/// A `FileMigration` whose `up` file does not exist must fail to apply and record
/// *nothing* -- it must not silently record a NULL checksum (which `checksum()`
/// returns for an unreadable file) and report success. This guards the divergence
/// between the `checksum()` read (best-effort `None`) and the apply-path read
/// (which surfaces the real error).
#[test]
fn file_migration_missing_up_file_fails_and_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    // `down` exists but `up` points at a file that was never created.
    let down = dir.path().join("down.sql");
    std::fs::write(&down, "select 1;").unwrap();
    let missing_up = dir.path().join("does_not_exist_up.sql");

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[FileMigration::with_tag("filed")
            .up(&missing_up)
            .down(&down)
            .boxed()])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    let res = Migrator::with_config(&config).apply();
    assert!(
        res.is_err(),
        "applying a migration whose up file is missing must error, not silently succeed"
    );

    let config = config.reload().unwrap();
    assert!(
        applied_tags(&config).is_empty(),
        "an unreadable up file must not record the tag"
    );
    assert!(
        recorded_rows(&config).is_empty(),
        "no bookkeeping row (and so no NULL-checksum row) may be written for a failed read"
    );
}

/// Recorded application order (`order by id`) is authoritative even when a
/// migration is applied out of definition order: the intervening migration gets
/// the *latest* id, so `order by id` lists it last, and a subsequent default
/// `Down` reverts it first (the most recently applied by recorded order).
#[test]
fn recorded_order_reflects_out_of_order_run_and_down_reverts_last_applied() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            EmbeddedMigration::with_tag("a")
                .up("create table a (x integer);")
                .down("drop table a;")
                .boxed(),
            EmbeddedMigration::with_tag("b")
                .up("create table b (x integer);")
                .down("drop table b;")
                .boxed(),
            EmbeddedMigration::with_tag("c")
                .up("create table c (x integer);")
                .down("drop table c;")
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    // Apply `a`, then record `c` (as if it ran on another branch), then apply the
    // intervening `b` with the out-of-order opt-out. `b` is inserted last.
    Migrator::with_config(&config).step(1).apply().unwrap();
    raw_insert_tag(&config, "c");
    let config = config.reload().unwrap();
    Migrator::with_config(&config)
        .allow_out_of_order(true)
        .apply()
        .unwrap();

    let config = config.reload().unwrap();
    // `order by id` reflects the true application order: a, c, then b (applied
    // last), *not* definition order a, b, c.
    let order: Vec<String> = recorded_rows(&config)
        .into_iter()
        .map(|(tag, _)| tag)
        .collect();
    assert_eq!(
        vec!["a".to_string(), "c".to_string(), "b".to_string()],
        order
    );

    // A default Down reverts the most recently applied by recorded order: `b`.
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    let config = config.reload().unwrap();
    let remaining: Vec<String> = recorded_rows(&config)
        .into_iter()
        .map(|(tag, _)| tag)
        .collect();
    assert_eq!(vec!["a".to_string(), "c".to_string()], remaining);
    assert!(!table_exists(&config, "b"), "down must have reverted `b`");
}

/// A user-defined `Migratable` (only `'static + Clone`, using the trait's default
/// `checksum`) must be usable end to end: the sealed `MigratableClone` blanket
/// impl clones it into the boxed set, it applies, and -- inheriting the default
/// `checksum` of `None` -- records a NULL checksum.
#[test]
fn custom_migratable_applies_and_records_null_checksum() {
    #[derive(Clone)]
    struct Custom {
        tag: String,
    }
    impl Migratable for Custom {
        fn apply_up(&self, conn: ConnConfig) -> Result<(), BoxError> {
            conn.with_sqlite_connection(|conn| {
                conn.execute_batch("create table custom_made (x integer);")?;
                Ok(())
            })?;
            Ok(())
        }
        fn apply_down(&self, conn: ConnConfig) -> Result<(), BoxError> {
            conn.execute("drop table custom_made;")?;
            Ok(())
        }
        fn tag(&self) -> &str {
            &self.tag
        }
    }

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[Box::new(Custom {
            tag: "custom".to_string(),
        }) as Box<dyn Migratable>])
        .unwrap();
    config.setup().unwrap();
    let config = config.reload().unwrap();

    Migrator::with_config(&config).apply().unwrap();

    let config = config.reload().unwrap();
    assert!(
        table_exists(&config, "custom_made"),
        "the custom migration's up must have run"
    );
    let rows = recorded_rows(&config);
    assert_eq!(1, rows.len());
    assert_eq!("custom", rows[0].0);
    assert_eq!(
        None, rows[0].1,
        "a custom migration inherits the default `checksum` of None (NULL)"
    );
}

#[test]
fn checksum_drift_aborts_up_run_and_opt_out_applies() {
    // Apply a migration, then swap in a same-tag migration whose up-SQL differs
    // (as if the file had been edited after it ran). The recorded checksum no
    // longer matches the current one, so the next up run aborts before applying.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[EmbeddedMigration::with_tag("t")
            .up("create table t (x integer);")
            .down("drop table t;")
            .boxed()])
        .unwrap();
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    let recorded = recorded_rows(&config)[0].1.clone();
    assert!(
        recorded.is_some(),
        "the up-SQL migration records a checksum"
    );

    // Same tag, edited up-SQL: a different checksum, on the same connection.
    let config = config
        .use_migrations(&[EmbeddedMigration::with_tag("t")
            .up("create table t (x integer, y integer);")
            .down("drop table t;")
            .boxed()])
        .unwrap();

    let err = Migrator::with_config(&config).all().apply().unwrap_err();
    assert!(
        err.is_checksum_mismatch(),
        "an edited already-applied migration must abort the run, got: {err:?}"
    );
    assert!(
        format!("{err}").contains("t"),
        "the error should name the drifted tag: {err}"
    );

    // The recorded checksum is unchanged: the aborted run recorded nothing.
    assert_eq!(
        recorded,
        recorded_rows(&config)[0].1,
        "an aborted drift run must not rewrite the recorded checksum"
    );

    // Opting out bypasses the check. The migration is already applied, so the
    // run has nothing to do and simply reports empty instead of erroring.
    let report = Migrator::with_config(&config)
        .all()
        .allow_checksum_mismatch(true)
        .apply()
        .unwrap();
    assert!(
        report.is_empty(),
        "opting out applies despite drift; nothing was pending here"
    );
}

/// `abc_config` with everything applied, then `b` changed and `c` removed
fn drifted_abc_config() -> Config {
    let config = abc_config();
    Migrator::with_config(&config).apply().unwrap();
    config
        .use_migrations([
            EmbeddedMigration::with_tag("a")
                .up("create table a (x integer);")
                .down("drop table a;")
                .boxed(),
            EmbeddedMigration::with_tag("b")
                .up("create table b (x integer, y integer);")
                .down("drop table b;")
                .boxed(),
        ])
        .unwrap()
}

// TXN-11
#[test]
fn a_migration_that_leaves_a_transaction_open_fails() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations([EmbeddedMigration::with_tag("open")
            .up("begin; create table left_open (x integer);")
            .no_transaction()
            .boxed()])
        .unwrap();
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_migration_failed(), "{err:?}");
    assert!(err.to_string().contains("transaction open"), "{err}");
    assert!(!config.migration_statuses().unwrap()[0].applied());
    assert!(!table_exists(&config, "left_open"));
}

// LOCK-10
#[test]
fn a_run_inside_a_run_is_an_error() {
    fn nested(conn: ConnConfig) -> Result<(), BoxError> {
        Migrator::with_config(conn.config()).apply()?;
        Ok(())
    }
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations([FnMigration::with_tag("nested").up(nested).boxed()])
        .unwrap();
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.to_string().contains("in progress"), "{err}");
    // It is over, so another one can start.
    config.setup().unwrap();
}

// LOCK-10
#[test]
fn runs_on_clones_of_a_config_take_turns() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let migrations = (0..20).map(|i| {
        EmbeddedMigration::with_tag(&format!("m{i}"))
            .up(format!("create table shared{i} (x integer);"))
            .boxed()
    });
    let config = Config::with_settings(settings)
        .use_migrations(migrations.collect::<Vec<_>>())
        .unwrap();
    let barrier = std::sync::Barrier::new(4);
    let applied: Vec<usize> = std::thread::scope(|scope| {
        let run = || {
            let config = config.clone();
            barrier.wait();
            Migrator::with_config(&config).apply().unwrap().len()
        };
        let threads: Vec<_> = (0..4).map(|_| scope.spawn(run)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(applied.iter().sum::<usize>(), 20, "{applied:?}");
}

// MIGRATOR-16
#[test]
fn repairs_accept_changed_migrations_and_forget_missing_ones() {
    let config = drifted_abc_config();
    let before = config.applied_migrations().unwrap();
    let repairs = config.repairs().unwrap();
    let tags: Vec<&str> = repairs.iter().map(Repair::tag).collect();
    assert_eq!(tags, ["b", "c"]);
    assert!(matches!(
        &repairs[0],
        Repair::AcceptChange { recorded, current, .. }
            if Some(recorded.as_str()) == before[1].checksum() && recorded != current
    ));
    assert!(matches!(&repairs[1], Repair::Forget { .. }));
    let statuses = config.migration_statuses().unwrap();
    assert_eq!(
        serde_json::to_value(&repairs).unwrap(),
        serde_json::json!([
            { "action": "accept_change", "tag": "b", "recorded": before[1].checksum(),
              "current": statuses[1].checksum() },
            { "action": "forget", "tag": "c" },
        ])
    );
    assert!(config.check().is_err(), "finding them changes nothing");

    let migrator = Migrator::with_config(&config);
    migrator.repair(&[]).unwrap();
    migrator.repair(&repairs[..1]).unwrap();
    assert!(config.check().unwrap_err().is_migration_not_found());
    migrator.repair(&repairs[1..]).unwrap();
    config.check().unwrap();
    assert!(config.repairs().unwrap().is_empty());

    let after = config.applied_migrations().unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].applied_at(), before[1].applied_at());
    assert!(table_exists(&config, "c"), "its changes stay in place");
    assert!(migrator.apply().unwrap().is_empty());
}

#[test]
fn a_repair_that_no_longer_applies_changes_nothing() {
    let config = drifted_abc_config();
    let migrator = Migrator::with_config(&config);
    let repairs = config.repairs().unwrap();
    migrator.repair(&repairs[1..]).unwrap();

    let rows = recorded_rows(&config);
    let err = migrator.repair(&repairs).unwrap_err();
    assert!(err.is_migration(), "{err:?}");
    assert!(err.to_string().contains("`c`"), "{err}");
    assert_eq!(recorded_rows(&config), rows, "`b` was rolled back");
    // The connection is left usable.
    migrator.repair(&repairs[..1]).unwrap();
    assert!(migrator.repair(&repairs[..1]).unwrap_err().is_migration());
}

#[test]
fn matching_checksum_does_not_trip_drift_check() {
    // Re-running with the identical migration set must not be flagged as drift.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[EmbeddedMigration::with_tag("t")
            .up("create table t (x integer);")
            .down("drop table t;")
            .boxed()])
        .unwrap();
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    // A second up run over the unchanged set validates checksums and finds no
    // drift, returning an empty report rather than erroring.
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert!(report.is_empty(), "unchanged checksums must not error");
}

// DRIFT-8
#[test]
fn line_endings_and_a_byte_order_mark_are_not_drift() {
    let dir = tempfile::tempdir().unwrap();
    let up = dir.path().join("up.sql");
    let config = |settings: &Settings| {
        Config::with_settings(settings.clone())
            .use_migrations(&[FileMigration::with_tag("t").up(&up).boxed()])
            .unwrap()
    };
    let settings = Settings::configure_sqlite()
        .database_path(dir.path().join("db.db"))
        .migration_location(dir.path())
        .build()
        .unwrap();

    std::fs::write(&up, "\u{feff}create table t (\r\n  x integer\r\n);\r\n").unwrap();
    config(&settings).setup().unwrap();
    let report = Migrator::with_config(&config(&settings)).apply().unwrap();
    assert_eq!(report.tags(), ["t"]);

    std::fs::write(&up, "create table t (\n  x integer\n);\n").unwrap();
    let statuses = config(&settings).migration_statuses().unwrap();
    assert!(!statuses[0].drifted(), "{statuses:?}");
    let report = Migrator::with_config(&config(&settings)).apply().unwrap();
    assert!(report.is_empty());

    // Any other edit still is.
    std::fs::write(&up, "create table t (\n  x  integer\n);\n").unwrap();
    let err = Migrator::with_config(&config(&settings))
        .apply()
        .unwrap_err();
    assert!(err.is_checksum_mismatch(), "{err:?}");
}

#[test]
fn null_recorded_checksum_is_not_treated_as_drift() {
    // A programmatic migration records a NULL checksum. Re-running after it is
    // applied must not flag drift even though the migration reports no checksum
    // to compare against.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    // `seed-users` is an `FnMigration` recorded with a NULL checksum.
    let rows = recorded_rows(&config);
    assert!(
        rows.iter()
            .any(|(tag, sum)| tag == "seed-users" && sum.is_none()),
        "the programmatic migration records a NULL checksum: {rows:?}"
    );
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert!(
        report.is_empty(),
        "a NULL recorded checksum is skipped, not treated as drift"
    );
}

/// Read the full bookkeeping rows in recorded (`order by id`) order, including
/// each row's id and repeatable flag.
fn recorded_repeatable_rows(config: &Config) -> Vec<(i64, String, Option<String>, bool)> {
    let handle = config.sqlite_connection().unwrap();
    let conn = handle.lock().unwrap();
    let mut stmt = conn
        .prepare("select id, tag, checksum, is_repeatable from __migrant_migrations order by id")
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap();
    rows.collect::<Result<Vec<_>, _>>().unwrap()
}

/// An in-memory config with one versioned migration creating a `roles` table
/// and one repeatable migration seeding it with the given SQL.
fn repeatable_config(settings: &Settings, seed_sql: &'static str) -> Config {
    Config::with_settings(settings.clone())
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up(seed_sql)
                .boxed(),
        ])
        .unwrap()
}

fn role_names(config: &Config) -> Vec<String> {
    let handle = config.sqlite_connection().unwrap();
    let conn = handle.lock().unwrap();
    let mut stmt = conn
        .prepare("select name from roles order by name")
        .unwrap();
    let rows = stmt.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<Result<Vec<String>, _>>().unwrap()
}

// REPEAT-1, REPEAT-5, REPEAT-6
#[test]
fn repeatable_migration_reruns_only_when_its_checksum_changes() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();

    // First run: the versioned migration, then the repeatable one.
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(report.tags(), ["create-roles", "seed-roles"]);
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
    assert_eq!(role_names(&config), ["admin"]);

    // Second run over unchanged SQL: nothing re-runs.
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert!(
        report.is_empty(),
        "an unchanged repeatable migration must not re-run"
    );
    assert_eq!(role_names(&config), ["admin"]);

    let before = recorded_repeatable_rows(&config);
    assert_eq!(2, before.len());
    assert!(before[1].3, "the repeatable row records its kind");
    assert!(!before[0].3, "the versioned row does not");

    // Changing the repeatable migration's SQL is the signal to re-run it. The
    // config carries the same live in-memory connection, so the seeded rows
    // survive into the new config.
    let changed = config
        .clone()
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into roles (name) values ('editor');")
                .boxed(),
        ])
        .unwrap();
    let report = Migrator::with_config(&changed).all().apply().unwrap();
    assert_eq!(report.tags(), ["seed-roles"]);
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
    assert_eq!(role_names(&changed), ["admin", "editor"]);

    // REPEAT-6: still one row for the tag, updated in place with the new
    // checksum and keeping its original id.
    let after = recorded_repeatable_rows(&changed);
    assert_eq!(2, after.len(), "a re-run must not insert a second row");
    assert_eq!(before[1].0, after[1].0, "the row keeps its id");
    assert_eq!("seed-roles", after[1].1);
    assert_ne!(before[1].2, after[1].2, "the checksum is updated");
    assert!(after[1].3, "the row is still marked repeatable");
}

// REPEAT-2
#[test]
fn a_changed_repeatable_migration_is_not_checksum_drift() {
    // The same recorded-vs-current checksum mismatch that aborts a run for a
    // versioned migration drives the re-run for a repeatable one, with the
    // drift check left at its strict default.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    let changed = config
        .clone()
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into roles (name) values ('editor');")
                .boxed(),
        ])
        .unwrap();
    let report = Migrator::with_config(&changed)
        .all()
        .apply()
        .expect("a repeatable migration's changed checksum is not drift");
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
}

// REPEAT-4
#[test]
fn down_runs_never_revert_repeatable_migrations() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    let config = config.reload().unwrap();
    assert_eq!(applied_tags(&config), ["create-roles", "seed-roles"]);

    // Reverting everything targets only the versioned migration; the
    // repeatable row is left in place.
    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["create-roles"]);
    assert!(report.repeatable_tags().is_empty());
    let config = config.reload().unwrap();
    assert_eq!(applied_tags(&config), ["seed-roles"]);
    assert!(!table_exists(&config, "roles"), "the down migration ran");

    // REPEAT-11: re-applying restores the versioned migration, and the
    // unchanged repeatable one stays skipped.
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(report.tags(), ["create-roles"]);
    assert!(
        report.repeatable_tags().is_empty(),
        "an unchanged repeatable migration stays skipped after a down/up cycle"
    );
}

// REPEAT-1
#[test]
fn an_all_run_terminates_with_repeatable_migrations_present() {
    // A repeatable migration runs at most once per run, so an `all` run cannot
    // loop on one. This test would hang rather than fail if that broke.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
    assert_eq!(role_names(&config), ["admin"], "the seed ran exactly once");
}

// REPEAT-8
#[test]
fn statuses_report_repeatable_and_pending_state() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();

    // Before any run both migrations are pending (they will run next).
    let config = config.reload().unwrap();
    let statuses = config.migration_statuses().unwrap();
    assert!(statuses.iter().all(|s| s.pending() && !s.applied()));
    assert!(!statuses[0].repeatable());
    assert!(statuses[1].repeatable());
    assert_eq!(
        config.pending_migrations().unwrap(),
        ["create-roles", "seed-roles"]
    );

    Migrator::with_config(&config).all().apply().unwrap();
    let config = config.reload().unwrap();
    let statuses = config.migration_statuses().unwrap();
    assert!(
        statuses.iter().all(|s| s.applied() && !s.pending()),
        "everything is applied and up to date after a run"
    );
    assert!(config.pending_migrations().unwrap().is_empty());

    // Changing the repeatable migration's SQL makes it pending again while it
    // stays applied.
    let changed = config
        .clone()
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into roles (name) values ('editor');")
                .boxed(),
        ])
        .unwrap();
    let changed = changed.reload().unwrap();
    let statuses = changed.migration_statuses().unwrap();
    assert!(
        !statuses[0].pending(),
        "the versioned migration is unchanged"
    );
    assert!(
        statuses[1].applied() && statuses[1].pending() && statuses[1].repeatable(),
        "the repeatable migration is recorded but due to re-run: {statuses:?}"
    );
    assert_eq!(
        changed.pending_migrations().unwrap(),
        ["seed-roles"],
        "a changed repeatable migration is pending"
    );
}

// REPEAT-8, DRIFT-7
#[test]
fn statuses_report_applied_at_checksums_and_drift() {
    use std::time::{Duration, SystemTime};

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let migrations = |up: &'static str| {
        vec![EmbeddedMigration::with_tag("create-users")
            .up(up)
            .down("drop table users;")
            .boxed()]
    };
    let config = Config::with_settings(settings.clone())
        .use_migrations(migrations("create table users (id integer);"))
        .unwrap();
    config.setup().unwrap();

    let before = config.migration_statuses().unwrap();
    assert_eq!(before[0].applied_at(), None);
    assert_eq!(before[0].recorded_checksum(), None);
    assert!(before[0].checksum().is_some());
    assert!(!before[0].drifted());

    Migrator::with_config(&config).apply().unwrap();
    let after = config.migration_statuses().unwrap();
    let applied_at = after[0].applied_at().expect("applied_at is recorded");
    let age = SystemTime::now()
        .duration_since(applied_at)
        .unwrap_or(Duration::ZERO);
    assert!(age < Duration::from_secs(60), "applied just now: {age:?}");
    assert_eq!(after[0].recorded_checksum(), after[0].checksum());
    assert!(!after[0].drifted());

    // Editing the applied migration's SQL is drift, not a pending re-run.
    let edited = config
        .clone()
        .use_migrations(migrations("create table users (id integer, name text);"))
        .unwrap();
    assert!(edited.check().unwrap_err().is_checksum_mismatch());
    let edited = edited.migration_statuses().unwrap();
    assert!(edited[0].drifted());
    assert!(!edited[0].pending());
    assert_ne!(edited[0].recorded_checksum(), edited[0].checksum());
}

// REPEAT-5
#[test]
fn repeatable_migrations_run_after_all_pending_versioned_ones() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            // Declared first, but must still run last.
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into roles (name) values ('admin');")
                .boxed(),
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("add-index")
                .up("create index roles_name on roles (name);")
                .down("drop index roles_name;")
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();

    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(
        report.tags(),
        ["create-roles", "add-index", "seed-roles"],
        "the repeatable migration runs after the versioned sequence"
    );
}

// REPEAT-9
#[test]
fn a_failed_repeatable_rerun_rolls_back_with_its_bookkeeping() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    let before = recorded_repeatable_rows(&config);

    // Re-run with SQL that inserts a row and then fails. Both the insert and
    // the in-place bookkeeping update must roll back together.
    let broken = config
        .clone()
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into roles (name) values ('editor'); insert into nope values (1);")
                .boxed(),
        ])
        .unwrap();
    let res = Migrator::with_config(&broken).all().apply();
    assert!(res.is_err(), "the failing re-run must abort the run");
    assert_eq!(
        role_names(&broken),
        ["admin"],
        "the partial insert rolled back"
    );
    assert_eq!(
        before,
        recorded_repeatable_rows(&broken),
        "the recorded checksum is unchanged, so the migration is retried next run"
    );
}

// REPEAT-9
#[test]
fn fake_records_a_repeatable_rerun_without_running_its_sql() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(role_names(&config), ["admin"]);

    // A faked re-run updates the recorded checksum without executing the SQL,
    // so the migration is no longer stale but nothing was seeded.
    let changed = config
        .clone()
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into roles (name) values ('editor');")
                .boxed(),
        ])
        .unwrap();
    let report = Migrator::with_config(&changed)
        .all()
        .fake(true)
        .apply()
        .unwrap();
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
    assert_eq!(report.entries()[0].outcome(), MigrationOutcome::Faked);
    assert!(report.entries()[0].repeatable());
    assert_eq!(
        role_names(&changed),
        ["admin"],
        "a faked re-run must not run the SQL"
    );

    // The recorded checksum was updated, so it is no longer stale.
    let changed = changed.reload().unwrap();
    let statuses = changed.migration_statuses().unwrap();
    assert!(
        !statuses[1].pending(),
        "a faked re-run records the checksum"
    );
}

// REPEAT-9
#[test]
fn force_skip_failures_retries_a_repeatable_rerun_next_run() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    // A failing re-run under skip-failures leaves the recorded checksum alone,
    // and the run still terminates rather than retrying the same migration.
    let broken = config
        .clone()
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into nope values (1);")
                .boxed(),
        ])
        .unwrap();
    let report = Migrator::with_config(&broken)
        .all()
        .force(ForceMode::SkipFailures)
        .allow_out_of_order(true)
        .apply()
        .unwrap();
    assert!(
        report.is_empty(),
        "a skipped re-run records nothing: {report:?}"
    );

    // Still stale, so the next run retries it.
    let broken = broken.reload().unwrap();
    let statuses = broken.migration_statuses().unwrap();
    assert!(
        statuses[1].pending(),
        "an unrecorded failed re-run is retried on the next run"
    );
}

// REPEAT-9
#[test]
fn force_accept_failures_records_a_failed_repeatable_rerun_in_place() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    let before = recorded_repeatable_rows(&config);

    // Under accept-failures the re-run fails, its SQL is rolled back, but the
    // bookkeeping is still updated: the migration is marked up to date and is
    // NOT retried on the next run.
    let broken = config
        .clone()
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            EmbeddedMigration::with_tag("seed-roles")
                .repeatable()
                .up("insert into roles (name) values ('editor'); insert into nope values (1);")
                .boxed(),
        ])
        .unwrap();
    let report = Migrator::with_config(&broken)
        .all()
        .force(ForceMode::AcceptFailures)
        .apply()
        .unwrap();
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
    assert_eq!(
        role_names(&broken),
        ["admin"],
        "the failed re-run's SQL rolled back"
    );

    // The row was updated in place: still one row, same id, new checksum.
    let after = recorded_repeatable_rows(&broken);
    assert_eq!(before.len(), after.len(), "no extra row was inserted");
    assert_eq!(before[1].0, after[1].0, "the row keeps its id");
    assert_ne!(before[1].2, after[1].2, "the checksum was rewritten");

    // Marked up to date despite having failed, which is the documented
    // accept-failures tradeoff.
    let broken = broken.reload().unwrap();
    let statuses = broken.migration_statuses().unwrap();
    assert!(
        !statuses[1].pending(),
        "accept-failures records the re-run, so it is not retried"
    );
}

// REPEAT-12
#[test]
fn rerun_repeatable_reruns_an_unchanged_migration() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(role_names(&config), ["admin"]);
    let before = recorded_repeatable_rows(&config);

    // Without the override an unchanged repeatable migration is skipped.
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert!(report.is_empty());

    // With it, the SQL runs again even though nothing changed.
    let report = Migrator::with_config(&config)
        .all()
        .rerun_repeatable(true)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["seed-roles"]);
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
    assert_eq!(
        role_names(&config),
        ["admin", "admin"],
        "the seed ran a second time"
    );

    // Bookkeeping is still one row updated in place, with the same (unchanged)
    // checksum and the same id.
    let after = recorded_repeatable_rows(&config);
    assert_eq!(before.len(), after.len(), "no extra row was inserted");
    assert_eq!(before[1].0, after[1].0, "the row keeps its id");
    assert_eq!(before[1].2, after[1].2, "the checksum is unchanged");
    assert!(after[1].3);

    // The run terminates: the override does not defeat the once-per-run guard.
    let report = Migrator::with_config(&config)
        .all()
        .rerun_repeatable(true)
        .apply()
        .unwrap();
    assert_eq!(
        report.repeatable_tags(),
        ["seed-roles"],
        "each override run re-runs it exactly once"
    );
    assert_eq!(role_names(&config), ["admin", "admin", "admin"]);
}

// REPEAT-12
#[test]
fn rerun_repeatable_does_not_re_apply_versioned_migrations() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    config.setup().unwrap();
    Migrator::with_config(&config).all().apply().unwrap();

    // `create-roles` would fail if re-applied (the table exists), so a passing
    // run proves the override left it alone.
    let report = Migrator::with_config(&config)
        .all()
        .rerun_repeatable(true)
        .apply()
        .unwrap();
    assert_eq!(
        report.tags(),
        ["seed-roles"],
        "only the repeatable migration re-ran"
    );
}

// REPEAT-7
#[test]
fn registering_an_invalid_repeatable_migration_errors() {
    // A repeatable migration with a down direction.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings.clone());
    let res = config.use_migrations(&[EmbeddedMigration::with_tag("seed-roles")
        .repeatable()
        .up("select 1;")
        .down("select -1;")
        .boxed()]);
    assert!(
        res.is_err(),
        "a repeatable migration must not define a down direction"
    );

    // A repeatable migration with no up-SQL, so no checksum.
    let config = Config::with_settings(settings);
    let res = config.use_migrations(&[EmbeddedMigration::with_tag("seed-roles")
        .repeatable()
        .boxed()]);
    assert!(
        res.is_err(),
        "a repeatable migration must have a checksum to compare"
    );
}

// REPEAT-3
#[test]
fn file_migrations_declare_repeatable_through_the_up_file_directive() {
    // The directive is the CLI's route to a repeatable migration: the file set
    // is discovered from disk, with no builder call available.
    let dir = tempfile::tempdir().unwrap();
    let up = dir.path().join("up.sql");
    std::fs::write(
        &up,
        b"-- migrant:repeatable\ninsert into roles (name) values ('admin');",
    )
    .unwrap();

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            EmbeddedMigration::with_tag("create-roles")
                .up("create table roles (name text);")
                .down("drop table roles;")
                .boxed(),
            FileMigration::with_tag("seed-roles").up(&up).boxed(),
        ])
        .unwrap();
    config.setup().unwrap();

    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(
        report.repeatable_tags(),
        ["seed-roles"],
        "the up-file directive declares the migration repeatable"
    );

    // Editing the file changes its checksum, which re-runs it.
    std::fs::write(
        &up,
        b"-- migrant:repeatable\ninsert into roles (name) values ('editor');",
    )
    .unwrap();
    let report = Migrator::with_config(&config).all().apply().unwrap();
    assert_eq!(report.repeatable_tags(), ["seed-roles"]);
    assert_eq!(role_names(&config), ["admin", "editor"]);
}

/// Three plain table migrations, `a`, `b`, `c`, set up on an in-memory database.
fn abc_config() -> Config {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            EmbeddedMigration::with_tag("a")
                .up("create table a (x integer);")
                .down("drop table a;")
                .boxed(),
            EmbeddedMigration::with_tag("b")
                .up("create table b (x integer);")
                .down("drop table b;")
                .boxed(),
            EmbeddedMigration::with_tag("c")
                .up("create table c (x integer);")
                .down("drop table c;")
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();
    config
}

fn abc_with_table(table: &str) -> Config {
    let settings = Settings::configure_sqlite()
        .memory()
        .migrations_table(table)
        .build()
        .unwrap();
    let migration = |tag| {
        EmbeddedMigration::with_tag(tag)
            .up("select 1;")
            .down("-- nothing to undo")
            .boxed()
    };
    Config::with_settings(settings)
        .use_migrations(&[migration("a"), migration("b"), migration("c")])
        .unwrap()
}

#[test]
fn a_custom_migrations_table_holds_the_bookkeeping() {
    let config = abc_with_table("schema_history");
    assert_eq!(config.migrations_table(), "schema_history");

    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["a", "b", "c"]);
    assert!(table_exists(&config, "schema_history"));
    assert!(!table_exists(&config, "__migrant_migrations"));
    assert_eq!(applied_tags(&config), ["a", "b", "c"]);

    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["c"]);
    assert_eq!(applied_tags(&config), ["a", "b"]);
}

#[test]
fn setup_upgrades_a_legacy_custom_migrations_table() {
    let config = abc_with_table("schema_history");
    {
        let handle = config.sqlite_connection().unwrap();
        let conn = handle.lock().unwrap();
        conn.execute_batch(
            "create table schema_history(tag text unique);
             insert into schema_history (tag) values ('a');",
        )
        .unwrap();
    }
    config.setup().unwrap();
    assert!(!table_exists(&config, "schema_history_old"));
    assert!(!table_exists(&config, "__migrant_migrations"));

    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["b", "c"]);
}

/// `abc_with_table` with its bookkeeping table replaced by running `sql`
fn abc_with_table_from(sql: &str) -> Config {
    let config = abc_with_table("schema_history");
    let handle = config.sqlite_connection().unwrap();
    handle.lock().unwrap().execute_batch(sql).unwrap();
    config
}

// BACKEND-10
#[test]
fn a_run_upgrades_a_table_from_an_older_version() {
    let legacy = "create table schema_history(tag text unique);
         insert into schema_history (tag) values ('a'), ('b');";

    let config = abc_with_table_from(legacy);
    let up = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(up.tags(), ["c"]);
    assert_eq!(applied_tags(&config), ["a", "b", "c"]);

    let config = abc_with_table_from(legacy);
    let down = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert_eq!(down.tags(), ["b"]);
    assert_eq!(applied_tags(&config), ["a"]);

    // Reading doesn't upgrade it, and says what does.
    let config = abc_with_table_from(legacy);
    for err in [
        config.migration_statuses().unwrap_err(),
        config.reload().unwrap_err(),
        Migrator::with_config(&config).plan().unwrap_err(),
    ] {
        assert!(err.is_migration(), "{err:?}");
        assert!(err.to_string().contains("migrant setup"), "{err}");
    }
}

// BACKEND-10
#[test]
fn a_table_with_columns_from_a_newer_version_works() {
    let config = abc_with_table("schema_history");
    config.setup().unwrap();
    let handle = config.sqlite_connection().unwrap();
    handle
        .lock()
        .unwrap()
        .execute_batch("alter table schema_history add column added_in_1_x text default 'x';")
        .unwrap();
    assert!(!config.setup().unwrap());
    let up = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(up.tags(), ["a", "b", "c"]);
    let down = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert_eq!(down.tags(), ["c"]);
    let kept: i64 = handle
        .lock()
        .unwrap()
        .query_row(
            "select count(*) from schema_history where added_in_1_x = 'x'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(kept, 2);
}

// BACKEND-10
#[test]
fn a_migrations_table_naming_another_table_is_an_error() {
    let config = abc_with_table_from(
        "create table schema_history(id integer primary key, tag text, title text);
         insert into schema_history (tag, title) values ('rust', 'a post');",
    );
    for err in [
        Migrator::with_config(&config).apply().unwrap_err(),
        config.setup().unwrap_err(),
        config.migration_statuses().unwrap_err(),
    ] {
        assert!(err.is_config(), "{err:?}");
        assert!(err.to_string().contains("not a migrations table"), "{err}");
    }
    let handle = config.sqlite_connection().unwrap();
    let title: String = handle
        .lock()
        .unwrap()
        .query_row("select title from schema_history", [], |row| row.get(0))
        .unwrap();
    assert_eq!(title, "a post");
}

/// A config for the database file at `path`, with its own connection
fn file_config(path: &std::path::Path, migrations: &[Box<dyn Migratable>]) -> Config {
    let settings = Settings::configure_sqlite()
        .database_path(path)
        .build()
        .unwrap();
    Config::with_settings(settings)
        .use_migrations(migrations)
        .unwrap()
}

/// `count` migrations, each creating (and dropping) its own table
fn table_migrations(count: usize) -> Vec<Box<dyn Migratable>> {
    (0..count)
        .map(|n| {
            let up: &'static str = format!("create table t{n} (x integer);").leak();
            let down: &'static str = format!("drop table t{n};").leak();
            EmbeddedMigration::with_tag(&format!("m{n}"))
                .up(up)
                .down(down)
                .boxed()
        })
        .collect()
}

// BACKEND-9
#[test]
fn reading_a_missing_database_file_does_not_create_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing/dir/app.db");
    let config = file_config(&path, &table_migrations(2));

    let config = config.reload().unwrap();
    assert_eq!(config.pending_migrations().unwrap(), ["m0", "m1"]);
    assert!(applied_tags(&config).is_empty());
    let planned = Migrator::with_config(&config).plan().unwrap();
    assert_eq!(planned.tags(), ["m0", "m1"]);
    let reverted = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert!(reverted.is_empty());
    assert!(!dir.path().join("missing").exists());

    // The same config picks the file up once something creates it.
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["m0", "m1"]);
    assert!(path.is_file());
    assert_eq!(applied_tags(&config), ["m0", "m1"]);
}

// BACKEND-9
#[test]
fn setup_creates_a_missing_database_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing/app.db");
    let config = file_config(&path, &table_migrations(1));
    assert!(config.setup().unwrap());
    assert!(path.is_file());
    assert!(!config.setup().unwrap());
}

// LOCK-4
#[test]
fn concurrent_runs_on_one_file_apply_each_migration_once() {
    const RUNS: usize = 4;
    const MIGRATIONS: usize = 12;
    let dir = tempfile::tempdir().unwrap();
    // Missing, so the runs also race to create the file and the table.
    let path = dir.path().join("data/app.db");
    let run_all = |direction: Direction| {
        let barrier = std::sync::Barrier::new(RUNS);
        let mut tags: Vec<String> = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..RUNS)
                .map(|_| {
                    scope.spawn(|| {
                        let config = file_config(&path, &table_migrations(MIGRATIONS));
                        barrier.wait();
                        let report = Migrator::with_config(&config)
                            .direction(direction)
                            .all()
                            .apply()
                            .unwrap();
                        report.tags().to_vec()
                    })
                })
                .collect();
            runs.into_iter()
                .flat_map(|run| run.join().unwrap())
                .collect()
        });
        tags.sort();
        tags
    };
    let mut expected: Vec<String> = (0..MIGRATIONS).map(|n| format!("m{n}")).collect();

    let applied = run_all(Direction::Up);
    let config = file_config(&path, &table_migrations(MIGRATIONS));
    assert_eq!(applied_tags(&config), expected, "recorded in order");
    expected.sort();
    assert_eq!(applied, expected, "each was applied by one run");

    assert_eq!(run_all(Direction::Down), expected);
    assert!(applied_tags(&config).is_empty());
}

// LOCK-4
#[test]
fn a_down_run_stops_at_its_target_when_another_run_reverts_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let migrations = table_migrations(3);
    let config = file_config(&path, &migrations);
    Migrator::with_config(&config).apply().unwrap();

    // Another process holds the write lock, then commits having reverted m1
    // and m2, while a run down to m1 waits to revert m2.
    let other = migrant_lib::rusqlite::Connection::open(&path).unwrap();
    other
        .execute_batch(
            "begin immediate;
             drop table t2;
             drop table t1;
             delete from __migrant_migrations where tag in ('m1', 'm2');",
        )
        .unwrap();
    let err = std::thread::scope(|scope| {
        let run = scope.spawn(|| {
            Migrator::with_config(&file_config(&path, &migrations))
                .direction(Direction::Down)
                .target("m1")
                .apply()
                .unwrap_err()
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.execute_batch("commit").unwrap();
        run.join().unwrap()
    });
    assert_eq!(err.tag(), Some("m1"), "{err}");
    assert_eq!(applied_tags(&config), ["m0"]);
    assert!(table_exists(&config, "t0"));
}

// LOCK-4: `begin immediate` holds off other writers before the migration's own
// first write.
#[test]
fn a_migration_holds_the_write_lock_from_its_start() {
    fn locked(conn: ConnConfig) -> Result<(), BoxError> {
        let other = migrant_lib::rusqlite::Connection::open(conn.config().database_path()?)?;
        other.busy_timeout(std::time::Duration::ZERO)?;
        match other.execute_batch("begin immediate") {
            Ok(()) => Err("another connection took the write lock".into()),
            Err(_) => Ok(()),
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let migration = FnMigration::with_tag("locked").up(locked).in_transaction();
    let config = file_config(&path, &[migration.boxed()]);
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["locked"]);
}

// LOCK-4: nothing holds the write lock once a migration failed, so another run can
// apply it before this one records the failure that it accepts.
#[test]
fn an_accepted_failure_keeps_the_record_of_another_run() {
    /// Another run applies and records `raced`, then this one fails.
    fn lose(conn: &ConnConfig) -> Result<(), BoxError> {
        let other = migrant_lib::rusqlite::Connection::open(conn.config().database_path()?)?;
        other.execute_batch(
            "insert into __migrant_migrations (tag, applied_at) values ('raced', '2020-01-02');",
        )?;
        Err("already there".into())
    }
    let alone = FnMigration::with_tag("raced").up(|conn: ConnConfig| lose(&conn));
    let in_transaction = FnMigration::with_tag("raced")
        .up(|conn: ConnConfig| {
            conn.with_sqlite_connection(|c| Ok::<_, BoxError>(c.execute_batch("rollback")?))?;
            lose(&conn)
        })
        .in_transaction();
    for raced in [alone.boxed(), in_transaction.boxed()] {
        let dir = tempfile::tempdir().unwrap();
        let later = EmbeddedMigration::with_tag("later").up("create table later (id integer);");
        let config = file_config(&dir.path().join("app.db"), &[raced, later.boxed()]);
        let report = Migrator::with_config(&config)
            .force(ForceMode::AcceptFailures)
            .apply()
            .unwrap();
        let outcomes: Vec<_> = report
            .entries()
            .iter()
            .map(|e| (e.tag(), e.outcome()))
            .collect();
        assert_eq!(
            outcomes,
            [
                ("raced", MigrationOutcome::FailedRecorded),
                ("later", MigrationOutcome::Applied),
            ]
        );
        assert_eq!(applied_tags(&config), ["raced", "later"]);
        let handle = config.sqlite_connection().unwrap();
        let applied_at: String = handle
            .lock()
            .unwrap()
            .query_row(
                "select applied_at from __migrant_migrations where tag = 'raced'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(applied_at, "2020-01-02", "the other run's record");
    }
}

// LOCK-4
#[test]
fn a_fake_run_keeps_the_record_of_another_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let config = file_config(&path, &table_migrations(2));
    config.setup().unwrap();
    let raced = std::sync::atomic::AtomicBool::new(false);
    let report = Migrator::with_config(&config)
        .fake(true)
        .on_progress(move |_| {
            // The first call is for the start of `m0`.
            if !raced.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let other = migrant_lib::rusqlite::Connection::open(&path).unwrap();
                let sql = "insert into __migrant_migrations (tag) values ('m0')";
                other.execute_batch(sql).unwrap();
            }
        })
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["m0", "m1"]);
    assert_eq!(applied_tags(&config), ["m0", "m1"]);
}

#[test]
fn a_failed_record_leaves_no_transaction_open() {
    let config = failing_then_good_config();
    config.setup().unwrap();
    let handle = config.sqlite_connection().unwrap();
    handle
        .lock()
        .unwrap()
        .execute_batch(
            "create trigger refuse before insert on __migrant_migrations
             begin select raise(abort, 'refused'); end;",
        )
        .unwrap();
    let err = Migrator::with_config(&config)
        .force(ForceMode::AcceptFailures)
        .apply()
        .unwrap_err();
    assert!(err.to_string().contains("refused"), "{err}");
    assert!(handle.lock().unwrap().is_autocommit());
}

// LOCK-8
#[test]
fn lock_timeout_bounds_the_wait_for_a_locked_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let config = file_config(&path, &table_migrations(1));
    config.setup().unwrap();
    let busy_timeout = |config: &Config| -> i64 {
        let handle = config.sqlite_connection().unwrap();
        let conn = handle.lock().unwrap();
        conn.query_row("pragma busy_timeout", [], |row| row.get(0))
            .unwrap()
    };
    let before = busy_timeout(&config);

    let other = migrant_lib::rusqlite::Connection::open(&path).unwrap();
    // `immediate` blocks writers, `exclusive` readers too.
    for lock in ["immediate", "exclusive"] {
        other.execute_batch(&format!("begin {lock}")).unwrap();
        let started = std::time::Instant::now();
        let err = Migrator::with_config(&config)
            .lock_timeout(std::time::Duration::from_millis(100))
            .apply()
            .unwrap_err();
        assert!(err.is_lock_timeout(), "{lock}: {err}");
        // Well short of sqlite's own 5 second busy timeout.
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        assert_eq!(busy_timeout(&config), before, "{lock}: restored");
        other.execute_batch("rollback").unwrap();
    }

    // A free database is not a timeout, even with no time to wait.
    let report = Migrator::with_config(&config)
        .lock_timeout(std::time::Duration::ZERO)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["m0"]);
}

#[test]
fn a_panicking_progress_callback_leaves_no_transaction_open() {
    let config = memory_config(&table_migrations(1));
    let migrator = Migrator::with_config(&config).on_progress(|_| panic!("boom"));
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| migrator.apply()));
    assert!(run.is_err());
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["m0"]);
}

#[test]
fn an_invalid_migrations_table_is_a_config_error() {
    let err = Settings::configure_sqlite()
        .memory()
        .migrations_table("users; drop table users")
        .build()
        .unwrap_err();
    assert!(err.is_config(), "{err:?}");
}

#[test]
fn default_run_applies_every_pending_up_and_reverts_one_down() {
    let config = abc_config();

    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["a", "b", "c"]);

    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["c"], "a default down run reverts one");

    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["b", "a"]);
}

#[test]
fn target_stops_an_up_run_after_the_tag_and_a_down_run_at_it() {
    let config = abc_config();

    let report = Migrator::with_config(&config).target("b").apply().unwrap();
    assert_eq!(report.tags(), ["a", "b"]);
    let report = Migrator::with_config(&config).target("b").apply().unwrap();
    assert!(report.is_empty(), "the target is already applied");

    Migrator::with_config(&config).apply().unwrap();
    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .target("a")
        .apply()
        .unwrap();
    assert_eq!(
        report.tags(),
        ["c", "b"],
        "reverts everything after the target"
    );
    assert_eq!(config.pending_migrations().unwrap(), ["b", "c"]);

    Migrator::with_config(&config).apply().unwrap();
    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .target("a")
        .step(1)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["c"], "`step` still bounds the run");
}

// MIGRATOR-14
#[test]
fn only_runs_the_named_migrations() {
    let config = abc_config();
    let up = || Migrator::with_config(&config);
    let down = || up().direction(Direction::Down);

    // Out of order, without opting out of that check, and in definition order.
    assert_eq!(up().only(["c", "a"]).apply().unwrap().tags(), ["a", "c"]);
    assert!(up().apply().unwrap_err().is_migration_ordering());
    assert_eq!(up().only(["b", "c"]).plan().unwrap().tags(), ["b"]);
    assert!(up().only(Vec::<String>::new()).apply().unwrap().is_empty());
    assert_eq!(up().only(["b"]).apply().unwrap().tags(), ["b"]);

    // `b` was applied last, so a down run would revert it first.
    assert_eq!(
        down().only(["a", "c"]).step(1).apply().unwrap().tags(),
        ["c"]
    );
    assert_eq!(down().only(["a", "b"]).apply().unwrap().tags(), ["b", "a"]);
    assert_eq!(config.pending_migrations().unwrap(), ["a", "b", "c"]);

    let err = up().only(["a", "missing"]).apply().unwrap_err();
    assert!(err.is_tag(), "{err:?}");
    assert_eq!(err.tag(), Some("missing"));
    assert_eq!(config.pending_migrations().unwrap(), ["a", "b", "c"]);
}

#[test]
fn only_covers_repeatable_migrations() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    let up = || Migrator::with_config(&config);
    let run = |tag: &str| up().only([tag]).apply().unwrap();
    assert_eq!(run("create-roles").tags(), ["create-roles"]);
    assert_eq!(run("seed-roles").tags(), ["seed-roles"]);
    assert!(run("seed-roles").is_empty());
    let rerun = up().only(["seed-roles"]).rerun_repeatable(true);
    assert_eq!(rerun.apply().unwrap().tags(), ["seed-roles"]);
}

#[test]
fn target_must_be_an_available_versioned_migration() {
    let config = abc_config();
    let err = Migrator::with_config(&config)
        .target("missing")
        .apply()
        .unwrap_err();
    assert!(err.is_tag(), "{err:?}");
    assert_eq!(err.tag(), Some("missing"));

    let err = Migrator::with_config(&config)
        .direction(Direction::Down)
        .target("a")
        .apply()
        .unwrap_err();
    assert!(err.is_tag(), "a down target must be applied: {err:?}");

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "select 1;");
    let err = Migrator::with_config(&config)
        .target("seed-roles")
        .apply()
        .unwrap_err();
    assert!(err.is_tag(), "a repeatable target: {err:?}");
}

#[test]
fn target_skips_repeatable_migrations() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    let report = Migrator::with_config(&config)
        .target("create-roles")
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["create-roles"]);
    assert_eq!(config.pending_migrations().unwrap(), ["seed-roles"]);
}

#[test]
fn plan_lists_what_apply_would_run_without_running_it() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");

    let plan = Migrator::with_config(&config).plan().unwrap();
    assert_eq!(plan.tags(), ["create-roles", "seed-roles"]);
    assert_eq!(plan.repeatable_tags(), ["seed-roles"]);
    assert!(plan
        .entries()
        .iter()
        .all(|e| e.outcome() == MigrationOutcome::Planned));
    assert!(
        !table_exists(&config, "__migrant_migrations"),
        "a plan creates no table"
    );

    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), plan.tags());
    assert!(Migrator::with_config(&config).plan().unwrap().is_empty());

    let plan = Migrator::with_config(&config)
        .direction(Direction::Down)
        .all()
        .plan()
        .unwrap();
    assert_eq!(plan.tags(), ["create-roles"]);
    assert!(applied_tags(&config).contains(&"create-roles".to_string()));
}

// MIGRATOR-18
#[test]
fn plan_after_assumes_the_earlier_run() {
    let config = abc_config();
    let up = Migrator::with_config(&config);
    let down = up.clone().direction(Direction::Down);

    let applied = up.clone().step(2).plan().unwrap();
    assert_eq!(down.plan_after(&applied).unwrap().tags(), ["b"]);
    assert_eq!(up.plan_after(&applied).unwrap().tags(), ["c"]);
    assert!(applied_tags(&config).is_empty());

    // Also a run that was made, whose records are in the table already.
    let applied = up.apply().unwrap();
    assert!(up.plan_after(&applied).unwrap().is_empty());
    let reverted = down.clone().step(2).plan().unwrap();
    assert_eq!(up.plan_after(&reverted).unwrap().tags(), ["b", "c"]);
    let only = up.clone().only(["c"]).plan_after(&reverted).unwrap();
    assert_eq!(only.tags(), ["c"]);
    assert_eq!(applied_tags(&config), ["a", "b", "c"]);
}

// LIBRAR-15, LIBRAR-16
#[test]
fn statuses_report_missing_and_out_of_order_migrations() {
    let config = abc_config();
    Migrator::with_config(&config).step(1).apply().unwrap();
    config.check().expect("a pending migration is consistent");

    // `c` applied while `b` is not.
    raw_insert_tag(&config, "c");
    let err = config.check().unwrap_err();
    assert!(err.is_migration_ordering(), "{err:?}");
    assert_eq!(err.tag(), Some("c"));
    let out_of_order = |config: &Config| {
        config
            .migration_statuses()
            .unwrap()
            .iter()
            .map(|s| s.out_of_order())
            .collect::<Vec<_>>()
    };
    assert_eq!(out_of_order(&config), [false, false, true]);

    Migrator::with_config(&config)
        .allow_out_of_order(true)
        .apply()
        .unwrap();
    config.check().expect("no gap remains");
    assert_eq!(out_of_order(&config), [false, false, false]);

    // Tags the config doesn't manage, in recorded order after its own.
    raw_insert_tag(&config, "z-unknown");
    raw_insert_tag(&config, "unknown");
    let statuses = config.migration_statuses().unwrap();
    let tags = statuses.iter().map(|s| s.tag()).collect::<Vec<_>>();
    assert_eq!(tags, ["a", "b", "c", "z-unknown", "unknown"]);
    assert!(statuses[..3].iter().all(|s| !s.missing()));
    for status in &statuses[3..] {
        assert!(status.missing() && status.applied() && !status.pending());
        assert!(!status.drifted() && !status.out_of_order());
        assert!(status.applied_at().is_some());
        assert_eq!(status.checksum(), None);
    }
    assert!(config.pending_migrations().unwrap().is_empty());
    let err = config.check().unwrap_err();
    assert!(err.is_migration_not_found(), "{err:?}");
    assert_eq!(err.tag(), Some("z-unknown"));

    let applied = config.applied_migrations().unwrap();
    let applied = applied
        .iter()
        .map(|m| (m.tag(), m.known(), m.checksum().is_some()))
        .collect::<Vec<_>>();
    assert_eq!(
        applied,
        [
            ("a", true, true),
            ("c", true, false),
            ("b", true, true),
            ("z-unknown", false, false),
            ("unknown", false, false),
        ],
        "in recorded order"
    );
}

// LIBRAR-16, REPEAT-5
#[test]
fn a_removed_repeatable_migration_is_missing_but_consistent() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = repeatable_config(&settings, "insert into roles (name) values ('admin');");
    Migrator::with_config(&config).apply().unwrap();

    let config = config
        .use_migrations(&[EmbeddedMigration::with_tag("create-roles")
            .up("create table roles (name text);")
            .down("drop table roles;")
            .boxed()])
        .unwrap();
    let statuses = config.migration_statuses().unwrap();
    assert_eq!(statuses[1].tag(), "seed-roles");
    assert!(statuses[1].missing() && statuses[1].repeatable());
    assert!(config.applied_migrations().unwrap()[1].repeatable());
    config.check().expect("runs ignore a removed repeatable");
    assert!(Migrator::with_config(&config).apply().unwrap().is_empty());
}

// MIGRATOR-13
#[test]
fn an_up_run_stops_at_a_migration_with_nothing_to_run() {
    for empty in [
        EmbeddedMigration::with_tag("b").up(" \n").boxed(),
        EmbeddedMigration::with_tag("b").boxed(),
        FnMigration::with_tag("b").boxed(),
    ] {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let config = Config::with_settings(settings)
            .use_migrations([
                EmbeddedMigration::with_tag("a").up("-- nothing").boxed(),
                empty,
                FnMigration::with_tag("c").up(migrant_lib::noop).boxed(),
            ])
            .unwrap();
        let up = || Migrator::with_config(&config);

        let err = up().plan().unwrap_err();
        assert!(err.is_empty_up(), "{err:?}");
        let err = up().force(ForceMode::AcceptFailures).apply().unwrap_err();
        assert!(err.is_empty_up(), "{err:?}");
        assert_eq!(err.tag(), Some("b"));
        assert_eq!(applied_tags(&config), ["a"]);

        let report = up().allow_empty_up(true).apply().unwrap();
        assert_eq!(report.tags(), ["b", "c"]);
    }
}

// MIGRATOR-13
#[test]
fn a_down_run_stops_at_a_migration_with_nothing_to_run() {
    let config = || {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let config = Config::with_settings(settings)
            .use_migrations(&[
                EmbeddedMigration::with_tag("a")
                    .up("create table a (x integer);")
                    .boxed(),
                EmbeddedMigration::with_tag("b")
                    .up("create table b (x integer);")
                    .down("\n")
                    .boxed(),
                FnMigration::with_tag("c").up(migrant_lib::noop).boxed(),
                EmbeddedMigration::with_tag("d")
                    .up("select 1;")
                    .down("-- nothing to undo")
                    .boxed(),
            ])
            .unwrap();
        Migrator::with_config(&config).apply().unwrap();
        config
    };
    let down = |config: &Config| {
        Migrator::with_config(config)
            .direction(Direction::Down)
            .all()
    };

    // `d` is reverted; `c` has no function, `b` is blank, and `a` has nothing.
    let stopped = config();
    let err = down(&stopped).plan().unwrap_err();
    assert!(err.is_empty_down(), "{err:?}");
    for force in [
        ForceMode::Off,
        ForceMode::AcceptFailures,
        ForceMode::SkipFailures,
    ] {
        let run = down(&stopped).force(force).allow_out_of_order(true);
        let err = run.apply().unwrap_err();
        assert!(err.is_empty_down(), "{err:?}");
        assert_eq!(err.tag(), Some("c"));
    }
    assert_eq!(applied_tags(&stopped), ["a", "b", "c"]);

    let allowed = config();
    let report = down(&allowed).allow_empty_down(true).apply().unwrap();
    assert_eq!(report.tags(), ["d", "c", "b", "a"]);
    assert!(applied_tags(&allowed).is_empty());
    assert!(table_exists(&allowed, "a"), "only its record is removed");

    // A fake run only changes the records anyway.
    let faked = config();
    let report = down(&faked).fake(true).apply().unwrap();
    assert_eq!(report.tags(), ["d", "c", "b", "a"]);
}

#[test]
fn plan_runs_the_same_checks_as_apply() {
    let config = abc_config();
    Migrator::with_config(&config).apply().unwrap();
    raw_insert_tag(&config, "unknown");
    let err = Migrator::with_config(&config).plan().unwrap_err();
    assert!(err.is_migration_not_found(), "{err:?}");

    let err = Migrator::with_config(&config)
        .target("missing")
        .plan()
        .unwrap_err();
    assert!(err.is_tag(), "{err:?}");
}

#[test]
fn step_bounds_a_run_in_either_direction() {
    let config = abc_config();

    let report = Migrator::with_config(&config).step(2).apply().unwrap();
    assert_eq!(report.tags(), ["a", "b"]);
    let report = Migrator::with_config(&config).step(5).apply().unwrap();
    assert_eq!(report.tags(), ["c"], "stops early when none remain");
    let report = Migrator::with_config(&config).step(0).apply().unwrap();
    assert!(report.is_empty());

    let report = Migrator::with_config(&config)
        .direction(Direction::Down)
        .step(2)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["c", "b"]);
}

// MIGRATOR-3
#[test]
fn skipping_failures_requires_allowing_out_of_order() {
    let config = failing_then_good_config();
    for direction in [Direction::Up, Direction::Down] {
        let migrator = Migrator::with_config(&config)
            .direction(direction)
            .force(ForceMode::SkipFailures);
        for err in [migrator.plan().unwrap_err(), migrator.apply().unwrap_err()] {
            assert!(err.is_config(), "{err:?}");
            assert!(err.to_string().contains("allow_out_of_order"), "{err}");
        }
    }
    assert!(!table_exists(&config, "__migrant_migrations"));
}

#[test]
fn a_skipped_failure_counts_as_a_step() {
    let config = failing_then_good_config();
    config.setup().unwrap();

    let report = Migrator::with_config(&config)
        .force(ForceMode::SkipFailures)
        .allow_out_of_order(true)
        .step(1)
        .apply()
        .unwrap();
    assert!(
        report.is_empty(),
        "the one step went to the failed migration"
    );
    assert!(!table_exists(&config, "later"));

    let report = Migrator::with_config(&config)
        .force(ForceMode::SkipFailures)
        .allow_out_of_order(true)
        .step(2)
        .apply()
        .unwrap();
    assert_eq!(report.tags(), ["later"]);
}

#[test]
fn a_failed_sql_migration_keeps_its_tag_and_driver_error() {
    let config = failing_migration_config(false);
    config.setup().unwrap();

    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_migration_failed(), "got: {err:?}");
    assert!(!err.is_driver());
    match &err {
        migrant_lib::Error::MigrationFailed { tag, direction, .. } => {
            assert_eq!(tag, "bad");
            assert_eq!(*direction, Direction::Up);
        }
        other => panic!("expected MigrationFailed, got: {other:?}"),
    }
    assert!(err.to_string().contains("`bad`"), "got: {err}");
    let driver = err
        .driver_error()
        .and_then(|e| e.downcast_ref::<migrant_lib::rusqlite::Error>())
        .expect("the rusqlite error is reachable through driver_error");
    assert!(
        driver.to_string().contains("does_not_exist"),
        "got: {driver}"
    );
}

fn fail_with_io(_: ConnConfig) -> Result<(), std::io::Error> {
    Err(std::io::Error::other("disk on fire"))
}

#[test]
fn function_migrations_accept_any_error_type() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            FnMigration::with_tag("closure")
                .up(|conn: ConnConfig<'_>| -> Result<(), String> {
                    let handle = conn.sqlite_connection().map_err(|e| e.to_string())?;
                    let conn = handle.lock().unwrap();
                    conn.execute_batch("create table from_closure (x integer);")
                        .map_err(|e| e.to_string())
                })
                .down(migrant_lib::noop)
                .boxed(),
            FnMigration::with_tag("io")
                .up(fail_with_io)
                .down(migrant_lib::noop)
                .boxed(),
        ])
        .unwrap();
    config.setup().unwrap();

    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(table_exists(&config, "from_closure"));
    assert_eq!(applied_tags(&config.reload().unwrap()), ["closure"]);
    let source = std::error::Error::source(&err).expect("MigrationFailed has a source");
    let io = source
        .downcast_ref::<std::io::Error>()
        .expect("the function's own error is the source");
    assert_eq!(io.to_string(), "disk on fire");
    assert!(err.driver_error().is_none());
}

#[test]
fn public_types_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Config>();
    assert_send_sync::<Settings>();
    assert_send_sync::<Migrator>();
    assert_send_sync::<migrant_lib::Report>();
    assert_send_sync::<migrant_lib::Error>();
    assert_send_sync::<Box<dyn Migratable>>();

    fn assert_unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    assert_unwind_safe::<Config>();
}

// LIBRAR-17: application code gets the connection migrations run on.
#[test]
fn a_config_lends_its_connection() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    Migrator::with_config(&config).apply().unwrap();
    let count: i64 = config
        .with_sqlite_connection(|conn| {
            let nested = config.pending_migrations().unwrap_err();
            assert!(nested.is_config(), "{nested:?}");
            Ok(conn.query_row("select count(*) from users", [], |row| row.get(0))?)
        })
        .unwrap();
    assert_eq!(count, 1);
    let err = config
        .with_sqlite_connection(|conn| Ok(conn.execute_batch("select nope")?))
        .unwrap_err();
    assert!(err.is_driver(), "{err:?}");
    assert_eq!(1, user_count(&config));

    // An error of the application's own, and `?` into its error type.
    fn check(config: &Config) -> Result<(), Box<dyn std::error::Error>> {
        config.with_sqlite_connection(|_| Err::<(), _>("no admin".into()))?;
        Ok(())
    }
    assert_eq!(check(&config).unwrap_err().to_string(), "no admin");
}

/// The driver's error of a function migration, as it is or through a `with_*`
/// method, is found by `driver_error`.
#[test]
fn a_function_migrations_driver_error_is_reachable() {
    fn own_connection(_: ConnConfig) -> migrant_lib::rusqlite::Result<()> {
        migrant_lib::rusqlite::Connection::open_in_memory()?.execute_batch("select nope")
    }
    fn lent_connection(conn: ConnConfig) -> migrant_lib::Result<()> {
        conn.with_sqlite_connection(|c| Ok(c.execute_batch("select nope")?))
    }
    for migration in [
        FnMigration::with_tag("own").up(own_connection),
        FnMigration::with_tag("lent").up(lent_connection),
    ] {
        let config = memory_config(&[migration.boxed()]);
        let err = Migrator::with_config(&config).apply().unwrap_err();
        let driver = err.driver_error().expect("the driver's error");
        assert!(driver.is::<migrant_lib::rusqlite::Error>(), "{err:?}");
    }
}

// LIBRAR-20
#[test]
fn a_config_connects_with_the_applications_function() {
    use migrant_lib::rusqlite::Connection;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let settings = Settings::configure_sqlite()
        .database_path("/does/not/exist/unused.db")
        .build()
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let connect = {
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            let conn = Connection::open_in_memory()?;
            conn.execute_batch("create table seeded (x integer);")?;
            Ok(conn)
        }
    };
    let original = migrations_config(&settings);
    let config = original.clone().connect_sqlite_with(connect).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "connects on first use");
    assert_eq!(config.pending_migrations().unwrap().len(), 2);
    Migrator::with_config(&config).apply().unwrap();
    assert_eq!(1, user_count(&config));
    assert!(table_exists(&config.reload().unwrap(), "seeded"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The config it came from still uses its settings.
    assert!(original.applied_migrations().unwrap().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // A connection that is there already, which has to be out of a transaction.
    let existing = |sql: &str| {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(sql).unwrap();
        let mut conn = Some(conn);
        migrations_config(&settings)
            .connect_sqlite_with(move || conn.take().ok_or("used up".into()))
            .unwrap()
    };
    let config = existing("create table before (x integer);");
    Migrator::with_config(&config).apply().unwrap();
    assert!(table_exists(&config, "before") && table_exists(&config, "users"));
    let config = existing("begin; create table before (x integer);");
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_config(), "{err:?}");
    assert!(err.to_string().contains("transaction open"), "{err}");
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_driver(), "{err:?}");
    assert_eq!(err.to_string(), "used up");

    let postgres = Settings::configure_postgres()
        .database_name("app")
        .database_user("app")
        .build()
        .unwrap();
    let err = Config::with_settings(postgres)
        .connect_sqlite_with(|| Ok(Connection::open_in_memory()?))
        .unwrap_err();
    assert!(err.is_config(), "{err:?}");
}

// LIBRAR-20
#[test]
fn reloading_changed_settings_connects_with_the_same_function() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Migrant.toml");
    let write = |table: &str| {
        let settings =
            format!("database_url = \"sqlite:unused.db\"\nmigrations_table = \"{table}\"");
        std::fs::write(&path, settings).unwrap();
    };
    write("first");
    let db = dir.path().join("app.db");
    let config = Config::from_settings_file(&path)
        .unwrap()
        .use_migrations([EmbeddedMigration::with_tag("a").up("select 1;").boxed()])
        .unwrap()
        .connect_sqlite_with(move || Ok(migrant_lib::rusqlite::Connection::open(&db)?))
        .unwrap();
    Migrator::with_config(&config).apply().unwrap();
    write("second");
    let reloaded = config.reload().unwrap();
    Migrator::with_config(&reloaded).apply().unwrap();
    assert!(table_exists(&reloaded, "first") && table_exists(&reloaded, "second"));
    assert!(!dir.path().join("unused.db").exists());

    std::fs::write(&path, "database_url = \"postgres://app@localhost/app\"").unwrap();
    let err = config.reload().unwrap_err();
    assert!(err.is_config(), "{err:?}");
}

// MIGTYPE-13, MIGTYPE-14: closures need no annotations, and one function can
// tell which migration and direction it runs for.
#[test]
fn a_closure_migration_knows_its_tag_and_direction() {
    let migration = |tag: &str| {
        FnMigration::with_tag(tag)
            .up_closure(|conn| {
                let sql = format!("create table {}_{} (n integer);", conn.tag(), "up");
                conn.execute(&sql)?;
                assert_eq!(conn.direction(), Direction::Up);
                Ok(())
            })
            .down_closure(|conn| {
                assert_eq!(conn.direction(), Direction::Down);
                conn.execute(&format!("drop table {}_up;", conn.tag()))?;
                Ok(())
            })
            .in_transaction()
            .boxed()
    };
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[migration("one"), migration("two")])
        .unwrap();
    Migrator::with_config(&config).apply().unwrap();
    assert!(table_exists(&config, "one_up"));
    assert!(table_exists(&config, "two_up"));
    Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap();
    assert!(table_exists(&config, "one_up"));
    assert!(!table_exists(&config, "two_up"));
}

// LIBRAR-18
#[test]
fn reports_and_statuses_serialize() {
    use serde_json::{json, to_value};

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            EmbeddedMigration::with_tag("good").up("select 1;").boxed(),
            EmbeddedMigration::with_tag("bad").up("nope;").boxed(),
        ])
        .unwrap();
    let report = Migrator::with_config(&config)
        .force(ForceMode::SkipFailures)
        .allow_out_of_order(true)
        .apply()
        .unwrap();

    let mut value = to_value(&report).unwrap();
    assert!(value["duration_ms"].take().is_u64());
    let error = report.entries()[1].error().unwrap();
    for entry in value["entries"].as_array_mut().unwrap() {
        assert!(entry["duration_ms"].take().is_u64());
    }
    assert_eq!(
        value,
        json!({
            "direction": "up",
            "duration_ms": null,
            "entries": [
                { "tag": "good", "outcome": "applied", "repeatable": false,
                  "duration_ms": null, "error": null },
                { "tag": "bad", "outcome": "failed_skipped", "repeatable": false,
                  "duration_ms": null, "error": error },
            ],
        })
    );

    let statuses = config.migration_statuses().unwrap();
    let applied_at = statuses[0]
        .applied_at()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let checksum = statuses[0].checksum().unwrap();
    assert_eq!(
        to_value(&statuses[0]).unwrap(),
        json!({
            "tag": "good", "applied": true, "repeatable": false, "pending": false,
            "drifted": false, "missing": false, "out_of_order": false,
            "applied_at": applied_at, "checksum": checksum, "recorded_checksum": checksum,
        })
    );
    assert_eq!(to_value(&statuses[1]).unwrap()["applied_at"], json!(null));
    assert_eq!(
        to_value(config.applied_migrations().unwrap()).unwrap(),
        json!([{
            "tag": "good", "applied_at": applied_at, "checksum": checksum,
            "repeatable": false, "known": true,
        }])
    );
    assert_eq!(to_value(config.database_type()).unwrap(), json!("sqlite"));
}

#[test]
fn a_config_can_be_moved_into_a_thread_and_applied_there() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();

    let config = std::thread::spawn(move || {
        Migrator::with_config(&config).apply().unwrap();
        config
    })
    .join()
    .unwrap();
    assert_eq!(
        applied_tags(&config.reload().unwrap()),
        ["create-users", "seed-users"]
    );
    assert_eq!(1, user_count(&config));
}

#[test]
fn statuses_read_applied_state_live_without_reload() {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = migrations_config(&settings);
    config.setup().unwrap();
    assert_eq!(
        config.pending_migrations().unwrap(),
        ["create-users", "seed-users"]
    );

    Migrator::with_config(&config).step(1).apply().unwrap();
    // `config` was never reloaded.
    let applied: Vec<(String, bool)> = config
        .migration_statuses()
        .unwrap()
        .iter()
        .map(|s| (s.tag().to_string(), s.applied()))
        .collect();
    assert_eq!(
        applied,
        [
            ("create-users".to_string(), true),
            ("seed-users".to_string(), false)
        ]
    );
    assert_eq!(config.pending_migrations().unwrap(), ["seed-users"]);
}

/// A function migration built with `in_transaction()` runs its `ConnConfig`
/// work in the migrator's transaction: when it fails, the SQL it already ran
/// rolls back with the bookkeeping row.
#[test]
fn an_in_transaction_fn_migration_rolls_back_its_work() {
    fn create_then_fail(conn: ConnConfig) -> Result<(), BoxError> {
        conn.execute("create table half_done (x integer);")?;
        conn.with_sqlite_connection(|c| Ok(c.execute_batch("insert into half_done values (1);")?))?;
        Err("boom".into())
    }

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[FnMigration::with_tag("half")
            .up(create_then_fail)
            .in_transaction()
            .boxed()])
        .unwrap();
    config.setup().unwrap();
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_migration_failed(), "{err:?}");
    assert!(
        !table_exists(&config, "half_done"),
        "the function's own SQL must roll back"
    );
    assert!(recorded_rows(&config).is_empty());

    // Without `in_transaction()` the function's work is not wrapped, so the
    // table it created survives the failure.
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[FnMigration::with_tag("half").up(create_then_fail).boxed()])
        .unwrap();
    config.setup().unwrap();
    Migrator::with_config(&config).apply().unwrap_err();
    assert!(table_exists(&config, "half_done"));
    assert!(recorded_rows(&config).is_empty());
}

fn memory_config(migrations: &[Box<dyn Migratable>]) -> Config {
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    Config::with_settings(settings)
        .use_migrations(migrations)
        .unwrap()
}

// TXN-6
#[test]
fn a_migration_that_ends_its_transaction_fails() {
    for sql in [
        "create table a (x integer); commit; create table b (x integer);",
        "create table a (x integer); rollback;",
    ] {
        let config = memory_config(&[EmbeddedMigration::with_tag("ends").up(sql).boxed()]);
        let err = Migrator::with_config(&config).apply().unwrap_err();
        assert!(err.is_migration_failed(), "{err:?}");
        assert_eq!(err.tag(), Some("ends"));
        assert!(err.to_string().contains("migrant:no-transaction"), "{err}");
        assert!(recorded_rows(&config).is_empty());
    }

    // Opted out, the same SQL manages its own transaction.
    let config = memory_config(&[EmbeddedMigration::with_tag("own")
        .up("-- migrant:no-transaction\nbegin; create table a (x integer); commit;")
        .boxed()]);
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["own"]);
}

// TXN-7
#[test]
fn a_panicking_migration_rolls_back_and_leaves_the_config_usable() {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    fn create_then_panic(conn: ConnConfig) -> migrant_lib::Result<()> {
        conn.with_sqlite_connection(|c| {
            c.execute_batch("create table half_done (x integer);")?;
            panic!("boom")
        })
    }
    let config = memory_config(&[FnMigration::with_tag("panics")
        .up(create_then_panic)
        .in_transaction()
        .boxed()]);
    let panicked = catch_unwind(AssertUnwindSafe(|| Migrator::with_config(&config).apply()));
    assert_eq!(
        panicked.unwrap_err().downcast_ref::<&str>(),
        Some(&"boom"),
        "the migration's own panic resumes"
    );
    assert!(!table_exists(&config, "half_done"));
    assert!(recorded_rows(&config).is_empty());

    let config = config
        .use_migrations(&[EmbeddedMigration::with_tag("works")
            .up("create table works (x integer);")
            .boxed()])
        .unwrap();
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["works"]);
}

// TXN-8
#[test]
fn a_statement_error_the_migration_handles_keeps_its_transaction() {
    fn tolerant(conn: ConnConfig) -> Result<(), BoxError> {
        conn.execute("create table kept (x integer);")?;
        conn.execute("alter table missing add column y integer;")
            .unwrap_err();
        conn.execute("insert into kept values (1);")?;
        Ok(())
    }
    fn tolerant_then_fail(conn: ConnConfig) -> Result<(), BoxError> {
        tolerant(conn)?;
        Err("boom".into())
    }
    let config = memory_config(&[FnMigration::with_tag("tolerant")
        .up(tolerant_then_fail)
        .in_transaction()
        .boxed()]);
    Migrator::with_config(&config).apply().unwrap_err();
    assert!(
        !table_exists(&config, "kept"),
        "work before the handled error must still roll back"
    );

    let config = memory_config(&[FnMigration::with_tag("tolerant")
        .up(tolerant)
        .in_transaction()
        .boxed()]);
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["tolerant"]);
    assert!(table_exists(&config, "kept"));
}

// TXN-9
#[test]
fn a_failed_commit_fails_the_migration() {
    // The foreign key is only checked at commit.
    let deferred = "create table parent (id integer primary key);
        create table child (parent_id integer references parent (id)
            deferrable initially deferred);
        insert into child values (1);";
    let migrations = [
        EmbeddedMigration::with_tag("orphan").up(deferred).boxed(),
        EmbeddedMigration::with_tag("later")
            .up("create table later (x integer);")
            .boxed(),
    ];
    let config = memory_config(&migrations);
    {
        let handle = config.sqlite_connection().unwrap();
        let conn = handle.lock().unwrap();
        conn.execute_batch("pragma foreign_keys = on;").unwrap();
    }
    let err = Migrator::with_config(&config).apply().unwrap_err();
    assert!(err.is_migration_failed(), "{err:?}");
    assert_eq!(err.tag(), Some("orphan"));
    assert!(err.driver_error().is_some());
    assert!(!table_exists(&config, "child"));
    assert!(recorded_rows(&config).is_empty());

    // A `force` mode continues past it like any other failure.
    let report = Migrator::with_config(&config)
        .force(ForceMode::SkipFailures)
        .allow_out_of_order(true)
        .apply()
        .unwrap();
    assert_eq!(report.skipped_tags(), ["orphan"]);
    assert_eq!(report.tags(), ["later"]);
}

// MIGTYPE-11
#[test]
fn using_conn_config_inside_a_connection_closure_is_an_error() {
    fn nested_execute(conn: ConnConfig) -> migrant_lib::Result<()> {
        conn.with_sqlite_connection(|_| Ok(conn.execute("create table t (x integer);")?))
    }
    fn nested_handle(conn: ConnConfig) -> migrant_lib::Result<()> {
        conn.with_sqlite_connection(|_| {
            conn.sqlite_connection()?;
            Ok(())
        })
    }
    fn nested_closure(conn: ConnConfig) -> migrant_lib::Result<()> {
        conn.with_sqlite_connection(|_| Ok(conn.with_sqlite_connection(|_| Ok(()))?))
    }
    // On another thread, so a deadlock fails the test instead of hanging it.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for up in [nested_execute, nested_handle, nested_closure] {
            let config = memory_config(&[FnMigration::with_tag("nested").up(up).boxed()]);
            let err = Migrator::with_config(&config).apply().unwrap_err();
            // The connection is released once the closure returns.
            assert!(recorded_rows(&config).is_empty());
            tx.send(err).unwrap();
        }
    });
    for _ in 0..3 {
        let err = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a nested use must not hang");
        let migrant_lib::Error::MigrationFailed { source, .. } = &err else {
            panic!("{err:?}")
        };
        let source = source.downcast_ref::<migrant_lib::Error>().unwrap();
        assert!(source.is_config(), "{source:?}");
    }
}

/// A custom `Migratable` runs SQL on the migrator's connection through
/// `ConnConfig::execute`, inside the migrator's transaction by default.
#[test]
fn a_custom_migratable_executes_sql_in_the_migrators_transaction() {
    #[derive(Clone)]
    struct Templated {
        table: String,
        fail: bool,
    }
    impl Migratable for Templated {
        fn apply_up(&self, conn: ConnConfig) -> Result<(), BoxError> {
            conn.execute(&format!("create table {} (x integer);", self.table))?;
            if self.fail {
                return Err("boom".into());
            }
            Ok(())
        }
        fn tag(&self) -> &str {
            &self.table
        }
    }

    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&[
            Box::new(Templated {
                table: "made".to_string(),
                fail: false,
            }) as Box<dyn Migratable>,
            Box::new(Templated {
                table: "unmade".to_string(),
                fail: true,
            }),
        ])
        .unwrap();
    config.setup().unwrap();
    Migrator::with_config(&config).apply().unwrap_err();
    assert!(table_exists(&config, "made"));
    assert!(!table_exists(&config, "unmade"));
    assert_eq!(applied_tags(&config), ["made"]);

    let custom = Templated {
        table: "made".to_string(),
        fail: false,
    };
    for direction in [Direction::Up, Direction::Down] {
        assert_eq!(custom.description(direction), "made");
        assert!(custom.use_transaction(direction));
    }
    // Reverting it takes `allow_empty_down`, since it doesn't say it can be.
    let err = Migrator::with_config(&config)
        .direction(Direction::Down)
        .apply()
        .unwrap_err();
    assert!(err.is_empty_down(), "{err:?}");
}

/// Each direction of a `FileMigration` runs its own file, in a transaction by
/// default, and is described by the file's path.
#[test]
fn file_migration_applies_and_reverts() {
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let up = dir.path().join("up.sql");
    let down = dir.path().join("down.sql");
    std::fs::write(&up, "create table filed (x integer);").unwrap();
    std::fs::write(&down, "drop table filed;").unwrap();
    let migration = FileMigration::with_tag("filed").up(&up).down(&down);
    let opted_out = migration.clone().no_transaction();
    for direction in [Direction::Up, Direction::Down] {
        assert!(migration.use_transaction(direction));
        assert!(!opted_out.use_transaction(direction));
    }

    let config = memory_config(&[migration.boxed()]);
    for (direction, path) in [(Direction::Up, &up), (Direction::Down, &down)] {
        let described = Arc::new(Mutex::new(String::new()));
        let seen = described.clone();
        let report = Migrator::with_config(&config)
            .direction(direction)
            .on_progress(move |progress| {
                if let migrant_lib::Progress::Started { description, .. } = progress {
                    *seen.lock().unwrap() = description.to_string();
                }
            })
            .apply()
            .unwrap();
        assert_eq!(report.tags(), ["filed"]);
        assert_eq!(*described.lock().unwrap(), format!("{path:?}"));
        assert_eq!(table_exists(&config, "filed"), direction == Direction::Up);
    }
}

/// A function migration can open its own connection from what `ConnConfig` says
/// about the database.
#[test]
fn conn_config_has_the_database_path() {
    fn check(conn: ConnConfig) -> Result<(), BoxError> {
        // Only server databases have one.
        assert!(conn.connect_string().is_err());
        let path = conn.database_path()?;
        if path.is_absolute() && path == conn.config().database_path()? {
            return Ok(());
        }
        Err(format!("unexpected path: {path:?}").into())
    }
    let dir = tempfile::tempdir().unwrap();
    let migrations = [FnMigration::with_tag("path").up(check).boxed()];
    let config = file_config(&dir.path().join("app.db"), &migrations);
    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.tags(), ["path"]);
}

/// What a run and the database say about each migration it applied
#[test]
fn entries_and_applied_migrations_describe_each_migration() {
    fn slow(_: ConnConfig) -> Result<(), BoxError> {
        std::thread::sleep(std::time::Duration::from_millis(20));
        Ok(())
    }
    let config = memory_config(&[
        FnMigration::with_tag("slow").up(slow).boxed(),
        EmbeddedMigration::with_tag("seed")
            .up("select 1;")
            .repeatable()
            .boxed(),
    ]);
    let run = || {
        let reruns = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let seen = reruns.clone();
        let report = Migrator::with_config(&config)
            .rerun_repeatable(true)
            .on_progress(move |progress| {
                if let migrant_lib::Progress::Started { tag, rerun, .. } = progress {
                    seen.lock().unwrap().push((tag.to_string(), *rerun));
                }
            })
            .apply()
            .unwrap();
        let reruns = reruns.lock().unwrap().clone();
        (report, reruns)
    };
    let (report, reruns) = run();
    assert_eq!(reruns, [("slow".into(), false), ("seed".into(), false)]);
    let entries = report.entries();
    assert!(entries[0].duration() >= std::time::Duration::from_millis(20));
    assert_eq!([false, true], [0, 1].map(|i| entries[i].repeatable()));
    assert!(entries.iter().all(|e| !e.outcome().is_failure()));
    assert_eq!(run().1, [("seed".into(), true)]);

    let applied = config.applied_migrations().unwrap();
    assert_eq!([false, true], [0, 1].map(|i| applied[i].repeatable()));
    assert!(applied.iter().all(|m| m.applied_at().is_some()));
}

/// A run reads each migration's tag and checksum a bounded number of times,
/// not once per migration per step, so its cost grows linearly with the
/// number of migrations (it was cubic: 800 migrations took seconds).
#[test]
fn a_run_reads_each_migration_a_bounded_number_of_times() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone)]
    struct Counted {
        tag: String,
        tags: Arc<AtomicUsize>,
        checksums: Arc<AtomicUsize>,
    }
    impl Migratable for Counted {
        fn tag(&self) -> &str {
            self.tags.fetch_add(1, Ordering::Relaxed);
            &self.tag
        }
        fn checksum(&self) -> Option<String> {
            self.checksums.fetch_add(1, Ordering::Relaxed);
            Some(self.tag.clone())
        }
    }

    const N: usize = 200;
    let tags = Arc::new(AtomicUsize::new(0));
    let checksums = Arc::new(AtomicUsize::new(0));
    let migrations: Vec<Box<dyn Migratable>> = (0..N)
        .map(|i| {
            Box::new(Counted {
                tag: format!("m{i:04}"),
                tags: tags.clone(),
                checksums: checksums.clone(),
            }) as Box<dyn Migratable>
        })
        .collect();
    let settings = Settings::configure_sqlite().memory().build().unwrap();
    let config = Config::with_settings(settings)
        .use_migrations(&migrations)
        .unwrap();
    config.setup().unwrap();
    tags.store(0, Ordering::Relaxed);
    checksums.store(0, Ordering::Relaxed);

    let report = Migrator::with_config(&config).apply().unwrap();
    assert_eq!(report.len(), N);
    let (tags, checksums) = (
        tags.load(Ordering::Relaxed),
        checksums.load(Ordering::Relaxed),
    );
    assert!(
        tags <= 10 * N,
        "tag() called {tags} times for {N} migrations"
    );
    assert!(
        checksums <= 2 * N,
        "checksum() called {checksums} times for {N} migrations"
    );
}
