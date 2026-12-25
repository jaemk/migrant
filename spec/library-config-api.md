# Library Config API

migrant_lib Config: load from Migrant.toml or explicit Settings, setup, reload,
CLI-compatible tag mode.

## LIBRAR-1

`Config::from_settings_file(path)` loads configuration from a `Migrant.toml` file.
`search_for_settings_file(dir)` locates one by walking parent directories. A relative `path` is
resolved when it is loaded, so the paths that the `Config` returns are absolute and don't change
with the current directory. Coverage: `a_relative_settings_path_gives_absolute_paths`.

## LIBRAR-2

`Config::with_settings(settings)` builds a config from an explicit `Settings` value
(taken by value), with no config file on disk.

## LIBRAR-3

`Config::setup()` verifies the database connection (propagating any connection failure as
`Error::Driver`) and creates the migration tracking table if missing, or upgrades one created
by an earlier version (BACKEND-7). It also rewrites applied tags recorded in the
legacy-truncated form to the full tag (BACKEND-8). It returns `true` only when the table
was created.

## LIBRAR-4

`Config::reload()` re-reads the settings file (when one is used) and refreshes the applied
migration list. For in-memory SQLite the live connection is preserved across reloads. The function of
LIBRAR-20 is kept, and is `Error::Config` when the new settings are for another kind of database.
`migration_statuses` and `pending_migrations` read applied state from the database on each
call, like `Migrator::apply`, so neither needs a `reload()` after a run; both error when the
migrations table is missing.

## LIBRAR-5

`Config::use_cli_compatible_tags(bool)` toggles timestamp-prefixed tag validation so
library-managed migrations interoperate with CLI-created ones. It takes and returns `self`
so it can be chained onto construction before `use_migrations`/`reload`;
`is_cli_compatible()` reports the current mode.

## LIBRAR-6

`Config::init_in(dir)` returns a `SettingsFileInitializer` that writes a new `Migrant.toml`
template. Its setters take and return an owned `Self` so calls chain by value:
`with_env_defaults(bool)` (seed every unset value as `env:VAR`), and `with_sqlite_options` /
`with_postgres_options` / `with_mysql_options`, each taking its settings builder by value.
`database_type()` reports the chosen type and `path()` the file that will be written.
`initialize()` renders and writes the template and returns its path. Every value set on the
builder is written, escaped so that it reads back unchanged. A builder's `database_url` is written
as `database_url` (as is when it is `env:VAR`, otherwise after checking it parses for the chosen
database); combining it with other connection settings is `Error::Config`. It never prompts or prints;
without a database type set it errors with `Error::Config`. Prompting, opening `$EDITOR`, and
running `setup` belong to the `migrant init` command.

## LIBRAR-7

`Config::create_migration(tag)` and `Config::create_repeatable_migration(tag)` (replacing the
0.x free function `migrant_lib::new`) generate a new migration file pair (or a single up file for
a repeatable migration) and return a `NewMigration`, with `dir()`, `up_path()`, and `down_path()`
accessors, instead of `()`. A migration directory that already exists (the same tag twice in one
second) is `Error::Migration`, and its files are left alone. An io error names the path. Status queries are also `Config` methods:
`Config::migration_statuses()` and `Config::pending_migrations()`. None of these are free
functions.

## LIBRAR-8

The library does no terminal I/O for listing, editing, or shell access: the 0.x `list`, `edit`,
and `shell` functions live in the `migrant` binary. `migrant_lib::discover_migrations(dir)`
returns the `FileMigration`s under a directory in apply order, and `FileMigration` exposes
`tag()`, `up_path()`, and `down_path()` without importing `Migratable`.

## LIBRAR-9

`Migratable::description(Direction)` takes `Direction` by value instead of by reference.

## LIBRAR-10

`MigratableClone` is a sealed trait: it can no longer be implemented outside this crate.

## LIBRAR-11

`Config::use_migrations(migrations)` takes `self` and returns `Result<Config>`, so it chains
onto construction: `Config::with_settings(s).use_migrations(&[...])?`.

## LIBRAR-12

The settings builders (`SqliteSettingsBuilder`, `PostgresSettingsBuilder`,
`MySqlSettingsBuilder`) and `SettingsFileInitializer` are re-exported at the crate root as well
as from `migrant_lib::config`. The server builders' `database_name`, `database_user`,
`database_password`, and `database_host` take `impl Into<String>`.

## LIBRAR-13

`migrant_lib::Result<T, E = Error>` defaults its error type, so a glob import
(`use migrant_lib::*`) does not break a two-argument `Result<T, E>` in the importing module.

## LIBRAR-14

