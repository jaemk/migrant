# Database Backends

sqlite, postgres, and mysql drivers behind cargo feature flags.

## BACKEND-1

SQLite support (feature `sqlite`, via rusqlite): file-backed and in-memory databases.
`sqlite` links the system SQLite; `bundled-sqlite` enables `sqlite` with rusqlite's
`bundled` feature. rusqlite is part of the public API (`migrant_lib::rusqlite`,
`Config::sqlite_connection`), and its `links = "sqlite3"` limits a build to one rusqlite
major, so a rusqlite major upgrade is a `migrant_lib` major release.

## BACKEND-2

PostgreSQL support (feature `postgres`, via the postgres crate), including SSL with an
optional custom certificate.

## BACKEND-3

MySQL support (feature `mysql`, via the mysql crate).

## BACKEND-4

Connections are established lazily on first use and kept alive per `Config`.

## BACKEND-5

Invoking an operation whose backend feature is disabled returns
`Error::FeatureRequired` rather than panicking.

## BACKEND-6

The `__migrant_migrations` bookkeeping table has five columns on all three backends: `id`
(an auto-incrementing key recording applied order), `tag` (the migration tag), `checksum`
(a sha256 checksum of the migration's up-SQL, null for programmatic migrations),
`applied_at` (a timestamp of when the migration was applied), and `is_repeatable` (whether
the row records a repeatable migration, default false). The column is named `is_repeatable`
rather than `repeatable` because the latter is a keyword on both postgres and mysql and
would need per-backend quoting.

A repeatable migration's row is updated in place on each re-run rather than re-inserted, so
`checksum` and `applied_at` change while `id` (and therefore recorded application order)
does not. See [repeatable-migrations.md](repeatable-migrations.md) REPEAT-6.

Coverage: `migrant_lib/tests/sqlite.rs`; `server_dbs.rs` (postgres/mysql end-to-end,
gated on POSTGRES_TEST_CONN_STR/MYSQL_TEST_CONN_STR, run via `test.sh` against docker
databases).

## BACKEND-7

Setup upgrades an existing `__migrant_migrations` table that lacks any BACKEND-6 column
(0.x through 1.0.0-rc.2 created a single nullable `tag` column):

- postgres adds the missing columns in a transaction holding a setup advisory lock (separate
  from the run's lock, LOCK-9) and an exclusive table lock. A missing table is created under
  the same setup lock, so concurrent setups don't fail.
- mysql adds the missing columns while holding the migration advisory lock, since its DDL
  commits implicitly.
- sqlite rebuilds the table in a `begin immediate` transaction (it cannot add a primary key
  with `alter table`), carrying over the columns the old table has.

Existing rows keep a null `checksum` and `is_repeatable` false, and get `id`s in storage
order (sqlite: `rowid` order), which for the insert/delete-only legacy table is the order
they were recorded in. Rows with a null `tag` are dropped and `tag` becomes `not null`. The
columns are re-checked once the lock is held, so a concurrent setup does nothing.

Coverage: `drivers::{sqlite,pg,mysql}::tests` (setup_upgrades_legacy_table; pg/mysql gated
on the test connection env vars), `tests/migrant.rs` setup_upgrades_legacy_migrations_table.

## BACKEND-8

Before 1.0.0-rc.3 a timestamped tag was parsed as `[0-9]{14}_[a-z0-9-]+`, so the directory
`20260505000000_s3_storage` was recorded as `20260505000000_s3`: the name cut at its first
`_`. An applied tag matches an available migration if it equals the migration's tag, or
(timestamped tags only) the migration's legacy-truncated tag: the same timestamp and the name
cut at its first `_`. An exact match always wins. The applied state (`list`, `status`,
`apply`, `redo`, the unknown-tag check) uses this matching, and removing or updating a
legacy-recorded row addresses it by the tag it is recorded under.

Setup rewrites each applied tag that is not an exact match but is the legacy-truncated form
of exactly one available migration to that migration's full tag (an `update` of the row's
`tag`, keeping its `id` and checksum), on postgres, mysql, and sqlite, logging each rewrite
at info. A tag that is the legacy form of more than one available migration is left as
recorded, with a warning, and stays an unknown applied tag. A rewrite is skipped when the
full tag is already recorded. Setup skips the rewrite when the available migrations cannot
be determined (no migration location, or a migration directory that fails discovery).

Coverage: `tags::tests` (legacy matching), `drivers::{sqlite,pg,mysql}::tests` (rename),
`tests/migrant.rs` legacy_truncated_tags_are_seen_as_applied,
setup_rewrites_legacy_truncated_tags, ambiguous_legacy_tag_is_not_rewritten.

## BACKEND-9

Connecting to a sqlite database creates a missing file and its missing parent directories.
Reading applied state does not connect when the file is missing: status queries,
`Config::reload`, `Migrator::plan`, and a `Down` run see nothing applied (MIGRATOR-10) and
leave the file system alone. `Config::setup`, `Config::sqlite_connection`, and an `Up` run
create it.

Coverage: `migrant_lib/tests/sqlite.rs` reading_a_missing_database_file_does_not_create_it,
setup_creates_a_missing_database_directory; `tests/migrant.rs`
a_missing_database_directory_is_created_by_concurrent_applies.

## BACKEND-10

The migrations table stays usable across 1.x versions in both directions:

- A later version only adds columns, each nullable or with a default. It doesn't remove,
  rename, or change the type of a column.
- Statements name their columns, so a version ignores the columns a later one added and its
  inserts succeed.
- A run in either direction upgrades an older table as setup does (BACKEND-7), under the
  migration lock. A run creates a missing table only in the `Up` direction (MIGRATOR-10).
- Reads (status queries, `Config::reload`, `Migrator::plan`) don't change the table. On one
  that lacks a column they return `Error::Migration` naming the ways to upgrade it.

A table with no `tag` column, or one lacking a current column while having an unknown one, was
not created by migrant. Every operation on it is `Error::Config`, so a `migrations_table` that
names an application's table doesn't change it.

Coverage: `drivers::tests` table_state_tells_older_newer_and_unrelated_tables_apart;
`migrant_lib/tests/sqlite.rs` a_run_upgrades_a_table_from_an_older_version,
a_table_with_columns_from_a_newer_version_works,
a_migrations_table_naming_another_table_is_an_error; `server_dbs.rs` `assert_table_versions`;
`tests/migrant.rs` apply_upgrades_legacy_migrations_table.

## BACKEND-11

A postgres connection has the `application_name` `migrant` unless the connection parameters set
one. Coverage: `server_dbs.rs` `assert_pg_client_runs_in_the_migrators_transaction`.

## BACKEND-12

An error in any statement of a migration's SQL fails the migration. The MySQL driver returns a result
per statement and discards the error of one that isn't read, so all of them are. Coverage:
`migrant_lib/tests/server_dbs.rs` `assert_every_statement_is_checked`.

## BACKEND-13

A MySQL session has `autocommit` on, whatever the server's default. It is turned on again after a
migration, once its transaction ends or, without one, before its bookkeeping row is written. With it
off, whatever runs outside a transaction is lost when the session ends. Coverage:
`migrant_lib/tests/server_dbs.rs` `assert_mysql_autocommit_is_restored`.

## BACKEND-14

A postgres host name with several addresses is tried at each, in the resolver's order, until one
connects. If none does, the error is from the first address that was reached, e.g. that it rejects the
password, or else from the first. The driver returns the last one's, which on a machine without IPv6 is
that the network is unreachable. Coverage: `the_error_is_of_an_address_that_was_reached` in
`migrant_lib/src/drivers/pg_tls.rs`.

## BACKEND-15

CockroachDB is `Error::Config`, told by its `version()` before anything on the migrations table is read
or written. Its advisory locks are always granted, it commits the open transaction before a schema
change (`autocommit_before_ddl`), and it has no `txid_current()`, by which a run notices that a
migration ended its transaction. Coverage: `cockroachdb_is_a_config_error` in
`migrant_lib/src/drivers/pg.rs`.
