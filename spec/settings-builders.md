# Settings Builders

Typed builders for sqlite, postgres, and mysql settings.

## SETTIN-1

`Settings::configure_sqlite()` returns a `SqliteSettingsBuilder` with `database_path`
(absolute, or relative to the config file's directory, or to the current directory when there
is no config file, the same as `migration_location`), `memory()` for an in-memory database,
`database_url` (SETTIN-8), and `migration_location`. `database_path` and `migration_location` are infallible setters;
invalid values (e.g. an empty path) surface as an error from `build()`, not from the setter.

## SETTIN-2

`Settings::configure_postgres()` returns a `PostgresSettingsBuilder` with
`database_name`/`database_user`/`database_password`/`database_host`/`database_port`,
`ssl_cert_file` for root certificates to verify the server with, and `database_params` for extra connection
parameters.

## SETTIN-3

`Settings::configure_mysql()` returns a `MySqlSettingsBuilder` with the same
name/user/password/host/port, `ssl_cert_file`, and `database_params` options.

For both server databases only the name and user are required. Without a password the
connection string has none. The builders come from the `Settings::configure_*` functions or
`Default`.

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

A postgres `sslmode` in `database_params` follows libpq. `disable` connects without
TLS. `prefer` uses TLS when the server offers it and verifies nothing; when the handshake fails,
or the server rejects the user with SQLSTATE 28000 (a `pg_hba.conf` rule), it connects again
without TLS. An absent `sslmode` acts as `verify-full` with `ssl_cert_file` set, otherwise as
`prefer`, or as `disable` when no TLS backend is compiled in. `require` verifies nothing, or the
chain when `ssl_cert_file` is set. `verify-ca` verifies the chain and `verify-full` the chain
and the hostname. The chain is checked against `ssl_cert_file` when set (all its certificates, and only
them), otherwise the system roots. Any other value is `Error::Config`. TLS comes from the `postgres-native-tls`
or `postgres-rustls` feature (rustls when both are enabled); the `postgres` feature alone
returns `Error::FeatureRequired` for a TLS `sslmode`. `Config::setup` returns settings and
feature errors unchanged rather than as a connection failure. `sslnegotiation=direct` is
`Error::Config` unless the mode requires TLS, so that the connection doesn't go on without it, and
names the protocol in the handshake (ALPN), without which the server closes the connection.

## SETTIN-8

`Settings::from_url(&str)` parses a connection URL whose scheme selects the backend:
`postgres://` or `postgresql://`, `mysql://` or `mariadb://`, and `sqlite:path` / `sqlite://path` /
`sqlite:///abs/path` / `sqlite::memory:`. On Windows the path of `sqlite:///C:/path` is `C:/path`. The user, password, database name, and host are
percent-decoded; a server URL needs a user and a database name, and a missing password is an
empty one. Query parameters become `database_params`, except postgres `sslrootcert`, which sets
`ssl_cert_file`, and mysql `ssl-ca`, which does the same. As in libpq, `sslrootcert=system` stands for
the system roots instead of a file. It makes an absent `sslmode` `verify-full`, and any other
`Error::Config`. A sqlite URL takes no parameters. Every failure is `Error::Config` and no error message
includes the URL.

`database_url` on each settings builder fills the
connection fields from a URL at `build()`. A value set by another builder method overrides the
URL's regardless of call order, and a URL for a different backend is `Error::Config`.

The other parameters are the driver's. One that it doesn't know is `Error::Config` on connecting, which
names it, and the CLI has a hint for that (`a_url_for_another_client_has_a_hint` in
`tests/server_dbs.rs`).

## SETTIN-9

Every settings builder takes `migrations_table(name)`, and `Migrant.toml` the
`migrations_table` key; the default is `__migrant_migrations`. Each bookkeeping statement
(create, upgrade, read, insert, update, delete, lock) targets that table, and
`Config::migrations_table()` returns it. The name is one or more of `[a-z0-9_]`, at most 63
characters, not starting with a digit; postgres also accepts `schema.table` with both parts in
that form. Any other name is `Error::Config` from `build()` or `Settings::from_file`. The
advisory lock is per table (LOCK-9).

## SETTIN-10

`Debug` output of `Settings`, `Config`, the settings builders, and `SettingsFileInitializer`
shows `<redacted>` for the password, a builder's `database_url`, and any `database_params`
value whose key contains `pass`.

## SETTIN-11

`Settings` has accessors for what it connects to: `database_type()`, `database_path()` (sqlite,
as set), `database_name()`, `database_user()`, `database_host()` and `database_port()` (servers;
the default when unset), `ssl_cert_file()` (servers, as set), `migration_location()` (as set), and
`migrations_table()`. One that does not apply to the database is `None`. `database_params()`
iterates over the extra parameters as `(&str, &str)`, sorted by name, and is empty for sqlite. There
is no accessor for the password. `Config::settings()` returns the settings.

## SETTIN-12

A mysql `ssl-mode` in `database_params` (also spelled `sslmode`, `ssl_mode`, or `sslMode`; values in
any case) is `DISABLED`, `PREFERRED`, `REQUIRED`, `VERIFY_CA`, or `VERIFY_IDENTITY`, which act as
postgres `disable`, `prefer`, `require`, `verify-ca`, and `verify-full` do (SETTIN-7), with the same
defaults. Any other value is `Error::Config`. `PREFERRED` connects without TLS when the server does
not offer it or the handshake fails. The chain is checked against `ssl_cert_file` and the backend's
own roots. TLS comes from the `mysql-native-tls` or `mysql-rustls` feature, which can't be combined;
with neither, a mode that asks for TLS is `Error::FeatureRequired`. The driver's own TLS parameters
are passed through, and used as they are when there is neither an `ssl-mode` nor an
`ssl_cert_file`. An `ssl_cert_file` that can't be read or has no PEM certificate is
`Error::Config`.

## SETTIN-13

A relative `ssl_cert_file` resolves as `migration_location` does (SETTIN-1), and
`Config::ssl_cert_file()` returns the resolved path.

Coverage: `migrant_lib/tests/server_dbs.rs`, `sqlite.rs`; unit tests in
`migrant_lib/src/config/builders.rs`. SETTIN-8: unit tests in
`migrant_lib/src/config/database_url.rs` and `builders.rs`; `server_dbs.rs` runs
`apply_and_unapply` through `Settings::from_url`. SETTIN-9: `sqlite.rs`
(`a_custom_migrations_table_holds_the_bookkeeping` and neighbors), the custom-table phases of
`server_dbs.rs`, and unit tests in `settings.rs` and `drivers/mod.rs`. SETTIN-7: `migrant_lib/tests/pg_tls.rs` against a TLS
server from `migrant_lib/tls-postgres.sh` (both backends, and `postgres` without TLS), and unit
tests in `migrant_lib/src/drivers/pg_tls.rs`. SETTIN-10 and SETTIN-11: unit tests in `settings.rs`
and `builders.rs`, and `migrant_lib/tests/consumer_api.rs`. SETTIN-12: `migrant_lib/tests/mysql_tls.rs`
against a TLS server from `migrant_lib/tls-mysql.sh` (both backends, and `mysql` without TLS), and
unit tests in `migrant_lib/src/drivers/mysql_tls.rs`. SETTIN-13: `consumer_api.rs`
`a_relative_ssl_cert_file_resolves_against_the_settings_file`.
