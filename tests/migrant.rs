//! CLI integration tests
//!
//! These run the compiled `migrant` binary on sqlite projects in temporary
//! directories, one of them a copy of the repo's own `Migrant.toml` and
//! `migrations/`, so they require the `sqlite` feature:
//!
//! ```text
//! cargo test --features sqlite,integration_tests
//! ```
#![cfg(all(feature = "integration_tests", feature = "sqlite"))]

use assert_cmd::Command;
use migrant_lib::rusqlite;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;

fn migrant() -> Command {
    let mut cmd = Command::cargo_bin("migrant").expect("binary built");
    // Every test picks its settings file by working directory or `--config`.
    cmd.env_remove("MIGRANT_CONFIG");
    cmd
}

/// A tempdir holding a copy of the repo's own `Migrant.toml` and `migrations/`
/// directory, so the project committed at the repo root is exercised without
/// running against it in place.
///
/// Running in place would leave a `db/migrant.db` behind that outlives the test.
/// A later change to the bookkeeping schema then breaks the *next* run against
/// that stale file, which CI never reproduces because it always starts from a
/// fresh checkout. Copying keeps the fixture and makes every run start clean.
fn repo_project() -> tempfile::TempDir {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = tempfile::tempdir().expect("create tempdir");
    std::fs::copy(repo.join("Migrant.toml"), dir.path().join("Migrant.toml"))
        .expect("copy Migrant.toml");
    copy_dir(&repo.join("migrations"), &dir.path().join("migrations"));
    dir
}

/// Recursively copy the contents of `from` into `to`, creating `to` if needed.
fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).expect("create dir");
    for entry in std::fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("dir entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

#[test]
fn kitchen_sink() {
    // A copy of the repo's own project, so this starts from an empty database
    // every run (see `repo_project`).
    let project = repo_project();
    // Shadows the module-level helper so every invocation below runs inside the
    // copied project rather than the repo root.
    let migrant = || {
        let mut cmd = migrant();
        cmd.current_dir(project.path());
        cmd
    };

    // make sure we're setup and back to no applied migrations. `--step` with
    // a count comfortably larger than the number of migrations reverts
    // everything and stops early once nothing remains.
    migrant().arg("setup").assert().success();
    let _ = migrant().args(["apply", "-d", "--step", "100"]).assert();

    // A down run with nothing left to un-apply is not an error; it succeeds and
    // reports the (all-unapplied) status.
    migrant()
        .args(["apply", "-d", "--step", "100"])
        .assert()
        .success()
        .stdout(contains("Nothing to revert"))
        .stdout(contains("[ ] 20170812145327_initial"))
        .stdout(contains("[ ] 20171126194042_second"));

    migrant()
        .arg("list")
        .assert()
        .success()
        .stdout(contains("Current Migration Status:"))
        .stdout(contains("[ ] 20170812145327_initial"))
        .stdout(contains("[ ] 20171126194042_second"));

    // `apply` with no flags applies all pending migrations in one invocation.
    migrant()
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("Applying: "))
        .stdout(contains("Current Migration Status:"))
        .stdout(contains("[✓] 20170812145327_initial"))
        .stdout(contains("[✓] 20171126194042_second"));

    migrant()
        .arg("list")
        .assert()
        .success()
        .stdout(contains("Current Migration Status:"))
        .stdout(contains("[✓] 20170812145327_initial"))
        .stdout(contains("[✓] 20171126194042_second"));

    migrant()
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("Nothing to apply"));

    // The list is printed once, after both halves.
    migrant()
        .arg("redo")
        .assert()
        .success()
        .stdout(contains("Reverting: "))
        .stdout(contains("[ ]").not())
        .stdout(contains("Applying: "))
        .stdout(contains("[✓] 20171126194042_second"));

    migrant()
        .args(["redo", "--all"])
        .assert()
        .success()
        .stdout(contains("Reverting: 20170812145327_initial"))
        .stdout(contains("Reverting: 20171126194042_second"))
        .stdout(contains("Applying: "))
        .stdout(contains("[✓] 20170812145327_initial"))
        .stdout(contains("[✓] 20171126194042_second"));

    migrant()
        .arg("connect-string")
        .assert()
        .success()
        .stdout(contains("db/migrant.db"));

    migrant()
        .arg("which-config")
        .assert()
        .success()
        .stdout(contains("Migrant.toml"));

    let _ = migrant().args(["apply", "-d", "--step", "100"]).assert();
}

// CLIMIG-6: `status` reports every managed migration in text and json.
#[test]
fn status_reports_text_and_json() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "first",
        "create table status_a (x integer);",
        "drop table status_a;",
    );
    new_migration(
        dir.path(),
        "second",
        "create table status_b (x integer);",
        "drop table status_b;",
    );

    // Leave one applied and one pending.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--step", "1"])
        .assert()
        .success();

    // default (text) format: summary line plus one applied and one pending row
    migrant()
        .current_dir(dir.path())
        .arg("status")
        .assert()
        .success()
        .stdout(contains("Migration status: 1 applied, 1 pending (2 total)"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_").expect("valid regex"));

    // json format is valid and carries the same counts
    let out = migrant()
        .current_dir(dir.path())
        .args(["status", "--format", "json"])
        .assert()
        .success();
    let stdout = String::from_utf8(out.get_output().stdout.clone()).expect("utf8 stdout");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid json");
    assert_eq!(value["total"], 2);
    assert_eq!(value["applied"], 1);
    assert_eq!(value["pending"], 1);
    let migrations = value["migrations"].as_array().expect("array");
    assert_eq!(migrations.len(), 2);
    assert_eq!(
        migrations.iter().filter(|m| m["applied"] == true).count(),
        1
    );
    let applied = migrations
        .iter()
        .find(|m| m["applied"] == true)
        .expect("one applied row");
    assert!(applied["applied_at"].as_u64().is_some(), "{applied}");
    assert_eq!(applied["checksum"], applied["recorded_checksum"]);
    assert_eq!(applied["drifted"], false);
}

// TUI-1: with stdout piped (not a terminal) the tui refuses to start,
// before touching the database
#[test]
fn tui_requires_an_interactive_terminal() {
    migrant()
        .arg("tui")
        .assert()
        .failure()
        .stderr(contains("requires an interactive terminal"));
}

/// A tempdir with a sqlite `Migrant.toml`, isolated from the repo's own
/// config (and from the other tests, so these run in parallel safely).
fn sqlite_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("create tempdir");
    std::fs::write(
        dir.path().join("Migrant.toml"),
        "database_type = \"sqlite\"\n\
         database_path = \"db.db\"\n\
         migration_location = \"migrations\"\n",
    )
    .expect("write Migrant.toml");
    dir
}

/// Create a migration via `migrant new` and overwrite its up/down files.
///
/// No inter-migration timing dance is needed: `migrant new`'s generated tag has
/// second-resolution timestamps, but the library now discovers/orders
/// migrations by a deterministic total order (timestamp, then tag), so
/// migrations created back-to-back in the same second still have a stable
/// definition order. (See `same_second_migrations_apply_deterministically` for
/// the regression that guards this.) Callers that assert on relative apply order
/// pick tags whose intended order they control.
fn new_migration(dir: &std::path::Path, tag: &str, up: &str, down: &str) {
    migrant()
        .current_dir(dir)
        .args(["new", tag])
        .assert()
        .success();
    let migrations = dir.join("migrations");
    let mig_dir = std::fs::read_dir(&migrations)
        .expect("read migrations dir")
        .map(|e| e.expect("dir entry").path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(&format!("_{}", tag)))
        })
        .unwrap_or_else(|| panic!("migration dir for `{}` not found", tag));
    std::fs::write(mig_dir.join("up.sql"), up).expect("write up.sql");
    std::fs::write(mig_dir.join("down.sql"), down).expect("write down.sql");
}

/// Create a migration directory directly on disk with a caller-chosen 14-digit
/// timestamp `stamp` and `tag`, bypassing `migrant new`, whose timestamp is the
/// current second.
fn raw_migration(dir: &std::path::Path, stamp: &str, tag: &str, up: &str, down: &str) {
    let mig_dir = dir.join("migrations").join(format!("{}_{}", stamp, tag));
    std::fs::create_dir_all(&mig_dir).expect("create migration dir");
    std::fs::write(mig_dir.join("up.sql"), up).expect("write up.sql");
    std::fs::write(mig_dir.join("down.sql"), down).expect("write down.sql");
}

/// Delete the on-disk migration directory whose name ends in `_<tag>`, so its
/// applied tag becomes "unknown" (recorded as applied but absent from the
/// available set).
fn remove_migration(dir: &std::path::Path, tag: &str) {
    let migrations = dir.join("migrations");
    let mig_dir = std::fs::read_dir(&migrations)
        .expect("read migrations dir")
        .map(|e| e.expect("dir entry").path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(&format!("_{}", tag)))
        })
        .unwrap_or_else(|| panic!("migration dir for `{}` not found", tag));
    std::fs::remove_dir_all(&mig_dir).expect("remove migration dir");
}

/// Rewrite the up.sql of the on-disk migration whose name ends in `_<tag>`,
/// changing its checksum as if the file were edited after it was applied.
fn edit_migration_up(dir: &std::path::Path, tag: &str, up: &str) {
    let migrations = dir.join("migrations");
    let mig_dir = std::fs::read_dir(&migrations)
        .expect("read migrations dir")
        .map(|e| e.expect("dir entry").path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(&format!("_{}", tag)))
        })
        .unwrap_or_else(|| panic!("migration dir for `{}` not found", tag));
    std::fs::write(mig_dir.join("up.sql"), up).expect("write up.sql");
}

// A migration directory with `_` in the name part (accepted by 0.x) applies,
// and the tag read back from the database is not rejected on later runs.
#[test]
fn underscore_in_tag_name_applies_and_reloads() {
    let dir = sqlite_project();
    raw_migration(
        dir.path(),
        "20260505000000",
        "with_underscore",
        "create table us_tag (x integer);",
        "drop table us_tag;",
    );
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("[✓] 20260505000000_with_underscore"));
    // Nothing pending: reloads the saved tag from the database.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("[✓] 20260505000000_with_underscore"));
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(contains("[✓] 20260505000000_with_underscore"));
}

// `setup` upgrades a bookkeeping table created by 0.x through 1.0.0-rc.2 (a
// single `tag` column), keeping its applied migrations applied.
#[test]
fn setup_upgrades_legacy_migrations_table() {
    upgrades_legacy_migrations_table(true);
}

// BACKEND-10: so does `apply` on its own. `status` names `setup` until then.
#[test]
fn apply_upgrades_legacy_migrations_table() {
    upgrades_legacy_migrations_table(false);
}

fn upgrades_legacy_migrations_table(with_setup: bool) {
    let dir = sqlite_project();
    raw_migration(
        dir.path(),
        "20260101000000",
        "first",
        "create table first (x integer);",
        "drop table first;",
    );
    raw_migration(
        dir.path(),
        "20260102000000",
        "second",
        "create table second (x integer);",
        "drop table second;",
    );
    let db = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db");
    db.execute_batch(
        "create table __migrant_migrations(tag text unique);
         create table first (x integer);
         insert into __migrant_migrations (tag) values ('20260101000000_first');",
    )
    .expect("create legacy table");
    drop(db);

    if with_setup {
        migrant()
            .current_dir(dir.path())
            .arg("setup")
            .assert()
            .success();
    } else {
        migrant()
            .current_dir(dir.path())
            .arg("status")
            .assert()
            .failure()
            .stderr(contains("migrant setup"));
    }
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("[✓] 20260101000000_first"))
        .stdout(contains("[✓] 20260102000000_second"));
    // The upgraded row reverts like any other.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--down", "--step", "2"])
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(contains("[ ] 20260101000000_first"))
        .stdout(contains("[ ] 20260102000000_second"));
}

/// Migrations whose directory names contain `_` in the name, as recorded by
/// versions before 1.0.0-rc.3 (truncated at the first `_` of the name).
fn legacy_tag_project() -> tempfile::TempDir {
    let dir = sqlite_project();
    raw_migration(
        dir.path(),
        "20261012000000",
        "player_stats",
        "create table player_stats (x integer);",
        "drop table player_stats;",
    );
    raw_migration(
        dir.path(),
        "20261012000001",
        "player_stats_backfill",
        "create table player_stats_backfill (x integer);",
        "drop table player_stats_backfill;",
    );
    raw_migration(
        dir.path(),
        "20261013000000",
        "plain-name",
        "create table plain_name (x integer);",
        "drop table plain_name;",
    );
    dir
}

/// The tags in `__migrant_migrations`, in recorded order
fn recorded_tags(dir: &std::path::Path) -> Vec<String> {
    let db = rusqlite::Connection::open(dir.join("db.db")).expect("open db");
    let mut stmt = db
        .prepare("select tag from __migrant_migrations order by id")
        .expect("prepare");
    stmt.query_map([], |row| row.get::<_, String>(0))
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect tags")
}

