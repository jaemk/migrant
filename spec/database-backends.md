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

- postgres adds the missing columns in a transaction holding an exclusive table lock.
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
