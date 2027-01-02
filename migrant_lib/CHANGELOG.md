# Changelog

## [1.0.0]
The first stable release. The latest one before it was 0.34.0, and this is an overview of what is new
  since. The entries of the release candidates and of 0.35.0, which was not published, have the details.
  There are no changes since 1.0.0-rc.15.

[Upgrading to 1.0](https://jaemk.github.io/migrant/guide/upgrading.html#library) has what to change when
  coming from 0.x or from a release candidate.

### Added
- `embed_migrations!`, which embeds a directory of migrations at compile time, with the `embed` feature
- Repeatable migrations, checksums of applied ones, and `Config::migration_statuses`
- Function migrations use the connection of the run, and its transaction if built with `in_transaction()`
- Async variants of the methods that use the database, with the `tokio` feature
- TLS for mysql, with native-tls or rustls, and rustls in place of native-tls for postgres
- In-memory sqlite databases
- `Migrator::on_progress`, and a `Report` of what a run applied

### Changed
- An `Up` run applies every pending migration, and prints nothing
- `Error` is an enum with `is_*` predicates
- The features are `sqlite`, `postgres`, `mysql`, and `all`, without the `d-` prefix

## [1.0.0-rc.15]
### Changed
- `native-tls` is at least 0.2.16

### Fixed
- `postgres-native-tls` trusts every certificate in an `ssl_cert_file`. It only read the first, so a
  bundle, e.g. the one of AWS RDS, could fail to verify the server
- The role is restored after a postgres migration with a `set role`, as the `search_path` is. The
  migration failed if that role had no rights to the migrations table, and the ones after it ran as
  that role

## [1.0.0-rc.14]
### Changed
- `DbKind` parses in any case, as `Direction` and `ForceMode` do
- Raise the lowest versions of the dependencies to ones that build, e.g. `url` 2.4 and `rustls` 0.23.29.
  A `Cargo.lock` with older ones failed to compile

### Fixed
- A run whose migration loses the connection returns the error without connecting again. It connected to
  clean up, which called the function given to `connect_postgres_with` or `connect_mysql_with` once more
- On sqlite, a run with `ForceMode::AcceptFailures` or `fake` keeps the record of another run that
  applied the same migration in the meantime. It failed with a unique constraint error
- Reading a migrations table that was altered to have other types, or NULLs, is `Error::Driver`. It
  panicked with postgres and mysql

## [1.0.0-rc.13]
### Added
- `Error::Callback`, an error of the application's own from a function that was lent the connection
- `sslrootcert=system` in a postgres `database_url`, which asks for `sslmode=verify-full` with the
  system's root certificates, as in libpq
- Accept a `mariadb://` `database_url`, the same as a `mysql://` one

### Changed
- `with_sqlite_connection`, `with_postgres_client`, and `with_mysql_conn` of `Config` and `ConnConfig`
  return `migrant_lib::Error` instead of `BoxError`, which `?` can't convert into `Box<dyn Error>` or
  `anyhow::Error`. The closure still returns any error. A function migration that ends with one of
  them returns `migrant_lib::Result<()>`, or `Ok(conn.with_...?)`
- The error for a tag like `CreateUsers` suggests `create-users`
- The error for a `database_url` without a scheme has examples, and the one for a `/`, `?`, or `#` in
  its password says to percent-encode it
- A run through a postgres pooler that assigns a server connection per transaction is
  `Error::Config`. It ran without holding the lock, and could leave it held, so that later runs waited
- `sslnegotiation=direct` without an `sslmode` that requires TLS is `Error::Config`, as in libpq. It
  connected without TLS
- An unknown parameter in a postgres connection string is `Error::Config`, as with mysql, instead of
  `Error::Driver`
- CockroachDB is `Error::Config`. Runs failed on its missing `txid_current()`
- Rewrite the crate documentation and the examples. `async_startup` is new, and
  `settings_file_programmable` is gone

### Fixed
- `Error::driver_error()` finds the driver error that a function migration returned
- `Config::setup`, and a run with `synchronized(false)`, work on a mysql cluster that prohibits
  `GET_LOCK`, as Percona XtraDB Cluster does by default
- `sslnegotiation=direct` works. The server closed the connection
- The error for a postgres host name with several addresses is what the server said, not that the last
  address is unreachable, as on a machine without IPv6

## [1.0.0-rc.12]
### Added
- `Config::connect_sqlite_with`, `connect_postgres_with`, and `connect_mysql_with` connect with a
  function of the application instead of by the settings, e.g. to run on a connection that it has
- `Config::take_postgres_client` and `take_mysql_conn` give back the connection
- `Migrator::plan_after(&report)` plans a run as if an earlier planned one had been made, and
  `plan_after_async` with the `tokio` feature

## [1.0.0-rc.11]
### Added
- `FileMigration::validate()` checks a migration's files without a database

### Changed
- A `FileMigration` or `EmbeddedMigration` with an unknown `-- migrant:` directive, e.g. the misspelled
  `-- migrant:no-transactions`, fails with `Error::Migration` before its SQL runs. It was ignored
- `ForceMode` parses in any case, as `Direction` does
- The error for an invalid `DbKind` lists the valid ones, and one from creating or reading a file or
  directory of the migrations names it

### Fixed
- `migration_location()`, `database_path()`, and `ssl_cert_file()` of a `Config` from a relative settings
  file path are absolute, and don't change with the current directory
- Find `.sql` files with the extension in uppercase, which were ignored

## [1.0.0-rc.10]
### Fixed
- A run that waits for another one's lock no longer fails when the server or the role limits how long a
  statement takes, e.g. postgres' `statement_timeout` and `lock_timeout`, mysql's `max_execution_time`,
  and mariadb's `max_statement_time`
- Run migrations on mariadb with `sql_mode = ORACLE`
- Accept a `database_url` like `sqlite:///C:/app.db` on Windows

## [1.0.0-rc.9]
### Added
- `Config::repairs_async` and `Migrator::repair_async`, with the `tokio` feature
- `Repair` implements `serde::Serialize`
- `Error::Driver` has the `statement` of a mysql migration that failed, if it isn't the first, and its
  message ends with it
- `Settings::ssl_cert_file()` and `database_params()`
- `EmbeddedMigration::tag()`, `up_sql()`, and `down_sql()`, and `FnMigration::tag()`

### Changed
- `Migrator`, the migration types, and the settings builders are `#[must_use]`
- An error from reading or writing a file names it, as does one about a migration's file
- The error for an invalid tag suggests a valid one
- `Config::setup` returns `Error::Driver` when it can't connect to postgres or mysql. It was
  `Error::Config`, so `is_driver()` and `driver_error()` missed it. It no longer logs how to create
  the database and user
- `embed_migrations!` fails to compile for a timestamp that is not a date and time, as
  `discover_migrations` does, and for a repeatable migration with a `down.sql`, which
  `use_migrations` rejected

### Fixed
- A mysql migration with several statements fails when any of them does. Only an error in the first
  one was noticed. After another one the migration was recorded as applied, and the statements that
  followed it had not run. The release candidates and 0.34 are affected
- With mysql's `autocommit` off, in the server's configuration or by an earlier migration of the run, a
  migration without a transaction and its record were lost, as was the record of a `fake` one, while
  the run succeeded. It is turned on for every connection and after each migration
- A migration without the migrator's transaction that leaves one of its own open fails on sqlite and
  postgres, and is committed on mysql. It was reported as applied, and then lost with its record
- A migration that changes the `search_path` on postgres, as the output of `pg_dump` does, or the
  database on mysql is recorded. It failed, unless the migrations table could still be found. The
  setting is restored after each migration
- Runs on several threads with clones of one `Config` take turns. They share a connection, so on a
  server they all held the lock, and their transactions got mixed up. An async method could also close
  the connection while another run used it
- A postgres connection parameter with a space in it, e.g. `options=-c search_path=app`, reached the
  server with a `+` instead
- `Config::setup` calls at the same time on a mysql database without the migrations table could fail
  with a deadlock
- A run logs that it is waiting for another one's lock on postgres and mysql, as on sqlite
- Connect to IPv6 hosts. Mysql accepted none, and postgres only one without brackets
- The published crate has the migrations that its examples and doc tests use, without which they don't
  compile
- `Settings::from_url` and `database_url` accept a scheme in any case, e.g. `POSTGRES://`

## [1.0.0-rc.8]
### Added
- `Migrator::only(tags)` limits a run to the named migrations
- `Migrator::allow_empty_up(bool)`, `Error::EmptyUp { tag }`, `is_empty_up()`, and
  `Migratable::defines_up()`
- `Config::repairs()` finds applied migrations that have changed or are missing, and
  `Migrator::repair(&[Repair])` accepts or forgets them in the migrations table

### Changed
- An `Up` run fails with `Error::EmptyUp` at a migration with no up SQL or function, or blank SQL,
  instead of recording it. `allow_empty_up(true)` restores that. `fake` runs are unaffected
- `connect_string()` doesn't percent-encode `.`, `-`, `_`, and `~`
- `Config::init_in` writes `database_path = "app.db"` for sqlite when no path is set, instead of an
  empty one

## [1.0.0-rc.7]
### Added
- `Config::applied_migrations()` returns the migrations the database records as applied, in the
  order they were applied, as `AppliedMigration`s (`tag()`, `applied_at()`, `checksum()`,
  `repeatable()`, and `known()`, whether the config manages it)
- `Config::check()` runs an `Up` run's consistency checks without planning or applying
- `MigrationStatus::missing()` and `out_of_order()`
- `Migrator::allow_empty_down(bool)`, `Error::EmptyDown { tag }`, and `is_empty_down()`
- `Settings` accessors: `database_type()`, `database_path()`, `database_name()`, `database_user()`,
  `database_host()`, `database_port()`, `migration_location()`, and `migrations_table()`.
  `Config::settings()` returns the settings
- `SqliteSettingsBuilder::database_url`
- TLS connections to mysql with the `mysql-native-tls` or `mysql-rustls` feature, an `ssl-mode`
  connection parameter, and `MySqlSettingsBuilder::ssl_cert_file`
- `Direction` implements `FromStr`
- `Config::with_sqlite_connection`, `with_postgres_client`, and `with_mysql_conn` lend application
  code the connection migrations run on
- With the `tokio` feature: `Migrator::plan_async` and `Config::reload_async`, `check_async`,
  `migration_statuses_async`, `applied_migrations_async`, and `pending_migrations_async`
- `ConnConfig::tag()` and `direction()`, for a function that serves several migrations
- `FnMigration::up_closure` and `down_closure` take closures without type annotations
- `Report`, `ReportEntry`, `MigrationStatus`, `AppliedMigration`, `Direction`, `MigrationOutcome`,
  and `DbKind` implement `serde::Serialize`
- `Config` is `UnwindSafe` and `RefUnwindSafe`
- Applying a `FileMigration` or `EmbeddedMigration` with blank up-SQL logs a warning

### Changed
- Postgres connections have the `application_name` `migrant` unless the parameters set one
- With a TLS feature enabled, a postgres connection without an `sslmode` uses TLS when the server
  offers it, as libpq does. It never did. Set `sslmode` to `disable` for the old behavior
- With `sslmode=prefer`, a postgres connection whose TLS handshake fails, or whose user
  `pg_hba.conf` rejects over TLS, is made without TLS
- The `all` feature includes `mysql-native-tls`
- A relative `ssl_cert_file` resolves against the settings file's directory, like the other paths.
  It resolved against the current directory
- `mysql` is at least 28.0.4
- An unknown key in a settings file is an `Error::Config`, as is a key for a different database. It
  was ignored unless `database_url` was set
- `database_password` is optional in a settings file and on the builders
- An empty `database_path`, `database_name`, or `database_user`, and a `database_port` that is not a
  port, are `Error::Config` when settings are built or loaded
- Removed `empty()` from the settings builders. Use `Settings::configure_sqlite()`,
  `configure_postgres()`, or `configure_mysql()`
- `ForceMode::SkipFailures` requires `allow_out_of_order(true)`, and is an `Error::Config` before
  anything runs without it. The run applies later migrations ahead of the failed one, and the next
  run already needed the option
- Removed `Migrator::show_output`. The library prints nothing; use `on_progress` for progress output
- `Config::setup` logs a created table, and how to create a missing database, at `info`. The log
  record of a migration starting has its tag instead of its description
- `Error::Driver` is a struct variant, `Driver { error, line }`. For a postgres error it displays the
  server's message, detail, hint, and context, and the line of the SQL from `line`, where it was only
  `db error`. `Error::MigrationFailed` and `ReportEntry::error()` do the same for a
  `postgres::Error` that a function migration returns
- `Error::Tag` displays as ``TagError: `<tag>`: <reason>``, without "invalid tag"
- A connection string that can't be parsed is `Error::Config`
- Removed `Error::UrlParse` and its `From<url::ParseError>` impl, and `Error::ShellCommand` and
  `is_shell_command()`, which nothing returned
- A `Down` run fails with `Error::EmptyDown` at a migration with nothing to run in the down
  direction, instead of only removing its record. `allow_empty_down(true)` restores that. `fake`
  runs are not affected
- `Migratable::defines_down()` decides it, so a custom `Migratable` with an `apply_down` must
  return `true`. `FileMigration` and `EmbeddedMigration` return `false` for down-SQL that is only
  whitespace, so a repeatable migration may have a blank `down.sql`
- `discover_migrations`, a `Config` without explicit migrations, and `embed_migrations!` read only
  the directories directly in the migrations directory. They read any depth; a `.sql` file outside
  a migration directory is now an `Error::Migration` (a compile error in the macro)
- Discovery returns an error for a directory it can't read instead of skipping it
- `Config::migration_statuses` also returns applied migrations the config does not manage, after
  the managed ones, with `missing()` set
- Migration checksums hash `\r\n` as `\n` and leave out a leading UTF-8 byte-order mark, so the
  same file checked out with other line endings is not a `ChecksumMismatch`. A checksum an
  earlier release candidate recorded from such a file no longer matches; see the upgrading guide
- The advisory lock covers one migrations table in one database, so projects sharing a mysql
  server, or a postgres database with different `migrations_table`s, don't wait for each other.
  A run on mysql, or on postgres with a custom `migrations_table`, does not wait for one from
  an earlier release candidate
- On sqlite and postgres, a migration that ends the migrator's transaction with its own `commit`
  or `rollback` fails and is not recorded. Run it with `no_transaction()` or the
  `-- migrant:no-transaction` directive
- A transaction that fails to commit (e.g. a deferred constraint) is reported as
  `Error::MigrationFailed`, and `force` modes apply to it. It was returned as `Error::Driver`
- A `Migrator` run upgrades a migrations table created by 0.x through 1.0.0-rc.2, as
  `Config::setup` does. `migration_statuses`, `reload`, and `plan` return an `Error::Migration`
  naming the fix on such a table instead of a driver error
- A `migrations_table` naming a table migrant didn't create is `Error::Config`. `setup` added its
  columns to it, and on sqlite dropped the table's other columns
- On sqlite, a migration's transaction holds the database's write lock from its start
  (`begin immediate`), so a second connection can't write to the database until it ends
- `Migrator::lock_timeout` applies to sqlite, where it bounds each wait for another connection's
  lock on the database. Without it a run waits instead of failing with `database is locked`

### Fixed
- `Debug` output of `Settings`, `Config`, and the settings builders, and the error for an invalid
  settings file, no longer include the password
- `SettingsFileInitializer` escapes the values it writes. One with a `"` or `\` made an invalid file.
  It also writes `migrations_table`, `ssl_cert_file`, and `database_url`, which it left out
- `database_type` in a settings file accepts `env:VAR_NAME`
- `Config::create_migration` and `create_repeatable_migration` return an error instead of
  truncating the files of a migration created with the same tag in the same second
- Concurrent runs on one sqlite file apply each migration once. Each checks the migrations table
  again under the write lock; before, all but one could fail with `table ... already exists`. A
  migration without a transaction is not covered
- Concurrent `Config::setup` calls on a new database no longer fail, or on sqlite truncate a file
  another process just created
- A sqlite database in a missing directory works with an `Up` run and `Config::sqlite_connection`,
  which create the directory. `reload`, `migration_statuses`, `pending_migrations`, `plan`, and a
  `Down` run read a missing file as nothing applied without creating it
- Calling a `ConnConfig` method inside `with_sqlite_connection`, `with_postgres_client`, or
  `with_mysql_conn` returns `Error::Config` instead of hanging
- A panic in a migration rolls its transaction back. It stayed open, and the next `apply` failed
- An `in_transaction()` function migration that handles a failed `execute` keeps its transaction.
  It was rolled back, losing the function's earlier work, and the migration was still recorded
- SQL holding only whitespace runs as nothing on mysql. It failed with `Query was empty`
- Runs work on MariaDB, which failed with `could not acquire mysql advisory lock`
- A leading byte-order mark is dropped before SQL runs, and no longer hides a
  `-- migrant:no-transaction` or `-- migrant:repeatable` directive on the first line

## [1.0.0-rc.6]
### Added
- `ConnConfig::execute(sql)` runs SQL on the migrator's connection, inside the migration's
  transaction when it is wrapped. `with_sqlite_connection`, `with_postgres_client`, and
  `with_mysql_conn` lend the driver connection to a closure returning `Result<T, BoxError>`,
  and `ConnConfig::config()` returns the `Config`
- `FnMigration::in_transaction()` wraps a function migration and its bookkeeping row in one
  transaction
- `migrant_lib::postgres` and `migrant_lib::mysql` re-export the driver crates
- `Error::tag()` returns the migration tag an error is about; `Error::is_path()` and
  `Error::is_io()`
- `MigrationStatus::applied_at()` (`Option<SystemTime>`, read from the `applied_at` column),
  `checksum()`, `recorded_checksum()`, and `drifted()` (an applied versioned migration whose
  SQL changed since it was applied)
- `discover_migrations(dir)` returns the `FileMigration`s under a directory in apply order.
  `FileMigration::tag()` (no `Migratable` import needed), `up_path()`, and `down_path()`
- `SettingsFileInitializer::database_type()` and `path()`
- `Migrator::target(tag)` stops an `Up` run after `tag` and a `Down` run at `tag`, leaving it
  applied
- `Migrator::plan()` returns the `Report` an `apply` would produce, with
  `MigrationOutcome::Planned` entries, without running or recording anything
- `Settings::from_url` builds settings from a `postgres://`, `mysql://`, or `sqlite:` URL.
  `PostgresSettingsBuilder::database_url` and `MySqlSettingsBuilder::database_url` fill the
  connection fields from a URL. A settings file can set `database_url` instead of
  `database_type` and the connection keys
- `migrations_table(name)` on every settings builder, and a `migrations_table` settings file
  key, record applied migrations in a table other than `__migrant_migrations` (`schema.table`
  on postgres). `Config::migrations_table()` returns the name in use
- `embed` feature: `embed_migrations!("dir")` embeds a directory of CLI migrations at compile
  time as a `Vec<Box<dyn Migratable>>`. It comes from the new `migrant_macros` crate, released
  with `migrant_lib` at the same version
- `Migrator::lock_timeout(Duration)` stops waiting for the advisory lock after the timeout and
  fails the run with the new `Error::LockTimeout { timeout }` (`is_lock_timeout()`)
- `postgres-native-tls` and `postgres-rustls` features select the postgres TLS backend.
  rustls uses aws-lc-rs (or the process default `CryptoProvider`) and the system roots
- `Report::entries()` lists every attempted migration as a `ReportEntry` with its
  `MigrationOutcome` (`Applied`, `Faked`, `FailedRecorded`, `FailedSkipped`), duration, and
  the failure a `force` mode continued past. `Report::skipped_tags()` and `Report::duration()`
- `Migrator::on_progress` calls back with `Progress::Started` and `Progress::Finished` for each
  migration. Every run logs each migration through `log` (`info`, and `warn` for a failure a
  `force` mode continued past)
- `tokio` feature: `Migrator::apply_async` and `Config::setup_async` run on tokio's blocking
  thread pool. The blocking methods document that the postgres driver panics on a runtime thread

### Changed
- An `Up` run creates a missing `__migrant_migrations` table, so a fresh database needs no
  `setup` call. A database without the table reads as nothing applied: `migration_statuses`,
  `pending_migrations`, `reload`, and a `Down` run no longer error there
- The `postgres` feature no longer includes TLS; enable `postgres-native-tls` for the previous
  behavior. `all` enables `postgres-native-tls`
- Postgres `sslmode` follows libpq: `require` encrypts without verifying (or verifies the chain
  when `ssl_cert_file` is set), `verify-ca` verifies the chain only, `verify-full` the chain and
  hostname. `ssl_cert_file` replaces the system roots instead of adding to them, and with no
  `sslmode` it means `verify-full`. `sslmode=disable` disables TLS even with `ssl_cert_file`
- `Config::setup` returns settings and feature errors unchanged instead of as a
  "Cannot connect" `Error::Config`
- `migrant_lib::cli` (`list`, `edit`, `shell`) is removed; the library does no terminal I/O for
  them. Use `Config::migration_statuses` and `discover_migrations`
- `migration_statuses`, `pending_migrations`, `create_migration`, and
  `create_repeatable_migration` are `Config` methods instead of free functions:
  `config.migration_statuses()`, `config.create_migration(tag)`
- `SettingsFileInitializer::initialize()` returns the written path, never prompts or prints, and
  no longer opens `$EDITOR` or runs `setup`. `interactive(bool)` is removed. Without a database
  type it returns `Error::Config`
- `Migrator::all()` takes no argument (was `all(bool)`; use `step(1)` for `all(false)`)
- `MigrationStatus::stale()` is renamed `MigrationStatus::pending()`
- `Error::MigrationNotFound { tag, direction }`, `Error::MigrationOrdering { tag, pending }`,
  `Error::ChecksumMismatch { tag, recorded, current }`, and `Error::Tag { tag, reason }` are
  struct variants carrying the offending values instead of a message string. These and
  `Error::MigrationFailed` are `#[non_exhaustive]`. Their messages no longer name the
  `allow_*` opt-out methods
- `Error::TagError` is renamed `Error::Tag` (`is_tag_error()` -> `is_tag()`), and
  `Error::PathError` is renamed `Error::Path`
- `create_migration`/`create_repeatable_migration` with an invalid tag, and a non-conforming tag
  recorded in the database, return `Error::Tag` (was `Error::Migration`). An invalid `ForceMode`
  string and an unreadable or invalid `ssl_cert_file` return `Error::Config` (was
  `Error::Migration`); a TLS setup failure returns `Error::Driver`. A discovered migration
  directory with no `up.sql` returns `Error::Migration` (was `Error::MigrationNotFound`)
- `Migratable::apply_up`/`apply_down` take a `ConnConfig` instead of `&Config`, so a custom
  migration can run SQL in the migrator's transaction
- `Migratable::tag()` returns `&str`
- `FnMigration` is no longer generic over its functions; an up-only migration needs no type
  annotation

### Fixed
- Postgres: `sslmode=verify-ca` and `sslmode=verify-full` connect instead of failing to parse
- Postgres: `Config::setup` creates the migrations table when a `__migrant_migrations` table
  exists only in another schema. The existence check resolves the table through the session's
  `search_path`, like every other statement, instead of matching it in any schema
- A relative sqlite `database_path` given to `Settings::configure_sqlite()` resolves against the
  current directory when there is no settings file, like `migration_location`, instead of
  failing `build()`
- `Migrator::apply` reads the migration set and applied state once per run instead of once per
  migration, and computes each migration's tag and checksum once, so a run's cost grows linearly
  with the number of migrations. File migrations are no longer re-discovered and re-read from disk for every step

## [1.0.0-rc.5]
### Added
- `Error::Driver` holds a database driver error boxed as
  `Box<dyn std::error::Error + Send + Sync>`, displayed as the driver's message.
  `Error::driver_error()` returns it for downcasting to `rusqlite::Error`, `postgres::Error`,
  or `mysql::Error`, and `Error::is_driver()` tests for it
- `bundled-sqlite` feature: enables `sqlite` and compiles in the SQLite C library
  (`rusqlite/bundled`), so bundling no longer requires a matching direct `rusqlite` dependency
- `Migrator::step(n)` runs at most `n` migrations in either direction, in one run (and one
  advisory lock), stopping early when none remain
- `Error::MigrationFailed { tag, direction, source }`: a migration that fails aborts the run with
  this variant, carrying the migration's own error as `source` (previously its message was
  flattened into `Error::Migration`). `Error::driver_error()` looks through it to the driver
  error, and `Error::is_migration_failed()` tests for it
