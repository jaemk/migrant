# Migration types

`Config::use_migrations(&[...])` registers an explicit, ordered list of boxed
`Migratable` values. Three types are built in.

## FileMigration

Runs `up`/`down` SQL loaded from files at runtime.

```rust
use migrant_lib::FileMigration;

# fn run() {
FileMigration::with_tag("create-users")
    .up("migrations/create_users/up.sql")
    .down("migrations/create_users/down.sql")
    .boxed();
# }
```

The files must exist at runtime; relative paths resolve from the working
directory. `validate()` checks them without a database, e.g. in a test.

## EmbeddedMigration

Runs `up`/`down` SQL from strings compiled into the binary, so no files are
needed at runtime. `include_str!` embeds a file's contents.

```rust
use migrant_lib::EmbeddedMigration;

# fn run() {
EmbeddedMigration::with_tag("create-places")
    .up(include_str!("../migrations/20260102000000_create-places/up.sql"))
    .down("drop table places;")
    .boxed();
# }
```

With the `embed` feature, `embed_migrations!` embeds a whole directory of CLI
migrations (`<timestamp>_<name>/up.sql` and an optional `down.sql`), read at
compile time relative to your crate's `Cargo.toml` and ordered by tag:

```rust,no_run
# fn run(config: migrant_lib::Config) -> migrant_lib::Result<()> {
let config = config.use_migrations(migrant_lib::embed_migrations!("migrations"))?;
# let _ = config;
# Ok(())
# }
```

A misnamed directory, an impossible timestamp, a missing `up.sql`, or a
repeatable migration with a `down.sql` is a compile error. Editing an
embedded file rebuilds your crate, but adding a migration directory does not,
so add a build script:

```rust
// build.rs
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
```

## FnMigration

Runs a Rust function or closure, `Fn(ConnConfig) -> Result<(), E>`, where `E`
is any error convertible into `migrant_lib::BoxError`
(`Box<dyn std::error::Error + Send + Sync>`): a concrete error type,
`anyhow::Error`, or `BoxError` itself. Use it for data migrations or anything
SQL alone cannot express. The function must be `Send + Sync + 'static`.

```rust
use migrant_lib::{BoxError, FnMigration, ConnConfig};

fn seed(conn: ConnConfig) -> Result<(), BoxError> {
    conn.execute("insert into users (name) values ('admin');")?;
    Ok(())
}

# fn run() {
FnMigration::with_tag("seed-users")
    .up(seed)
    .in_transaction()
    .boxed();
# }
```

A closure passed to `up` has to name its error type, e.g.
`Ok::<_, BoxError>(())`. `up_closure` and `down_closure` take one without
annotations:

```rust
use migrant_lib::FnMigration;

# fn run() {
FnMigration::with_tag("seed-users")
    .up_closure(|conn| {
        conn.execute("insert into users (name) values ('admin');")?;
        Ok(())
    })
    .boxed();
# }
```

`ConnConfig` is the migrator's view of the database for the running migration:

- `execute(sql)` runs SQL on the migrator's connection, inside its transaction
  when the migration is wrapped in one.
- `with_sqlite_connection`, `with_postgres_client`, and `with_mysql_conn` lend
  the driver's own connection to a closure (`rusqlite::Connection`,
  `postgres::Client`, `mysql::Conn`) for parameterized queries and reads.
  `migrant_lib::postgres` and `migrant_lib::mysql` re-export the driver crates.
- `tag()` and `direction()` say which migration is running, so one function can
  serve several migrations or both directions.
- `connect_string()`, `database_path()`, and `config()` describe the database
  for code that opens its own connection.

`down` is optional. Reverting a function migration without one fails with
`Error::EmptyDown` unless `Migrator::allow_empty_down(true)` is set, which only
removes its bookkeeping row. Applying one without an `up` is `Error::EmptyUp`.

## Repeatable migrations

`Migratable::is_repeatable()` marks a migration that re-runs whenever its up-SQL
checksum changes, instead of applying exactly once. The default is `false`.

`FileMigration` and `EmbeddedMigration` declare it with the `repeatable()`
builder method, or with a `-- migrant:repeatable` directive in the up-SQL (the
form the CLI reads off disk). Either declares it.

```rust
use migrant_lib::EmbeddedMigration;

# fn run() {
EmbeddedMigration::with_tag("seed-roles")
    .repeatable()
    .up("insert into roles (name) values ('admin') on conflict do nothing;")
    .boxed();
# }
```

A repeatable migration must have up-SQL to hash and must not define a down
direction; `use_migrations` rejects either with `Error::Migration`. `FnMigration`
has no SQL to hash, so it cannot be repeatable.

Within a run they apply after every pending versioned migration, at most once
each. `Report::repeatable_tags()` lists the ones a run re-ran, and
`MigrationStatus::repeatable()`/`pending()` report the state of each. See
[Writing migrations](migrations.md) for the full rules.

## Transactions per migration

`Migratable::use_transaction(direction)` decides whether migrant wraps a
migration in a transaction for that direction. The default is `true`.

- `FileMigration` and `EmbeddedMigration` are wrapped by default. Opt out with
  `no_transaction()` (both directions) or a `-- migrant:no-transaction` directive
  in the SQL (per direction). A directive in the SQL takes precedence over the
  builder flag.
- `FnMigration` is not wrapped by default, since it may open its own
  connections. Call `in_transaction()` when it only works through `ConnConfig`,
  so its work and its bookkeeping row commit or roll back together.
- A custom `Migratable` is wrapped unless it overrides `use_transaction`. Its
  `apply_up`/`apply_down` run SQL in that transaction through
  `ConnConfig::execute` or the driver handles.

See [Transactions](transactions.md) for the directive rules and backend
behavior.

## Tags and CLI compatibility

Tags must be unique, and contain only `[a-z0-9-]` or have the form of the CLI's,
`[0-9]{14}_[a-z0-9_-]+`. The CLI can only work on a database whose tags all have the
latter, which `embed_migrations!` ensures. For migrations that you define one by one,
`Config::use_cli_compatible_tags(true)` before `use_migrations` makes any other tag an
error.
