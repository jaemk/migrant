# Migration Types

FileMigration, EmbeddedMigration, and FnMigration registered via Config::use_migrations.

## MIGTYPE-1

`FileMigration` runs up/down SQL loaded from files at runtime.

## MIGTYPE-2

`EmbeddedMigration` runs up/down SQL from embedded strings (typically `include_str!`),
so binaries need no migration files on disk.

## MIGTYPE-3

`FnMigration` runs arbitrary Rust functions or closures for up and down: any
`Fn(ConnConfig) -> Result<(), E> + Send + Sync + 'static` where `E: Into<BoxError>`
(a concrete `std::error::Error + Send + Sync` type, `anyhow::Error`, `String`, or `BoxError`).
The sealed `MigrationFn` trait names this bound. `Migratable::apply_up`/`apply_down` take a
`ConnConfig` and return `Result<(), BoxError>`; `Migratable::tag()` returns `&str`.
`FnMigration` is not generic over its functions, so an up-only migration needs no type
annotation. `FnMigration::in_transaction()` opts it into the migrator-managed transaction.

## MIGTYPE-10

`ConnConfig` is the migration's view of the migrator's connection. `execute(sql)` runs SQL on
that connection (inside the migration's transaction when it is wrapped).
`with_sqlite_connection`, `with_postgres_client`, and `with_mysql_conn` lend the driver
connection (`rusqlite::Connection`, `postgres::Client`, `mysql::Conn`) to a closure; calling
the method for a different backend returns `Error::Config`. The closure's error is returned as in
LIBRAR-17. `migrant_lib::postgres` and
`migrant_lib::mysql` re-export the driver crates, as `migrant_lib::rusqlite` does. Coverage:
`migrant_lib/tests/sqlite.rs` (`a_custom_migratable_executes_sql_in_the_migrators_transaction`,
`an_in_transaction_fn_migration_rolls_back_its_work`), `migrant_lib/tests/server_dbs.rs`
driver-handle phases.

## MIGTYPE-11

The connection is held for the length of a `with_*` closure. Calling `execute`,
`sqlite_connection`, or another `with_*` method inside one, on the same thread, returns
`Error::Config` instead of waiting forever. The handle from `sqlite_connection()` is a plain
mutex: a caller that keeps it locked while calling another method still deadlocks. Coverage:
`using_conn_config_inside_a_connection_closure_is_an_error` in `migrant_lib/tests/sqlite.rs` and the
transaction-safety phases of `migrant_lib/tests/server_dbs.rs`.

## MIGTYPE-4

`Config::use_migrations(&[...])` registers an explicit, ordered migration list;
`is_explicit()` reports whether explicit migrations are in use (vs file discovery).

## MIGTYPE-5

`Migratable::use_transaction(direction)` reports whether a migration is applied
inside a transaction for that direction (default `true`). `EmbeddedMigration` and
`FileMigration` expose `no_transaction()` to opt out via the builder, or a
`-- migrant:no-transaction` directive in a direction's SQL to opt that direction
out (the directive takes precedence); `FnMigration` runs in a migrator-managed
transaction only when built with `in_transaction()`. See
[transactional-migrations.md](transactional-migrations.md).

## MIGTYPE-6

`Migratable::checksum()` returns a sha256 checksum of a migration's up-SQL, recorded in the
bookkeeping table when the migration is applied. `FileMigration` and `EmbeddedMigration`
compute it from their up-SQL; `FnMigration` (a programmatic migration with no SQL) returns
`None`, recorded as a null checksum. The hash covers the SQL with `\r\n` as `\n` and without a
leading UTF-8 byte-order mark. The byte-order mark is also dropped before the SQL runs
(`ConnConfig::execute`) and before directives are read.

## MIGTYPE-7

`Migratable::description(Direction)` takes `Direction` by value instead of by reference.

## MIGTYPE-8

`Migratable::is_repeatable()` (default `false`) reports whether a migration re-runs on every
checksum change instead of applying once. `FileMigration` and `EmbeddedMigration` declare it
with a `repeatable()` builder method or a `-- migrant:repeatable` directive in their up-SQL
(either declares it; neither can un-declare the other), mirroring MIGTYPE-5's two forms. The
trait predicate carries the `is_`
prefix because the builder method occupies the plain name on the concrete types, the same
split as `no_transaction()` and `use_transaction()`. See
[repeatable-migrations.md](repeatable-migrations.md).

`Migratable::defines_down()` (default `false`) reports whether a migration has a down
direction to run. `FileMigration` and `EmbeddedMigration` return `true` when their down-SQL is
more than whitespace (a comment is enough) and, for a file, when it can't be read, so that
applying it reports the error. `FnMigration` returns `true` when it has a down function. A
`Down` run stops at a migration returning `false` (MIGRATOR-13), and a repeatable migration
returning `true` is rejected (REPEAT-7).

## MIGTYPE-9

The down direction is optional for file-discovered migrations: a migration directory needs
only `up.sql`, and `down.sql` may be absent. Reverting a migration with no down direction is an
error unless allowed (MIGRATOR-13).

## MIGTYPE-12

File discovery (`discover_migrations` and a `Config` without explicit migrations) reads the
directories directly in the migrations directory. One holding `.sql` files must be named
`[0-9]{14}_[a-z0-9_-]+`, with the stamp a valid UTC date-time, and have an `up.sql`. One holding
none is skipped, whatever its name. A `.sql` file directly in the migrations directory, or
nested below a child directory, is `Error::Migration` naming the file. Other `.sql` files in a
migration directory are logged as a warning and ignored. The `.sql` extension matches in any case.
A migrations directory that doesn't exist holds no migrations. Symlinked migration directories are
followed. Coverage: unit tests in `migrant_lib/src/ops.rs`.

## MIGTYPE-13

`ConnConfig::tag()` and `ConnConfig::direction()` return the tag and direction of the migration
being run.

## MIGTYPE-14

`FnMigration::up_closure` and `down_closure` are `up` and `down` with the error type fixed to
`BoxError`, so a closure using `?` needs no type annotation for its argument or its error.

## MIGTYPE-15

SQL with no statements, blank or only comments, runs as nothing on every backend. Coverage:
`server_dbs.rs` `assert_sql_without_statements_runs`.

## MIGTYPE-16

`Migratable::defines_up()` (default `true`) reports whether a migration has an up direction to run.
`FileMigration`, `EmbeddedMigration`, and `FnMigration` decide it as they do `defines_down()`
(MIGTYPE-8). An `Up` run stops at a migration returning `false` (MIGRATOR-15). Coverage:
`defines_down_reports_the_down_direction` in `migrant_lib/src/migration.rs`.

## MIGTYPE-17

`FileMigration`, `EmbeddedMigration`, and `FnMigration` have `tag()` without the `Migratable` trait in
scope. `FileMigration::up_path()` and `down_path()`, and `EmbeddedMigration::up_sql()` and
`down_sql()`, return what the builder set, or `None`. Coverage: `migrant_lib/tests/consumer_api.rs`
`migrations_have_accessors` and `discover_migrations_lists_file_migrations`.

## MIGTYPE-18

A `--` comment line whose first word starts with `migrant:` and isn't `migrant:no-transaction` or
`migrant:repeatable` is an unknown directive, as is a known one with a space after the colon
(`-- migrant: repeatable`). `-- migrant:` followed by a space and other text is a comment. Running
a direction of a `FileMigration` or `EmbeddedMigration` whose SQL has an unknown directive is
`Error::Migration` with the line and its number, before any of the SQL runs. Nothing else checks
it, since the `up.sql` of an applied migration can't be corrected without changing its checksum.
`FileMigration::validate()` checks both files without a database: that they can be read, their
directives, and the rules for repeatable migrations (REPEAT-7). A blank file passes. Coverage:
`unknown_directives_are_errors` and `validate_checks_the_files` in `migrant_lib/src/migration.rs`,
`an_unknown_directive_fails_before_the_sql_runs` in `migrant_lib/tests/sqlite.rs`.

Coverage: `migrant_lib/tests/sqlite.rs`, `server_dbs.rs`, `reload_memory.rs`. MIGTYPE-13 and
MIGTYPE-14: `sqlite.rs` `a_closure_migration_knows_its_tag_and_direction`.