- `BoxError` (`Box<dyn std::error::Error + Send + Sync + 'static>`) and the sealed `MigrationFn`
  trait, at the crate root
- `SqliteSettingsBuilder`, `PostgresSettingsBuilder`, `MySqlSettingsBuilder`, and
  `SettingsFileInitializer` are re-exported at the crate root

### Changed
- `Config::use_migrations` and `Config::use_cli_compatible_tags` take and return `self` instead
  of `&mut self`, so they chain onto construction:
  `Config::with_settings(s).use_migrations(&[...])?`. Bind the result
  (`let config = config.use_migrations(&[...])?;`) where it was called on a `let mut config`
- `migrant_lib::Result` is `Result<T, E = Error>`, so `use migrant_lib::*` no longer shadows a
  two-argument `Result<T, E>`
- The server settings builders' `database_name`, `database_user`, `database_password`, and
  `database_host` take `impl Into<String>`
- `migration_statuses` and `pending_migrations` read applied state from the database on each
  call, so they reflect a `Migrator` run without a `Config::reload`. Both now error when the
  migrations table is missing (run `Config::setup` first), instead of reporting every migration
  as unapplied
- `Migratable` requires `Send + Sync`, and `apply_up`/`apply_down` return
  `Result<(), BoxError>`. `Config`, `Migrator`, `Report`, and `Error` are now `Send + Sync`
