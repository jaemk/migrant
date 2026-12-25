# Upgrading to 1.0

Changes needed when moving from 0.x to 1.0. For a project on a release candidate,
see [From a release candidate](#from-a-release-candidate). The
[CLI changelog](https://github.com/jaemk/migrant/blob/main/CHANGELOG.md) and
[migrant_lib changelog](https://github.com/jaemk/migrant/blob/main/migrant_lib/CHANGELOG.md)
list every change.

## The migrations table

The `__migrant_migrations` table gained columns (`id`, `checksum`, `applied_at`,
`is_repeatable`). The first `apply` (or library run) upgrades it in place. To
upgrade it separately, run:

```sh
migrant setup
```

or `Config::setup()` from the library. Either also rewrites tags that 0.x
recorded truncated at the first `_`. `status`, `list`, and
other reads fail on an un-upgraded table. Existing rows get a null checksum, so
they are not drift-checked.

A new database needs no setup: an `apply` (or a library `Up` run) creates the
missing table.

## MySQL migrations with several statements

Versions before 1.0.0-rc.9, including `migrant_lib` 0.34, only noticed an error in the
first statement of a MySQL migration. When a later one failed, the migration was
recorded as applied, and the statements after the failed one had not run. Compare the
schema of each database with the migrations that it has applied. What is missing can be
added with a new migration.

## CLI

- `self update` in a 0.x binary can't update to 1.0, and fails on the version `cli-v1.0.0`.
  [Download](install.md#binary-releases) the new binary once.
- `apply` applies every pending migration. `--step N` limits a run, and
  `--all` runs every remaining one in either direction. `apply --down` still
  reverts one migration by default; `apply --down --all` reverts everything.
- A run now errors on an applied tag that is not in the migration set, an
  out-of-order pending migration, or an applied migration whose SQL changed
  since it ran. Opt out per run with `--allow-unknown-tags`,
  `--allow-out-of-order`, or `--allow-checksum-mismatch`.
- A migration whose SQL has its own `commit` or `rollback` fails on SQLite and
  PostgreSQL. Remove it, or add a `-- migrant:no-transaction` comment line. This
  applies to pending migrations only.
- A run on PostgreSQL or MySQL takes an [advisory lock](concurrency.md). It fails through a
  PostgreSQL pooler that assigns a connection per transaction, so give migrant the
  [direct URL](backends.md#connection-poolers).
- CockroachDB is [not supported](backends.md#postgresql). 0.x didn't check for it.
- Migrations must be directly in the migrations directory. A nested one (e.g.
  `migrations/archive/<timestamp>_<tag>/`) was found before and is now an error.
  Move it up a level, or out of the migrations directory if it was never applied.
- `down.sql` is optional. Reverting a migration whose `down.sql` is missing or
  blank fails unless `--allow-empty-down` is passed, which removes only its
  bookkeeping row. A `down.sql` holding a comment needs no flag.
- Applying a migration whose `up.sql` is blank fails unless `--allow-empty-up` is
  passed. If one was already applied somewhere, pass the flag when creating a new
  database rather than editing the file, which is then a checksum mismatch.
- `--force` takes a mode: `accept-failures` (bare `--force`) or
  `skip-failures`, which also needs `--allow-out-of-order`. A run that continued
  past a failure exits with status 4.
- An up-to-date database is no longer an error.
- `self bash-completions` is now `self completions bash`, which also has other shells.
- An unknown key in `Migrant.toml`, or one for a different database, is an error.
- Commands other than `init` error when no `Migrant.toml` is found, instead of
  starting interactive setup.
- The Docker image's entrypoint is `migrant`: `docker run jaemk/migrant apply`, not
  `docker run jaemk/migrant migrant apply`. It runs as user 10001 in `/project`.

## Library

### Cargo

```toml
[dependencies]
migrant_lib = { version = "1.0.0-rc.13", features = ["sqlite"] }
```

- Features are `sqlite`, `postgres`, `mysql`, and `all` (the `d-*` names are
  removed). `bundled-sqlite` compiles in SQLite.
- `mysql` has no TLS. `mysql-native-tls` (included in `all`) and `mysql-rustls`
  add it.
- `postgres` has no TLS. Use `postgres-native-tls` (the 0.x behavior, included
  in `all`) or `postgres-rustls` to connect with an `sslmode`.
- With a TLS feature, a connection without an `sslmode` (postgres) or `ssl-mode`
  (mysql) uses TLS when the server offers it, without verifying the certificate.
  Set `disable` or `DISABLED` to turn it off.
- Postgres `sslmode` follows libpq: `require` no longer verifies the
  certificate unless `ssl_cert_file` is set, so use `verify-full` for full
  verification. `ssl_cert_file` replaces the system roots instead of adding to
  them. See [Database backends](backends.md).
- `rusqlite` is 0.44 and re-exported as `migrant_lib::rusqlite`. A crate that
  also depends on `rusqlite` must use 0.44, since only one version can link
  SQLite in a build.
- Minimum supported Rust version is 1.89.

### Config

`Config::use_migrations` and `Config::use_cli_compatible_tags` take and return
`self`:

```rust,ignore
// before
let mut config = Config::with_settings(settings);
config.use_migrations(&[...])?;

// after
let config = Config::with_settings(settings).use_migrations(&[...])?;
```

`Config::with_settings` takes `Settings` by value. Settings builder setters take
and return `self`, and `database_path`/`migration_location` no longer return a
`Result` (validation happens in `build()`). `empty()` is removed from the
builders; use `Settings::configure_sqlite()`, `configure_postgres()`, or
`configure_mysql()`.

A settings file with an unknown key is an `Error::Config`.

### Migrator

- An `Up` run applies every pending migration by default (it applied one
  before). Use `.step(1)` for the old behavior. A `Down` run reverts one.
- `all()` takes no argument: `.all(true)` is `.all()`, and `.all(false)` is
  `.step(1)`.
- `show_output` is removed, and a run prints nothing. Use `on_progress` to print
  each migration.
- `apply` returns a `Report` of the tags it ran. An empty report means nothing
  was pending; `Error::MigrationComplete` and `swallow_completion` are removed.
- `force` takes a `ForceMode`.
- The strict checks above apply: `allow_unknown_tags`, `allow_out_of_order`,
  and `allow_checksum_mismatch` opt out.
- No `Config::reload()` is needed before `apply`, `migration_statuses`, or
  `pending_migrations`. They read applied state from the database.
- `migration_statuses` also returns applied migrations that are not in the
  migration set. Skip those with `missing()` set to get only the managed ones.

### Function migrations

Migration functions return any error convertible into `BoxError`
(`Box<dyn Error + Send + Sync>`). A function returning `Box<dyn Error>` no
longer compiles:

```rust,ignore
// before
fn seed(conn: ConnConfig) -> Result<(), Box<dyn std::error::Error>> { ... }

// after
fn seed(conn: ConnConfig) -> Result<(), migrant_lib::BoxError> { ... }
```

`anyhow::Result<()>` and concrete error types also work.

Applying a migration with no `up` is `Error::EmptyUp`, and reverting one with no
`down` is `Error::EmptyDown`. Pass `migrant_lib::noop` if there is nothing to do,
or set `Migrator::allow_empty_up(true)` or `allow_empty_down(true)`.

`FnMigration` is no longer generic, so an up-only migration needs no type
annotation. It runs outside a transaction unless built with
`in_transaction()`.

### Custom `Migratable`

A custom `Migratable` must be `Send + Sync`. `apply_up`/`apply_down` take a
`ConnConfig` and return `Result<(), BoxError>`, and `tag()` returns `&str`:

```rust,ignore
// before
fn apply_up(&self, kind: DbKind, config: &Config) -> Result<(), Box<dyn Error>> { ... }
fn tag(&self) -> String { ... }

// after
fn apply_up(&self, conn: ConnConfig) -> Result<(), BoxError> {
    conn.execute("...")?;
    Ok(())
}
fn tag(&self) -> &str { ... }
```

An implementation with an `apply_down` must also return `true` from
`defines_down()`, or reverting it is `Error::EmptyDown`.

`ConnConfig::execute` runs SQL on the migrator's connection, inside the
migration's transaction. `with_sqlite_connection`, `with_postgres_client`, and
`with_mysql_conn` lend the driver connection; `migrant_lib::postgres` and
`migrant_lib::mysql` re-export those crates.

### Errors

- A failed migration is `Error::MigrationFailed { tag, direction, source }`
  with the migration's own error as `source`.
- Database driver errors are `Error::Driver`, replacing `Error::Sqlite`,
  `Error::Postgres`, and `Error::MySql`. Downcast through `driver_error()`:

  ```rust,ignore
  if let Some(e) = err
      .driver_error()
      .and_then(|e| e.downcast_ref::<migrant_lib::rusqlite::Error>())
  { ... }
  ```

- `MigrationNotFound`, `MigrationOrdering`, `ChecksumMismatch`, and `Tag`
  are struct variants carrying the tag and other values (`Error::tag()`
  returns the tag). Match them with `..`:

  ```rust,ignore
  match err {
      Error::ChecksumMismatch { tag, recorded, current, .. } => { ... }
      _ => { ... }
  }
  ```

- `Error::ShellCommand` and `Error::UrlParse` are removed. A bad connection
  string is `Error::Config`.
- `Error::TagError` is `Error::Tag` (`is_tag()`), and `Error::PathError` is
  `Error::Path`.
- A bad settings file is `Error::Config` (was `Error::TomlDe`).
  `Error::ChronoParse` is removed.
- `Error`, `DbKind`, and `ForceMode` are `#[non_exhaustive]`; prefer the
  `is_*` predicates over matching.

### Renames and moves

| 0.x | 1.0 |
| --- | --- |
| `migrant_lib::new` | `config.create_migration(tag)` (returns `NewMigration`) |
| `migrant_lib::list`, `shell`, `edit` | removed; use `config.migration_statuses()` and `discover_migrations` (`FileMigration::up_path`/`down_path`) |
| `SettingsFileInitializer::interactive` | removed; `initialize()` never prompts and returns the written path |
| `MigrationStatus` fields | `tag()`, `applied()`, `repeatable()`, `pending()`, `drifted()`, `missing()`, `out_of_order()`, `applied_at()`, `checksum()`, `recorded_checksum()` |
| `&Direction` arguments | `Direction` by value |

## From a release candidate

- Checksums through rc.6 hashed line endings as they were on disk. A migration
  applied from a file with `\r\n` line endings or a byte-order mark reports a
  checksum mismatch. Run `migrant repair` to record the new checksum. A
  repeatable migration runs once more instead.
- Exit statuses changed in rc.7: `status --check` exits with 3 instead of 2 for a
  database that isn't up to date, and a run that `--force` continued with 4 instead
  of 0. The [CLI](#cli) changes for an empty `down.sql`, `skip-failures`, unknown
  keys, a `commit` in a migration, nested migrations, and the Docker image are from
  rc.7 too.
- The advisory lock's name changed after rc.6 on MySQL, and on PostgreSQL with a
  custom `migrations_table`. Don't run rc.6 or earlier at the same time as a later
  version against one database there.
- `migrant self update` fails in release binaries through rc.7. Download the new
  one.
- `migrant apply` and an `Up` run fail at a migration with blank up SQL since rc.8,
  instead of recording it. Write a comment in the `up.sql`, or pass
  `--allow-empty-up` (`Migrator::allow_empty_up(true)`).
- MySQL migrations with several statements can have been recorded as applied though
  one failed, see
  [above](#mysql-migrations-with-several-statements).
- A `-- migrant:no-transaction` migration that leaves a transaction of its own open
  fails on SQLite and PostgreSQL since rc.9. End it with `commit`.
- `Config::setup()` returns `Error::Driver` when it can't connect to PostgreSQL or
  MySQL since rc.9, not `Error::Config`.
- `embed_migrations!` rejects an impossible timestamp, such as `20241399000000`, at
  compile time since rc.9. If the migration has been applied, renaming its directory
  makes it a new one: change its tag in the migrations table too.
- An unknown `-- migrant:` directive fails the migration since rc.11, instead of being
  ignored. If the migration has already been applied somewhere, run `migrant repair`
  there after correcting its `up.sql`.
- `with_sqlite_connection`, `with_postgres_client`, and `with_mysql_conn` return
  `migrant_lib::Error` instead of `BoxError` since rc.13. A function migration that ends with
  one of them returns `migrant_lib::Result<()>`.
- A run through a PostgreSQL pooler that assigns a connection per transaction fails since
  rc.13, instead of leaving the lock held. Use the
  [direct URL](backends.md#connection-poolers).
- `sslnegotiation=direct` without an `sslmode` that requires TLS is an error since rc.13. It
  connected without TLS.
- A custom `Migratable` takes a `ConnConfig` instead of a `&Config` since rc.6.

Renamed since rc.5:

| before | after |
| --- | --- |
| `migrant_lib::create_migration(&config, tag)` | `config.create_migration(tag)` |
| `migrant_lib::create_repeatable_migration(&config, tag)` | `config.create_repeatable_migration(tag)` |
| `migrant_lib::migration_statuses(&config)` | `config.migration_statuses()` |
| `migrant_lib::pending_migrations(&config)` | `config.pending_migrations()` |
| `MigrationStatus::stale()` | `MigrationStatus::pending()` |
| `status --format json` `stale` | per row `pending`; summary `pending` counts re-runs, `stale` count removed |
