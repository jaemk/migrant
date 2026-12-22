/*!
[![Build Status](https://github.com/jaemk/migrant/actions/workflows/ci.yml/badge.svg)](https://github.com/jaemk/migrant/actions)
[![crates.io:migrant_lib](https://img.shields.io/crates/v/migrant_lib.svg?label=migrant_lib)](https://crates.io/crates/migrant_lib)
[![docs](https://docs.rs/migrant_lib/badge.svg)](https://docs.rs/migrant_lib)

> Embeddable migration management
>
> Also see [`migrant`](https://github.com/jaemk/migrant) CLI

`migrant_lib` allows defining and embedding management of database migrations and
(connection) configuration in your compiled application.


**Available Features:**

| Feature       |    Backend                   |
|---------------|------------------------------|
| `postgres`  | Enable postgres connectivity, without TLS |
| `postgres-native-tls` | Enable `postgres` with TLS through the platform library (OpenSSL, Secure Transport, SChannel) |
| `postgres-rustls` | Enable `postgres` with TLS through rustls; takes precedence over `postgres-native-tls` |
| `sqlite`    | Enable sqlite connectivity   |
| `mysql`     | Enable mysql connectivity, without TLS |
| `mysql-native-tls` | Enable `mysql` with TLS through the platform library |
| `mysql-rustls` | Enable `mysql` with TLS through rustls; can't be combined with `mysql-native-tls` |
| `all`       | Enable `sqlite`, `postgres-native-tls`, and `mysql-native-tls` |
| `bundled-sqlite` | Enable `sqlite`, compiling and statically linking the sqlite C library |
| `vendored-openssl` | Statically link OpenSSL for `postgres-native-tls` and `mysql-native-tls` |
| `tokio` | `Migrator::apply_async`, `Config::setup_async`, and the other `*_async` methods |
| `embed` | `embed_migrations!`, which embeds a directory of CLI migrations |


*Notes:*

- No features are enabled by default
- The `sqlite` feature links the system sqlite library. Enable `bundled-sqlite` to
  build it into your application instead.
- Only one `rusqlite` version can link sqlite in a build, so if your application
  also uses `rusqlite` it must use the same major version as `migrant_lib`
  (re-exported as `migrant_lib::rusqlite`).
- The API has types of the driver crates, which are re-exported as `migrant_lib::rusqlite`,
  `postgres`, and `mysql`. An incompatible version of any of them is a `migrant_lib` major release.


## Usage

- Migrations can be defined as files, string literals, or functions.
- File migrations can be either read from files at runtime or embedded in your executable at compile time
  (using [`include_str!`](https://doc.rust-lang.org/std/macro.include_str.html)).
- Migration tags must all be unique and may only contain the characters `[a-z0-9-]`.
  When running in a `cli_compatible` mode (see `Config::use_cli_compatible_tags`), tags must also be
  prefixed with a timestamp, following: `[0-9]{14}_[a-z0-9_-]+`.
  See the [embedded_cli_compatible](https://github.com/jaemk/migrant/blob/main/migrant_lib/examples/embedded_cli_compatible.rs)
  example.
- Function migrations have the signature `fn(ConnConfig) -> Result<(), E>`, where `E` is any
  error convertible into a `BoxError` (`Box<dyn Error + Send + Sync>`): a concrete error type,
  `anyhow::Error`, or a `BoxError` itself. A closure works as long as it is `Send + Sync`;
  `FnMigration::up_closure` takes one without type annotations.
  See the [embedded_programmable](https://github.com/jaemk/migrant/blob/main/migrant_lib/examples/embedded_programmable.rs)
  example for a working sample of function migrations.
- When working with embedded and function migrations, the respective database feature must be
  enabled (`postgres` / `sqlite` / `mysql`).


```rust,no_run
# fn run() -> Result<(), Box<dyn std::error::Error>> {
let config = migrant_lib::Config::from_settings_file("path")?;
fn up(_: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    print!(" Up!");
    Ok(())
}

fn down(_: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    print!(" Down!");
    Ok(())
}

# #[cfg(any(feature="sqlite", feature="postgres", feature="mysql"))]
let config = config.use_migrations(&[
    migrant_lib::FileMigration::with_tag("create-users-table")
        .up("migrations/embedded/create_users_table/up.sql")
        .down("migrations/embedded/create_users_table/down.sql")
        .boxed(),
    migrant_lib::EmbeddedMigration::with_tag("create-places-table")
        .up(include_str!("../migrations/embedded/create_places_table/up.sql"))
        .down(include_str!("../migrations/embedded/create_places_table/down.sql"))
        .boxed(),
    migrant_lib::FnMigration::with_tag("custom")
        .up(up)
        .down(down)
        .boxed(),
])?;
# Ok(())
# }
# fn main() { run().unwrap(); }
```


## Repeatable migrations

A migration declared repeatable re-runs whenever its up-SQL checksum changes, instead of
applying exactly once. This suits idempotent data work (seeding, backfills, refreshing views)
rather than schema versioning, where a changed checksum is instead reported as drift.

Declare one with the `repeatable()` builder method, or with a `-- migrant:repeatable` directive
on a comment line in the up-SQL (the form the `migrant` CLI reads off disk):

```rust,no_run
# use migrant_lib::EmbeddedMigration;
EmbeddedMigration::with_tag("seed-roles")
    .repeatable()
    .up("insert into roles (name) values ('admin') on conflict do nothing;");
```

Run semantics:

- An `Up` run applies every pending versioned migration first, then re-runs the repeatable
  migrations whose checksum changed (or that have never run), in definition order.
- A repeatable migration runs at most once per run.
- It keeps a single bookkeeping row, updated in place, and is exempt from the checksum-drift,
  unknown-tag, and out-of-order checks.
- It is forward-only: a `Down` run never selects it and never removes its row, so `redo` never
  reverts one (its `Up` phase re-runs one only if the checksum changed, like any other run).
- Changing the SQL is the usual re-run trigger; `Migrator::rerun_repeatable(true)` re-runs them
  all regardless of checksum.
- Declaring one with no up-SQL to hash, or with a down direction, is an error.
- `fake(true)` records the new checksum without running the SQL, marking it up to date.

## In-memory sqlite databases

With the `sqlite` feature, the special database path `:memory:` selects an
in-memory sqlite database. The underlying connection is established once and
kept alive by the `Config` (and shared by all of its clones), so migrations
and application queries all see the same database. Function migrations can
access the live connection through `ConnConfig::with_sqlite_connection`, and
application code through `Config::with_sqlite_connection`.

```rust,no_run
# #[cfg(feature = "sqlite")]
# fn run() -> Result<(), Box<dyn std::error::Error>> {
let settings = migrant_lib::Settings::configure_sqlite()
    .memory()
    .build()?;
let config = migrant_lib::Config::with_settings(settings);
# Ok(())
# }
```


## CLI Compatibility

Migration management identical to the [`migrant`](https://github.com/jaemk/migrant) CLI tool can also be embedded.
This method only supports file-based migrations (so `FileMigration`s or `EmbeddedMigration`s using `include_str!`)
and those migration files names must be timestamped with the format `[0-9]{14}_[a-z0-9_-]+`,
Properly named files can be generated by `Config::create_migration` or the `migrant` CLI tool.
This is required because migration order is implied by file names which must follow
a specific format and contain a valid timestamp.

With the `embed` feature, `embed_migrations!` embeds a whole directory of CLI migrations,
read at compile time relative to your crate's `Cargo.toml`:

```rust,no_run
# #[cfg(all(feature = "embed", feature = "sqlite"))]
# fn run() -> Result<(), Box<dyn std::error::Error>> {
let settings = migrant_lib::Settings::configure_sqlite().memory().build()?;
let config = migrant_lib::Config::with_settings(settings)
    .use_cli_compatible_tags(true)
    .use_migrations(&migrant_lib::embed_migrations!("migrations/managed"))?;
migrant_lib::Migrator::with_config(&config).apply()?;
# Ok(())
# }
```

Adding a migration directory does not by itself rebuild your crate; a build script with
`println!("cargo:rerun-if-changed=migrations");` makes it.

See the [migrant_cli_compatible](https://github.com/jaemk/migrant/blob/main/migrant_lib/examples/migrant_cli_compatible.rs)
example for a working sample where migration files and a `Migrant.toml` config file are available at runtime.

See the [embedded_cli_compatible](https://github.com/jaemk/migrant/blob/main/migrant_lib/examples/embedded_cli_compatible.rs)
example for a working sample where the `migrant` CLI tool can be used during development, and database configuration
and migration file contents are embedded in the application.


## Development

See [CONTRIBUTING](https://github.com/jaemk/migrant/blob/main/migrant_lib/CONTRIBUTING.md)

----

*/
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