- `FnMigration` accepts any `Fn(ConnConfig) -> Result<(), E> + Send + Sync + 'static` where
  `E: Into<BoxError>`, including closures and functions returning a concrete error type or
  `anyhow::Error`. A function returning `Box<dyn std::error::Error>` (not `Send + Sync`) no
  longer compiles; return `BoxError` instead
- Failed SQL and transaction statements in file and embedded migrations are `Error::Driver`
  (wrapped in `Error::MigrationFailed`) instead of `Error::Migration`
- Update `rusqlite` to 0.44 (re-exported as `migrant_lib::rusqlite`). An application that also
  depends on `rusqlite` must use 0.44, since only one version can link SQLite in a build
- Minimum supported Rust version is 1.89, required by `rusqlite` 0.44
- An unparseable settings file is reported as `Error::Config` naming the file
- `Migrator` applies every pending migration on an `Up` run by default, instead of just the
  next one, matching `migrant apply`. A `Down` run still reverts one by default. Use
  `.all(false)` or `.step(1)` for the previous `Up` behavior
- `Migrator::show_output` defaults to `false`, so a library run no longer prints to stdout
  unless asked

### Removed
- `Error::Sqlite`, `Error::Postgres`, `Error::MySql`, and `Error::TomlDe`, along with their
  `From<rusqlite::Error>`, `From<postgres::Error>`, `From<mysql::Error>`, and
  `From<toml::de::Error>` impls. Driver errors are now `Error::Driver`, so upgrading a driver
  crate is no longer a breaking change to `Error`