// Tags recorded by versions before 1.0.0-rc.3 (truncated at the first `_` of
// the name) are matched to their migrations: `list` shows them applied, `apply`
// does not re-run them, and they revert like any other.
#[test]
fn legacy_truncated_tags_are_seen_as_applied() {
    let dir = legacy_tag_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    let db = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db");
    // The tables exist, so re-running any of these migrations would fail.
    db.execute_batch(
        "create table player_stats (x integer);
         create table player_stats_backfill (x integer);
         create table plain_name (x integer);
         insert into __migrant_migrations (tag) values ('20261012000000_player');
         insert into __migrant_migrations (tag) values ('20261012000001_player');
         insert into __migrant_migrations (tag) values ('20261013000000_plain-name');",
    )
    .expect("record legacy tags");
    drop(db);

    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(contains("[✓] 20261012000000_player_stats"))
        .stdout(contains("[✓] 20261012000001_player_stats_backfill"))
        .stdout(contains("[✓] 20261013000000_plain-name"));
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("Applying").not());
    // Matching alone leaves the rows as recorded.
    assert_eq!(
        vec![
            "20261012000000_player",
            "20261012000001_player",
            "20261013000000_plain-name"
        ],
        recorded_tags(dir.path())
    );

    // A legacy-recorded migration reverts, removing its row.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--down", "--step", "2"])
        .assert()
        .success();
    assert_eq!(
        vec!["20261012000000_player"],
        recorded_tags(dir.path()),
        "reverting removes the legacy-recorded rows"
    );
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(contains("[✓] 20261012000000_player_stats"))
        .stdout(contains("[ ] 20261012000001_player_stats_backfill"))
        .stdout(contains("[ ] 20261013000000_plain-name"));
}

// `setup` upgrades a legacy table and rewrites its legacy-truncated tags to the
// full tags, leaving the migrations applied.
#[test]
fn setup_rewrites_legacy_truncated_tags() {
    let dir = legacy_tag_project();
    let db = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db");
    db.execute_batch(
        "create table __migrant_migrations(tag text unique);
         create table player_stats (x integer);
         create table player_stats_backfill (x integer);
         insert into __migrant_migrations (tag) values ('20261012000000_player');
         insert into __migrant_migrations (tag) values ('20261012000001_player');
         insert into __migrant_migrations (tag) values ('20990101000000_not-a-migration');",
    )
    .expect("create legacy table");
    drop(db);

    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    assert_eq!(
        vec![
            "20261012000000_player_stats",
            "20261012000001_player_stats_backfill",
            // Matches no available migration, so it is left as recorded.
            "20990101000000_not-a-migration",
        ],
        recorded_tags(dir.path())
    );
    // Running setup again changes nothing.
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    assert_eq!(3, recorded_tags(dir.path()).len());

    migrant()
        .current_dir(dir.path())
        .args(["apply", "--allow-unknown-tags"])
        .assert()
        .success()
        .stdout(contains("[✓] 20261012000000_player_stats"))
        .stdout(contains("[✓] 20261013000000_plain-name"));
}

// A legacy-truncated tag that could belong to more than one migration is not
// rewritten and is reported as an unknown applied tag.
#[test]
fn ambiguous_legacy_tag_is_not_rewritten() {
    let dir = sqlite_project();
    raw_migration(
        dir.path(),
        "20260505000000",
        "s3_storage",
        "create table s3_storage (x integer);",
        "drop table s3_storage;",
    );
    raw_migration(
        dir.path(),
        "20260505000000",
        "s3_cache",
        "create table s3_cache (x integer);",
        "drop table s3_cache;",
    );
    let db = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db");
    db.execute_batch(
        "create table __migrant_migrations(tag text unique);
         insert into __migrant_migrations (tag) values ('20260505000000_s3');",
    )
    .expect("create legacy table");
    drop(db);

    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    assert_eq!(vec!["20260505000000_s3"], recorded_tags(dir.path()));
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure()
        .stderr(contains(
            "applied migration `20260505000000_s3` is not among the available migrations",
        ));
}

// A migration directory whose name is not a valid tag is rejected during
// discovery, naming the directory.
#[test]
fn invalid_migration_dir_name_errors_on_discovery() {
    let dir = sqlite_project();
    raw_migration(
        dir.path(),
        "20260505000000",
        "Bad Name",
        "create table bad_tag (x integer);",
        "drop table bad_tag;",
    );
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .failure()
        .stderr(contains("20260505000000_Bad Name"));
}

// CLIMIG: `apply --step N --down` reverts at most N applied migrations
// (newest-first) and stops early once nothing remains, mirroring the up
// direction. Only the up direction was exercised before.
#[test]
fn apply_step_down_reverts_limited_and_stops_early() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "one",
        "create table step_down_a (x integer);",
        "drop table step_down_a;",
    );
    new_migration(
        dir.path(),
        "two",
        "create table step_down_b (x integer);",
        "drop table step_down_b;",
    );
    new_migration(
        dir.path(),
        "three",
        "create table step_down_c (x integer);",
        "drop table step_down_c;",
    );

    // Apply everything up first.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    // `--step 2 --down` reverts exactly the two most-recently applied
    // (`three`, then `two`), leaving only `one` applied.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--step", "2", "--down"])
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_one").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_two").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_three").expect("valid regex"));

    // `--step 100 --down` with only one applied reverts it and stops early
    // instead of erroring once nothing remains.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--step", "100", "--down"])
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_one").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_two").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_three").expect("valid regex"));
}

// CLIMIG-4: end-to-end unknown-applied-tag strictness. With an applied tag that
// is no longer among the available migrations, a plain `apply` aborts; the same
// run with `--allow-unknown-tags` succeeds. (Flag *acceptance* is covered
// elsewhere; this drives the actual error path and the opt-out.)
#[test]
fn apply_unknown_tag_rejected_then_allowed() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "solo",
        "create table unknown_solo (x integer);",
        "drop table unknown_solo;",
    );

    // Apply it, then delete its files so the applied tag becomes unknown.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    remove_migration(dir.path(), "solo");

    // A plain up run enforces the unknown-tag check and aborts.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure()
        .stderr(contains("MigrationNotFound"))
        .stderr(contains("is not among the available migrations"))
        .stderr(contains("`--allow-unknown-tags` ignores it"));

    // Opting out lets the run proceed (nothing left to apply).
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--allow-unknown-tags"])
        .assert()
        .success();
}

// CLIMIG-4: end-to-end out-of-order strictness. `--force=skip-failures` leaves a
// later migration applied ahead of an earlier, still-pending one; a plain
// `apply` then aborts as out-of-order, while `--allow-out-of-order` proceeds.
#[test]
fn apply_out_of_order_rejected_then_allowed() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    // `a-bad` is defined first (earlier second) but its SQL fails; `b-good`
    // is defined second and succeeds.
    new_migration(
        dir.path(),
        "a-bad",
        "insert into does_not_exist values (1);",
        "select 1;",
    );
    new_migration(
        dir.path(),
        "b-good",
        "create table ooo_good (x integer);",
        "drop table ooo_good;",
    );

    // skip-failures leaves `b-good` applied ahead of the still-pending `a-bad`.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--force=skip-failures", "--allow-out-of-order"])
        .assert()
        .code(4);
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_a-bad").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_b-good").expect("valid regex"));

    // A plain up run detects the out-of-order applied set and aborts.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure()
        .stderr(contains("MigrationOrdering"))
        .stderr(contains("out of order"))
        .stderr(contains("hint: pass `--allow-out-of-order`"));

    // Opting out lets the run proceed past the intervening migration.
    // (`a-bad` still fails, so `--force` records it and the run completes.)
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--allow-out-of-order", "--force"])
        .assert()
        .code(4);
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_a-bad").expect("valid regex"));
}

// DRIFT-1/DRIFT-6: an already-applied migration whose up.sql is edited aborts a
// following `apply` with a checksum mismatch, and `--allow-checksum-mismatch`
// proceeds past the drift.
#[test]
fn apply_checksum_drift_rejected_then_allowed() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "seed",
        "create table seed (x integer);",
        "drop table seed;",
    );
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    // Edit the applied migration's up.sql: its checksum no longer matches.
    edit_migration_up(
        dir.path(),
        "seed",
        "create table seed (x integer, y integer);",
    );

    // A plain up run detects the drift and aborts before applying anything.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure()
        .stderr(contains("ChecksumMismatch"))
        .stderr(contains("has changed since it was applied"))
        .stderr(contains("--allow-checksum-mismatch"));

    // Opting out lets the run proceed (the migration is already applied, so
    // there is nothing left to do).
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--allow-checksum-mismatch"])
        .assert()
        .success();
}

// CLIMIG-3: `new` reports the created up/down file paths on stdout.
#[test]
fn new_reports_created_paths() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();

    migrant()
        .current_dir(dir.path())
        .args(["new", "reported"])
        .assert()
        .success()
        .stdout(
            predicates::str::is_match(r"Created: .*_reported[\\/]+up\.sql").expect("valid regex"),
        )
        .stdout(
            predicates::str::is_match(r"Created: .*_reported[\\/]+down\.sql").expect("valid regex"),
        );
}

// CLIMIG-1: `new` doesn't connect to the database.
#[test]
fn new_needs_no_database() {
    let dir = sqlite_project();
    let assert = migrant()
        .current_dir(dir.path())
        .args(["new", "offline"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).expect("utf8 stdout");
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
    assert!(!dir.path().join("db.db").exists());
}

/// Create a repeatable migration via `migrant new --repeatable` and overwrite
/// its up file, keeping the `-- migrant:repeatable` directive.
fn new_repeatable_migration(dir: &std::path::Path, tag: &str, up: &str) {
    migrant()
        .current_dir(dir)
        .args(["new", "--repeatable", tag])
        .assert()
        .success();
    edit_migration_up(dir, tag, &format!("-- migrant:repeatable\n{}", up));
}

// CLIMIG-1/REPEAT-10: `new --repeatable` creates only a seeded up.sql.
#[test]
fn new_repeatable_creates_only_a_seeded_up_file() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();

    migrant()
        .current_dir(dir.path())
        .args(["new", "--repeatable", "seed-roles"])
        .assert()
        .success()
        .stdout(
            predicates::str::is_match(r"Created: .*_seed-roles[\\/]+up\.sql").expect("valid regex"),
        )
        .stdout(contains("down.sql").not());

    let mig_dir = std::fs::read_dir(dir.path().join("migrations"))
        .expect("read migrations dir")
        .map(|e| e.expect("dir entry").path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("_seed-roles"))
        })
        .expect("migration dir created");
    assert!(!mig_dir.join("down.sql").exists(), "no down.sql is created");
    let up = std::fs::read_to_string(mig_dir.join("up.sql")).expect("read up.sql");
    assert_eq!("-- migrant:repeatable\n", up);
}

// REPEAT-1/REPEAT-8/CLIMIG-6: a repeatable migration re-runs when its up file
// changes, and `status` reports it as repeatable and pending beforehand.
#[test]
fn repeatable_migration_reruns_through_the_cli() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "create-roles",
        "create table roles (name text);",
        "drop table roles;",
    );
    new_repeatable_migration(
        dir.path(),
        "seed-roles",
        "insert into roles (name) values ('admin');",
    );

    // Before the first run the repeatable migration is pending.
    migrant()
        .current_dir(dir.path())
        .args(["status", "--format", "json"])
        .assert()
        .success()
        .stdout(contains("\"repeatable\": true"))
        .stdout(contains("\"pending\": true"));

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    // Applied and up to date: annotated but not marked for a re-run.
    migrant()
        .current_dir(dir.path())
        .arg("status")
        .assert()
        .success()
        .stdout(contains("(repeatable)"))
        .stdout(contains("will re-run").not())
        .stdout(contains("0 pending"));

    // Re-running with nothing changed does not re-apply it.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("Re-applying").not());

    // Editing the up file changes its checksum, which is the re-run signal
    // rather than the drift error a versioned migration would raise.
    edit_migration_up(
        dir.path(),
        "seed-roles",
        "-- migrant:repeatable\ninsert into roles (name) values ('editor');",
    );
    migrant()
        .current_dir(dir.path())
        .arg("status")
        .assert()
        .success()
        .stdout(contains("(repeatable, will re-run)"))
        .stdout(contains("2 applied, 1 pending"));

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("Re-applying: "));

    // Both seeds ran, and the tag still has exactly one bookkeeping row.
    let db = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db");
    let names: Vec<String> = db
        .prepare("select name from roles order by name")
        .expect("prepare")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(names, ["admin", "editor"]);
    let rows: i64 = db
        .query_row(
            "select count(*) from __migrant_migrations where tag like '%seed-roles'",
            [],
            |r| r.get(0),
        )
        .expect("count rows");
    assert_eq!(1, rows, "a re-run updates the row in place");
    let repeatable: bool = db
        .query_row(
            "select is_repeatable from __migrant_migrations where tag like '%seed-roles'",
            [],
            |r| r.get(0),
        )
        .expect("read is_repeatable");
    assert!(repeatable, "the row records the migration's kind");
}

// REPEAT-12: `apply --rerun-repeatable` re-runs an unchanged repeatable
// migration; without it nothing runs.
#[test]
fn apply_rerun_repeatable_runs_unchanged_migrations() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "create-roles",
        "create table roles (name text);",
        "drop table roles;",
    );
    new_repeatable_migration(
        dir.path(),
        "seed-roles",
        "insert into roles (name) values ('admin');",
    );
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    // Nothing changed, so a plain re-apply does nothing.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success()
        .stdout(contains("Re-applying").not());

    // The flag runs it anyway.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--rerun-repeatable"])
        .assert()
        .success()
        .stdout(contains("Re-applying: "));

    let db = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db");
    let count: i64 = db
        .query_row("select count(*) from roles", [], |r| r.get(0))
        .expect("count roles");
    assert_eq!(2, count, "the seed ran a second time");
    // Still one bookkeeping row for the tag.
    let rows: i64 = db
        .query_row(
            "select count(*) from __migrant_migrations where tag like '%seed-roles'",
            [],
            |r| r.get(0),
        )
        .expect("count rows");
    assert_eq!(1, rows);
}

