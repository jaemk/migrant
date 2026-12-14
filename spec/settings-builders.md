# Settings Builders

Typed builders for sqlite, postgres, and mysql settings.

## SETTIN-1

`Settings::configure_sqlite()` returns a `SqliteSettingsBuilder` with `database_path`
(absolute, or relative to the config file's directory, or to the current directory when there
is no config file, the same as `migration_location`), `memory()` for an in-memory database, and
`migration_location`. `database_path` and `migration_location` are infallible setters;
invalid values (e.g. an empty path) surface as an error from `build()`, not from the setter.

## SETTIN-2

`Settings::configure_postgres()` returns a `PostgresSettingsBuilder` with
`database_name`/`database_user`/`database_password`/`database_host`/`database_port`,
`ssl_cert_file` for a custom SSL certificate, and `database_params` for extra connection
parameters.

## SETTIN-3

`Settings::configure_mysql()` returns a `MySqlSettingsBuilder` with the same
name/user/password/host/port and `database_params` options.

## SETTIN-4

Generated connection strings percent-encode credentials and parameters so special
characters in passwords and params are safe.

## SETTIN-5

The fluent setters on `SqliteSettingsBuilder`, `PostgresSettingsBuilder`, and
`MySqlSettingsBuilder` (e.g. `database_path(self) -> Self`, `memory(self) -> Self`,
`database_name(self) -> Self`) take and return an owned `Self`, not `&mut self`, so calls
chain by value:

```rust
Settings::configure_sqlite()
    .database_path("/abs/path/to/my.db")
    .migration_location("migrations")
    .build()?;
```

`build(&self)` still takes `&self` and does not consume the builder.

## SETTIN-6

`database_path` and `migration_location` are infallible: they take and return `Self` directly
(not `Result<Self>`), so they can sit anywhere in a builder chain without an intervening `?`.
Validation of their values (e.g. an empty path) is deferred to `build()`, which still returns
`Result<Settings>`.

## SETTIN-7

A postgres `sslmode` in `database_params` follows libpq. Absent or `disable` connects without
TLS, except that an absent `sslmode` with `ssl_cert_file` set acts as `verify-full`. `prefer`
uses TLS when the server offers it and verifies nothing. `require` verifies nothing, or the
chain when `ssl_cert_file` is set. `verify-ca` verifies the chain and `verify-full` the chain
and the hostname. The chain is checked against `ssl_cert_file` when set (and only it), otherwise
the system roots. Any other value is `Error::Config`. TLS comes from the `postgres-native-tls`
or `postgres-rustls` feature (rustls when both are enabled); the `postgres` feature alone
returns `Error::FeatureRequired` for a TLS `sslmode`. `Config::setup` returns settings and
feature errors unchanged rather than as a connection failure.

Coverage: `migrant_lib/tests/server_dbs.rs`, `sqlite.rs`; unit tests in
`migrant_lib/src/config/builders.rs`. SETTIN-7: `migrant_lib/tests/pg_tls.rs` against a TLS
server from `migrant_lib/tls-postgres.sh` (both backends, and `postgres` without TLS), and unit
tests in `migrant_lib/src/drivers/pg_tls.rs`.
