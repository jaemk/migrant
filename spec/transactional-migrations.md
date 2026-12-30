# Transactional Migrations

Each migration's SQL and its bookkeeping row are applied atomically, with a
per-migration opt-out.

## TXN-1

By default the migrator wraps a migration's application and its bookkeeping row
(the insert/delete in `__migrant_migrations`) in a single database transaction,
so the schema change and the record that it was applied commit or roll back
together. A migration that fails partway leaves neither partial state nor a
bookkeeping row.

## TXN-2

`Migratable::use_transaction(direction)` controls wrapping per direction
(default `true`). `EmbeddedMigration` and `FileMigration` expose
`no_transaction()` to opt both directions out via the builder -- required for
statements a backend refuses to run inside a transaction block, such as `VACUUM` or Postgres
`CREATE INDEX CONCURRENTLY`. `FnMigration` is not
wrapped by default (it runs arbitrary code that may use its own connection);
`FnMigration::in_transaction()` opts it in, and its work through `ConnConfig`
then commits or rolls back with its bookkeeping row.

## TXN-3

Migration SQL must not contain its own `begin`/`commit`; the migrator manages
the transaction. Migrations needing to control transactions themselves opt out
with `no_transaction()` or the `-- migrant:no-transaction` directive (TXN-5).

## TXN-5

A `-- migrant:no-transaction` directive on a `--` comment line in a direction's
SQL opts that direction out of wrapping. It is resolved per direction and per
source: an `up.sql`/`down.sql` file for `FileMigration` (read at apply time),
the embedded string for `EmbeddedMigration`. A directive in the SQL takes
precedence over the builder-level `no_transaction()` flag, so file migrations
discovered by the `migrant` CLI can opt a direction out with no Rust code. The
directive is matched case-insensitively as the first token of the comment, so a
trailing explanation (`-- migrant:no-transaction (enum add)`) is allowed.

## TXN-4

Backend behavior differs. Sqlite and Postgres roll DDL back, so wrapping makes
both DDL and DML migrations atomic. MySQL/MariaDB commit DDL implicitly, so
wrapping only makes pure-DML migrations atomic there; DDL cannot be rolled back
regardless of this setting.

## TXN-6

A wrapped migration that ends the migrator's transaction (its own `commit` or
`rollback`) fails with `MigrationFailed`, whose source names the
`-- migrant:no-transaction` directive, and is not recorded. What it committed
stays. The migrator compares a transaction id from `begin` with one taken after
the migration: `txid_current()` on Postgres, which also catches a `commit`
followed by a new `begin`, and sqlite's autocommit flag, which does not.
MySQL/MariaDB are not checked, since DDL ends the transaction there (TXN-4).

## TXN-7

A panic in a migration rolls its transaction back before it resumes, so the
`Config` (and its clones, which share the connection) stays usable.

## TXN-8

A failed statement whose error the migration handles leaves the migrator's
transaction open with its earlier work. Postgres rejects further statements in
it, so the migration fails there. The migrator rolls back when the migration
returns an error.

## TXN-9

A transaction that fails to commit (e.g. a deferred constraint) is a failed
migration: `MigrationFailed` with its tag, and `force` modes apply to it.

## TXN-10

A migration can change where its session looks up unqualified table names: the `search_path` on
Postgres, as the output of `pg_dump` does, or the default database (`use`) on MySQL. On Postgres it
can also change its role (`set role`), to one that has no rights to the bookkeeping table. The
migrator restores them after each migration, before writing the bookkeeping row, and after a
rollback. Other session settings stay as the migration left them. Coverage: `server_dbs.rs`
`assert_session_scope_is_restored`.

## TXN-11

A migration that runs without the migrator's transaction and leaves one of its own open fails, and that
transaction is rolled back. The record would otherwise be a part of it, and lost with it at the end of
the session. MySQL can't tell whether one is open, so a `commit` ends it there. Coverage:
`a_migration_that_leaves_a_transaction_open_fails` in `sqlite.rs`, and
`assert_open_transaction_is_noticed` in `server_dbs.rs`.

Coverage: `migrant_lib/tests/sqlite.rs`
(`failed_migration_rolls_back_atomically`, `no_transaction_migration_leaves_partial_state`,
`a_migration_that_ends_its_transaction_fails`,
`a_panicking_migration_rolls_back_and_leaves_the_config_usable`,
`a_statement_error_the_migration_handles_keeps_its_transaction`,
`a_failed_commit_fails_the_migration`);
`server_dbs.rs` (`postgres_end_to_end` atomic-rollback phase and the transaction-safety
phases of both databases, run via `test.sh`).