// REPEAT-13: `redo` warns that it does not revert repeatable migrations.
#[test]
fn redo_warns_that_it_skips_repeatable_migrations() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "create-roles",
        "create table roles (name text);",
        "drop table roles;",
    );

    // With no repeatable migrations there is nothing to warn about.
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("redo")
        .assert()
        .success()
        .stderr(contains("does not revert repeatable").not());

    // Once one is applied, `redo` says so, naming it, and points at the flag.
    new_repeatable_migration(
        dir.path(),
        "seed-roles",
        "insert into roles (name) values ('admin');",
    );
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("redo")
        .assert()
        .success()
        .stderr(contains("does not revert repeatable migrations"))
        .stderr(contains("seed-roles"))
        .stderr(contains("--rerun-repeatable"));

    // `--rerun-repeatable` makes the note moot, so it is suppressed.
    migrant()
        .current_dir(dir.path())
        .args(["redo", "--rerun-repeatable"])
        .assert()
        .success()
        .stderr(contains("does not revert repeatable").not());
}

// REPEAT-4: `apply --down` never reverts a repeatable migration.
#[test]
fn apply_down_leaves_repeatable_migrations_recorded() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "create-roles",
        "create table roles (name text);",
        "drop table roles;",
    );
    new_repeatable_migration(
        dir.path(),
        "seed-roles",
        "insert into roles (name) values ('admin');",
    );
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    // The repeatable migration was applied last, but the down run targets the
    // versioned one and leaves the repeatable row alone.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "-d", "--step", "100"])
        .assert()
        .success();

    let db = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db");
    let remaining: Vec<String> = db
        .prepare("select tag from __migrant_migrations order by id")
        .expect("prepare")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(1, remaining.len(), "only the repeatable row remains");
    assert!(remaining[0].ends_with("_seed-roles"));
}

// REPEAT-4/REPEAT-7: a repeatable migration that also defines a down direction
// is rejected rather than silently ignored.
#[test]
fn repeatable_migration_with_a_down_file_is_rejected() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    // `new` (not `new --repeatable`) writes a down.sql; adding the directive to
    // the up file then makes the pair invalid.
    new_migration(
        dir.path(),
        "seed-roles",
        "-- migrant:repeatable\ninsert into roles (name) values ('admin');",
        "delete from roles;",
    );

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure()
        .stderr(contains("seed-roles"))
        .stderr(contains("down"));
}

// REGRESSION (migrant_lib same-second ordering fix): migrations that share the
// exact same timestamp second must have a deterministic definition order.
//
// The library previously discovered migrations via a randomly-seeded `HashMap`
// and a *stable* `sort_by_key(|m| m.stamp)`, so same-second ties kept
// nondeterministic HashMap iteration order. Because each `apply_next` re-runs
// discovery, a single default `migrant apply` of same-second migrations could
// see one order on one step and a different order on the next, and the item-4
// out-of-order check would then spuriously abort a perfectly legitimate set
// with `MigrationOrdering` (~50% of runs). `migrant_lib::ops` now sorts by a
// total order (timestamp, then tag), so this test drives the default strict
// path (no `--allow-*` flags) over same-second migrations and asserts it
// succeeds deterministically -- applying all of them in a stable tag order --
// across repeated runs.
#[test]
fn same_second_migrations_apply_deterministically() {
    let dir = sqlite_project();
    // Three legitimate migrations sharing the exact same timestamp second. The
    // deterministic tiebreak is by tag, so definition order is aaa < bbb < ccc.
    raw_migration(
        dir.path(),
        "20200101000000",
        "aaa",
        "create table ss_aaa (x integer);",
        "drop table ss_aaa;",
    );
    raw_migration(
        dir.path(),
        "20200101000000",
        "bbb",
        "create table ss_bbb (x integer);",
        "drop table ss_bbb;",
    );
    raw_migration(
        dir.path(),
        "20200101000000",
        "ccc",
        "create table ss_ccc (x integer);",
        "drop table ss_ccc;",
    );
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();

    // Repeat: a default `apply` (strict checks, no allow-flags) must succeed
    // every time and apply all three. Under the old bug this aborted with
    // `MigrationOrdering` on roughly half the runs; the fix makes it stable.
    for _ in 0..10 {
        migrant()
            .current_dir(dir.path())
            .arg("apply")
            .assert()
            .success();

        let out = migrant()
            .current_dir(dir.path())
            .arg("list")
            .assert()
            .success()
            .stdout(contains("[✓] 20200101000000_aaa"))
            .stdout(contains("[✓] 20200101000000_bbb"))
            .stdout(contains("[✓] 20200101000000_ccc"));

        // Definition/list order is the deterministic tiebreak: aaa, bbb, ccc.
        let stdout = String::from_utf8(out.get_output().stdout.clone()).expect("utf8 stdout");
        let a = stdout.find("20200101000000_aaa").expect("aaa listed");
        let b = stdout.find("20200101000000_bbb").expect("bbb listed");
        let c = stdout.find("20200101000000_ccc").expect("ccc listed");
        assert!(
            a < b && b < c,
            "same-second order must be stable (aaa,bbb,ccc)"
        );

        // Reset to all-unapplied for the next iteration.
        migrant()
            .current_dir(dir.path())
            .args(["apply", "-d", "--step", "100"])
            .assert()
            .success();
    }
}

// CLIPRO-3: without a config, commands error and point at `init` instead of
// silently starting the interactive config-creation flow.
#[test]
fn no_config_errors_and_points_at_init() {
    let dir = tempfile::tempdir().expect("create tempdir");
    for cmd in ["list", "which-config", "setup", "connect-string"] {
        migrant()
            .current_dir(dir.path())
            .arg(cmd)
            .assert()
            .failure()
            .stderr(contains("No `Migrant.toml` found"))
            .stderr(contains("migrant init"));
    }
}

// CLIPRO-1: non-interactive `init` writes a config without prompting.
#[test]
fn init_non_interactive_creates_config() {
    let dir = tempfile::tempdir().expect("create tempdir");
    migrant()
        .current_dir(dir.path())
        .args(["init", "-t", "sqlite", "--no-confirm"])
        .assert()
        .success();
    let config = std::fs::read_to_string(dir.path().join("Migrant.toml"))
        .expect("Migrant.toml must be created");
    assert!(config.contains("database_type = \"sqlite\""));

    // The sqlite template works as it is written.
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    assert!(dir.path().join("app.db").exists());
}

// CLIPRO-1: interactively, `init` asks for what it needs and runs `setup`. The
// template of a server opens in the editor, and a file that can't be used yet
// says what to do next.
#[cfg(unix)]
#[test]
fn init_prompts_for_the_database_and_runs_setup() {
    let init = |dir: &std::path::Path, args: &[&str], stdin: &str| {
        migrant()
            .current_dir(dir)
            .env("VISUAL", "true")
            .arg("init")
            .args(args)
            .write_stdin(stdin)
            .assert()
    };
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).expect("read Migrant.toml");

    // A wrong type is asked for again, and the file of the database has a default.
    let dir = tempfile::tempdir().expect("create tempdir");
    init(dir.path(), &[], "y\npostgresql\nsqlite\n\n")
        .success()
        .stdout(contains("Enter one of sqlite, postgres, or mysql"))
        .stdout(contains("Setup complete"))
        .stdout(contains("migrant new <NAME>"))
        .stdout(contains("Running: ").not());
    assert!(dir.path().join("app.db").is_file());

    // Declining the directory asks for another.
    let dir = tempfile::tempdir().expect("create tempdir");
    init(dir.path(), &[], "n\nsub/dir\nsqlite\ndata/my.db\n").success();
    assert!(!dir.path().join("Migrant.toml").exists());
    let settings = read(dir.path().join("sub/dir/Migrant.toml"));
    assert!(settings.contains("database_path = \"data/my.db\""));
    assert!(dir.path().join("sub/dir/data/my.db").is_file());

    // The file can also be given as a URL.
    let dir = tempfile::tempdir().expect("create tempdir");
    init(dir.path(), &[], "y\nsqlite\nsqlite:data/my.db\n").success();
    let settings = read(dir.path().join("Migrant.toml"));
    assert!(settings.contains("database_url = \"sqlite:data/my.db\""));
    assert!(dir.path().join("data/my.db").is_file());

    let dir = tempfile::tempdir().expect("create tempdir");
    init(dir.path(), &[], "n\n\n")
        .code(1)
        .stderr(contains("Cancelled. Nothing was created"));
    // Input that ends early creates nothing either.
    init(dir.path(), &[], "y\n")
        .code(1)
        .stderr(contains("stdin is closed"));
    assert!(!dir.path().join("Migrant.toml").exists());

    // The URL of a server is asked for until it is one of that database, and
    // without it the template opens.
    init(
        dir.path(),
        &["--type", "postgres"],
        "y\nmysql://me@db/app\nlocalhost/app\n\n",
    )
    .code(1)
    .stdout(contains("That is a mysql URL"))
    .stdout(contains("missing a scheme"))
    .stdout(contains("Running: `true "))
    .stderr(contains(
        "Migrant.toml` was written, but not set up. Fix the problem below, then run \
         `migrant setup`",
    ))
    .stderr(contains("`database_name` is empty (in ").and(contains("Migrant.toml)")));

    let dir = tempfile::tempdir().expect("create tempdir");
    init(
        dir.path(),
        &["--type", "postgres"],
        "y\nenv:MIGRANT_TEST_UNSET\n",
    )
    .code(1)
    .stdout(contains("Running: ").not())
    .stderr(contains("`MIGRANT_TEST_UNSET` referenced in settings"));
    let settings = read(dir.path().join("Migrant.toml"));
    assert!(settings.contains("database_url = \"env:MIGRANT_TEST_UNSET\""));

    // Nothing listens at this one, or this binary has no driver for it.
    let dir = tempfile::tempdir().expect("create tempdir");
    let url = "postgres://me@127.0.0.1:1/app";
    init(dir.path(), &["--type", "postgres"], &format!("y\n{url}\n"))
        .code(1)
        .stdout(contains("Running: ").not())
        .stderr(contains("was written, but not set up"));
    let settings = read(dir.path().join("Migrant.toml"));
    assert!(settings.contains(&format!("database_url = \"{url}\"")));
}

// CLIPRO-3: `which-config` helps to find out why a file can't be used.
#[test]
fn which_config_does_not_read_the_file() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let settings = dir.path().join("Migrant.toml");
    for content in [
        "not toml",
        "database_type = \"sqlite\"\ndatabase_path = \"env:MIGRANT_TEST_UNSET\"\n",
    ] {
        std::fs::write(&settings, content).expect("write Migrant.toml");
        migrant()
            .current_dir(dir.path())
            .arg("which-config")
            .assert()
            .success()
            .stdout(contains("Migrant.toml"));
        migrant()
            .current_dir(dir.path())
            .arg("list")
            .assert()
            .code(1)
            .stderr(contains("ConfigError").and(contains("Migrant.toml")));
    }
}

#[test]
fn init_rejects_invalid_database_type() {
    let dir = tempfile::tempdir().expect("create tempdir");
    migrant()
        .current_dir(dir.path())
        .args(["init", "-t", "nosuchdb", "--no-confirm"])
        .assert()
        .code(2)
        .stderr(contains("[possible values: sqlite, postgres, mysql]"));
    assert!(
        !dir.path().join("Migrant.toml").exists(),
        "no config may be written on error"
    );
}

// CLIPRO-1: `init` leaves an existing settings file alone, prompting or not.
#[test]
fn init_does_not_overwrite_a_settings_file() {
    let dir = sqlite_project();
    let path = dir.path().join("Migrant.toml");
    let before = std::fs::read_to_string(&path).expect("read Migrant.toml");
    for args in [
        &["init", "--type", "postgres", "--no-confirm"][..],
        &["init"],
    ] {
        migrant()
            .current_dir(dir.path())
            .args(args)
            .write_stdin("y\n")
            .assert()
            .code(1)
            .stdout("")
            .stderr(contains("Migrant.toml` already exists"));
        let after = std::fs::read_to_string(&path).expect("read Migrant.toml");
        assert_eq!(before, after);
    }

    // The directory is created if there is none.
    migrant()
        .current_dir(dir.path())
        .args(["init", "-y", "-t", "sqlite", "--location", "new/project"])
        .assert()
        .success();
    assert!(dir.path().join("new/project/Migrant.toml").is_file());
}

// CLIPRO-7: `init --url` writes a file that is ready to use.
#[test]
fn init_with_a_url() {
    let init = |dir: &std::path::Path, args: &[&str]| {
        let mut cmd = migrant();
        cmd.current_dir(dir).arg("init").args(args);
        cmd.assert()
    };
    let read = |dir: &std::path::Path| {
        std::fs::read_to_string(dir.join("Migrant.toml")).expect("read Migrant.toml")
    };

    let dir = tempfile::tempdir().expect("create tempdir");
    init(dir.path(), &["--url", "sqlite:app.db", "--no-confirm"]).success();
    assert!(read(dir.path()).contains("database_url = \"sqlite:app.db\""));
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    assert!(dir.path().join("app.db").exists());

    // The type can't be known from a variable.
    let dir = tempfile::tempdir().expect("create tempdir");
    let env_url = ["--url", "env:APP_DATABASE", "--no-confirm"];
    init(dir.path(), &env_url)
        .code(1)
        .stderr(contains("--type"));
    init(
        dir.path(),
        &["--type", "mysql", "--url", "sqlite:a.db", "--no-confirm"],
    )
    .code(1);
    assert!(!dir.path().join("Migrant.toml").exists());
    init(
        dir.path(),
        &[&["--type", "postgres"], &env_url[..]].concat(),
    )
    .success();
    assert!(read(dir.path()).contains("database_url = \"env:APP_DATABASE\""));
    migrant()
        .current_dir(dir.path())
        .env("APP_DATABASE", "postgres://me@db:5433/app")
        .arg("connect-string")
        .assert()
        .success()
        .stdout(contains("postgres://me@db:5433/app"));

    // Interactively there is nothing to edit, so `setup` runs right away.
    let dir = tempfile::tempdir().expect("create tempdir");
    migrant()
        .current_dir(dir.path())
        .env("VISUAL", "no-such-editor")
        .args(["init", "--url", "sqlite:app.db"])
        .write_stdin("y\n")
        .assert()
        .success()
        .stdout(contains("Setup complete"));
}