use std::fmt;

mod macros;

#[cfg(feature = "tokio")]
mod blocking;
pub mod config;
mod connection;
mod drivers;
pub mod errors;
mod migratable;
pub mod migration;
mod migrator;
mod ops;
mod stamp;
mod tags;
mod util;

pub use crate::config::{
    Config, MySqlSettingsBuilder, PostgresSettingsBuilder, Settings, SettingsFileInitializer,
    SqliteSettingsBuilder,
};
pub use crate::connection::ConnConfig;
pub use crate::errors::{Error, Result};
pub use crate::migratable::{BoxError, Migratable};
pub use crate::migration::{noop, EmbeddedMigration, FileMigration, FnMigration, MigrationFn};
pub use crate::migrator::{
    Direction, ForceMode, MigrationOutcome, Migrator, Progress, Report, ReportEntry,
};
pub use crate::ops::{
    discover_migrations, search_for_settings_file, AppliedMigration, MigrationStatus, NewMigration,
    Repair,
};

#[cfg(feature = "embed")]
pub use migrant_macros::embed_migrations;

/// Re-export of the `rusqlite` crate used by this library, so downstream
/// code interacting with [`Config::sqlite_connection`] can use matching types
#[cfg(feature = "sqlite")]
pub use rusqlite;

/// Re-export of the `postgres` crate used by this library, so downstream code
/// interacting with [`ConnConfig::with_postgres_client`] can use matching types
#[cfg(feature = "postgres")]
pub use postgres;

/// Re-export of the `mysql` crate used by this library, so downstream code
/// interacting with [`ConnConfig::with_mysql_conn`] can use matching types
#[cfg(feature = "mysql")]
pub use mysql;

/// Settings file name: `Migrant.toml`
pub(crate) const CONFIG_FILE: &str = "Migrant.toml";
/// Special sqlite database path selecting an in-memory database
pub(crate) const SQLITE_MEMORY_PATH: &str = ":memory:";

/// Database type being used
#[derive(Debug, Clone, Copy, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum DbKind {
    /// Sqlite database
    Sqlite,
    /// Postgres database
    Postgres,
    /// MySQL database
    MySql,
}

impl std::str::FromStr for DbKind {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "sqlite" => DbKind::Sqlite,
            "postgres" => DbKind::Postgres,
            "mysql" => DbKind::MySql,
            _ => {
                return Err(Error::InvalidDbKind(format!(
                    "Invalid Database Kind: {}",
                    s
                )))
            }
        })
    }
}

impl fmt::Display for DbKind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            DbKind::Postgres => write!(f, "postgres"),
            DbKind::Sqlite => write!(f, "sqlite"),
            DbKind::MySql => write!(f, "mysql"),
        }
    }
}
