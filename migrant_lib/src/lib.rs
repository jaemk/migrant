/*!
[![Build Status](https://github.com/jaemk/migrant/actions/workflows/ci.yml/badge.svg)](https://github.com/jaemk/migrant/actions)
[![crates.io:migrant_lib](https://img.shields.io/crates/v/migrant_lib.svg?label=migrant_lib)](https://crates.io/crates/migrant_lib)
[![docs](https://docs.rs/migrant_lib/badge.svg)](https://docs.rs/migrant_lib)

Database migrations for SQLite, PostgreSQL, MySQL, and MariaDB, embedded in a Rust application.

The [`migrant`](https://github.com/jaemk/migrant) command line tool is built on this crate, and both
can work with the same migrations and database.

[Guide](https://jaemk.github.io/migrant/guide/library.html) |
[Examples](https://github.com/jaemk/migrant/tree/main/migrant_lib/examples) |
[Upgrading from 0.x](https://jaemk.github.io/migrant/guide/upgrading.html) |
[Changelog](https://github.com/jaemk/migrant/blob/main/migrant_lib/CHANGELOG.md)


## Usage

Enable a database (see [Features](#features)):

```toml
[dependencies]
migrant_lib = { version = "1.0.0-rc.14", features = ["bundled-sqlite"] }
```

Define the migrations, and apply the pending ones when the application starts:

```rust,no_run
# #[cfg(feature = "sqlite")]
# fn run() -> Result<(), Box<dyn std::error::Error>> {
use migrant_lib::{Config, EmbeddedMigration, FnMigration, Migrator, Settings};

// or `postgres://user:password@localhost/app`, `mysql://...`
let settings = Settings::from_url("sqlite:app.db")?;

let config = Config::with_settings(settings).use_migrations(&[
    EmbeddedMigration::with_tag("create-users")
        .up("create table users (id integer primary key, name text not null);")
        .down("drop table users;")
        .boxed(),
    FnMigration::with_tag("add-admin")
        .up_closure(|conn| {
            conn.execute("insert into users (name) values ('admin');")?;
            Ok(())
        })
        .down_closure(|conn| {
            conn.execute("delete from users where name = 'admin';")?;
            Ok(())
        })
        .in_transaction()
        .boxed(),
])?;

let report = Migrator::with_config(&config).apply()?;
println!("applied {:?}", report.tags());
# Ok(())
# }
```

Migrations run in the order they are defined, each in a transaction together with its record in the
`__migrant_migrations` table. Runs that start at the same time take turns. A run fails before it
changes anything when an applied migration has changed, is missing, or is out of order.

A migration is one of:

- `EmbeddedMigration`: SQL in a string, e.g. from [`include_str!`](https://doc.rust-lang.org/std/macro.include_str.html)
- `FileMigration`: SQL files that are read when it runs
- `FnMigration`: a function or closure that takes a `ConnConfig` and returns any error convertible into
  `BoxError` (`Box<dyn Error + Send + Sync>`)
- a type of your own that implements `Migratable`

Tags must be unique and may only contain `[a-z0-9-]`, or start with a timestamp as the tags of the CLI
do: `[0-9]{14}_[a-z0-9_-]+`.


### With the migrations of the CLI

`embed_migrations!` (`embed` feature) embeds the directory that the `migrant` CLI works on, read at
compile time relative to your crate's `Cargo.toml`:

```rust,no_run
# #[cfg(all(feature = "embed", feature = "sqlite"))]
# fn run() -> Result<(), Box<dyn std::error::Error>> {
# let settings = migrant_lib::Settings::configure_sqlite().memory().build()?;
let config = migrant_lib::Config::with_settings(settings)
    .use_migrations(migrant_lib::embed_migrations!("migrations/managed"))?;
migrant_lib::Migrator::with_config(&config).apply()?;
# Ok(())
# }
```

Adding a migration directory does not by itself rebuild your crate; a build script with
`println!("cargo:rerun-if-changed=migrations");` makes it.

To read the settings and migrations at run time as the CLI does, use
`Config::from_settings_file("Migrant.toml")` without `use_migrations`.


### In async code

Everything that reaches the database blocks, and the postgres driver panics on a thread of a tokio
runtime. Use the `*_async` methods of the `tokio` feature there, e.g.
`Migrator::with_config(&config).apply_async().await?`.


## Features

None is enabled by default.

| Feature       |                              |
|---------------|------------------------------|
| `sqlite`    | SQLite, linking the system's library |
| `bundled-sqlite` | SQLite, compiled in |
| `postgres`  | PostgreSQL, without TLS |
| `postgres-native-tls` | PostgreSQL, with TLS through the platform's library (OpenSSL, Secure Transport, SChannel) |
| `postgres-rustls` | PostgreSQL, with TLS through rustls; takes precedence over `postgres-native-tls` |
| `mysql`     | MySQL and MariaDB, without TLS |
| `mysql-native-tls` | MySQL and MariaDB, with TLS through the platform's library |
| `mysql-rustls` | MySQL and MariaDB, with TLS through rustls; can't be combined with `mysql-native-tls` |
| `all`       | `sqlite`, `postgres-native-tls`, and `mysql-native-tls` |
| `vendored-openssl` | Build OpenSSL and link it statically, for the `native-tls` features |
| `tokio` | `Migrator::apply_async`, `Config::setup_async`, and the other `*_async` methods |
| `embed` | `embed_migrations!` |

The driver crates are part of the API, and re-exported as `migrant_lib::rusqlite`, `postgres`, and
`mysql`. An incompatible version of any of them is a `migrant_lib` major release. Only one `rusqlite`
version can link SQLite in a build, so an application that uses it too needs the same major version.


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
        Ok(match s.to_ascii_lowercase().as_str() {
            "sqlite" => DbKind::Sqlite,
            "postgres" => DbKind::Postgres,
            "mysql" => DbKind::MySql,
            _ => {
                return Err(Error::InvalidDbKind(format!(
                    "`{}`: expected sqlite, postgres, or mysql",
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
