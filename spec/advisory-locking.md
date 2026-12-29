# Advisory Locking

Migration runs serialize across processes using a database advisory lock.

## LOCK-1

`Migrator::synchronized(bool)` (default `true`) makes a run take a database
advisory lock for its whole duration, so concurrent migrators -- for example
several application instances booting at once -- apply migrations one at a time
instead of racing.

## LOCK-2

For server databases the lock is session-level and held on the run's live
connection: Postgres `pg_try_advisory_lock`, MySQL and MariaDB `GET_LOCK` with a zero
timeout. A run that finds it taken logs at `info` that it is waiting, and tries again, at
least once a second, until it takes the lock. No statement waits on the server, where a
limit such as Postgres' `statement_timeout` and `lock_timeout`, MySQL's
`max_execution_time`, or MariaDB's `max_statement_time` would cancel it. The lock is
released when the run finishes, and automatically by the database if the connection
(session) drops mid-run, so a crashed migrator cannot leave a stuck lock.

## LOCK-3

The lock is acquired before applied migrations are re-read, so a run that waited
for a peer observes the peer's committed migrations under the lock and does not
re-apply them.

## LOCK-4

Sqlite has no advisory lock, so `synchronized` is a no-op there and no lock covers a whole
run. Concurrent runs on one database file serialize per migration instead. A migration's
transaction is a `begin immediate`, which holds the database's write lock from the start.
Under it the run compares the migrations table with the applied state it selected the
migration from. If another process changed it, the run rolls back, re-reads the applied
state (and re-checks a `target`), and selects again, so a migration another run applied is
skipped. The run waits while another connection has the database locked.

A migration that runs outside a transaction, or is only recorded (`fake`), gets the same
check without holding the lock, so a run that starts it at the same moment is not held off. One that
is only recorded, or that failed and is recorded with `ForceMode::AcceptFailures`, takes the write
lock to do so, and keeps the record that another run made in the meantime.

## LOCK-5

A mid-run error recovers the run's connection in place (a rollback) rather than
dropping it, so the session -- and the advisory lock it holds -- is not released
mid-run. A `force`d run therefore keeps holding the lock as it continues past a
failed migration, with no window for another migrator to interleave. Only a
genuinely dead connection (its rollback also fails) is dropped.

## LOCK-6

A synchronized run never continues after its locked session is gone. If the
connection had to be dropped and re-established mid-run (LOCK-5's dead-connection
case), the run aborts with an error before applying or recording anything on the
new, unlocked session. A run that ends because its connection is gone doesn't connect again to
roll back or to release the lock. The applied-state re-read at the start of a run does not
re-read the settings file or swap the connection (see MIGRATOR-1), so the run
cannot silently migrate over a different connection than the one it locked.

## LOCK-7

The `migrant` CLI exposes a `--no-sync` flag on the `apply`, `redo`, and `repair`
subcommands that disables the cross-process advisory lock by calling
`Migrator::synchronized(false)`, for use when migrations are already
serialized by an external mechanism. On `redo` it applies to both the `down`
and `up` runs.

## LOCK-8

`Migrator::lock_timeout(Duration)` bounds the wait for the advisory lock. Once the
timeout passes without taking it, the run fails with `Error::LockTimeout { timeout }` before reading
applied state or applying anything. Without it the run waits as LOCK-2 describes. On a server
database it has no effect with `synchronized(false)`. On sqlite it bounds each wait for a
locked database (LOCK-4), so the run can time out after applying some migrations. The CLI's `--lock-timeout SECS` on `apply`,
`redo`, and `repair` sets it and conflicts with `--no-sync`.

## LOCK-9

The lock guards one migrations table in one database, so projects that share a server but not
a table migrate independently. Postgres scopes advisory locks to the database and the key
identifies the table: the default table keeps the fixed key 30796665483397364, another
`migrations_table` hashes its name as configured (`history` and `public.history` are
different locks). `GET_LOCK` names cover the whole server, so the name hashes the connected
database and the table: `__migrant_migrations:` and 32 hex digits.

## LOCK-10

A database lock belongs to the session, so it doesn't keep apart runs that share one. Runs,
`Migrator::repair`, and `Config::setup` on one `Config` and its clones take turns within the process
instead, on every database. `lock_timeout` bounds that wait too. Starting one inside another on the
same thread, from a migration or a progress callback, is `Error::Config`. An async method doesn't close
the connection at its end (MIGRATOR-9) while a run on another clone uses it. Coverage:
`runs_on_clones_of_a_config_take_turns` and `a_run_inside_a_run_is_an_error` in
`migrant_lib/tests/sqlite.rs`, and `postgres_applies_from_a_runtime_thread` in `async_apply.rs`.

## LOCK-11

The session that takes the Postgres lock is remembered by its process id, and each transaction that
begins while it is held must be on that session. Through a pooler that assigns a server connection per
transaction it may not be, and the run is `Error::Config` before the migration's SQL runs. A migration
without a transaction is not checked. The lock is only released by the session that has it. Through
such a pooler the release is tried for up to a second, and if it doesn't reach the session, a warning
names the process id. With `synchronized(false)` nothing is checked. The CLI's hint names `--no-sync`.
Coverage: `transactions_need_the_session_of_the_lock` in `pg.rs`.

## LOCK-12

A mysql cluster can prohibit `GET_LOCK`, as Percona XtraDB Cluster does with its default
`pxc_strict_mode`. A synchronized run fails there with the server's error, and the CLI's hint names
`--no-sync`. Creating or upgrading the migrations table (BACKEND-7) goes on without its lock, so
`Config::setup` and a run with `synchronized(false)` work. Coverage: `a_cluster_can_prohibit_locks` in
`mysql.rs`, and `database_errors_have_hints`.

Coverage: LOCK-4: `concurrent_runs_on_one_file_apply_each_migration_once`,
`a_down_run_stops_at_its_target_when_another_run_reverts_past_it`,
`a_migration_holds_the_write_lock_from_its_start`, `an_accepted_failure_keeps_the_record_of_another_run`,
and `a_fake_run_keeps_the_record_of_another_run` in `migrant_lib/tests/sqlite.rs`. LOCK-9: `lock_key_identifies_the_table` and `lock_is_per_table` in `pg.rs`,
`lock_name_identifies_the_database_and_table` and `lock_is_per_database_and_table` in
`mysql.rs`. The mysql tests run against MySQL and MariaDB. LOCK-2:
`assert_wait_outlasts_a_statement_limit` and `assert_lock_ends_with_the_run` in
`migrant_lib/tests/server_dbs.rs`. LOCK-6: `assert_lost_connection_ends_the_run` and `assert_lost_connection_is_not_made_again` there. LOCK-8: the lock-timeout phases of `migrant_lib/tests/server_dbs.rs` (a lock held
by another session times out, a free one is taken), `lock_timeout_bounds_the_wait_for_a_locked_database`
in `migrant_lib/tests/sqlite.rs`, and `apply_lock_timeout_parses_and_conflicts_with_no_sync` in
`tests/migrant.rs`. The flags of `apply` and `redo` against a held lock: `lock_flags_apply_to_each_run`
in `tests/server_dbs.rs`. Others: `migrant_lib/src/drivers/pg.rs`, `mysql.rs` (`advisory_lock`, gated on
the test connection strings and run via `test.sh`); both drivers' `advisory_lock`
tests cover exclusivity and lock survival across an in-transaction error;
end-to-end apply/unapply, the `force`-past-failure phase, and the
`synchronized(false)` skip phase in `migrant_lib/tests/server_dbs.rs`.
