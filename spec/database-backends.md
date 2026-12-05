# Database Backends

sqlite, postgres, and mysql drivers behind cargo feature flags.

## BACKEND-1

SQLite support (feature `sqlite`, via rusqlite): file-backed and in-memory databases.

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
