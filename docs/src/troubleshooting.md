# Troubleshooting

## The `__migrant_migrations` table was created by an older version

migrant 0.x through 1.0.0-rc.2 created the tracking table with a single `tag`
column. `migrant apply` (or a library run) upgrades it in place, as does
`migrant setup` (or `Config::setup()`). Applied tags are kept, in the order they
were recorded. `status`, `list`, and other commands that only read report the
error until then.

## The table "exists but is not a migrations table"

`migrations_table` names a table migrant did not create. Set it to a name nothing
else uses.

## An applied migration is "not among the available migrations" after upgrading

Before 1.0.0-rc.3, a migration directory such as `20260505000000_s3_storage` was
recorded as `20260505000000_s3` (the name cut at its first `_`). From rc.4 an
applied tag also matches an available migration whose legacy-truncated form it
equals, so `list` and `apply` work without changes. Run `migrant setup` (or
`Config::setup()`) once to rewrite those rows to the full tag.

If two migrations share a timestamp and a name prefix before the first `_`
(`20260505000000_s3_storage` and `20260505000000_s3_cache`), a truncated
`20260505000000_s3` cannot be attributed to either. It is not rewritten and is
reported as an unknown applied tag. Update the row by hand to the intended full
tag:

```sql
update __migrant_migrations set tag = '20260505000000_s3_storage'
where tag = '20260505000000_s3';
```

## A PostgreSQL migration errors with "cannot run inside a transaction block"

migrant wraps each migration in a transaction by default. Statements like
`CREATE INDEX CONCURRENTLY` and `ALTER TYPE ... ADD VALUE` cannot run there. Put
the directive at the top of that direction's SQL:

```sql
-- migrant:no-transaction
alter type mood add value 'excited';
```

See [Transactions](transactions.md).

## A MySQL migration was not rolled back on failure

MySQL commits DDL implicitly, so a failed DDL migration is not rolled back. Only
pure-DML migrations are atomic on MySQL. Write DDL migrations so a partial
application is safe to retry. See [Database backends](backends.md#mysql--mariadb).

## A second migrator seems to hang

Against PostgreSQL/MySQL, migrant takes an advisory lock for the run. A second
process blocks until the first releases it. This is expected: it prevents
concurrent runs from racing. See [Concurrency and locking](concurrency.md). If a
process truly died holding the lock, the database releases it when that session
ends.

Against SQLite, a run waits while any other connection has the database locked,
e.g. an open write transaction in your application. Use `--lock-timeout SECS` (or
`Migrator::lock_timeout`) to fail instead.

## `migrant self update` says it is unavailable

Self-update only works when the binary was built with the `update` feature.
Release binaries include it; `cargo install migrant --features postgres` (for
example) does not. Reinstall from a [release](https://github.com/jaemk/migrant/releases)
or add the `update` feature.

Release candidates through 1.0.0-rc.7 fail with `Archive extension 'tar' not
supported`. Replace such a binary by hand once.

## `migrant shell` cannot find the client

`shell` runs the database's own client: `sqlite3`, `psql`, or for mysql
`mysqlsh` when installed and the classic `mysql` client otherwise. Install a
matching client and make sure it is on your `PATH`.

## Wrong config is picked up

migrant searches upward from the current directory for `Migrant.toml`. Run
`migrant which-config` to see which file is active.
