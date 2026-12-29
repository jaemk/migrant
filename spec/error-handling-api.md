# Error Handling API

Typed Error variants and helpers.

## ERRORH-1

`Error` variants cover the main failure modes: `Migration` (an unusable migration
set or state), `MigrationFailed` (a migration's own failure; see ERRORH-7), `MigrationNotFound`,
`MigrationOrdering` (an applied migration is out of definition order),
`ChecksumMismatch` (an already-applied migration's SQL changed since it was
recorded; see [checksum-drift-detection.md](checksum-drift-detection.md)),
`EmptyDown` (a migration to revert has no down direction; see MIGRATOR-13),
`EmptyUp` (a migration to apply has no up direction; see MIGRATOR-15),
`Tag` (invalid or duplicate tag, or one that can't be a run's target), `Path`, `InvalidDbKind`,
`FeatureRequired` (operation needs a disabled cargo feature), `Config` (including
an unparseable settings file or connection string, an invalid `ForceMode` string, and an unreadable or
invalid `ssl_cert_file`), `LockTimeout` (LOCK-8), `Io`, `Driver`, and `Callback` (an application's own
error from a function that was lent the connection; see LIBRAR-17). The enum is `#[non_exhaustive]`.
There is no "nothing to apply" error variant: a run with nothing pending returns
an empty `Report` (see [migrator-api.md](migrator-api.md)).

## ERRORH-9

The strict-check and tag variants are `#[non_exhaustive]` struct variants carrying the
offending values, so a caller reads them without parsing the message:

- `MigrationNotFound { tag, direction }`: an applied tag absent from the available set,
  found by an `Up` run's unknown-tag check or a `Down` run's revert target.
- `MigrationOrdering { tag, pending }`: `tag` was applied while the earlier `pending` was not.
- `ChecksumMismatch { tag, recorded, current }`.
- `EmptyDown { tag }`.
- `EmptyUp { tag }`.
- `Tag { tag, reason }`: from `Config::use_migrations` (invalid or duplicate tag), a tag
  recorded in the database, a discovered migration directory name, and
  `create_migration`/`create_repeatable_migration`, or given to `Migrator::target`
  (MIGRATOR-11).
- `MigrationFailed { tag, direction, source }` (ERRORH-7).

`Error::tag()` returns the tag for any of these. Their messages name the values and carry no
library- or CLI-specific remedy; the CLI adds its flag hints (CLIMIG-7).

## ERRORH-2

`Error` exposes predicate methods for branching without matching the
`#[non_exhaustive]` enum: `is_config`, `is_migration`, `is_migration_failed`, `is_migration_not_found`,
`is_migration_ordering`, `is_checksum_mismatch`, `is_empty_down`, `is_empty_up`, `is_path`, `is_tag`,
`is_io`, `is_invalid_db_kind`, `is_feature_required`, `is_lock_timeout`, `is_driver`, `is_callback`.

## ERRORH-6

Database driver errors (`rusqlite`, `postgres`, `mysql`) are reported as
`Error::Driver { error, line, statement }` (`#[non_exhaustive]`, `error` a `BoxError`), displayed as
the driver's own message. A `postgres::Error` displays as only `db error`, so for one the message is
built from the server's: ``<SEVERITY>: <message> (line <n>)``, then `DETAIL:`, `HINT:`, and
`CONTEXT:` on their own lines, each part present when the server sent it. `line` is the line of the
executed SQL that the server's error position falls on. A client-side `postgres::Error` (e.g. a
failed connection) is followed by its causes. `MigrationFailed` and `ReportEntry::error()` render a
`postgres::Error` returned by a function migration the same way, without a line.

On MySQL, `statement` is the number of the statement that failed, from 1, when it is not the first,
and the message ends with ` (statement <n>)`. It counts results, of which a `call` can have several.

`Error::driver_error()` returns the boxed error for downcasting to the
driver type. No driver error type appears in `Error`'s variants or `From` impls, so a
driver version upgrade is not a breaking change to `Error`. Settings file parse
errors are `Error::Config` naming the file.

## ERRORH-7

A migration that fails while being applied aborts the run (without a force mode) with
`Error::MigrationFailed { tag, direction, source }`, displayed as
``MigrationFailed: `<tag>` (<Direction>): <source>``. `source` is a `BoxError` holding the
migration's own error: an `Error` (usually `Error::Driver`, including for failed SQL and
transaction statements) for file and embedded migrations, or the error a function migration or
custom `Migratable` returned, unchanged. It is the variant's `std::error::Error::source`, and
`Error::driver_error()` looks through it to the driver error.

## ERRORH-8

`Error`, `Config`, `Settings`, `Migrator`, `Report`, and `Box<dyn Migratable>` are `Send + Sync`:
`Migratable` has `Send + Sync` supertraits, and `BoxError` is
`Box<dyn std::error::Error + Send + Sync + 'static>`.

## ERRORH-3

`DbKind` and `ForceMode` are also `#[non_exhaustive]`, so new database backends
or force modes can be added without a breaking change; downstream `match`
expressions on either enum must include a wildcard arm.

## ERRORH-4

`MigrationStatus`'s fields are private, accessed via `tag(&self) -> &str`,
`applied(&self) -> bool`, `repeatable(&self) -> bool`, `pending(&self) -> bool`,
`drifted(&self) -> bool`, `missing(&self) -> bool`, `out_of_order(&self) -> bool`,
`applied_at(&self) -> Option<SystemTime>`, `checksum(&self)` and
`recorded_checksum(&self)` (`Option<&str>`), so fields can be added without a breaking change
(see [repeatable-migrations.md](repeatable-migrations.md) REPEAT-8,
[checksum-drift-detection.md](checksum-drift-detection.md) DRIFT-7, and
[library-config-api.md](library-config-api.md) LIBRAR-15). `AppliedMigration`'s are private for
the same reason.

## ERRORH-5

An unusable repeatable declaration (a repeatable migration with no checksum, or one that
defines a down direction) is reported as `Error::Migration`, from `Config::use_migrations` for
explicitly defined migrations and from the migrator's load of the available set for
file-discovered ones. See [repeatable-migrations.md](repeatable-migrations.md) REPEAT-7.

Coverage: unit tests in `migrant_lib/src/errors.rs`, `tags.rs`, `drivers/pg.rs`; exercised
throughout the integration tests. ERRORH-6: `migrant_lib/tests/server_dbs.rs`
`postgres_end_to_end`. ERRORH-7 and ERRORH-8: `migrant_lib/tests/sqlite.rs`
`a_failed_sql_migration_keeps_its_tag_and_driver_error`,
`function_migrations_accept_any_error_type`, `public_types_are_send_and_sync`,
`a_config_can_be_moved_into_a_thread_and_applied_there`.