- The `chrono` dependency, and `Error::ChronoParse` with its `From<chrono::ParseError>` impl.
  Migration timestamps are generated and validated without it. A discovered migration
  directory whose 14-digit stamp is not a valid UTC date-time is an `Error::TagError`, as before

## [1.0.0-rc.4]
### Fixed
- Applied tags recorded by versions before 1.0.0-rc.3 are matched to their migrations again.
  Those versions truncated a timestamped tag's name at its first `_`, recording
  `20260505000000_s3_storage` as `20260505000000_s3`, so rc.3 reported them as unknown applied
  tags (`Error::MigrationNotFound`) and showed them as unapplied. An applied tag now matches an
  available migration if it is equal to it or to its legacy-truncated form. `Migrator`,
  `migration_statuses`, `pending_migrations`, and `list` all use this matching
- `Config::setup` rewrites legacy-truncated applied tags to the full tag of the migration they
  belong to (postgres, mysql, sqlite). A truncated tag that could belong to more than one
  available migration is not rewritten

## [1.0.0-rc.3]
### Added
- `Migratable::checksum()` returns a sha256 checksum of a migration's up-SQL (`None` for
  `FnMigration`), recorded in the bookkeeping table when the migration is applied
- `Migrator::allow_unknown_tags(bool)` (default `false`) lets a run proceed when the database
  has an applied tag not present in the defined migration set, instead of erroring
