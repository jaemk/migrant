# Migrant
[![Build Status](https://github.com/jaemk/migrant/actions/workflows/ci.yml/badge.svg)](https://github.com/jaemk/migrant/actions)
[![crates.io:migrant](https://img.shields.io/crates/v/migrant.svg?label=migrant)](https://crates.io/crates/migrant)

> Basic migration manager powered by [`migrant_lib`](./migrant_lib/)


**Supported databases/features:**

| Feature            |    Backend                                          |
|--------------------|------------------------------------------------------|
| `postgres`         | Enable postgres connectivity                        |
| `postgres-rustls`  | Enable `postgres` with TLS through rustls           |
| `sqlite`           | Enable sqlite connectivity                          |
| `mysql`            | Enable mysql connectivity                           |
| `mysql-rustls`     | `mysql` with TLS through rustls, instead of `mysql` |
| `update`           | Enable `self-update` functionality                  |
| `vendored-openssl` | Statically vendor OpenSSL (for static/musl builds)  |


`migrant` will manage all migrations that live under `<project-dir>/migrations/`, where `project-dir` is the closest
parent path that contains a `Migrant.toml` configuration file (`..../<project-dir>/Migrant.toml`).
The default migration file location can be modified in your `Migrant.toml` file (`"migration_location"`).
If the `migration_location` directory doesn't exist, it will be created the first time you create a new migration.
`migrant` stores all applied migrations in a database table named `__migrant_migrations`.

*Note:* Configuration values prefixed with `env:` in your `Migrant.toml` will be sourced from environment variables.
For example, `database_user = "env:DB_USER"` will use the value of the environment variable `DB_USER`.
If a `.env` file exists, it will be "sourced" automatically before your `Migrant.toml` is loaded.

*Note:* Each migration and its `__migrant_migrations` bookkeeping row are applied in a single transaction
by default, so do not wrap your SQL in your own `begin`/`commit`. For DDL a backend cannot run in a
transaction (e.g. postgres `create index concurrently` or `alter type ... add value`), opt a direction out
with a `-- migrant:no-transaction` comment line in that migration file. See the
[docs](https://jaemk.github.io/migrant/guide/).


### Installation

**Binary releases:**

See [releases](https://github.com/jaemk/migrant/releases) for binaries. If you've already installed a binary release, you can update to the latest release via `migrant self update`.
Note: `migrant self update` only works when the binary was built with the `update` feature; binary releases include it, but `cargo install migrant --features postgres` (for example) does not.

**Building from source:**

By default `migrant` builds without any database features, so at least one of `postgres` / `sqlite` / `mysql`
is required for a useful binary.
On Linux, `postgres` and `mysql` need the OpenSSL headers (`libssl-dev`), unless `vendored-openssl` is enabled too.
The `sqlite` feature bundles sqlite.
[Self update](https://github.com/jaemk/self_update) functionality (updating to the latest GitHub release) is available behind the `update` feature.
The binary releases are built with all features.

**Building from source (`crates.io`):**

Without a `--version` this installs 0.x until 1.0 is released.

```shell
# install with `postgres`
cargo install migrant --version 1.0.0-rc.12 --features postgres

# install with bundled sqlite
cargo install migrant --version 1.0.0-rc.12 --features sqlite

# all
cargo install migrant --version 1.0.0-rc.12 --features 'postgres sqlite mysql update'
```

### Simple Usage

```shell
migrant init --url sqlite:app.db   # write a Migrant.toml and create the migrations table
migrant new create-users --edit    # create migrations/<timestamp>_create-users/{up,down}.sql
migrant apply                      # apply every pending migration
migrant status                     # show what is applied and pending
migrant redo                       # revert the latest migration and apply it again
migrant apply --down               # revert the latest migration
```

For postgres or mysql, `migrant init --type postgres --url env:DATABASE_URL` reads the connection from the
environment or a `.env` file.

| Command | |
|---------|---|
| `init`, `setup` | Create a `Migrant.toml`, and the migrations table |
| `new`, `edit` | Create and edit migrations |
| `apply`, `redo` | Apply, revert, and re-apply migrations |
| `list`, `status`, `tui` | Show the state of each migration |
| `check` | Check the migration files without a database |
| `repair` | Accept changed migrations and forget deleted ones |
| `shell`, `connect-string`, `which-config` | Open a database repl, and show what is configured |
| `self update`, `self completions` | Update the binary, and print shell completions |

See the [quickstart](https://jaemk.github.io/migrant/guide/quickstart.html), every
[command and option](https://jaemk.github.io/migrant/guide/cli.html), and
[recipes](https://jaemk.github.io/migrant/guide/recipes.html) for deploying, CI, existing databases, and moving
from another tool.


### Usage as a library

See [`migrant_lib`](./migrant_lib/) and
[examples](./migrant_lib/examples/).
`migrant` itself is just a thin wrapper around `migrant_lib`, so the full functionality of migration management
can be embedded in your actual project.


### Releases

The library and the CLI are versioned and released separately, triggered by pushing a tag:

- `lib-v<version>` publishes `migrant_macros` and `migrant_lib` to crates.io. The tag must match the version in
  `migrant_lib/Cargo.toml` and `migrant_macros/Cargo.toml`, which move together.
- `cli-v<version>` publishes `migrant` to crates.io and builds release binaries
  (linux gnu/musl x86_64/aarch64, macos x86_64/aarch64, windows) attached to a GitHub release
  with their checksums. The tag must match the version in `Cargo.toml`.

When both change, tag `lib-v*` first so the published CLI can resolve its `migrant_lib` dependency.


### Development

See [CONTRIBUTING](https://github.com/jaemk/migrant/blob/main/CONTRIBUTING.md)


### Docker

`docker run --rm -v "$PWD:/project" jaemk/migrant:1.0.0-rc.12 status` runs the CLI on the project in the current
directory. See [Install](./docs/src/install.md#docker).