// CLIPRO-1: `init` ends with what to do next, which depends on what it wrote.
#[test]
fn init_says_what_is_next() {
    let init = |args: &[&str], stdin: &str| {
        let dir = tempfile::tempdir().expect("create tempdir");
        migrant()
            .current_dir(dir.path())
            .arg("init")
            .args(args)
            .write_stdin(stdin)
            .assert()
            .success()
    };
    let set_up = "Next, run `migrant setup`";
    for (args, next) in [
        (
            &["-y", "--type", "sqlite"][..],
            "The database will be `app.db` next to it",
        ),
        (
            &["-y", "--type", "postgres"],
            "Fill in the database settings",
        ),
        (&["-y", "--type", "mysql"], "Fill in the database settings"),
        (&["-y", "--type", "sqlite", "--default-from-env"], set_up),
        (&["-y", "--type", "postgres", "--default-from-env"], set_up),
        (&["-y", "--url", "sqlite:app.db"], set_up),
    ] {
        init(args, "").stdout(contains("Created: ").and(contains(next)));
        init(&[args, &["--quiet"]].concat(), "").stdout("");
    }

    let interactive = ["--url", "sqlite:app.db"];
    let next = "Next, create a migration with `migrant new <NAME>`";
    init(&interactive, "y\n").stdout(contains("Created: ").and(contains(next)));
    init(&[&interactive[..], &["--quiet"]].concat(), "y\n")
        .stdout(contains("Created: ").not().and(contains(next).not()));
}

// CLIPRO-8: a command is required, and leaving it out prints the help.
#[test]
fn no_command_prints_the_help() {
    for args in [&[][..], &["self"]] {
        migrant()
            .args(args)
            .assert()
            .code(2)
            .stderr(contains("Usage: migrant"))
            .stderr(contains("Commands:"));
    }
    migrant().arg("--quiet").assert().code(2);
    migrant()
        .args(["self", "bash-completions"])
        .assert()
        .code(2);
}

// CLIPRO-9: a command named as in other tools names the one that does it.
#[test]
fn commands_of_other_tools_have_a_tip() {
    for (args, tip) in [
        (&["up"][..], "`migrant apply` applies"),
        (&["migrate"], "`migrant apply` applies"),
        (&["rollback"], "`migrant apply --down` reverts"),
        (&["--quiet", "down", "2"], "`migrant apply --down` reverts"),
        (&["fresh"], "`migrant redo --all` reverts"),
        (&["create", "users"], "`migrant new <NAME>`"),
        (&["info"], "`migrant status` shows"),
        (&["validate"], "`migrant check` checks"),
        (&["console"], "`migrant shell` opens"),
        (&["update"], "`migrant self update` replaces"),
        (
            &["completions", "zsh"],
            "`migrant self completions <SHELL>`",
        ),
        (&["version"], "`migrant --version` prints"),
        (&["aply"], "a similar subcommand exists: 'apply'"),
    ] {
        migrant()
            .args(args)
            .assert()
            .code(2)
            .stderr(contains("tip: ").and(contains(tip)));
    }
    migrant()
        .arg("frobnicate")
        .assert()
        .code(2)
        .stderr(contains("tip: ").not());
}

// BACKEND: a database this binary has no driver for.
#[cfg(not(any(feature = "postgres", feature = "postgres-rustls")))]
#[test]
fn a_missing_database_feature_says_how_to_get_it() {
    let dir = tempfile::tempdir().expect("create tempdir");
    std::fs::write(
        dir.path().join("Migrant.toml"),
        "database_url = \"postgres://me@localhost/app\"\n",
    )
    .expect("write Migrant.toml");
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .code(1)
        .stderr(contains("requires the `postgres` cargo feature"))
        .stderr(contains("hint: this `migrant` was built with only: sqlite"))
        .stderr(contains(format!(
            "cargo install migrant --version {} --features 'sqlite",
            env!("CARGO_PKG_VERSION")
        )));
}

// CLIMIG-2: `edit` runs `$VISUAL` or `$EDITOR`, with any arguments in it.
#[cfg(unix)]
#[test]
fn edit_opens_the_named_migration() {
    use std::os::unix::fs::PermissionsExt;

    let dir = sqlite_project();
    raw_migration(dir.path(), "20260101000000", "users", "", "");
    raw_migration(dir.path(), "20260102000000", "add-users-index", "", "");
    let editor = dir.path().join("my editor");
    std::fs::write(&editor, "#!/bin/sh\necho \"edited: $*\"\n").expect("write editor");
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755))
        .expect("make editor executable");
    let editor = editor.to_str().expect("utf8 path");
    let edit = |visual: &str, args: &[&str], stdin: &str| {
        let mut cmd = migrant();
        cmd.current_dir(dir.path())
            .env("VISUAL", visual)
            .env("EDITOR", editor)
            .arg("edit")
            .args(args)
            .write_stdin(stdin);
        cmd.assert()
    };
    let first = "20260101000000_users/up.sql";
    let second = "20260102000000_add-users-index";

    // The exact name wins over a tag that only contains it.
    edit("", &["users"], "\n")
        .success()
        .stdout(contains("edited: /").and(contains(first)));
    edit(&format!("'{editor}' -w"), &["index", "--down"], "\n")
        .success()
        .stdout(contains("edited: -w /").and(contains(format!("{second}/down.sql"))));
    // Several partial matches are a choice.
    edit("", &["user"], "2\n\n")
        .success()
        .stdout(contains(format!("{second}/up.sql")));
    edit("", &["user"], "")
        .code(1)
        .stderr(contains("stdin is closed"));
    edit("", &["nope"], "\n")
        .code(1)
        .stderr(contains("No migration is named `nope`"));
    edit("no-such-editor --wait", &["users"], "\n")
        .code(1)
        .stderr(contains("Error running editor `no-such-editor --wait`"));

    // `new --edit` opens the file it created, without asking for anything.
    for args in [&["new", "opened", "--edit"][..], &["new", "-e", "again"]] {
        migrant()
            .current_dir(dir.path())
            .env("VISUAL", "")
            .env("EDITOR", editor)
            .args(args)
            .assert()
            .success()
            .stdout(predicates::str::is_match(r"edited: /.*_(opened|again)/up\.sql").unwrap());
    }
}

// CLIMIG-7: SQL that can't run in a transaction names the directive that helps.
#[test]
fn sql_that_needs_no_transaction_has_a_hint() {
    let dir = sqlite_project();
    raw_migration(
        dir.path(),
        "20260101000000",
        "compact",
        "vacuum;",
        "-- none",
    );
    let apply = || migrant().current_dir(dir.path()).arg("apply").assert();
    apply()
        .code(1)
        .stderr(contains("hint: ").and(contains("`-- migrant:no-transaction`")));
    edit_migration_up(dir.path(), "compact", "-- migrant:no-transaction\nvacuum;");
    apply().success();
}

// CLIMIG-1: `new` validates tags before creating anything.
#[test]
fn new_rejects_invalid_tag() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .args(["new", "Bad_Tag!"])
        .assert()
        .failure()
        .stderr(contains("TagError: `Bad_Tag!`: tags may only contain"));
}

// CLIMIG-4: `--fake` records the migration without running its SQL.
#[test]
fn apply_fake_records_without_running() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "first",
        "create table fake_check (x integer);",
        "drop table fake_check;",
    );

    migrant()
        .current_dir(dir.path())
        .args(["apply", "--fake"])
        .assert()
        .success()
        .stdout(contains("(fake)"))
        .stdout(contains("[✓]"));

    // The migration SQL never ran: un-applying for real would fail to drop
    // the table, so fake the down as well and just verify the status flipped.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--fake", "-d"])
        .assert()
        .success()
        .stdout(contains("[ ]"));
}

// CLIMIG-4: `--force=skip-failures` continues without recording the failed
// migration; bare `--force` (accept-failures) records it.
#[test]
fn force_modes_through_the_cli() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "a-bad",
        "insert into does_not_exist values (1);",
        "select 1;",
    );
    new_migration(
        dir.path(),
        "b-good",
        "create table good_things (x integer);",
        "drop table good_things;",
    );

    migrant()
        .current_dir(dir.path())
        .args(["apply", "--force=skip-failures"])
        .assert()
        .code(2)
        .stderr(contains("--allow-out-of-order"));
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--force=skip-failures", "--allow-out-of-order"])
        .assert()
        .code(4)
        .stdout(contains("_a-bad  ✗ (skipped)"))
        .stderr(
            contains("_a-bad` failed and the next run will retry it")
                .and(contains("does_not_exist")),
        );
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_a-bad").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_b-good").expect("valid regex"));

    // The skip-failures run above left `b-good` applied ahead of the still
    // unapplied (and earlier-defined) `a-bad`, so the next run needs
    // `--allow-out-of-order` to proceed past that state. Bare `--force`
    // then records the still-failing migration as applied.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--force", "--allow-out-of-order"])
        .assert()
        .code(4)
        .stdout(contains("_a-bad  ✗ (recorded)"))
        .stderr(contains("_a-bad` failed and was recorded").and(contains("does_not_exist")));
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_a-bad").expect("valid regex"));
}

// CLIMIG: `apply --no-sync` is accepted and applies migrations normally. On
// sqlite the advisory lock is a no-op, so this proves the flag is wired
// end-to-end (accepted + migrations applied).
#[test]
fn apply_no_sync_applies_migrations() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "first",
        "create table no_sync_a (x integer);",
        "drop table no_sync_a;",
    );
    new_migration(
        dir.path(),
        "second",
        "create table no_sync_b (x integer);",
        "drop table no_sync_b;",
    );

    migrant()
        .current_dir(dir.path())
        .args(["apply", "--no-sync"])
        .assert()
        .success()
        .stdout(contains("Applying: "));

    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_first").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_second").expect("valid regex"));

    // `redo --no-sync` applies the flag to both the down and up runs.
    migrant()
        .current_dir(dir.path())
        .args(["redo", "--all", "--no-sync"])
        .assert()
        .success()
        .stdout(contains("Reverting: "))
        .stdout(contains("Applying: "));

    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_first").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_second").expect("valid regex"));
}

// CLIMIG: `apply` with no flags applies every pending migration in a single
// invocation (previously only the next one ran unless `-a/--all` was given).
#[test]
fn apply_default_applies_all_pending() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "one",
        "create table apply_all_a (x integer);",
        "drop table apply_all_a;",
    );
    new_migration(
        dir.path(),
        "two",
        "create table apply_all_b (x integer);",
        "drop table apply_all_b;",
    );
    new_migration(
        dir.path(),
        "three",
        "create table apply_all_c (x integer);",
        "drop table apply_all_c;",
    );

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_one").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_two").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_three").expect("valid regex"));
}

// CLIMIG: on a database that was never set up, `list` shows everything pending
// and `apply` creates the migrations table.
#[test]
fn apply_without_setup_creates_the_migrations_table() {
    let dir = sqlite_project();
    new_migration(
        dir.path(),
        "one",
        "create table no_setup (x integer);",
        "drop table no_setup;",
    );

    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_one").expect("valid regex"));

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_one").expect("valid regex"));
}

// BACKEND-9, LOCK-4: commands that only read leave a missing database file
// alone, and concurrent `apply` runs create it and apply each migration once.
#[test]
fn a_missing_database_directory_is_created_by_concurrent_applies() {
    let dir = sqlite_project();
    std::fs::write(
        dir.path().join("Migrant.toml"),
        "database_type = \"sqlite\"\n\
         database_path = \"data/db.db\"\n\
         migration_location = \"migrations\"\n",
    )
    .expect("write Migrant.toml");
    for name in ["one", "two", "three"] {
        new_migration(
            dir.path(),
            name,
            &format!("create table race_{name} (x integer);"),
            &format!("drop table race_{name};"),
        );
    }
    for args in [
        &["status"][..],
        &["list"],
        &["apply", "--dry-run"],
        &["apply", "--down"],
    ] {
        migrant()
            .current_dir(dir.path())
            .args(args)
            .assert()
            .success();
    }
    assert!(!dir.path().join("data").exists());

    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                migrant()
                    .current_dir(dir.path())
                    .arg("apply")
                    .assert()
                    .success()
            });
        }
    });
    migrant()
        .current_dir(dir.path())
        .args(["status", "--check"])
        .assert()
        .success();
}

// CLIMIG: `apply --to` takes a tag's name without its timestamp, applies
// through it going up, and reverts back to it going down.
#[test]
fn apply_to_stops_at_the_named_migration() {
    let dir = sqlite_project();
    // Created in name order, which is also apply order when they share a
    // timestamp second.
    for name in ["first", "second", "third"] {
        new_migration(
            dir.path(),
            name,
            &format!("create table to_{name} (x integer);"),
            &format!("drop table to_{name};"),
        );
    }
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--to", "second"])
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_second").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_third").expect("valid regex"));

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--down", "--to", "first"])
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_first").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_second").expect("valid regex"));

    migrant()
        .current_dir(dir.path())
        .args(["apply", "--to", "nope"])
        .assert()
        .failure()
        .stderr(contains("No migration is named `nope`\n"));
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--to", "thi"])
        .assert()
        .failure()
        .stderr(predicates::str::is_match(r"`thi`. Similar: \d{14}_third\n").expect("valid regex"));
}

// CLIMIG: `apply --dry-run` prints the plan and changes nothing.
#[test]
fn apply_dry_run_prints_the_plan_without_applying() {
    let dir = sqlite_project();
    new_migration(
        dir.path(),
        "planned",
        "create table planned (x integer);",
        "drop table planned;",
    );
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--dry-run"])
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"Would apply: \d{14}_planned").expect("valid regex"));
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_planned").expect("valid regex"));

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--dry-run"])
        .assert()
        .success()
        .stdout(predicates::str::contains("Nothing to apply"));
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--down", "--dry-run"])
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"Would revert: \d{14}_planned").expect("valid regex"));
}

