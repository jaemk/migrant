# Concurrency and locking

When several processes run migrations against the same database at once (a common
case: multiple app instances applying migrations on boot), they must not race.
migrant serializes them with an advisory lock on a server database, and with the
write lock on [SQLite](#sqlite).

## What happens

For a run against PostgreSQL, MySQL, or MariaDB, migrant takes a session-level
advisory lock that it holds for the whole run:

- PostgreSQL: `pg_try_advisory_lock`.
- MySQL and MariaDB: `GET_LOCK`. In a [cluster](backends.md#clusters) it only locks one
  node.

The lock covers one migrations table in one database, so projects on the same
server don't wait for each other unless they share a table. Processes that share
a custom `migrations_table` must spell it the same way: `history` and
`public.history` are different locks.

A second migrator logs that it is waiting, tries again at least once a second until the
first finishes, and then proceeds. A limit such as `statement_timeout` applies to the
migrations, not to this wait. The lock is released when the run ends, and automatically
by the database if the connection (session) drops, so a crashed migrator cannot leave a
stuck lock. A [connection pooler](backends.md#connection-poolers) can keep the session open,
so connect directly.

After taking the lock, migrant re-reads the applied migrations. A run that waited
for a peer therefore observes the migrations that peer committed and does not
re-apply them.

## SQLite

SQLite has no advisory lock. Concurrent runs on one database file take turns per
migration instead: each migration's transaction starts with `begin immediate`,
which takes the write lock, and then checks whether another process has changed
the applied migrations. If so, the run re-reads them and continues from there,
so a migration another run applied is skipped.

A migration that opts out of its transaction (`-- migrant:no-transaction`, or a
function migration without `in_transaction()`) does not hold the write lock. Two
runs that reach it at the same moment can both run it.

## Several threads

A `Config` and its clones share one connection. Runs on several threads with them take
turns within the process, on every database. A migration or a progress callback can't
start another run with the same `Config`: that is an `Error::Config`.

## Interaction with `--force`

`migrant apply --force` continues past a failed migration. On a server database a
failed statement is recovered in place (a rollback) rather than by dropping the
connection, so the session, and the advisory lock it holds, survives the error. A
`--force` run keeps holding the lock as it continues, with no window for another
migrator to interleave.

The one case where the lock is unavoidably lost mid-run is a genuinely dead
connection: if the session ends, the database has already released the lock. A
synchronized run detects this and aborts with an error rather than continuing
unserialized on a new, unlocked session. Re-run migrations to continue.

## Library control

Runs are synchronized by default. The `Migrator::synchronized(bool)` builder
toggles it, for example when an outer mechanism already serializes migrations:

```rust,no_run
# use migrant_lib::Migrator;
# fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
Migrator::with_config(&config)
    .synchronized(false) // opt out of the advisory lock
    .apply()?;
# Ok(())
# }
```

The CLI has it as `--no-sync`, for `apply`, `redo`, and `repair`.

A run waits as long as another run holds the lock. `lock_timeout` bounds the
wait; once it passes the run fails with `Error::LockTimeout` before applying
anything:

```rust,no_run
# use migrant_lib::Migrator;
# fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
Migrator::with_config(&config)
    .lock_timeout(std::time::Duration::from_secs(30))
    .apply()?;
# Ok(())
# }
```

The CLI has it as `--lock-timeout SECS`.

On SQLite, `synchronized` has no effect. `lock_timeout` bounds each wait for
another connection's lock on the database, so a run can time out after applying
some migrations.

See [Using migrant_lib](library.md) for the rest of the `Migrator` API.
