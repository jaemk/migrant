# Using migrant_lib

`migrant_lib` embeds migration management in your own program. The CLI is a thin
wrapper around it, so anything the CLI does can be done from Rust. Enable a
backend feature (`sqlite`, `postgres`, `mysql`, or `all`). `postgres` has no TLS;
use `postgres-native-tls` or `postgres-rustls` to connect with `sslmode`
(see [Database backends](backends.md)):

```toml
[dependencies]
migrant_lib = { version = "1.0.0-rc.13", features = ["postgres-native-tls"] }
```

## The pieces

- `Settings` describes the database connection, built with a typed builder or
  loaded from a `Migrant.toml`.
- `Config` holds the settings, the set of migrations, and a live connection. It
  is cheap to clone; clones share the same connection.
- `Migrator` applies migrations against a `Config`.

## A minimal run

```rust
use migrant_lib::{Config, Migrator, Settings, EmbeddedMigration};

# fn run() -> Result<(), Box<dyn std::error::Error>> {
let settings = Settings::configure_sqlite()
    .database_path("/abs/path/to/db.db")
    .build()?;

let config = Config::with_settings(settings).use_migrations(&[
    EmbeddedMigration::with_tag("create-users")
        .up("create table users (id integer primary key, name text);")
        .down("drop table users;")
        .boxed(),
])?;

// Apply every pending migration. The migrator creates the
// `__migrant_migrations` table if it is missing and re-reads applied state
// from the database itself, so neither `setup` nor `reload` is needed first.
// `apply` returns a `Report` of the tags it applied; an empty report means
// nothing was pending.
let report = Migrator::with_config(&config).apply()?;
println!("applied {} migration(s)", report.len());
# Ok(())
# }
```

`Migrator::apply`, `migration_statuses`, and `pending_migrations` read applied
state from the database themselves. `Config::reload()` is only needed to pick up
changes to a settings file. `Config::setup()` is only needed to create the
migrations table, or check the connection, ahead of a run.

## Settings builders

- `Settings::configure_sqlite()`: `database_path(...)`, `memory()` for an
  in-memory database, `migration_location(...)`.
- `Settings::configure_postgres()`: `database_name/user/password/host/port`,
  `ssl_cert_file(...)`, `database_params(...)`. Only the name and user are
  required.
- `Settings::configure_mysql()`: the same methods.

Every builder also takes `database_url(...)`, with any other connection
setter overriding the URL's value. `Settings::from_url(url)` builds settings
from a URL alone, picking the database from the scheme:

```rust,no_run
# use migrant_lib::Settings;
# fn run() -> Result<(), Box<dyn std::error::Error>> {
let settings = Settings::from_url(&std::env::var("DATABASE_URL")?)?;
# let _ = settings;
# Ok(())
# }
```