// CLIMIG: `apply --lock-timeout SECS` takes whole seconds and conflicts with
// `--no-sync`.
#[test]
fn apply_lock_timeout_parses_and_conflicts_with_no_sync() {
    let dir = sqlite_project();
    new_migration(
        dir.path(),
        "locked",
        "create table locked (x integer);",
        "drop table locked;",
    );
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--lock-timeout", "abc"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("--lock-timeout"));
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--lock-timeout", "5", "--no-sync"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("cannot be used with"));
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--lock-timeout", "5"])
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .args(["redo", "--lock-timeout", "5"])
        .assert()
        .success();
}

// CLIPRO: `self completions <shell>` prints a script for each supported shell,
// or writes it to `--path`.
#[test]
fn self_completions_cover_each_shell() {
    for (shell, marker) in [
        ("bash", "_migrant()"),
        ("zsh", "#compdef migrant"),
        ("fish", "complete -c migrant"),
        ("elvish", "edit:completion:arg-completer[migrant]"),
        ("powershell", "Register-ArgumentCompleter"),
    ] {
        migrant()
            .args(["self", "completions", shell])
            .assert()
            .success()
            .stdout(predicates::str::contains(marker))
            .stdout(predicates::str::contains("lock-timeout"));
    }
    let dir = tempfile::tempdir().expect("create tempdir");
    // The directory needn't exist, and neither does one in a bare file name.
    migrant()
        .current_dir(dir.path())
        .args(["self", "completions", "zsh", "--path", "_migrant"])
        .assert()
        .success();
    assert!(dir.path().join("_migrant").is_file());
    let path = dir.path().join("zsh/functions/_migrant");
    migrant()
        .args(["self", "completions", "zsh", "--path"])
        .arg(&path)
        .assert()
        .success()
        .stdout(predicates::str::is_empty());
    let script = std::fs::read_to_string(&path).expect("read completions");
    assert!(script.contains("#compdef migrant"), "{script}");
    migrant()
        .args(["self", "completions", "tcsh"])
        .assert()
        .failure();
}

// CLIMIG-14: `status --check` exits 3 while a migration is pending, 0 once
// everything is applied.
#[test]
fn status_check_exits_3_when_out_of_date() {
    let dir = sqlite_project();
    new_migration(
        dir.path(),
        "checked",
        "create table checked (x integer);",
        "drop table checked;",
    );
    migrant()
        .current_dir(dir.path())
        .args(["status", "--check"])
        .assert()
        .code(3)
        .stdout(contains("1 pending"))
        .stderr("");
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .args(["status", "--check", "--format", "json"])
        .assert()
        .success();
}

// CLIMIG-3, CLIMIG-6: an applied migration whose files are gone fails
// `status --check`, as it fails `apply`, and is shown by `status` and `list`.
#[test]
fn status_and_list_show_an_applied_migration_that_is_missing() {
    let dir = sqlite_project();
    new_migration(
        dir.path(),
        "gone",
        "create table gone (x integer);",
        "drop table gone;",
    );
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    std::fs::remove_dir_all(dir.path().join("migrations")).expect("remove migrations");

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure();
    let row = predicates::str::is_match(r"\[!\] \d{14}_gone  \(applied, not in migrations\)")
        .expect("valid regex");
    migrant()
        .current_dir(dir.path())
        .args(["status", "--check"])
        .assert()
        .code(3)
        .stdout(contains("1 not in migrations"))
        .stdout(row.clone());
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(row);
}

// CLIMIG-11: a misplaced `.sql` file and a missing migrations directory are
// reported.
#[test]
fn migrations_directory_problems_are_reported() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .args(["status", "--format", "json"])
        .assert()
        .success()
        .stdout(predicates::str::starts_with("{"))
        .stderr(contains("migrations does not exist"));

    let nested = dir.path().join("migrations/archive/20200101000000_old");
    std::fs::create_dir_all(&nested).expect("create nested");
    std::fs::write(nested.join("up.sql"), "select 1;").expect("write nested");
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure()
        .stderr(contains("20200101000000_old").and(contains("nested too deep")));
}

// CLIMIG-13: runs print each tag with its result, library logs go to stderr
// once each, and `--quiet` leaves only errors.
#[test]
fn run_output_and_verbosity() {
    let dir = sqlite_project();
    for (stamp, name, up) in [
        ("20200101000000", "a", "create table a (x integer);"),
        ("20200102000000", "b", "create table b (x integer);"),
    ] {
        let down = format!("drop table {name};");
        raw_migration(dir.path(), stamp, name, up, &down);
    }
    let notes = dir.path().join("migrations/20200101000000_a/notes.sql");
    std::fs::write(&notes, "select 1;").expect("write notes.sql");
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    let status = |mark: &str| {
        format!(
            "Current Migration Status:\n -> [{mark}] 20200101000000_a\n -> [{mark}] 20200102000000_b\n"
        )
    };

    let assert = run(&["apply"]).success().stdout(format!(
        "Applying: 20200101000000_a  ✓\nApplying: 20200102000000_b  ✓\n{}",
        status("✓")
    ));
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).expect("utf8 stderr");
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 2, "{stderr}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Warning: ") && l.contains("notes.sql")),
        "{stderr}"
    );
    assert!(
        lines.contains(&"Created the `__migrant_migrations` table"),
        "{stderr}"
    );
    run(&["setup"])
        .success()
        .stdout("Setup complete. Applied migrations are recorded in `__migrant_migrations`\n");

    // Before or after the subcommand.
    run(&["--quiet", "apply", "--down", "--all"])
        .success()
        .stdout("")
        .stderr("");
    run(&["apply", "-q"]).success().stdout("").stderr("");
    run(&["redo", "-q"]).success().stdout("").stderr("");
    run(&["setup", "-q"]).success().stdout("").stderr("");
    run(&["list", "-q"])
        .success()
        .stdout(status("✓"))
        .stderr("");
    run(&["status", "-v"])
        .success()
        .stderr(contains("notes.sql"));
    run(&["setup", "-v"]).success().stderr(contains(
        "debug: The `__migrant_migrations` table already exists",
    ));
    run(&["status", "-q", "-v"]).code(2);

    raw_migration(dir.path(), "20200103000000", "bad", "nope;", "select 1;");
    run(&["apply"])
        .failure()
        .stdout("Applying: 20200103000000_bad  ✗\n")
        .stderr(contains(
            "Error: MigrationFailed: `20200103000000_bad` (Up): ",
        ));
    run(&["apply", "-q", "--force"])
        .code(4)
        .stdout("")
        .stderr(predicates::str::starts_with(
            "Error: `20200103000000_bad` failed and was recorded",
        ));
    // Reverts it, then fails to apply it again.
    run(&["redo", "-q", "--force"]).code(4).stdout("");
    run(&["apply", "--down"])
        .success()
        .stdout(contains("Reverting: 20200103000000_bad  ✓\n"));
}

/// The single JSON document that a command printed to stdout
fn stdout_json(assert: assert_cmd::assert::Assert) -> serde_json::Value {
    serde_json::from_slice(&assert.get_output().stdout).expect("stdout is one JSON document")
}

// CLIMIG-15
#[test]
fn runs_print_json() {
    let dir = sqlite_project();
    for (stamp, name) in [("20200101000000", "a"), ("20200102000000", "b")] {
        let up = format!("create table {name} (x integer);");
        raw_migration(dir.path(), stamp, name, &up, &format!("drop table {name};"));
    }
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    let outcomes = |run: &serde_json::Value| -> Vec<(String, String)> {
        run["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|e| {
                let field = |name: &str| e[name].as_str().expect("a string").to_owned();
                (field("tag"), field("outcome"))
            })
            .collect()
    };
    let entry = |tag: &str, outcome: &str| (tag.to_owned(), outcome.to_owned());
    let (a, b) = ("20200101000000_a", "20200102000000_b");

    let plan = stdout_json(run(&["apply", "--dry-run", "--format", "json"]).success());
    assert_eq!(plan["schema_version"], 1);
    assert_eq!(plan["direction"], "up");
    assert_eq!(outcomes(&plan), [entry(a, "planned"), entry(b, "planned")]);

    let applied = stdout_json(run(&["apply", "-f", "json"]).success());
    assert_eq!(
        outcomes(&applied),
        [entry(a, "applied"), entry(b, "applied")]
    );
    assert!(applied["duration_ms"].is_u64());
    assert!(applied["error"].is_null());
    assert!(applied["entries"][0]["duration_ms"].is_u64());
    let nothing = stdout_json(run(&["apply", "--format", "json"]).success());
    assert_eq!(outcomes(&nothing), []);

    let redone = stdout_json(run(&["redo", "--format", "json"]).success());
    assert_eq!(redone["schema_version"], 1);
    assert_eq!(redone["down"]["direction"], "down");
    assert_eq!(outcomes(&redone["down"]), [entry(b, "applied")]);
    assert_eq!(outcomes(&redone["up"]), [entry(b, "applied")]);

    // A run that fails still has what it applied before that.
    raw_migration(dir.path(), "20200103000000", "c", "select 1;", "");
    raw_migration(dir.path(), "20200104000000", "bad", "nope;", "select 1;");
    let c = "20200103000000_c";
    let bad = "20200104000000_bad";
    let failed = run(&["apply", "--format", "json"])
        .code(1)
        .stderr(contains("Error: MigrationFailed"));
    let failed = stdout_json(failed);
    assert_eq!(outcomes(&failed), [entry(c, "applied")]);
    let error = failed["error"].as_str().expect("an error");
    assert!(error.contains(bad) && error.contains("nope"), "{error}");

    let failed = run(&["redo", "--format", "json"])
        .code(1)
        .stderr(contains("hint: "));
    let failed = stdout_json(failed);
    assert!(failed["up"].is_null());
    let error = failed["down"]["error"].as_str().expect("an error");
    assert!(error.contains("EmptyDown"), "{error}");

    // So does a `redo` that finds out that it could not finish.
    raw_migration(dir.path(), "20200103000000", "c", "select 1;", "--");
    raw_migration(dir.path(), "20200101000000", "a", "select 1;", "--");
    let changed = run(&["redo", "--format", "json"])
        .code(1)
        .stderr(contains("Nothing was reverted"));
    let changed = stdout_json(changed);
    assert_eq!(outcomes(&changed["down"]), []);
    assert!(changed["up"].is_null());
    let error = changed["down"]["error"].as_str().expect("an error");
    assert!(error.contains(a), "{error}");
    let dry_run = run(&["redo", "--dry-run", "--format", "json"]).code(1);
    assert_eq!(stdout_json(dry_run), changed);
    raw_migration(
        dir.path(),
        "20200101000000",
        "a",
        "create table a (x integer);",
        "drop table a;",
    );

    // And one that can't connect.
    let settings = std::fs::read(dir.path().join("Migrant.toml")).expect("read Migrant.toml");
    let broken = "database_type = \"sqlite\"\ndatabase_path = \"migrations\"\n";
    std::fs::write(dir.path().join("Migrant.toml"), broken).expect("write Migrant.toml");
    let failed = stdout_json(run(&["apply", "--format", "json"]).code(1));
    assert!(failed["error"].is_string());
    let failed = stdout_json(run(&["redo", "--format", "json"]).code(1));
    assert!(failed["down"]["error"].is_string());
    std::fs::write(dir.path().join("Migrant.toml"), settings).expect("write Migrant.toml");

    let forced = stdout_json(run(&["apply", "--force", "--format", "json"]).code(4));
    assert_eq!(outcomes(&forced), [entry(bad, "failed_recorded")]);
    assert!(forced["error"].is_null());
    assert!(forced["entries"][0]["error"].is_string());
}

// CLIMIG-5
#[test]
fn redo_covers_the_latest_migrations_and_has_a_dry_run() {
    let dir = sqlite_project();
    let migration = |stamp: &str, name: &str| {
        let up = format!("create table {name} (x integer);");
        raw_migration(dir.path(), stamp, name, &up, &format!("drop table {name};"));
    };
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    let dry_run = |args: &[&str]| run(&[&["redo", "--dry-run"], args].concat());
    let (a, b, c) = ("20200101000000_a", "20200102000000_b", "20200103000000_c");
    for tag in [a, b, c] {
        let (stamp, name) = tag.split_once('_').expect("a stamped tag");
        migration(stamp, name);
    }
    dry_run(&[]).success().stdout("Nothing to redo\n");
    run(&["apply"]).success();
    execute_sql(
        dir.path(),
        "insert into a values (1); insert into b values (1);",
    );
    migration("20200104000000", "d");
    let d = "20200104000000_d";
    let seed = "-- migrant:repeatable\ninsert into a values (2);";
    raw_migration(dir.path(), "20200105000000", "seed", seed, "");
    let repeatable = "Would apply: 20200105000000_seed (repeatable)\n";

    let lines = |verb: &str, tags: &[&str]| -> String {
        tags.iter()
            .map(|tag| format!("Would {verb}: {tag}\n"))
            .collect()
    };
    let expected = |down: &[&str], up: &[&str]| {
        format!(
            "{}{}{repeatable}",
            lines("revert", down),
            lines("apply", up)
        )
    };
    dry_run(&[]).success().stdout(expected(&[c], &[c]));
    dry_run(&["--step", "2"])
        .success()
        .stdout(expected(&[c, b], &[b, c]));
    dry_run(&["--step", "9"])
        .success()
        .stdout(expected(&[c, b, a], &[a, b, c]));
    dry_run(&["--all"])
        .success()
        .stdout(expected(&[c, b, a], &[a, b, c, d]));
    let planned = stdout_json(dry_run(&["--step", "2", "--format", "json"]).success());
    let tags = |run: &serde_json::Value| -> Vec<String> {
        let entries = run["entries"].as_array().expect("entries");
        entries
            .iter()
            .map(|e| {
                assert_eq!(e["outcome"], "planned");
                e["tag"].as_str().expect("a tag").to_owned()
            })
            .collect()
    };
    assert_eq!(tags(&planned["down"]), [c, b]);
    assert_eq!(tags(&planned["up"]), [b, c, "20200105000000_seed"]);
    let conn = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db.db");
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("select count(*) from {table}"), [], |row| {
            row.get(0)
        })
        .expect("count")
    };
    assert_eq!((count("a"), count("b")), (1, 1), "nothing ran");

    run(&["redo", "--step", "2"]).success().stdout(
        contains(format!("Reverting: {c}  ✓\nReverting: {b}  ✓\n"))
            .and(contains(format!("Applying: {b}  ✓\nApplying: {c}  ✓\n")))
            .and(contains(format!("[ ] {d}"))),
    );
    assert_eq!((count("a"), count("b")), (2, 0));

    // It fails for what would fail the redo.
    raw_migration(dir.path(), "20200101000000", "a", "select 1;", "--");
    for args in [&["--step", "2"][..], &["--step", "2", "--dry-run"]] {
        run(&[&["redo"], args].concat())
            .code(1)
            .stdout("")
            .stderr(contains(format!(
                "Nothing was reverted, because the applied migration `{a}`"
            )));
    }
    // Among those that it reverts, a changed one is applied as it is now.
    dry_run(&["--step", "3"]).success();
    for args in [
        &["--step", "0"][..],
        &["--step", "1", "--all"],
        &["--dry-run", "--force"],
    ] {
        run(&[&["redo"], args].concat()).code(2);
    }
}

