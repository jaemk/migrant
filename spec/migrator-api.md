# Migrator API

Migrator builder: direction, all, step, target, force, fake, synchronized,
lock_timeout, on_progress, apply, plan.

## MIGRATOR-1

`Migrator::with_config(&config)` creates a migrator; `apply()` executes pending
migrations against the live connection and returns a `Report`. A run re-reads
applied state from the database itself (for every backend), so consumers do not
need to call `Config::reload` before applying. The re-read never re-reads the
settings file or swaps the live connection: the whole run stays on the
connection it started (and, when synchronized, took the advisory lock) on.

`apply()` returns `Result<Report>`. `Report::tags()` lists the migration tags
whose bookkeeping the run changed, in order (applied for `Up`, reverted for
`Down`); `Report::is_empty()`/`len()` report the count. A run with nothing to
apply returns an empty `Report`, not an error.

`Report::entries()` lists every migration the run attempted, in order, as a `ReportEntry` with
`tag()`, `repeatable()`, `duration()` (running it and writing its row), `error()` (the failure
a `force` mode continued past), and `outcome()`: a `#[non_exhaustive]` `MigrationOutcome` of
`Applied`, `Faked`, `FailedRecorded` (`AcceptFailures`), or `FailedSkipped` (`SkipFailures`),
plus `Planned` from `plan()` (MIGRATOR-12).
`Report::skipped_tags()` lists the `FailedSkipped` tags, which are not in `tags()`.
`Report::duration()` is the run's wall time, including waiting for the advisory lock.

## MIGRATOR-2

`direction(Direction::Up|Down)` sets the migration direction. By default an `Up` run
applies every pending migration and a `Down` run reverts only the most recently applied
one, matching `migrant apply`. `all()` runs every remaining migration in either
direction and `step(n)` at most `n`, stopping early when none remain; the last of
`all`/`step` set wins. A migration skipped under
`ForceMode::SkipFailures` counts toward the limit. Applied order is
tracked in the bookkeeping table (by an `id` recorded per migration) and is authoritative
for a `Direction::Down` run: it targets the most-recently-applied migration by this
recorded order, not by scanning the defined migration list.

## MIGRATOR-3

`force(ForceMode)` controls how a run handles a migration that fails to apply:

- `ForceMode::Off` (default): the failure aborts the run with an error and the
  migration is not recorded.
- `ForceMode::AcceptFailures`: the run continues and the failed migration is
  recorded as applied anyway, so it is not retried on later runs.
- `ForceMode::SkipFailures`: the run continues without recording the failed
  migration; it is skipped for the remainder of the run (so an `all` run
  terminates) and retried on the next run. Later migrations are applied ahead of it, so `apply`
  and `plan` return `Error::Config` in either direction unless `allow_out_of_order(true)` is set.

`ForceMode` parses from `off` / `accept-failures` / `skip-failures`
(`FromStr`). `fake(bool)` updates the tracking table without executing
migration SQL.

## MIGRATOR-4

The library writes nothing to stdout or stderr. There is no separate "nothing to
apply" error to suppress: a run with no pending migrations returns an empty
`Report` (see MIGRATOR-1).

`on_progress(f)` calls `f` with a `#[non_exhaustive]` `Progress`: `Started { tag, direction,
description, rerun }` before each migration runs, and `Finished(&ReportEntry)` after it,
including a failure a `force` mode continued past. A failure that aborts the run sends no
`Finished`. Independently of it, every run logs through the `log` crate: `info` as each
migration starts and finishes, `warn` with the error for a failure a `force` mode continued
past.

## MIGRATOR-5

`synchronized(bool)` (default `true`) serializes migration runs across processes with a
database advisory lock, and each migration is applied in a transaction with its bookkeeping
row. See [advisory-locking.md](advisory-locking.md) and
[transactional-migrations.md](transactional-migrations.md).

## MIGRATOR-6

The `Migrator` setters `direction`, `force`, `fake`, `all`, `step`, and
`synchronized` take and return an owned `self`, not `&mut self`, so calls chain by
value:

```rust
Migrator::with_config(&config)
    .direction(Direction::Down)
    .all()
    .apply()?;
```

`with_config(&Config)` and `apply(&self)` are unchanged. `all()` takes no argument and runs
every remaining migration; `step(n)` runs at most `n`. The last of the two set wins.

## MIGRATOR-7

By default, a run errors before applying anything if either check fails:

- Unknown tags: the database records an applied tag that is not present in the defined
  migration set. An applied tag that is the legacy-truncated form of a defined tag is not
  unknown (BACKEND-8).
- Out of order: a pending migration would apply out of the order defined by the migration
  set, given what is already recorded as applied.

- Checksum drift: an already-applied migration's current checksum no longer matches the one
  recorded when it was applied. See [checksum-drift-detection.md](checksum-drift-detection.md).

`Migrator::allow_unknown_tags(bool)`, `Migrator::allow_out_of_order(bool)`, and
`Migrator::allow_checksum_mismatch(bool)` (each default `false`) opt out of the corresponding
check, independently of one another.

Repeatable migrations are exempt from all three checks: a checksum change is their re-run
signal, and their tags are not part of the versioned sequence. See
[repeatable-migrations.md](repeatable-migrations.md) REPEAT-2 and REPEAT-5.

## MIGRATOR-8

An `Up` run applies pending versioned migrations first, then re-runs the pending repeatable
migrations (REPEAT-5). `Report::repeatable_tags()` returns the repeatable tags the run
re-ran, a subset of `Report::tags()`. A `Down` run never selects a repeatable migration.

`Migrator::rerun_repeatable(bool)` (default `false`) re-runs every repeatable migration on an
`Up` run regardless of checksum. See
[repeatable-migrations.md](repeatable-migrations.md) REPEAT-12.

## MIGRATOR-9

With the `tokio` feature, `Migrator::{apply_async, plan_async, repair_async}(self, ...)` and
`Config::{setup_async, reload_async, check_async, repairs_async, migration_statuses_async,
applied_migrations_async, pending_migrations_async}(&self)` run the method they are named after on
tokio's blocking thread pool, so they can be awaited from a runtime thread (where the blocking
postgres driver panics). They close a server connection before returning. A panic inside resumes
on the awaiting task.

## MIGRATOR-10

A database without a `__migrant_migrations` table has nothing applied: status queries and
`Config::reload` read it that way without creating the table. An `Up` run creates the table
(as `Config::setup` would) under the migration lock before reading applied state, so a fresh
database needs no separate `setup`. A `Down` run there reverts nothing and leaves the database
untouched.

## MIGRATOR-11

`target(tag)` stops a run at a versioned migration. An `Up` run applies the pending versioned
migrations up to and including `tag` in definition order, and selects no repeatable
migrations. A `Down` run reverts the migrations recorded after `tag`, most recent first, and
leaves `tag` applied; with no `step` it reverts all of them instead of one. `step(n)` bounds
either direction. A `tag` that is not an available migration, is repeatable, or (for `Down`)
is not applied is `Error::Tag` before anything runs.

## MIGRATOR-12

`plan()` returns the `Report` an `apply` with the same settings would produce, without running
SQL or writing bookkeeping: every entry's outcome is `MigrationOutcome::Planned` (counted in
`tags()` like a recorded outcome), and the duration is zero. It runs the same consistency and
target checks, but takes no advisory lock and does not create a missing migrations table.

## MIGRATOR-13

A `Down` run that reaches a migration whose `defines_down()` is `false` (MIGTYPE-8) stops with
`Error::EmptyDown { tag }` before reverting it; migrations already reverted by the run stay
reverted. It is a check, not a failure, so `force` modes don't continue past it.
`Migrator::allow_empty_down(bool)` (default `false`) reverts the migration by removing its
bookkeeping row. A `fake` run is not checked. `plan()` is. Coverage: `migrant_lib/tests/sqlite.rs`
`a_down_run_stops_at_a_migration_with_nothing_to_run`.