- `Migrator::allow_out_of_order(bool)` (default `false`) lets a run apply migrations out of
  their defined order, instead of erroring
- `Migrator::allow_checksum_mismatch(bool)` (default `false`) lets a run proceed when an
  already-applied migration's current checksum no longer matches the recorded one, instead of
  erroring with the new `Error::ChecksumMismatch`
- `Error::ChecksumMismatch` and its `is_checksum_mismatch()` predicate
- Repeatable migrations: `Migratable::is_repeatable()` (default `false`) marks a migration that
  re-runs whenever its up-SQL checksum changes instead of applying once. `EmbeddedMigration` and
  `FileMigration` declare it with a `repeatable()` builder method or a `-- migrant:repeatable`
  directive in their up-SQL (either form declares it). Repeatable migrations run after all
  pending versioned ones, are exempt from the unknown-tag, ordering, and drift checks, keep a
  single bookkeeping row updated in place, and are never selected by a `Down` run. Registering
  one with no checksum, or with a down direction, is an `Error::Migration`
- `Migratable::defines_down()` (default `false`) reports whether a migration has a down direction
  to run, used to reject a down on a repeatable migration
- `Migrator::rerun_repeatable(bool)` (default `false`) re-runs every repeatable migration on an
  `Up` run regardless of checksum, so re-running an unedited one does not require touching its
  SQL. Still at most once per run, and it never re-applies a versioned migration