// CLIMIG-16
#[test]
fn check_validates_migration_files_without_a_database() {
    let dir = sqlite_project();
    let root = dir.path().join("migrations");
    let check = |args: &[&str]| {
        migrant()
            .current_dir(dir.path())
            .arg("check")
            .args(args)
            .assert()
    };
    check(&[]).code(1).stderr(contains("does not exist"));
    std::fs::create_dir(&root).expect("create migrations");
    check(&[]).success().stdout(contains("No migrations in "));

    raw_migration(
        dir.path(),
        "20200101000000",
        "a",
        "select 1;",
        "-- nothing\n",
    );
    check(&[])
        .success()
        .stdout(contains("No problems in the migration in "))
        .stderr("");
    check(&["-q"]).success().stdout("").stderr("");
    assert!(!dir.path().join("db.db").exists(), "it connected");

    // A blank down.sql is only a warning.
    raw_migration(dir.path(), "20200102000000", "b", "select 1;", "\n");
    check(&[])
        .success()
        .stdout(contains("No problems in the 2 migrations in "))
        .stderr(predicates::str::starts_with("Warning: ").and(contains("--allow-empty-down")));

    // Every problem is listed.
    raw_migration(dir.path(), "20200103000000", "blank", "\u{feff} \r\n", "");
    raw_migration(
        dir.path(),
        "20200104000000",
        "seed",
        "-- migrant:repeatable\nselect 1;",
        "select 1;",
    );
    raw_migration(dir.path(), "20200105000000", "latin1", "select 1;", "");
    std::fs::write(root.join("20200105000000_latin1/up.sql"), b"-- \xe9\n").expect("write up.sql");
    check(&[]).code(1).stdout("").stderr(
        contains("20200103000000_blank")
            .and(contains("is blank"))
            .and(contains("`20200104000000_seed` defines a down direction"))
            .and(contains("up.sql: stream did not contain valid UTF-8").count(1))
            .and(contains("3 of 5 migrations")),
    );
    raw_migration(
        dir.path(),
        "20200106000000",
        "typo",
        "select 1;",
        "-- migrant:no-transactions\nselect 1;",
    );
    check(&[]).code(1).stderr(
        contains("unknown directive `-- migrant:no-transactions` at line 1")
            .and(contains("4 of 6 migrations")),
    );

    // With a directory, the settings file isn't read.
    std::fs::write(dir.path().join("Migrant.toml"), "invalid").expect("write Migrant.toml");
    check(&[]).code(1).stderr(contains("Migrant.toml"));
    for name in ["blank", "seed", "latin1", "typo"] {
        remove_migration(dir.path(), name);
    }
    check(&["migrations"]).success();
    std::fs::create_dir(root.join("no-stamp")).expect("create dir");
    std::fs::write(root.join("no-stamp/up.sql"), "select 1;").expect("write up.sql");
    check(&["migrations"]).code(1).stderr(contains("no-stamp"));
}

// CLIMIG-21
#[test]
fn check_prints_json() {
    let dir = sqlite_project();
    let check = || {
        migrant()
            .current_dir(dir.path())
            .args(["check", "migrations", "--format", "json"])
            .assert()
    };
    // Without a directory to check there is no document.
    check().code(1).stdout("");

    raw_migration(dir.path(), "20200101000000", "a", "select 1;", "--");
    raw_migration(dir.path(), "20200102000000", "b", "select 1;", "");
    let checked = check().success().stderr("");
    let checked = stdout_json(checked);
    assert_eq!(checked["schema_version"], 1);
    assert_eq!(checked["valid"], true);
    let a = serde_json::json!({ "tag": "20200101000000_a", "problems": [], "warnings": [] });
    assert_eq!(checked["migrations"][0], a);
    assert_eq!(checked["migrations"][1]["problems"], serde_json::json!([]));
    let warning = checked["migrations"][1]["warnings"][0].as_str();
    assert!(warning.expect("a warning").contains("--allow-empty-down"));

    let up = "-- migrant:repeatables\n";
    raw_migration(dir.path(), "20200103000000", "c", up, "--");
    // Only the summary: the problems are in the document.
    let invalid = check().code(1).stderr(
        contains("Error: 1 of 3 migrations in ")
            .and(contains("can't be applied as they are"))
            .and(contains("\n").count(1)),
    );
    let invalid = stdout_json(invalid);
    assert_eq!(invalid["valid"], false);
    let problem = invalid["migrations"][2]["problems"][0].as_str();
    assert!(problem.expect("a problem").contains("unknown directive"));
}

// CLIMIG-17
#[test]
fn applying_a_blank_up_file_needs_the_flag() {
    let dir = sqlite_project();
    raw_migration(dir.path(), "20200101000000", "comment", "-- none\n", "");
    raw_migration(dir.path(), "20200102000000", "blank", "\n", "");
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    for args in [&["apply", "--dry-run"][..], &["apply"]] {
        run(args).code(1).stderr(
            contains("EmptyUp: `20200102000000_blank`")
                .and(contains("hint: write its up.sql"))
                .and(contains("`--allow-empty-up`")),
        );
    }
    run(&["list"]).success().stdout(contains(
        "[✓] 20200101000000_comment\n -> [ ] 20200102000000_blank\n",
    ));

    // Written before it was applied, it is an ordinary migration.
    let up = "create table blank (x integer);";
    raw_migration(
        dir.path(),
        "20200102000000",
        "blank",
        up,
        "drop table blank;",
    );
    run(&["apply"]).success();
    run(&["redo"]).success();

    raw_migration(dir.path(), "20200103000000", "marker", "", "");
    run(&["apply", "--allow-empty-up"])
        .success()
        .stdout(predicates::str::starts_with(
            "Applying: 20200103000000_marker  ✓\n",
        ));
    run(&["redo", "--allow-empty-up", "--allow-empty-down"]).success();
}

/// Run SQL on the project's database, outside of migrant
fn execute_sql(dir: &std::path::Path, sql: &str) {
    rusqlite::Connection::open(dir.join("db.db"))
        .expect("open db.db")
        .execute_batch(sql)
        .expect("execute sql");
}

// docs/src/recipes.md: adopting a database that already has the schema.
#[test]
fn recipe_adopting_an_existing_database() {
    let dir = sqlite_project();
    execute_sql(dir.path(), "create table users (id integer);");
    let (baseline, next) = ("create table users (id integer);", "drop table users;");
    raw_migration(dir.path(), "20200101000000", "baseline", baseline, next);
    let email = "alter table users add column email text;";
    raw_migration(dir.path(), "20200102000000", "add-email", email, "--");
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();

    run(&["apply", "--fake", "--to", "baseline"]).success();
    run(&["apply"])
        .success()
        .stdout(predicates::str::starts_with(
            "Applying: 20200102000000_add-email  ✓\n",
        ));
    run(&["status", "--check"]).success();
}

// CLIMIG-19: the script has the SQL the run would execute, and running it by
// hand and recording it is the same as the run.
#[test]
fn apply_dry_run_sql_prints_a_script() {
    let dir = sqlite_project();
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    let script = |args: &[&str]| {
        let assert = run(args).success();
        String::from_utf8(assert.get_output().stdout.clone()).expect("utf8 stdout")
    };
    let (users, drop_users) = ("create table users (id integer)", "drop table users;");
    raw_migration(dir.path(), "20260101000000", "users", users, drop_users);
    let compact = "-- migrant:no-transaction\nvacuum;\n";
    raw_migration(
        dir.path(),
        "20260102000000",
        "compact",
        compact,
        "-- none\n",
    );
    let up = script(&["apply", "--dry-run", "--sql"]);
    assert_eq!(
        up,
        "-- apply: 20260101000000_users\n\
         begin;\n\
         create table users (id integer)\n\
         ;\n\
         commit;\n\
         \n\
         -- apply: 20260102000000_compact\n\
         -- migrant:no-transaction\n\
         vacuum;\n"
    );

    // docs/src/recipes.md: have someone else run the SQL
    execute_sql(dir.path(), &up);
    run(&["apply", "--fake"]).success();
    run(&["status", "--check"]).success();
    assert_eq!(
        script(&["apply", "--dry-run", "--sql"]),
        "-- Nothing to apply\n"
    );

    let down = script(&["apply", "--down", "--all", "--dry-run", "--sql"]);
    assert!(
        down.starts_with("-- revert: 20260102000000_compact\n"),
        "{down}"
    );
    execute_sql(dir.path(), &down);
    run(&["apply", "--down", "--all", "--fake"]).success();
    run(&["apply"]).success();

    run(&["apply", "--sql"]).code(2);
    run(&["apply", "--dry-run", "--sql", "--format", "json"]).code(2);
}

// docs/src/recipes.md: converted from another tool, the applied migrations are
// recorded, and a migration for a later change runs.
#[test]
fn recipe_moving_from_another_tool() {
    let dir = sqlite_project();
    execute_sql(
        dir.path(),
        "create table users (id integer); create table _sqlx_migrations (x integer);",
    );
    let users = "create table users (id integer);";
    raw_migration(dir.path(), "20000101000000", "initial_setup", "-- none", "");
    raw_migration(dir.path(), "20240102030405", "add_users", users, "");
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();

    run(&["check"]).success();
    run(&["apply", "--fake"]).success();
    let cleanup = "drop table if exists _sqlx_migrations;";
    raw_migration(dir.path(), "20260101000000", "drop-old-table", cleanup, "");
    run(&["apply"]).success();
    run(&["status", "--check"]).success();
}

// docs/src/troubleshooting.md: a migration that was recorded while it was
// blank, and one whose SQL was finished by hand.
#[test]
fn troubleshooting_recorded_without_its_sql() {
    let dir = sqlite_project();
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    raw_migration(
        dir.path(),
        "20260101000000",
        "users",
        "",
        "drop table users;",
    );
    run(&["apply", "--allow-empty-up"]).success();
    edit_migration_up(dir.path(), "users", "create table users (id integer);");
    run(&["apply"])
        .code(1)
        .stderr(contains("has changed since it was applied"));
    run(&["apply", "--down", "--fake"]).success();
    run(&["apply"]).success();
    execute_sql(dir.path(), "insert into users values (1);");

    let email = "alter table users add column email text;";
    raw_migration(dir.path(), "20260102000000", "email", email, "");
    execute_sql(dir.path(), email);
    run(&["apply"]).code(1);
    run(&["apply", "--fake", "--step", "1"]).success();
    run(&["status", "--check"]).success();
}

// docs/src/recipes.md: a settings file per environment.
#[test]
fn recipe_a_settings_file_per_environment() {
    let dir = sqlite_project();
    raw_migration(dir.path(), "20260101000000", "users", "select 1;", "");
    std::fs::write(
        dir.path().join("Migrant.staging.toml"),
        "database_url = \"sqlite:staging.db\"\n",
    )
    .expect("write settings");
    migrant()
        .current_dir(dir.path())
        .args(["--config", "Migrant.staging.toml", "apply"])
        .assert()
        .success();
    assert!(dir.path().join("staging.db").exists());
    assert!(!dir.path().join("db.db").exists());
}

// docs/src/recipes.md: a branch merged after a later migration was applied.
#[test]
fn recipe_applying_an_earlier_migration_late() {
    let dir = sqlite_project();
    raw_migration(dir.path(), "20200102000000", "second", "select 1;", "--");
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    run(&["apply"]).success();
    raw_migration(dir.path(), "20200101000000", "first", "select 1;", "--");

    run(&["apply"])
        .code(1)
        .stderr(contains("--allow-out-of-order"));
    run(&["apply", "--allow-out-of-order"]).success();
    // Only that run needs the flag.
    run(&["status", "--check"]).success();
    run(&["apply"]).success();
}

