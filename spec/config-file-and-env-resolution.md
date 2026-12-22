# Config File and Env Resolution

Migrant.toml format, env:VAR value resolution, and automatic .env loading.

## CONFIG-1

`Migrant.toml` keys: `database_type` (sqlite|postgres|mysql), `migration_location`,
`database_path` (SQLite), `database_name`/`database_user`/`database_password`/
`database_host`/`database_port` (server databases), `ssl_cert_file`,
`migrations_table` (SETTIN-9), and `database_params` (key-value connection parameters).
`database_port` accepts a TOML integer or a string; a value that is not a port is
`Error::Config`, and an empty string is unset. `database_password` is optional. An empty
`database_path`, `database_name`, or `database_user` is `Error::Config`.

Any other key, including one that applies to a different database type, is `Error::Config`
naming the key and its line. Errors for an invalid file never quote its lines, which may hold a
password.

## CONFIG-2

Any config value written as `env:VAR_NAME` resolves from the process environment when
the config is loaded. This covers every settings value, including `ssl_cert_file` and
both keys and values of `database_params`. A referenced variable that is not set is a
hard error naming the variable.

## CONFIG-3

The `migrant` CLI loads a `.env` file automatically (via dotenvy) before config values
are resolved. The library does not: `Config::from_settings_file` resolves `env:` values
from the process environment as-is, and loading a `.env` file is the consumer's
responsibility. A line that can't be parsed is a warning that doesn't quote it. The lines after it are
not loaded. Coverage: `an_unreadable_env_file_is_reported`.

## CONFIG-4

A relative `database_path` resolves relative to the config file's directory.

## CONFIG-5

`database_type` parses into `DbKind`, which is `#[non_exhaustive]`, so new
database backends can be added without a breaking change; downstream `match`
expressions on `DbKind` must include a wildcard arm.

## CONFIG-6

A `Migrant.toml` may set `database_url` (resolved through `env:` like any value) instead of
`database_type` and the connection keys; it parses as `Settings::from_url` does (SETTIN-8).
Alongside it only `migration_location`, `ssl_cert_file` (server databases; it overrides a
`sslrootcert` parameter), `migrations_table` (SETTIN-9), and a `database_type` matching the
URL's scheme are accepted. Any other key, a mismatched `database_type`, or `ssl_cert_file` with a sqlite URL is
`Error::Config`.

Coverage: unit tests in `migrant_lib/src/config/settings.rs`; `tests/migrant.rs`
(init --default-from-env, `database_url_settings_file_applies`).