See [Configuration](configuration.md#database_url) for the URL forms.

Every builder takes `migrations_table(name)` to record applied migrations in a
table other than `__migrant_migrations` (`schema.table` on postgres). An invalid
name is an `Error::Config` from `build()`.

Or load from a file: `Config::from_settings_file("Migrant.toml")`.

`Config::settings()` returns the settings, which have accessors for the host,
port, database name, parameters, and so on. Their `Debug` output leaves out the password;
`Config::connect_string()` includes it.

Relative paths (`migration_location`, a sqlite `database_path`) resolve against
the settings file's directory when there is one, and against the current
directory with `Config::with_settings` (no file on disk).

## Inspecting status

`config.migration_statuses()` returns every managed migration with an `applied`
flag, followed by any applied migration the config does not manage (`missing()`).
`config.pending_migrations()` returns just the tags that would run, in order.
`config.applied_migrations()` returns what the database records, in the order it
was applied. `config.check()` fails with the error an `Up` run's consistency
checks would return: an applied migration that is missing, out of order, or
changed. All of them query the database on each call, so they reflect a
`Migrator` run on the same config without a `reload()`.

```rust,no_run
# fn run(config: &migrant_lib::Config) -> Result<(), Box<dyn std::error::Error>> {
// Refuse to start against a database this build doesn't match.
config.check()?;
let pending = config.pending_migrations()?;
if !pending.is_empty() {
    return Err(format!("pending migrations: {}", pending.join(", ")).into());
}
# Ok(())
# }
```

`config.repairs()` returns the changes to the migrations table that would accept
each changed migration and forget each missing one, and
`Migrator::with_config(&config).repair(&repairs)` makes them, as `migrant repair`
does.

## The Migrator

```rust,no_run
# use migrant_lib::Migrator;
# fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
Migrator::with_config(&config)
    .direction(migrant_lib::Direction::Up) // or Down
    .step(2)            // at most 2; or .all()
    .force(migrant_lib::ForceMode::Off)    // or AcceptFailures / SkipFailures
    .fake(false)        // record without running SQL
    .synchronized(true) // advisory lock for server databases (default)
    .apply()?;
# Ok(())
# }
```

By default an `Up` run applies every pending migration and a `Down` run reverts
only the most recently applied one, the same as `migrant apply`.
`.target("create-users")` stops an `Up` run after that migration, or a `Down`
run when it is the latest applied one. `.only(["add-email"])` runs just the named
migrations, also out of order. `.plan()` in place of `.apply()` returns
the `Report` the run would produce without running or recording anything.
`.plan_after(&report)` does so as if the run of an earlier plan had been made, e.g.
to show what a `Down` run and the `Up` run after it would do.

A run fails with `Error::EmptyUp` or `Error::EmptyDown` at a migration that has
nothing to run in its direction (no SQL or function, or blank SQL).
`.allow_empty_up(true)` and `.allow_empty_down(true)` only add or remove its
record instead.

`ForceMode` controls failed-migration handling: `Off` (default) aborts the run,
`AcceptFailures` continues and records the failed migration as applied,
`SkipFailures` continues without recording it so the next run retries it. That
applies later migrations ahead of it, so it requires `.allow_out_of_order(true)`.

The returned `Report` has the changed tags (`tags()`), the skipped failures
(`skipped_tags()`), the run's wall time (`duration()`), and an entry per
attempted migration:

```rust,no_run
# fn show(report: &migrant_lib::Report) {
for entry in report.entries() {
    println!("{} {:?} in {:?}", entry.tag(), entry.outcome(), entry.duration());
    if let Some(error) = entry.error() {
        println!("  continued past: {error}");
    }
}
# }
```

For progress while a run is going, `on_progress` is called as each migration
starts and finishes (see the `Migrator::on_progress` docs). The library prints
nothing itself. Every run also logs each migration through the `log` crate.

## Async applications

Every `Config` and `Migrator` method that touches the database blocks. The
postgres driver runs its own tokio runtime, so calling one from a tokio runtime
thread panics with "Cannot start a runtime from within a runtime". The `tokio`
feature adds methods that run on tokio's blocking thread pool:

```rust,no_run
# use migrant_lib::Migrator;
# async fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
config.check_async().await?;
let report = Migrator::with_config(&config).apply_async().await?;
# let _ = report;
# Ok(())
# }
```

- `Migrator`: `apply_async`, `plan_async`, `plan_after_async`, `repair_async`
- `Config`: `setup_async`, `reload_async`, `check_async`, `repairs_async`,
  `migration_statuses_async`, `applied_migrations_async`,
  `pending_migrations_async`

The async methods close a server database connection before returning. The
postgres client also blocks when it is dropped, so a `Config` holding a live
postgres connection must not be dropped on a runtime thread. For anything else,
wrap the call, and the last use of the `Config`, in
`tokio::task::spawn_blocking`. A `Config` is cheap to clone into the closure.

## Querying with the same connection

`Config::with_sqlite_connection`, `with_postgres_client`, and `with_mysql_conn`
run a closure with the connection migrations are applied on, e.g. to check data
after a run without connecting again:

```rust,no_run
# fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
let users: i64 = config.with_postgres_client(|client| {
    Ok(client.query_one("select count(*) from users", &[])?.get(0))
})?;
# let _ = users;
# Ok(())
# }
```

The closure can return any error. The method returns the driver's own as
`Error::Driver` and one of yours as `Error::Callback`, and `Error::Config` for a
different database. The `Config` can't be used to reach the database inside the closure. When the
closure fails, a transaction it left open on postgres or mysql is rolled back.

## Connecting yourself

`Config::connect_sqlite_with`, `connect_postgres_with`, and `connect_mysql_with`
take a function that makes the connection, for what the settings can't describe,
e.g. another TLS setup, a role, or a schema for each test:

```rust,no_run
# fn run(settings: migrant_lib::Settings, url: String) -> migrant_lib::Result<()> {
use migrant_lib::postgres::{Client, NoTls};

let config = migrant_lib::Config::with_settings(settings).connect_postgres_with(move || {
    let mut client = Client::connect(&url, NoTls)?;
    client.batch_execute("create schema if not exists test_1; set search_path to test_1")?;
    Ok(client)
})?;
# let _ = config;
# Ok(())
# }
```

It is called whenever the `Config` has to connect: on first use, after the
connection was lost, and after an async method closed it. The settings still say
which kind of database it is, where the migrations are, and which table records
them. A function migration that connects with its `ConnConfig`'s connect string uses
the settings too, not the function.

To run on a connection that you have, return it once, and take it back after:

```rust,no_run
# fn run(
#     settings: migrant_lib::Settings,
#     client: migrant_lib::postgres::Client,
# ) -> migrant_lib::Result<()> {
let mut client = Some(client);
let config = migrant_lib::Config::with_settings(settings)
    .connect_postgres_with(move || client.take().ok_or("the connection was lost".into()))?;
migrant_lib::Migrator::with_config(&config).apply()?;
let client = config.take_postgres_client()?;
# let _ = client;
# Ok(())
# }
```

`take_mysql_conn` does the same for MySQL. On SQLite, `Config::sqlite_connection`
shares the connection. One with a transaction open is `Error::Config`, as is a
MySQL one without a default database. On MySQL `autocommit` is turned on, and
stays on. An async method closes the connection, so there is none to take back
after one.

## Serialization

`Report`, `ReportEntry`, `MigrationStatus`, `AppliedMigration`, `Repair`, `Direction`,
`MigrationOutcome`, and `DbKind` implement `serde::Serialize`. Durations are in
milliseconds and times in unix seconds. A `MigrationStatus` has the fields of a
row of `migrant status --format json`.

## Errors

Every fallible call returns `migrant_lib::Error`, a `#[non_exhaustive]` enum with
`is_*` predicates. A migration that fails aborts the run with
`Error::MigrationFailed { tag, direction, source }`, where `source` is the
migration's own error. The message has the database's own, with the detail, hint,
and line number that postgres reports. `driver_error()` reaches the database driver's error
through it, e.g:

```rust
# fn check(err: &migrant_lib::Error) {
if let Some(e) = err
    .driver_error()
    .and_then(|e| e.downcast_ref::<migrant_lib::rusqlite::Error>())
{
    eprintln!("sqlite error code: {:?}", e.sqlite_error_code());
}
# }
```

`Error`, `Config`, `Migrator`, and `Report` are `Send + Sync`, so a `Config` can
be moved to or shared with another thread. A `Config` is also `UnwindSafe`: one
used inside `std::panic::catch_unwind` still works after a migration panics.

`synchronized` controls the advisory lock, and `lock_timeout(duration)` fails a
run with `Error::LockTimeout` instead of waiting longer for it; see
[Concurrency and locking](concurrency.md). Transaction wrapping is per migration;
see [Migration types](migration-types.md) and [Transactions](transactions.md).

## In-memory SQLite

The path `:memory:` (via `Settings::configure_sqlite().memory()`) selects an
in-memory database. Its entire state lives in one connection, which the `Config`
keeps alive and shares with its clones, so migrations and later queries see the
same database. Application code reaches it with `Config::with_sqlite_connection`,
and a function migration with `ConnConfig::with_sqlite_connection`.

See the [examples](https://github.com/jaemk/migrant/tree/main/migrant_lib/examples)
for complete programs.

## Compatibility

`migrant_lib` follows semantic versioning:

- An incompatible version of `rusqlite`, `postgres`, or `mysql` is a major release, since the API has
  their types.
- A higher minimum Rust version (now 1.89) is a minor release.
- The text of error messages and logs can change in any release. Match on `Error`, or use its `is_*`
  predicates.
