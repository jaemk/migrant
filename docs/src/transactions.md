# Transactions

By default, migrant applies each migration's SQL and its `__migrant_migrations`
bookkeeping row in a single transaction. The schema change and the record that it
was applied commit or roll back together, so a migration that fails partway
leaves neither partial schema nor a bookkeeping row. Do not add your own
`begin`/`commit` to migration SQL; migrant manages the transaction.

On SQLite and PostgreSQL, a migration that ends that transaction itself fails
and is not recorded. Anything it committed stays, so clean that up before
retrying. Remove the `commit`, or [opt the migration out](#opting-out-statements-that-cannot-run-in-a-transaction).

## What is wrapped

Wrapping is resolved per direction (`up` vs `down`). The default is on. It covers
the SQL migrant runs itself:

- CLI file migrations (`up.sql`/`down.sql`).
- Library `FileMigration` and `EmbeddedMigration`.

Function migrations (`FnMigration`) run arbitrary Rust and may open their own
connections, so migrant wraps them only when built with `in_transaction()`. A
wrapped function migration does its work through `ConnConfig::execute` or the
driver handles (`with_sqlite_connection`, `with_postgres_client`,
`with_mysql_conn`), which run on the migrator's connection inside its
transaction.

## Backend behavior

The guarantee depends on how each backend treats DDL inside a transaction:

| Backend | DDL in a transaction | Result |
|---------|----------------------|--------|
| SQLite | transactional | schema and DML roll back together |
| PostgreSQL | transactional (with exceptions below) | schema and DML roll back together |
| MySQL / MariaDB | implicit commit per DDL statement | only pure-DML migrations are atomic; DDL cannot roll back |

On MySQL a `CREATE TABLE`/`ALTER TABLE` commits the moment it runs, so wrapping
there makes only DML-only migrations atomic. This is a property of the database,
not a setting.

## Opting out: statements that cannot run in a transaction

Some statements refuse to run inside a transaction, for example `VACUUM` and
PostgreSQL's `CREATE INDEX CONCURRENTLY`. Wrapping such a migration would error. Opt
the affected direction out.

`ALTER TYPE ... ADD VALUE` is one before PostgreSQL 12. Since then it runs in a
transaction, but the new value can't be used before the commit, so use it in a later
migration.

### From the SQL file (CLI and library)

Put the directive on a comment line in that direction's SQL. This is the way to
opt out from a CLI file migration, with no Rust code:

```sql
-- migrant:no-transaction
create index concurrently users_email on users (email);
```

Rules:

- Resolved per direction and per source: an `up.sql`/`down.sql` for a file
  migration, the embedded string for an embedded migration. Put it only in the
  direction that needs it.
- Matched case-insensitively as the first token of a `--` comment, so a trailing
  note is allowed: `-- migrant:no-transaction (builds an index)`. An unknown directive,
  such as `-- migrant:no-transactions`, fails the migration before its SQL runs.
- A directive in the SQL takes precedence over the builder flag below.
- PostgreSQL runs several statements that are sent together as one transaction. Put
  a statement that refuses to run in one, such as `create index concurrently`, in a
  migration of its own.

### From Rust (library)

`EmbeddedMigration` and `FileMigration` expose `no_transaction()`, which opts
*both* directions out:

```rust
# use migrant_lib::EmbeddedMigration;
EmbeddedMigration::with_tag("add-index")
    .up("create index concurrently idx_users_email on users (email);")
    .down("drop index idx_users_email;")
    .no_transaction()
    .boxed();
```

For per-direction control, prefer the SQL directive. When both are present, the
directive wins.

## What opting out changes

Without a transaction, a failed migration is not rolled back: earlier statements
in the file stay applied. migrant still does not record the migration as applied
when it fails, so a re-run will attempt it again. Write opted-out migrations so a
partial application is safe to retry.

A transaction of its own has to end in the migration. One that is left open fails it
and is rolled back on SQLite and PostgreSQL. MySQL can't tell, so it is committed
there.

Note that `--force` changes the recording rule: bare `--force`
(`accept-failures`) records a failed migration as applied anyway, while
`--force=skip-failures` keeps the not-recorded/retry behavior described above.
See [the apply flags](cli.md).

## Session settings

The migrations of a run share a connection, so what one sets for the session, e.g.
`set statement_timeout`, applies to the ones after it. The exceptions are
PostgreSQL's `search_path` and role (`set role`), and MySQL's default database (`use`)
and `autocommit`, which are restored after each migration. On PostgreSQL,
`set local lock_timeout = '5s'` ends with the migration's transaction.

The record of a migration is written with the restored role, so a role that owns the
application's tables needs no rights to migrant's.

## Interaction with locking

Transaction wrapping is independent of the migration advisory lock. The lock
spans the whole run and each migration's transaction nests inside it. SQLite has
no advisory lock: there the transaction holds the database's write lock from its
start, so a migration can't write through a second connection of its own. See
[Concurrency and locking](concurrency.md).