// docs/src/recipes.md: replacing applied migrations with one that has the whole
// schema.
#[test]
fn recipe_squashing_migrations() {
    let dir = sqlite_project();
    let create = "create table users (id integer);";
    let add = "alter table users add column email text;";
    raw_migration(dir.path(), "20200101000000", "create", create, "--");
    raw_migration(dir.path(), "20200102000000", "email", add, "--");
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    run(&["apply"]).success();

    remove_migration(dir.path(), "create");
    remove_migration(dir.path(), "email");
    let schema = "create table users (id integer, email text);";
    raw_migration(dir.path(), "20200103000000", "schema", schema, "--");
    run(&["apply"]).code(1);
    run(&["repair", "--no-confirm"]).success();
    run(&["apply", "--fake", "--to", "schema"]).success();
    run(&["status", "--check"]).success();
    run(&["apply"]).success();
}

// docs/src/backends.md: sqlite pragmas that do nothing, or fail, in a
// transaction. The bundled sqlite enforces foreign keys by default.
#[test]
fn sqlite_pragmas_need_no_transaction() {
    let dir = sqlite_project();
    let schema = "create table parent (id integer primary key);
        create table child (parent_id integer references parent (id) on delete cascade);
        insert into parent values (1);
        insert into child values (1);";
    raw_migration(dir.path(), "20200101000000", "schema", schema, "--");
    // Dropping the old table would delete the rows of `child`.
    let rebuild = "-- migrant:no-transaction
        pragma foreign_keys = off;
        begin;
        create table new_parent (id integer primary key, name text);
        insert into new_parent (id) select id from parent;
        drop table parent;
        alter table new_parent rename to parent;
        commit;
        pragma foreign_keys = on;";
    raw_migration(dir.path(), "20200102000000", "rebuild", rebuild, "--");
    let wal = "-- migrant:no-transaction\npragma journal_mode = wal;";
    raw_migration(dir.path(), "20200103000000", "wal", wal, "--");
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    let conn = rusqlite::Connection::open(dir.path().join("db.db")).expect("open db.db");
    let get = |sql: &str| -> String {
        conn.query_row(sql, [], |row| row.get::<_, rusqlite::types::Value>(0))
            .map(|value| format!("{value:?}"))
            .expect("query")
    };
    assert_eq!(get("select count(*) from child"), "Integer(1)");
    assert_eq!(get("pragma journal_mode"), "Text(\"wal\")");

    // The same rebuild in the migrator's transaction loses them.
    let in_transaction = "pragma foreign_keys = off;
        create table new_parent (id integer primary key);
        insert into new_parent (id) select id from parent;
        drop table parent;
        alter table new_parent rename to parent;";
    raw_migration(
        dir.path(),
        "20200104000000",
        "cascade",
        in_transaction,
        "--",
    );
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    assert_eq!(get("select count(*) from child"), "Integer(0)");
}

// CLIMIG-12
#[test]
fn reverting_an_empty_down_needs_the_flag() {
    let dir = sqlite_project();
    // `new` creates an empty down.sql.
    new_migration(
        dir.path(),
        "no-down",
        "create table no_down (x integer);",
        "",
    );
    new_migration(dir.path(), "blank", "create table blank (x integer);", "\n");
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    for args in [
        &["apply", "--down"][..],
        &["apply", "--down", "--dry-run"],
        &["apply", "--down", "--force"],
        &["redo"],
        &["redo", "--all"],
    ] {
        migrant()
            .current_dir(dir.path())
            .args(args)
            .assert()
            .failure()
            .stderr(contains("EmptyDown").and(contains("hint: write its down.sql")))
            .stderr(contains("`--allow-empty-down`"));
    }
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--down", "--all", "--allow-empty-down"])
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_no-down").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_blank").expect("valid regex"));
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .failure()
        .stderr(contains("already exists"));
}

// CLIMIG-5
#[test]
fn redo_applies_what_it_reverted() {
    let dir = sqlite_project();
    let migration = |stamp: &str, name: &str| {
        let up = format!("create table {name} (x integer);");
        raw_migration(dir.path(), stamp, name, &up, &format!("drop table {name};"));
    };
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    run(&["redo"])
        .success()
        .stdout(contains("Nothing to redo\n"));
    migration("20200101000000", "a");
    migration("20200103000000", "c");
    run(&["redo"])
        .success()
        .stdout(contains("Nothing to redo\n").and(contains("[✓]").not()));
    run(&["apply"]).success();

    // An earlier migration is pending, and stays that way.
    migration("20200102000000", "b");
    run(&["redo"]).success().stdout(
        contains("Reverting: 20200103000000_c  ✓\n")
            .and(contains("Applying: 20200103000000_c  ✓\n"))
            .and(contains("Applying: 20200102000000_b").not()),
    );

    // Applied late, it is the latest, and comes before an applied migration.
    run(&["apply", "--allow-out-of-order"]).success();
    run(&["redo"]).success().stdout(
        contains("Reverting: 20200102000000_b  ✓\n")
            .and(contains("Applying: 20200102000000_b  ✓\n")),
    );
    run(&["status", "--check"]).success();

    let seed = "-- migrant:repeatable\ninsert into a values (1);";
    raw_migration(dir.path(), "20200104000000", "seed", seed, "");
    run(&["apply"]).success();
    run(&["redo"])
        .success()
        .stdout(contains("Re-applying").not());
    run(&["redo", "--rerun-repeatable"])
        .success()
        .stdout(contains("Re-applying: 20200104000000_seed  ✓\n"));

    // With nothing to revert, it still applies a repeatable migration that is due.
    run(&["apply", "--down", "--all"]).success();
    let seed = "-- migrant:repeatable\nselect 1;";
    raw_migration(dir.path(), "20200104000000", "seed", seed, "");
    run(&["redo"]).success().stdout(
        contains("Re-applying: 20200104000000_seed  ✓\n")
            .and(contains("Reverting: ").not())
            .and(contains("Nothing to redo").not()),
    );
}

// CLIMIG-18
#[test]
fn repair_accepts_changes_and_forgets_deleted_migrations() {
    let dir = sqlite_project();
    let names = ["a", "b", "c", "d"];
    let tag = |name: &str| format!("2020010100000{}_{name}", name.as_bytes()[0] - b'a');
    for name in names {
        let stamp = tag(name).replace(&format!("_{name}"), "");
        raw_migration(dir.path(), &stamp, name, "select 1;", "--");
    }
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    let answer = |input: &str| {
        migrant()
            .current_dir(dir.path())
            .arg("repair")
            .write_stdin(input)
            .assert()
    };
    run(&["repair"]).success().stdout("Nothing to repair\n");
    run(&["apply"]).success();
    run(&["repair"]).success().stdout("Nothing to repair\n");

    raw_migration(dir.path(), "20200101000000", "a", "select 2;", "--");
    raw_migration(dir.path(), "20200101000001", "b", "select 2;", "--");
    remove_migration(dir.path(), "c");
    remove_migration(dir.path(), "d");
    run(&["apply"])
        .code(1)
        .stderr(contains("hint: ").and(contains("`migrant repair`")));
    run(&["apply", "--down"])
        .code(1)
        .stderr(contains("hint: ").and(contains("`migrant repair`")));

    let plan = |names: &[&str]| -> String {
        let line = |name: &&str| match *name {
            "a" | "b" => format!("Accept: {}  (changed since applied)\n", tag(name)),
            _ => format!("Forget: {}  (not in the migrations directory)\n", tag(name)),
        };
        names.iter().map(line).collect()
    };
    run(&["repair", "--dry-run"]).success().stdout(plan(&names));
    // What was asked for, so `--quiet` leaves it.
    run(&["repair", "--dry-run", "-q"])
        .success()
        .stdout(plan(&names));
    answer("").code(1);
    answer("n\n")
        .code(1)
        .stderr(contains("Nothing was changed"));
    run(&["repair", "-y", "missing"])
        .code(1)
        .stderr(contains("`missing`"));
    run(&["repair", "--dry-run"]).success().stdout(plan(&names));

    // By name or full tag, and then what is left.
    run(&["repair", "-y", "a", &tag("c")])
        .success()
        .stdout(format!("{}Repaired\n", plan(&["a", "c"])));
    run(&["status", "--check"]).code(3);
    answer("yes\n").success().stdout(contains("Repaired"));
    run(&["status", "--check"]).success();
    run(&["apply"]).success();
    run(&["repair", "-q"]).success().stdout("");

    // A name that several migrations have is clear while one needs a repair.
    for stamp in ["20200102000000", "20200103000000"] {
        raw_migration(dir.path(), stamp, "same", "select 1;", "--");
    }
    run(&["apply"]).success();
    raw_migration(dir.path(), "20200103000000", "same", "select 2;", "--");
    run(&["repair", "same", "-y"])
        .success()
        .stdout(contains("Accept: 20200103000000_same"));
    for stamp in ["20200102000000", "20200103000000"] {
        raw_migration(dir.path(), stamp, "same", "select 3;", "--");
    }
    run(&["repair", "same", "-y"])
        .code(1)
        .stdout("")
        .stderr(contains("20200102000000_same, 20200103000000_same"));
    run(&["repair", "20200102000000_same", "-y"])
        .success()
        .stdout("Accept: 20200102000000_same  (changed since applied)\nRepaired\n");
    run(&["repair", "-y", "-q"]).success().stdout("");
    run(&["status", "--check"]).success();
}

// CLIMIG-21
#[test]
fn repair_prints_json() {
    let dir = sqlite_project();
    let run = |args: &[&str]| {
        migrant()
            .current_dir(dir.path())
            .args(["repair", "--format", "json"])
            .args(args)
            .assert()
    };
    // It can't ask.
    run(&[]).code(2).stdout("").stderr(contains("--no-confirm"));
    let none = serde_json::json!({
        "schema_version": 1, "repairs": [], "repaired": false, "error": null,
    });
    assert_eq!(stdout_json(run(&["-y"]).success()), none);

    raw_migration(dir.path(), "20200101000000", "a", "select 1;", "--");
    raw_migration(dir.path(), "20200102000000", "b", "select 1;", "--");
    let apply = || migrant().current_dir(dir.path()).arg("apply").assert();
    apply().success();
    raw_migration(dir.path(), "20200101000000", "a", "select 2;", "--");
    remove_migration(dir.path(), "b");

    let mut planned = stdout_json(run(&["--dry-run"]).success().stderr(""));
    let accept = &planned["repairs"][0];
    assert_eq!(accept["action"], "accept_change");
    assert_eq!(accept["tag"], "20200101000000_a");
    assert!(accept["recorded"].is_string() && accept["current"].is_string());
    let forget = serde_json::json!({ "action": "forget", "tag": "20200102000000_b" });
    assert_eq!(planned["repairs"][1], forget);
    assert_eq!(planned["repaired"], false);
    run(&["-y", "missing"])
        .code(1)
        .stdout("")
        .stderr(contains("`missing`"));

    // One that can't be made has the error.
    execute_sql(
        dir.path(),
        "create trigger keep before update on __migrant_migrations
         begin select raise(abort, 'kept'); end;",
    );
    let failed = run(&["-y"]).code(1).stderr(contains("kept"));
    let failed = stdout_json(failed);
    assert_eq!(failed["repairs"], planned["repairs"]);
    assert_eq!(failed["repaired"], false);
    assert_eq!(failed["error"], "kept");
    execute_sql(dir.path(), "drop trigger keep;");

    planned["repaired"] = true.into();
    assert_eq!(stdout_json(run(&["-y"]).success()), planned);
    assert_eq!(stdout_json(run(&["-y"]).success()), none);
}

// CLIMIG-5
#[test]
fn redo_reverts_nothing_when_it_could_not_apply_it_again() {
    let dir = sqlite_project();
    for (stamp, name) in [("20200101000000", "a"), ("20200102000000", "b")] {
        raw_migration(dir.path(), stamp, name, "select 1;", "--");
    }
    let run = |args: &[&str]| migrant().current_dir(dir.path()).args(args).assert();
    run(&["apply"]).success();

    // Changing the migration to redo is what `redo` is for.
    raw_migration(dir.path(), "20200102000000", "b", "select 2;", "--");
    run(&["redo"]).success();

    raw_migration(dir.path(), "20200101000000", "a", "select 2;", "--");
    run(&["redo"]).code(1).stdout("").stderr(
        contains("`20200101000000_a` has changed").and(contains("--allow-checksum-mismatch")),
    );
    run(&["redo", "--allow-checksum-mismatch"]).success();

    remove_migration(dir.path(), "a");
    run(&["redo"]).code(1).stdout("").stderr(
        contains("`20200101000000_a` is not in the migrations directory")
            .and(contains("--allow-unknown-tags")),
    );
    run(&["redo", "--allow-unknown-tags"]).success();

    // A blank up.sql can't be applied.
    raw_migration(dir.path(), "20200102000000", "b", "\n", "--");
    let blank = |args: &[&str], tag: &str| {
        let message = format!("Nothing was reverted, because the up.sql of `{tag}` is blank");
        run(&[&["redo", "--allow-unknown-tags"], args].concat())
            .code(1)
            .stdout("")
            .stderr(contains(message).and(contains("`--allow-empty-up`")));
    };
    blank(&[], "20200102000000_b");
    run(&["redo", "--allow-unknown-tags", "--allow-empty-up"]).success();

    // Neither can one with an unknown directive.
    let typo = "-- migrant:no-transactions\nselect 1;";
    raw_migration(dir.path(), "20200102000000", "b", typo, "--");
    run(&["redo", "--allow-unknown-tags"])
        .code(1)
        .stdout("")
        .stderr(contains("Nothing was reverted.").and(contains("unknown directive")));

    // A pending one is only in the way of `--all`, which applies it.
    let run_all = &["repair", "-y"];
    run(run_all).success();
    raw_migration(dir.path(), "20200102000000", "b", "select 1;", "--");
    run(run_all).success();
    raw_migration(dir.path(), "20200103000000", "new", "", "");
    run(&["redo"]).success();
    blank(&["--all"], "20200103000000_new");
}

