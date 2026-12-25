# Migrant
[![Build Status](https://github.com/jaemk/migrant/actions/workflows/ci.yml/badge.svg)](https://github.com/jaemk/migrant/actions)
[![crates.io:migrant](https://img.shields.io/crates/v/migrant.svg?label=migrant)](https://crates.io/crates/migrant)

Database migrations for SQLite, PostgreSQL, MySQL, and MariaDB, from the command line or, with
[`migrant_lib`](./migrant_lib/), embedded in a Rust application.

- Migrations are plain `up.sql` and `down.sql` files, applied in the order of their timestamps
- Each one runs in a transaction together with its record in the `__migrant_migrations` table
- Concurrent runs take turns
- Changed, missing, and out of order migrations are reported before anything runs

[Guide](https://jaemk.github.io/migrant/guide/) |
[Quickstart](https://jaemk.github.io/migrant/guide/quickstart.html) |
[Upgrading from 0.x](https://jaemk.github.io/migrant/guide/upgrading.html) |
[Changelog](./CHANGELOG.md)


### Installation

Each [release](https://github.com/jaemk/migrant/releases) has binaries for Linux, macOS, and Windows, built with every
database and `migrant self update`.

From crates.io, with at least one database (without a `--version` this installs 0.x until 1.0 is released):

```shell
cargo install migrant --version 1.0.0-rc.13 --features sqlite

# every database, and `migrant self update`
cargo install migrant --version 1.0.0-rc.13 --features 'postgres sqlite mysql update'
```

| Feature            |                                                                            |
|--------------------|----------------------------------------------------------------------------|
| `sqlite`           | SQLite, bundled                                                            |
| `postgres`         | PostgreSQL. On Linux it needs the OpenSSL headers (`libssl-dev`)           |
| `postgres-rustls`  | PostgreSQL, with rustls for TLS                                            |
| `mysql`            | MySQL and MariaDB. On Linux it needs the OpenSSL headers (`libssl-dev`)    |
| `mysql-rustls`     | MySQL and MariaDB, with rustls for TLS. Can't be combined with `mysql`     |
| `vendored-openssl` | Build OpenSSL and link it statically, in place of using the system's       |
| `update`           | `migrant self update`, which replaces the binary with the latest release   |

With Docker, `docker run --rm -v "$PWD:/project" jaemk/migrant:1.0.0-rc.13 status` runs it on the project in the
current directory. See [Install](https://jaemk.github.io/migrant/guide/install.html) for each of these.


### Usage

```shell
migrant init --url sqlite:app.db   # write a Migrant.toml and create the migrations table
migrant new create-users --edit    # create migrations/<timestamp>_create-users/{up,down}.sql
migrant apply                      # apply every pending migration
migrant status                     # show what is applied and pending
migrant redo                       # revert the latest migration and apply it again
migrant apply --down               # revert the latest migration
```

For PostgreSQL, `migrant init --type postgres --url env:DATABASE_URL` reads the connection from the environment or a
`.env` file. For MySQL and MariaDB it is `--type mysql`.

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

Commands work from the directory with the `Migrant.toml` and any below it.

See the guide for every [command and option](https://jaemk.github.io/migrant/guide/cli.html), the
[settings](https://jaemk.github.io/migrant/guide/configuration.html), and
[recipes](https://jaemk.github.io/migrant/guide/recipes.html) for deploying, CI, existing databases, and moving
from another tool.


### Usage as a library

`migrant` is built on [`migrant_lib`](./migrant_lib/), which applies the same migrations from your own program, also
ones compiled into it or written as Rust functions. See
[Using migrant_lib](https://jaemk.github.io/migrant/guide/library.html) and the
[examples](./migrant_lib/examples/).


### Development

See [CONTRIBUTING](./CONTRIBUTING.md).
