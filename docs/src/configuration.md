# Configuration

A project is configured by a `Migrant.toml` file. The active config is found by
searching upward from the current directory, so commands work from any
subdirectory. `--config <path>` or the `MIGRANT_CONFIG` variable names one instead.
`migrant which-config` prints the path in use.

## Migrant.toml

Keys:

- `database_type` (required, unless `database_url` is set): `sqlite`,
  `postgres`, or `mysql`.
- `migration_location`: directory holding migration folders. Default
  `migrations`. A relative path resolves against the config file's directory.
- SQLite: `database_path`. A relative path resolves against the config file's
  directory.
- Server databases: `database_name` and `database_user` (required),
  `database_password` (none is sent without it), `database_host` (default
  `localhost`), and `database_port` (default 5432, or 3306 for MySQL).
- `database_params`: a table of extra connection parameters.
- `ssl_cert_file` (server databases): a PEM file of root certificates to verify
  the server with. A relative path resolves against the config file's directory.
- `migrations_table`: the table that records applied migrations. Default
  `__migrant_migrations`. Lowercase letters, digits, and `_`; on PostgreSQL it
  may be `schema.table` (the schema must already exist).

Any other key is an error, as is a key for a different database.

### SQLite

```toml
database_type = "sqlite"
database_path = "db/migrant.db"
migration_location = "migrations"
```

### PostgreSQL

```toml
database_type = "postgres"
database_name = "myapp"
database_user = "myapp"
database_password = "secret"
database_host = "localhost"
database_port = 5432
migration_location = "migrations"

[database_params]
sslmode = "require"
```

MySQL and MariaDB use the same server keys with `database_type = "mysql"`.
`database_port` accepts a TOML integer or a string.

### database_url

`database_url` replaces `database_type` and the connection keys. The scheme
selects the database:

```toml
database_url = "env:DATABASE_URL"
migration_location = "migrations"
```

- `postgres://user:password@host:port/database?sslmode=require` (or
  `postgresql://`). A `sslrootcert` parameter sets `ssl_cert_file`, or with the value
  `system` asks for `sslmode=verify-full` with the system roots.
- `mysql://user:password@host:port/database?ssl-mode=REQUIRED` (or `mariadb://`). An
  `ssl-ca` parameter sets `ssl_cert_file`.
- `sqlite:db/app.db`, `sqlite:///absolute/app.db` (`sqlite:///C:/app.db` on
  Windows), or `sqlite::memory:`

The user, password, and database name are percent-decoded, so write a `/`, `?`, `#`, or
`%` in one as `%2F`, `%3F`, `%23`, or `%25`. Only `migration_location`,
`ssl_cert_file`, `migrations_table`, and a matching `database_type` may be set
alongside it.

Other query parameters become `database_params`, which are those of the driver for
[PostgreSQL](backends.md#postgresql) or [MySQL](backends.md#mysql--mariadb). One that it
doesn't know is an error. When the application's URL has one for its own client, e.g.
Prisma's `schema=public`, give migrant a URL without it in another variable.

## Environment variables

Any value written as `env:VAR_NAME` is resolved from the environment when the
config loads. A variable that isn't set is an error. Keep secrets out of the file:

```toml
database_password = "env:DB_PASSWORD"
```

`migrant init --default-from-env` seeds every value in this form.

The `migrant` CLI loads a `.env` file from the current directory or its closest
parent with one (via dotenvy) before values are resolved, so `env:` references
can come from `.env` during local development. A variable that is already set
keeps its value. A line that can't be read ends the file early, with a warning.
`$NAME` in a value is replaced by that variable, or by nothing when it isn't set, so put a
password with a `$` in single quotes: `DB_PASSWORD='pa$word'`.

The library does not load `.env`: `Config::from_settings_file` resolves `env:`
references from the process environment as-is, so load any `.env` file yourself
before creating the config.

## Connection strings and SSL

`migrant connect-string` prints the resolved connection string (or the file path
for SQLite). Credentials and parameters are percent-encoded, so special
characters in passwords and params are safe.

For PostgreSQL, `sslmode` follows libpq: `require` encrypts without verifying,
`verify-ca` verifies the certificate chain, and `verify-full` also verifies the
hostname. `ssl_cert_file` sets the root certificate to verify against instead of
the system roots. MySQL's `ssl-mode` takes the same values as the MySQL clients.
Without either, TLS is used when the server offers it. See [Database backends](backends.md).
