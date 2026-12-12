# Using migrant_lib

`migrant_lib` embeds migration management in your own program. The CLI is a thin
wrapper around it, so anything the CLI does can be done from Rust. Enable a
backend feature (`sqlite`, `postgres`, `mysql`, or `all`):

```toml
[dependencies]
migrant_lib = { version = "1.0.0-rc.4", features = ["postgres"] }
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

let mut config = Config::with_settings(settings);
config.setup()?; // create the __migrant_migrations table

config.use_migrations(&[
    EmbeddedMigration::with_tag("create-users")
        .up("create table users (id integer primary key, name text);")
        .down("drop table users;")
        .boxed(),
])?;

// Apply every pending migration. The migrator re-reads applied state from the
// database itself, so no manual reload is needed before applying. `apply`
// returns a `Report` of the tags it applied; an empty report means nothing was
// pending.
let report = Migrator::with_config(&config).apply()?;
println!("applied {} migration(s)", report.len());
# Ok(())
# }
```

`Config::reload()` re-reads the applied set from the database and returns a
fresh `Config`. It is only needed when *your* code inspects applied state (for
example via `migration_statuses`) after applying; `Migrator::apply` refreshes
its own view.

## Settings builders

- `Settings::configure_sqlite()`: `database_path(...)`, `memory()` for an
  in-memory database, `migration_location(...)`.
- `Settings::configure_postgres()`: `database_name/user/password/host/port`,
  `ssl_cert_file(...)`, `database_params(...)`.
- `Settings::configure_mysql()`: the same name/user/password/host/port and
  `database_params`.

Or load from a file: `Config::from_settings_file("Migrant.toml")`.

Relative paths resolve against the settings file's directory when there is one.
With `Config::with_settings` (no file on disk) there is nothing to resolve
against: a relative `migration_location` falls back to the current directory,
and a relative sqlite `database_path` is an error, so give an absolute path (or
`:memory:`).

## Inspecting status

`migration_statuses(&config)` returns every managed migration with an `applied`
flag; `pending_migrations(&config)` returns just the un-applied tags, in the
order they would run. Both read the config's current applied set, so `reload()`
first if you need it fresh.

## The Migrator

```rust
Migrator::with_config(&config)
    .direction(migrant_lib::Direction::Up) // or Down
    .step(2)            // at most 2; or .all(true) / .all(false)
    .force(migrant_lib::ForceMode::Off)    // or AcceptFailures / SkipFailures
    .fake(false)        // record without running SQL
    .synchronized(true) // advisory lock for server databases (default)
    .show_output(true)  // print each migration (default false)
    .apply()?;
```

By default an `Up` run applies every pending migration and a `Down` run reverts
only the most recently applied one, the same as `migrant apply`.

`ForceMode` controls failed-migration handling: `Off` (default) aborts the run,
`AcceptFailures` continues and records the failed migration as applied,
`SkipFailures` continues without recording it so the next run retries it.

## Errors

Every fallible call returns `migrant_lib::Error`, a `#[non_exhaustive]` enum with
`is_*` predicates. A migration that fails aborts the run with
`Error::MigrationFailed { tag, direction, source }`, where `source` is the
migration's own error. `driver_error()` reaches the database driver's error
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
be moved to or shared with another thread.

`synchronized` controls the advisory lock; see
[Concurrency and locking](concurrency.md). Transaction wrapping is per migration;
see [Migration types](migration-types.md) and [Transactions](transactions.md).

## In-memory SQLite

The path `:memory:` (via `Settings::configure_sqlite().memory()`) selects an
in-memory database. Its entire state lives in one connection, which the `Config`
keeps alive and shares with its clones, so migrations and later queries see the
same database. A function migration reaches it with
`ConnConfig::sqlite_connection()`.

See the [examples](https://github.com/jaemk/migrant/tree/main/migrant_lib/examples)
for complete programs.