## MIGRATOR-14

`only(tags)` limits a run in either direction to the migrations with those tags, versioned and
repeatable, in the order the run would take them. A pending migration it doesn't name is neither
applied nor in the way: the out-of-order check (MIGRATOR-7) is off, and the other checks are not. A
`Down` run reverts all of them unless `step` is set. A tag that is not an available migration is
`Error::Tag` before anything runs, and an empty list runs nothing. It combines with `target`.
Coverage: `migrant_lib/tests/sqlite.rs` `only_runs_the_named_migrations`,
`only_covers_repeatable_migrations`.

## MIGRATOR-15

An `Up` run that reaches a migration whose `defines_up()` is `false` (MIGTYPE-16) stops with
`Error::EmptyUp { tag }`, under the same terms as MIGRATOR-13: earlier migrations of the run stay
applied, `force` modes don't continue past it, `plan()` is checked, and a `fake` run is not.
`Migrator::allow_empty_up(bool)` (default `false`) records the migration. Coverage:
`migrant_lib/tests/sqlite.rs` `an_up_run_stops_at_a_migration_with_nothing_to_run`.

## MIGRATOR-16

`Config::repairs()` returns a `Repair` for each applied migration that `migration_statuses` reports
as drifted (`AcceptChange { tag, recorded, current }`) or missing (`Forget { tag }`, also for a
repeatable one), without changing anything. `Migrator::repair(&[Repair])` makes those given to it,
under the advisory lock (MIGRATOR-5) and in one transaction: `AcceptChange` replaces the recorded
checksum and nothing else in the row, and `Forget` deletes the row. No migration is run. When the
table no longer has the checksum or the row a repair was found for, it is `Error::Migration` and
none are made. Coverage: `migrant_lib/tests/sqlite.rs`
`repairs_accept_changed_migrations_and_forget_missing_ones`,
`a_repair_that_no_longer_applies_changes_nothing`; `server_dbs.rs` `assert_checksum_drift_detected`.

## MIGRATOR-17

For any set of migrations and options, `plan` selects the migrations that `apply` then runs, or fails
with the same error, `migration_statuses` matches what was applied, `check` fails when an `Up` plan
with the default checks does, and `pending_migrations` is that plan otherwise. Coverage:
`migrant_lib/tests/model.rs`, with random sequences of runs.

## MIGRATOR-18

`Migrator::plan_after(&Report)` is `plan()` as if the run that the report describes had been made,
usually one from an earlier `plan()`: its recorded entries are added to, or removed from, the applied
state that the plan starts from. It reads and changes nothing else. After that run is made, `plan()`
gives the same result. `plan_after_async` is its MIGRATOR-9 form. Coverage: `migrant_lib/tests/model.rs`,
`migrant_lib/tests/sqlite.rs` `plan_after_assumes_the_earlier_run`.

Coverage: `migrant_lib/tests/sqlite.rs`, `server_dbs.rs`, `reload_memory.rs`,
`tests/migrant.rs`; unit tests in `migrant_lib/src/migrator.rs`. MIGRATOR-1 entries:
`migrant_lib/tests/sqlite.rs` `force_accept_failures_records_failed_migration`,
`force_skip_failures_leaves_failed_migration_unrecorded`,
`fake_records_a_repeatable_rerun_without_running_its_sql`. MIGRATOR-4 progress and logs:
`migrant_lib/tests/progress.rs`. MIGRATOR-9:
`migrant_lib/tests/async_apply.rs` (sqlite, a panicking migration, and postgres from a
current-thread runtime). MIGRATOR-10: `migrant_lib/tests/sqlite.rs`
`an_up_run_creates_a_missing_migrations_table`,
`a_down_run_without_a_migrations_table_reverts_nothing`; `server_dbs.rs` `apply_and_unapply`.
MIGRATOR-11: `migrant_lib/tests/sqlite.rs` `target_*`. MIGRATOR-12: `sqlite.rs` `plan_*`.