- `Report::repeatable_tags()` lists the repeatable tags a run re-ran, a subset of `tags()`
- `MigrationStatus::repeatable()` and `MigrationStatus::stale()` report whether a migration is
  repeatable and whether it will run on the next `Up` run
- `create_repeatable_migration` creates a migration directory with only an `up.sql`, seeded with
  the `-- migrant:repeatable` directive

### Changed
- `migrant_lib::new` is renamed to `migrant_lib::create_migration` and now returns a
  `NewMigration` (with `dir()`/`up_path()`/`down_path()` accessors) instead of `()`.
  `NewMigration::down_path()` returns `Option<&Path>`, since a repeatable migration has none
- A file-discovered migration no longer requires a `down.sql`. A migration with no down file
  reports `defines_down() == false` and is a no-op in the down direction
- `pending_migrations` now lists stale repeatable tags after the pending versioned ones, in the
  order a run would apply them
- `migrant_lib::list` moved to `migrant_lib::cli::list`
- `SqliteSettingsBuilder`/`PostgresSettingsBuilder`/`MySqlSettingsBuilder` setters
  `database_path`/`migration_location` are now infallible: they take and return `Self` instead
  of `Result<Self>`. Validation is deferred to `build()`
- `Migratable::description` and `cli::edit` now take `Direction` by value instead of by
  reference
- `MigratableClone` is now a sealed trait and can no longer be implemented outside this crate
- The `__migrant_migrations` bookkeeping table is now multi-column (`id`, `tag`, `checksum`,
  `applied_at`, `is_repeatable`) instead of a single `tag` column. Applied order is tracked by
  `id` and is authoritative; `Down` targets the most-recently-applied migration by this
  recorded order, not by scanning the defined migration list.

  `Config::setup` upgrades a table created by an earlier version (0.x through 1.0.0-rc.2) in
  place: postgres adds the missing columns in a transaction under an exclusive table lock,
  mysql adds them under the migration advisory lock, and sqlite rebuilds the table, since it
  cannot add a primary key with `alter table`. Existing rows get `id`s in the order they were
  inserted, a null `checksum`, and `is_repeatable` false; rows with a null `tag` are dropped
  and `tag` becomes `not null`. `setup` still returns `true` only when it creates the table.
  Call `Config::setup` once after upgrading, before running a `Migrator`: loading applied
  state from an un-upgraded table fails on the missing columns
- A run now errors by default if the database records an applied tag absent from the defined
  migration set, or if it would apply migrations out of order. Opt out with
  `Migrator::allow_unknown_tags(true)` / `Migrator::allow_out_of_order(true)`

### Fixed
- Timestamped tags may contain `_` in the name part (`[0-9]{14}_[a-z0-9_-]+`), as 0.x accepted;
  rc.2 applied such migrations from disk and then rejected their tag when read back from the
  database. Migration directories with invalid names now error during discovery

## [1.0.0-rc.2]
Breaking pre-1.0 release, continuing the API cleanup from rc.1.

### Changed
- Settings builders (`SqliteSettingsBuilder`/`PostgresSettingsBuilder`/`MySqlSettingsBuilder`) and
  `SettingsFileInitializer` now use owned `self` builder chains: their setters take and return
  `Self` instead of `&mut Self`, unifying them with the migration builders. `build(&self)` is
  unchanged. `SettingsFileInitializer::with_sqlite_options`/`with_postgres_options`/
  `with_mysql_options` now take the builder by value instead of by reference
- `Migrator` setters (`direction`/`force`/`fake`/`all`/`show_output`/`synchronized`) now take and
  return owned `self`. `Migrator::with_config` and `Migrator::apply` are unchanged
- `MigrationStatus` fields `tag`/`applied` are now private; read them via the `tag()` and
  `applied()` accessor methods
- `DbKind` and `ForceMode` are now `#[non_exhaustive]` (like `Error`), so a downstream `match`
  must include a wildcard arm. This allows future backends and force modes to be added without a
  breaking change

### Removed
- The deprecated `d-sqlite`/`d-postgres`/`d-mysql`/`d-all` feature aliases. Use
  `sqlite`/`postgres`/`mysql`/`all`

## [1.0.0-rc.1]
Breaking pre-1.0 release. See the "Changed"/"Removed" sections for migration notes.

### Added
- `ForceMode` (`Off`/`AcceptFailures`/`SkipFailures`) controls how a run handles a failed
  migration: `AcceptFailures` records it as applied anyway, `SkipFailures` continues without
  recording so the next run retries it. Parses from `off`/`accept-failures`/`skip-failures`
- `Report`, returned by `Migrator::apply`, listing the migration tags a run applied (`Up`)
  or reverted (`Down`); an empty report means nothing needed to run