With the `embed` feature, `migrant_lib::embed_migrations!("dir")` (from the `migrant_macros`
proc-macro crate, released at the same version) reads `dir` relative to the calling crate's
`CARGO_MANIFEST_DIR` at compile time and expands to a `Vec<Box<dyn Migratable>>` of
`EmbeddedMigration`s. It finds migrations as `discover_migrations` does (MIGTYPE-12), orders
them by tag, and embeds the SQL with `include_str!`, so directives and checksums match the same
files read at runtime. A missing directory, a misnamed migration directory or invalid calendar
timestamp, a missing `up.sql`, a repeatable migration with a non-blank `down.sql`, or a `.sql`
file outside a migration directory is a compile error naming the path.

## LIBRAR-15

`Config::applied_migrations()` returns an `AppliedMigration` per bookkeeping row in recorded
order, with `tag()`, `applied_at()`, `checksum()`, `repeatable()` (as recorded), and `known()`
(among the managed migrations). `Config::migration_statuses()` returns the managed migrations
in definition order, then the applied ones that are not known, in recorded order, with
`missing()` true and no current checksum. `MigrationStatus::out_of_order()` is true for an
applied versioned migration with an un-applied versioned one before it in definition order.

## LIBRAR-16

`Config::check()` runs the consistency checks of MIGRATOR-7 against the database's current
state, with none opted out, and returns the error an `Up` run would. Pending migrations pass.

## LIBRAR-17

`Config::with_sqlite_connection`, `with_postgres_client`, and `with_mysql_conn` lend application
code the connection migrations run on, connecting if necessary. The closure returns
`Result<T, BoxError>` and the method `Result<T, Error>`, so `?` works in a function that returns
`Box<dyn Error>` or `anyhow::Error`: the driver's own error is `Error::Driver`, an `Error` stays as it
is, and any other is `Error::Callback`. A different backend, or using the `Config` to reach the database inside the
closure, is `Error::Config`. After the closure fails, a server connection is rolled back unless the
migrator has a transaction open on it.

## LIBRAR-18

`Report`, `ReportEntry`, `MigrationStatus`, `AppliedMigration`, `Repair`, `Direction`,
`MigrationOutcome`, and `DbKind` implement `serde::Serialize`, with no feature needed. Enums are
snake case strings (`DbKind` as its `Display`), durations are `duration_ms`, and times are unix
seconds. A `MigrationStatus` has the fields of a `status --format json` row. A `Repair` is a map
of its fields and an `action`, `accept_change` or `forget`.

## LIBRAR-19

`Config` is `UnwindSafe` and `RefUnwindSafe`. A panic in a migration rolls its transaction back,
and the `Config` stays usable.

## LIBRAR-20

`Config::connect_sqlite_with`, `connect_postgres_with`, and `connect_mysql_with` take a function that
is called in place of connecting by the settings: on first use, after the connection was lost, and
after an async method closed it. The resulting `Config` doesn't share a connection with the one it was
made from. Its error is returned as `Error::Driver`, or as it is when it is an `Error`. `Error::Config`
is returned for settings of another kind of database, for a connection with a transaction open, and for
a mysql one without a default database. `autocommit` is turned on for a mysql connection. Coverage:
`sqlite.rs` `a_config_connects_with_the_applications_function`,
`reloading_changed_settings_connects_with_the_same_function`; `server_dbs.rs`
`assert_pg_connects_with_a_function`, `assert_mysql_connects_with_a_function`.

## LIBRAR-21

`Config::take_postgres_client` and `take_mysql_conn` move the live connection out of the `Config` and
its clones, or return `None` when there is none. The next use connects again. Within a run or a
LIBRAR-17 closure they are `Error::Config`. Coverage: as LIBRAR-20 for the server databases.

Coverage: LIBRAR-14: `migrant_lib/tests/embed.rs` and unit tests in
`migrant_macros/src/lib.rs`. LIBRAR-15 and LIBRAR-16: `migrant_lib/tests/sqlite.rs`
`statuses_report_missing_and_out_of_order_migrations`,
`a_removed_repeatable_migration_is_missing_but_consistent`. LIBRAR-17 to LIBRAR-19: `sqlite.rs`
`a_config_lends_its_connection`, `reports_and_statuses_serialize`, `public_types_are_send_and_sync`,
`a_panicking_migration_rolls_back_and_leaves_the_config_usable`; `server_dbs.rs` driver-handle
phases. Others: `tests/migrant.rs` (init_non_interactive_creates_config,
init_rejects_invalid_database_type, init --default-from-env); doc examples in
`migrant_lib/src/config/init.rs`. LIBRAR-6 initializer: `migrant_lib/tests/consumer_api.rs`
`initializer_writes_without_prompting`, and `written_settings_read_back_as_built` in
`migrant_lib/src/config/init.rs`. LIBRAR-8: `migrant_lib/tests/consumer_api.rs`
`discover_migrations_lists_file_migrations`. LIBRAR-4 statuses: `migrant_lib/tests/sqlite.rs`
`statuses_read_applied_state_live_without_reload`. LIBRAR-11 to LIBRAR-13:
`migrant_lib/tests/consumer_api.rs`.