/// A run finishes when nothing reads its output any more, as in `apply | head`
#[test]
fn closed_output_does_not_stop_a_run() {
    use std::process::{Command as StdCommand, Stdio};
    let dir = sqlite_project();
    for stamp in ["20200101000000", "20200102000000", "20200103000000"] {
        raw_migration(dir.path(), stamp, "m", "select 1;", "--");
    }
    for args in [
        &["apply"][..],
        &["status", "--format", "json"],
        &["apply", "--down", "--dry-run", "--sql"],
        &["self", "completions", "bash"],
        &["nope"],
    ] {
        let mut child = StdCommand::new(assert_cmd::cargo::cargo_bin!("migrant"))
            .env_remove("MIGRANT_CONFIG")
            .current_dir(dir.path())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn migrant");
        drop((child.stdout.take(), child.stderr.take()));
        let code = child.wait().expect("wait").code();
        assert_eq!(code, Some(if args == ["nope"] { 2 } else { 0 }), "{args:?}");
    }
    assert_eq!(recorded_tags(dir.path()).len(), 3);
}

// CONFIG-3
#[test]
fn an_unreadable_env_file_is_reported() {
    let dir = sqlite_project();
    let settings = "database_url = \"env:PROBE_URL\"\n";
    std::fs::write(dir.path().join("Migrant.toml"), settings).expect("write Migrant.toml");
    let list = || {
        migrant()
            .current_dir(dir.path())
            .env_remove("PROBE_URL")
            .arg("list")
            .assert()
    };
    let env = |content: &str| {
        std::fs::write(dir.path().join(".env"), content).expect("write .env");
    };
    env("PROBE_URL=sqlite:db.db\n");
    list().success().stderr(contains(".env").not());
    env("SECRET=\"hunter2\nPROBE_URL=sqlite:db.db\n");
    list()
        .code(1)
        .stderr(contains(
            "Warning: the `.env` file has a line that can't be read",
        ))
        .stderr(contains("`PROBE_URL`").and(contains("hunter2").not()));
}

// SHELL-2
#[cfg(unix)]
#[test]
fn shell_exits_with_the_status_of_the_client() {
    use std::os::unix::fs::PermissionsExt;
    let dir = sqlite_project();
    let client = dir.path().join("sqlite3");
    for status in [0, 7] {
        std::fs::write(&client, format!("#!/bin/sh\nexit {status}\n")).expect("write client");
        std::fs::set_permissions(&client, PermissionsExt::from_mode(0o755)).expect("chmod");
        migrant()
            .current_dir(dir.path())
            .env("PATH", dir.path())
            .arg("shell")
            .assert()
            .code(status)
            .stderr("");
    }
}

// SHELL-6
#[cfg(unix)]
#[test]
fn shell_becomes_the_client() {
    use std::os::unix::fs::PermissionsExt;
    let dir = sqlite_project();
    let client = dir.path().join("sqlite3");
    std::fs::write(&client, "#!/bin/sh\necho $$\n").expect("write client");
    std::fs::set_permissions(&client, PermissionsExt::from_mode(0o755)).expect("chmod");
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_migrant"))
        .current_dir(dir.path())
        .env("PATH", dir.path())
        .arg("shell")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("run migrant");
    let process = child.id();
    let output = child.wait_with_output().expect("wait for migrant");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{process}\n")
    );

    std::fs::remove_file(&client).expect("remove client");
    migrant()
        .current_dir(dir.path())
        .env("PATH", dir.path())
        .arg("shell")
        .assert()
        .code(1)
        .stderr(contains("Can't find `sqlite3`, which `shell` opens"));
}

// SHELL-1
#[cfg(unix)]
#[test]
fn shell_gives_mysqlsh_the_password() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("create tempdir");
    let settings = "database_url = \"mysql://me:pa%23s%20%22w%5C1@db/app\"";
    std::fs::write(dir.path().join("Migrant.toml"), settings).expect("write settings");
    let client = dir.path().join("mysqlsh");
    let script = r#"#!/bin/sh
while IFS= read -r line; do printf '%s\n' "$line"; done < "${1#--defaults-extra-file=}"
shift
echo "$@"
"#;
    std::fs::write(&client, script).expect("write client");
    std::fs::set_permissions(&client, PermissionsExt::from_mode(0o755)).expect("chmod");
    migrant()
        .current_dir(dir.path())
        .env("PATH", dir.path())
        .arg("shell")
        .assert()
        .success()
        .stdout(concat!(
            "[client]\n",
            r#"password="pa#s \"w\\1""#,
            "\n--sql --uri mysql://me@db:3306/app\n"
        ))
        .stderr("");
}

// SHELL-5
#[cfg(unix)]
#[test]
fn shell_finds_the_mariadb_client() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("create tempdir");
    let settings = "database_url = \"mysql://me@db/app?ssl-mode=REQUIRED\"";
    std::fs::write(dir.path().join("Migrant.toml"), settings).expect("write settings");
    let shell = |bin: &str| {
        let mut command = migrant();
        command
            .current_dir(dir.path())
            .env("PATH", dir.path().join(bin))
            .arg("shell");
        command.assert().success()
    };
    let install = |bin: &str, name: &str, version: &str| {
        let bin = dir.path().join(bin);
        std::fs::create_dir_all(&bin).expect("create directory");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo \"{version}\"; else echo {name} \"$@\"; fi\n"
        );
        std::fs::write(bin.join(name), script).expect("write client");
        std::fs::set_permissions(bin.join(name), PermissionsExt::from_mode(0o755)).expect("chmod");
    };

    install("mysql", "mysql", "mysql  Ver 8.4.10 for Linux on x86_64");
    install("mysql", "mariadb", "unused");
    shell("mysql")
        .stdout("mysql -h db -P 3306 -u me -D app --ssl-mode=REQUIRED\n")
        .stderr("");

    install(
        "debian",
        "mysql",
        "mysql  Ver 15.1 Distrib 10.11.20-MariaDB",
    );
    install("mariadb", "mariadb", "mariadb from 12.3.4-MariaDB");
    for (bin, name) in [("debian", "mysql"), ("mariadb", "mariadb")] {
        shell(bin)
            .stdout(format!(
                "{name} -h db -P 3306 -u me -D app --skip-ssl-verify-server-cert\n"
            ))
            .stderr(contains("can't require TLS"));
    }

    migrant()
        .current_dir(dir.path())
        .env("PATH", dir.path().join("empty"))
        .arg("shell")
        .assert()
        .code(1)
        .stderr(contains(
            "Can't find any of `mysqlsh`, `mysql`, and `mariadb`, which `shell` opens",
        ));
}

// CLIMIG-1
#[test]
fn new_warns_about_a_name_already_in_use() {
    let dir = sqlite_project();
    let existing = dir.path().join("migrations/20200101000000_add-users");
    std::fs::create_dir_all(&existing).expect("create migration");
    std::fs::write(existing.join("up.sql"), "select 1;").expect("write migration");
    migrant()
        .current_dir(dir.path())
        .args(["new", "add-users"])
        .assert()
        .success()
        .stderr(contains("`20200101000000_add-users` has the same name"));
    migrant()
        .current_dir(dir.path())
        .args(["new", "add-posts"])
        .assert()
        .success()
        .stderr("");
}

// CLIMIG: `--config` and `MIGRANT_CONFIG` name the settings file instead of
// searching from the working directory.
#[test]
fn config_flag_and_env_select_the_settings_file() {
    let project = sqlite_project();
    let elsewhere = tempfile::tempdir().expect("create tempdir");
    let settings = project.path().join("Migrant.toml");

    migrant()
        .current_dir(elsewhere.path())
        .arg("--config")
        .arg(&settings)
        .arg("which-config")
        .assert()
        .success()
        .stdout(contains("Migrant.toml"));
    // After the command too
    migrant()
        .current_dir(elsewhere.path())
        .args(["apply", "--all", "-c"])
        .arg(&settings)
        .assert()
        .success();
    migrant()
        .current_dir(elsewhere.path())
        .env("MIGRANT_CONFIG", &settings)
        .arg("setup")
        .assert()
        .success();
    assert!(
        project.path().join("db.db").exists(),
        "paths resolve against the settings file's directory"
    );
    migrant()
        .current_dir(project.path())
        .env("MIGRANT_CONFIG", "")
        .arg("which-config")
        .assert()
        .success()
        .stdout(contains("Migrant.toml"));

    migrant()
        .current_dir(elsewhere.path())
        .args(["--config", "missing.toml", "list"])
        .assert()
        .failure()
        .stderr(contains("missing.toml` does not exist"));
    migrant()
        .current_dir(project.path())
        .args(["--config", ".", "list"])
        .assert()
        .failure()
        .stderr(contains("` is a directory"));
    migrant()
        .current_dir(elsewhere.path())
        .args([
            "--config",
            "x.toml",
            "init",
            "--no-confirm",
            "--type",
            "sqlite",
        ])
        .assert()
        .failure()
        .stderr(contains("--location"));
    migrant()
        .current_dir(elsewhere.path())
        .args(["init", "-y", "--type", "sqlite", "-c", "x.toml"])
        .assert()
        .code(1)
        .stderr(contains("--location"));
}

// CLIMIG: a `Migrant.toml` can connect through `database_url` and name its
// own migrations table.
#[test]
fn database_url_settings_file_applies() {
    let dir = tempfile::tempdir().expect("create tempdir");
    std::fs::write(
        dir.path().join("Migrant.toml"),
        "database_url = \"sqlite:app.db\"\n\
         migration_location = \"migrations\"\n\
         migrations_table = \"schema_history\"\n",
    )
    .expect("write Migrant.toml");
    new_migration(
        dir.path(),
        "one",
        "create table from_url (x integer);",
        "drop table from_url;",
    );
    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_one").expect("valid regex"));
    assert!(
        dir.path().join("app.db").exists(),
        "relative to Migrant.toml"
    );
    let db = rusqlite::Connection::open(dir.path().join("app.db")).expect("open db");
    let tables: Vec<String> = db
        .prepare(
            "select name from sqlite_master where type = 'table' \
             and name in ('schema_history', '__migrant_migrations')",
        )
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("collect");
    assert_eq!(tables, ["schema_history"]);
}

// CLIMIG: `apply --step N` applies at most N migrations and stops early once
// none remain, instead of erroring.
#[test]
fn apply_step_limits_and_stops_early() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "one",
        "create table apply_step_a (x integer);",
        "drop table apply_step_a;",
    );
    new_migration(
        dir.path(),
        "two",
        "create table apply_step_b (x integer);",
        "drop table apply_step_b;",
    );

    // `--step 1` applies exactly one, leaving the other pending.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--step", "1"])
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_one").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_two").expect("valid regex"));

    // `--step 5`, with only one migration left, applies it and stops early
    // instead of erroring once nothing remains.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--step", "5"])
        .assert()
        .success();
    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_one").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_two").expect("valid regex"));
}

// CLIMIG: `apply --down` without `--step` still reverts a single migration
// by default.
#[test]
fn apply_down_default_reverts_one() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "one",
        "create table apply_down_a (x integer);",
        "drop table apply_down_a;",
    );
    new_migration(
        dir.path(),
        "two",
        "create table apply_down_b (x integer);",
        "drop table apply_down_b;",
    );

    migrant()
        .current_dir(dir.path())
        .arg("apply")
        .assert()
        .success();

    migrant()
        .current_dir(dir.path())
        .args(["apply", "--down"])
        .assert()
        .success();

    migrant()
        .current_dir(dir.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicates::str::is_match(r"\[✓\] \d{14}_one").expect("valid regex"))
        .stdout(predicates::str::is_match(r"\[ \] \d{14}_two").expect("valid regex"));
}

// CLIMIG-4/DRIFT-6: `--allow-unknown-tags` / `--allow-out-of-order` /
// `--allow-checksum-mismatch` are accepted by both `apply` and `redo`. The full
// scenarios are covered in the library's own test suite; here we only prove the
// CLI wires the flags through without rejecting them.
#[test]
fn allow_flags_are_accepted_by_apply_and_redo() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    new_migration(
        dir.path(),
        "one",
        "create table allow_flags_a (x integer);",
        "drop table allow_flags_a;",
    );

    migrant()
        .current_dir(dir.path())
        .args([
            "apply",
            "--allow-unknown-tags",
            "--allow-out-of-order",
            "--allow-checksum-mismatch",
        ])
        .assert()
        .success();

    migrant()
        .current_dir(dir.path())
        .args([
            "redo",
            "--allow-unknown-tags",
            "--allow-out-of-order",
            "--allow-checksum-mismatch",
        ])
        .assert()
        .success();
}

// CLIMIG-8: `apply --down --all` reverts every applied migration.
#[test]
fn apply_down_all_reverts_everything() {
    let dir = sqlite_project();
    migrant()
        .current_dir(dir.path())
        .arg("setup")
        .assert()
        .success();
    for tag in ["one", "two", "three"] {
        new_migration(
            dir.path(),
            tag,
            &format!("create table {tag} (x integer);"),
            &format!("drop table {tag};"),
        );
    }
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--all"])
        .assert()
        .success();
    assert_eq!(3, recorded_tags(dir.path()).len());

    migrant()
        .current_dir(dir.path())
        .args(["apply", "--down", "--all"])
        .assert()
        .success();
    assert!(recorded_tags(dir.path()).is_empty());

    // `--all` and `--step` are exclusive, and there is no `-a` short form, which
    // would make reverting everything `apply -da`.
    migrant()
        .current_dir(dir.path())
        .args(["apply", "--all", "--step", "1"])
        .assert()
        .failure()
        .stderr(contains("--step"));
    migrant()
        .current_dir(dir.path())
        .args(["apply", "-a"])
        .assert()
        .failure();

    migrant()
        .current_dir(dir.path())
        .args(["redo", "--all"])
        .assert()
        .success();
}