- `pending_migrations` previews the managed migrations not yet applied, without running them
- `Error` predicate methods (`is_config`, `is_migration`, `is_migration_not_found`,
  `is_shell_command`, `is_tag_error`, `is_invalid_db_kind`, `is_feature_required`)
- `noop` (for `FnMigration`) is re-exported at the crate root
- `env:VAR` resolution now also covers `ssl_cert_file` and `database_params` keys
- `database_port` in `Migrant.toml` accepts a TOML integer or a string
- `shell` falls back to the classic `mysql` client when `mysqlsh` is not on `PATH`

### Changed
- Cargo features renamed: `d-sqlite`/`d-postgres`/`d-mysql`/`d-all` are now
  `sqlite`/`postgres`/`mysql`/`all`. The `d-*` names remain as deprecated aliases and will
  be removed in a future release
- `Migrator::apply` returns `Result<Report>` instead of `Result<()>`. An already-up-to-date
  run returns an empty `Report` rather than an error
- Migration builders (`FileMigration`/`EmbeddedMigration`/`FnMigration`) are now owned
  chains: `with_tag`/`up`/`down`/`no_transaction` take and return `self`, and `boxed(self)`
  consumes. Their fields are no longer public
- `FileMigration::up`/`down` are infallible and no longer probe for the file up front; a
  missing file surfaces when the migration is applied
- `Config::with_settings` takes `Settings` by value
- `Config::use_cli_compatible_tags` returns `&mut Self` so it can be chained before
  `use_migrations`/`reload`
- Interactive `shell`/`edit` moved from the crate root to the `cli` module
  (`migrant_lib::cli::{shell, edit}`)
- `Migrator::force` takes a `ForceMode` instead of a `bool`
- `Migrator::apply` re-reads applied state from the database itself (all backends), so a
  manual `Config::reload` before applying is no longer needed. The re-read stays on the
  run's own connection and never re-reads the settings file
- A synchronized run aborts with an error if its connection dies and is re-established
  mid-run, instead of continuing without the advisory lock

### Removed
- `Migrator::swallow_completion` and the `Error::MigrationComplete` variant. An empty
  `Report` now signals that a run had nothing to apply

## [0.35.0]
### Added
- In-memory sqlite support: `Settings::configure_sqlite().memory()` or `database_path(":memory:")`.
  The connection is established once and kept alive by the `Config` (shared by all clones)
- `Config::sqlite_connection` and `ConnConfig::sqlite_connection` return a shared handle
  (`Arc<Mutex<rusqlite::Connection>>`) to the live sqlite connection
- `migration_statuses` returns the applied-state of all managed migrations (`MigrationStatus`)
- `rusqlite` re-export (with `d-sqlite`) so downstream code can use matching types
- Sqlite end-to-end tests run against temp-file and in-memory databases; postgres/mysql
  tests are gated on `POSTGRES_TEST_CONN_STR` / `MYSQL_TEST_CONN_STR`

### Changed
- Database connections are now established lazily and kept alive for the life of a `Config`
  and its clones, instead of reconnecting for every operation. Server connections are
  re-established after an operation error
- Replace `error-chain` with a plain `Error` enum (`thiserror`). `ErrorKind` is gone;
  match on `Error` variants directly. Error display strings are unchanged
- `Migratable::apply_up`/`apply_down` take only `&Config` (the `DbKind` parameter was removed)
- `EmbeddedMigration::with_tag` and `FnMigration::with_tag` are available without database
  features; applying migrations without the needed feature returns `Error::FeatureRequired`
  instead of panicking
- Failed sqlite migration batches roll back any transaction they left open
- Update deps: rusqlite 0.40, toml 0.9, mysql 28; drop lazy_static, regex, serde_derive,
  serde_json, error-chain
- Update to edition 2021

### Removed
- `Config::migration_dir` (deprecated since 0.18.1, use `Config::migration_location`)
- `ErrorKind` and the `connection::markers` types
- Travis CI (replaced by GitHub Actions in the workspace repo)

## [0.34.0]
### Added
### Changed
- Update mysql from v20 -> v22
- Update to edition=2018
- Update rusqlite -> 0.29.0
### Removed
- Remove fallback CLI drivers. You must enable the feature related to your database.

## [0.33.0]
### Added
### Changed
- Bump rusqlite to 0.25
### Removed

## [0.32.0]
### Added
- Add support for custom/self-signed ssl certificates with postgres
### Changed
### Removed

## [0.31.0]
### Changed
- Bump postgres to 0.19
- Bump mysql to 20


## [0.30.0]
### Changed
- Bump rusqlite to 0.24
- Bump mysql to 19

## [0.29.0]
### Changed
- Bump rusqlite to 0.23
- Bump mysql to 18

## [0.28.0]
### Changed
- Bump rusqlite to 0.21
- Bump postgres to 0.17
- Bump mysql to 17

## [0.27.0]
### Added

### Changed
- Bump rusqlite to 0.20
- Bump url to 2
- Bump percent-encoding to 2

## [0.26.0]
### Added

### Changed
- Bump rusqlite to 0.19
- Bump mysql to 16
- Bump toml to 0.5

## [0.25.0]
### Added

### Changed
- Bump rusqlite to 0.18

## [0.24.0]
### Added

### Changed
- Bump rusqlite to 0.17

### Removed

## [0.23.0]
### Added

### Changed
- Bump rusqlite to 0.16
- Bump mysql to 15

### Removed

## [0.22.0]
### Added

### Changed
- Support for pulling additional `database_params` config values from env vars

### Removed

## [0.21.0]
### Added

### Changed
- Bump rusqlite to 0.15
- convert `Statement` enum to `Cow<str>`

### Removed

## [0.20.0]
### Added
- Support for pulling config values from env vars

### Changed

### Removed

## [0.19.4]
### Added
- EmbeddedMigration's can accept `&'static str` or `String`

### Changed

### Removed

## [0.19.3]
### Added

### Changed
- Update rusqlite

### Removed

## [0.19.2]
### Added

### Changed
- Fix `Config::reload` to copy `cli_compatible` setting

### Removed

## [0.19.1]
### Added

### Changed
- Give better errors when searching for file migrations and finding
  migration tags with invalid formats or invalid timestamps

### Removed

## [0.19.0]
### Added
- `Config::use_cli_compatible_tags` method to toggle tag validation
  compatible with the migrant CLI tool
- `Config::is_cli_compatible` method for checking cli tag compatibility
- `migration::noop` function to use with `FnMigration`s
- "embedded_cli_compatible" example - migrant CLI compatibility during
  development, and embedded migrations for deployment

### Changed
- `FnMigration`, `EmbeddedMigration`, `FileMigration` `with_tag` constructors
  no longer return `Result`s
- Updated docs describing nuances around cli compatibility

### Removed
- `FileMigration.stamp` field is no longer public

----

## [0.18.2]
### Added
- Add an option (`swallow_completion`) to `Migrator` to suppress `ErrorKind::MigrationComplete` errors
  returned by `Migrator::apply`.

### Changed

### Removed

----

## [0.18.1]
### Added

### Changed
- Rename `Config::migration_dir` to `Config::migration_location`
- Update how `Config::migration_location` resolves relative paths
    - Fall back to `env::current_dir` if relative and no settings file is present
- Update all `migration_location` docs to note how absolute/relative paths are handled

### Removed
- Remove crate-doc/readme note about re-exported database crates

----

## [0.18.0]
### Added
- Add option to `Migrator` for suppressing output

### Changed
- Change `DbConn` to `ConnConfig`
    - Remove functionality for opening database connections
    - Add methods for getting database type and connection string
- Prevent embedded and function migrations from compiling without
  database features

### Removed
- Remove re-exported database connection crates

----

## [0.17.3]
### Added
- Add missing `Settings::configure_mysql` method
- Add completion message to `test.sh` script

### Changed
- Use `AsRef` trait in `Config::use_migrations`
- Update crate doc / readme
- Update lots of documentation all over
- Update contributing

### Removed

----

## [0.17.2]
### Added

### Changed
- Add link to contributing in crate doc and readme
- Update `embedded_programmable` example
    - Clean up unnecessary db feature cfg's
    - Make migrations more interesting
- Update docs using `include_str`

### Removed

----

## [0.17.1]
### Added

### Changed
- Fix mysql bug (when wrapping `mysqlsh`) where `can_connect`
  was returning an error on successful connections because
  `mysqlsh` stdout is empty

### Removed

----

## [0.17.0]
### Added
- Add MySQL support
    - drivers:
        - the `mysql` crate
        - wrapping the `mysqlsh` (mysql-shell) tool
- Add `d-all` feature to include all backends

### Changed
- Update `test.sh` script to deal with mysql setup/teardown
    - a `mysql` root password is required when running locally
    - when running on ci (travis), no password is required
    - shorten testing user name
- Add `mysql` re-export in the `types` module
- Update ci intall script to download/install `mysqlsh` (mysql-shell)
- Change feature flags to:
    - `d-postgres`
    - `d-sqlite`
    - `d-mysql`
    - `d-all`

### Removed

----

## [0.16.2]
### Added

### Changed
- Fix postgres default port bug

### Removed

----

## [0.16.1]
### Added
- Add top level reference to the migrant CLI tool in the readme
- Add a CONTRIBUTING.md

### Changed
- Exclude `Migrant.toml` testing settings file and `.travis.yml` in Cargo.toml

### Removed

----

## [0.16.0]
### Added
- Add ability to configure database specific options when initializing a
  new settings file from the settings templates
- Add additional configurable template params to postgres settings template
- Add notes in `FileMigration` docs on what relative path definitions are
  relative to

### Changed
- Rename `ConfigInitializer` to `SettingsFileInitializer`
- Store extra database connection params in a `BTreeMap` so they come out ordered
- Update examples
- Update docs
- Update readme
- Exclude "ci/" dir in Cargo.toml
- Fix travis ci build status link in readme & crate doc

### Removed

----

## [0.15.1]
### Added
- Add `ConfigInitializer::migration_location` to override default `migration_location`
  in config file generated templates.

### Changed
- Update `migrant_cli_compatible` example to look in the `managed` migrations dir
  so it sees proper migrant-generated tags/filenames.
- Convert remaining public signatures that took `Path`/`PathBuf` to `T: AsRef<Path>`
- Deprecate `ConfigInitializer::for_database`
- Add `ConfigInitializer::database_type` to replace `ConfigInitializer::for_database`

### Removed

----

## [0.15.0]
### Added
- Add specific settings builders per database type
- Update internal handling of settings

### Changed
- Replace `Settings::with_db_type` with `Settings::configure_<dbtype>` methods
- Update settings
- Update postgres settings file template
- Update test.sh script to exit with an error when `cargo test` fails
- Update `ConfigInitializer::for_database` to take a `DbKind` instead of `str`
- Update `Migrator` api to use mut refs instead of passing ownership

### Removed
- `Settings::with_db_type`

----

## [0.14.0]
### Added
- Explicit & configurable `Settings` struct.
    - These are the configurable settings used by the `Config` type
      are were previously only configurable in a file
    - Migrant.toml config files can be replaced by `Settings` configured in source.
- `Config::with_settings` for initializing a `Config` from `Settings`

### Changed
- Config file renamed from `.migrant.toml` to `Migrant.toml`
    - In sqlite configs, `database_name` parameter is now `database_path`
      and can be either an absolute or relative (to the config file dir) path.
    - Config file must be renamed (and `database_name` changed to `database_path`)
      or re-initialized.
- `Config::load_file_only` renamed to `Config::from_settings_file`
- `search_for_config` renamed to `search_for_settings_file`
- Output from `Config::setup` is now only shown in debug logs (`debug!` macro)
- Move to separate repo (apart from `migrant` the cli tool)

### Removed

