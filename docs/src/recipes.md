# Recipes

## Adopt an existing database

Write a first migration with the current schema, so that a new database gets it too:

```sh
migrant new baseline
```

Fill in its `up.sql` with the output of the database's own tool, without migrant's
table if there is one:

```sh
pg_dump --schema-only --no-owner --exclude-table='__migrant_migrations*' app | grep -v '^\\'
mysqldump --no-data --skip-triggers --ignore-table=app.__migrant_migrations app
sqlite3 app.db '.schema --nosys'
```

`sqlite3` can't leave a table out, so delete the `CREATE TABLE __migrant_migrations`
if it is there. The `grep` removes the `\restrict` lines of newer `pg_dump` versions, which only
`psql` understands. For the same reason, triggers and procedures from `mysqldump`
need their `DELIMITER` lines removed. Data in a `pg_dump` has to be dumped with
`--inserts`.

On each database that already has the schema, record the migration without running it:

```sh
migrant apply --fake --to baseline
```

`--to` keeps later migrations out of it. They are applied as usual afterwards.

## Move from another migration tool

Bring every database up to date with the old tool, then convert the files. Each
migration is a directory named `<YYYYMMDDhhmmss>_<name>`, where the name has
lowercase letters, digits, `-`, and `_`:

| from | to |
| --- | --- |
| sqlx `20240102030405_add_users.sql` | `20240102030405_add_users/up.sql` |
| sqlx `20240102030405_add_users.up.sql` and `.down.sql` | `up.sql` and `down.sql` in `20240102030405_add_users/` |
| diesel `2024-01-02-030405_add_users/` | `20240102030405_add_users/` |
| goose or dbmate, with both directions in one file | the part under `-- +goose Up` or `-- migrate:up` as `up.sql`, and the one under `Down` or `down` as `down.sql` |
| numbered files, e.g. Flyway's `V3__add_users.sql` or golang-migrate's `000003_add_users.up.sql` | `20240101000003_add_users/up.sql`, with any timestamps that keep the order |

The timestamp has to be a valid date, so rename diesel's
`00000000000000_diesel_initial_setup` to e.g. `20000101000000_diesel_initial_setup`.
sqlx's `-- no-transaction`, diesel's `run_in_transaction = false`, goose's
`-- +goose NO TRANSACTION`, and dbmate's `transaction:false` become a
`-- migrant:no-transaction` line in the `.sql` file.

`migrant check` finds mistakes in the names. Then record the migrations on each
database that has them, without running them:

```sh
migrant apply --fake
```

A new database applies them as usual. The old tool's table (`_sqlx_migrations`,
`__diesel_schema_migrations`) can be removed by a later migration, with
`drop table if exists`.

## Use several environments

With one `Migrant.toml`, read what differs from the environment:

```toml
database_url = "env:DATABASE_URL"
```

`DATABASE_URL` can be in a `.env` file during development. A variable that is
already set wins over it.

Or write a settings file for each, next to each other since their paths are
relative to the file, and choose one with `--config` or `MIGRANT_CONFIG`:

```sh
migrant --config Migrant.staging.toml status
```

## Merge a branch with an earlier migration

A migration created on a branch can have an earlier timestamp than one that is
already applied, and `apply` fails rather than run it out of order. Either:

- rename its directory with a new timestamp, if no database has applied it yet.
  Every database then applies it in the same order.
- run `migrant apply --allow-out-of-order` once on each database that has the
  later one. The two must not depend on each other.

`migrant status --check` fails in CI or before a deploy when there is one.

## Squash old migrations

To replace a long history with one migration:

1. Apply every migration to every database. One that is behind can't catch up
   afterwards.
2. Replace the migration directories with one that has the whole schema, named
   with a new timestamp. [Adopt an existing database](#adopt-an-existing-database)
   has the commands to dump it.
3. On each existing database, while nothing else runs migrations, forget the old
   ones and record the new one:

   ```sh
   migrant repair
   migrant apply --fake --to schema
   ```

Keep repeatable migrations as they are.

## Change or delete an applied migration

`apply` fails once a migration it has applied is edited or deleted. If the edit
should run, write a new migration, or use `migrant redo` on a database of your own
where it is the latest one. If it shouldn't, e.g. it only changes a comment, accept
it on each database that has applied the migration:

```sh
migrant repair            # list every difference and ask
migrant repair add-email  # only this migration
```

`repair` also forgets deleted migrations. It runs no SQL, so what a deleted
migration did stays in the database. To undo that, run `apply --down` before
deleting it.

## Check migrations in CI

`migrant check migrations` checks the files of a pull request without a database
or a `Migrant.toml`. To test the SQL, apply and revert it on an empty one:

```sh
migrant apply
migrant apply --down --all
migrant apply
```

On GitHub Actions the database can be a service container. With these `options` the
steps start once it accepts connections:

```yaml
services:
  db:
    image: postgres:18
    env: { POSTGRES_PASSWORD: pass, POSTGRES_DB: app }
    ports: ["5432:5432"]
    options: --health-cmd "pg_isready -h localhost -U postgres" --health-interval 1s --health-retries 60
```

## Deploy

Run `migrant apply` once, before the new version of the application starts. The old
version is still running at that point, so a migration must not break it: add a
column in one release, and remove what it replaces in a later one.

Runs that start at the same time take turns, and the later ones find nothing to do.
`--lock-timeout SECS` bounds the wait, and `--format json` reports what ran.
`migrant status --check` exits with status 3 when the database doesn't match the
migrations.

An image with the migrations, where `Migrant.toml` has
`database_url = "env:DATABASE_URL"`:

```dockerfile
FROM jaemk/migrant:1.0.0-rc.12
COPY Migrant.toml ./
COPY migrations ./migrations
CMD ["apply"]
```

```sh
docker run --rm -e DATABASE_URL app-migrations
```

On Kubernetes, run it as a Job before the rollout, or as an init container, which
every replica runs:

```yaml
initContainers:
  - name: migrate
    image: registry.example.com/app-migrations:1.2.3
    args: ["apply", "--lock-timeout", "300"]
    env:
      - name: DATABASE_URL
        valueFrom:
          secretKeyRef: { name: app-database, key: url }
```

## Docker Compose

Apply the migrations once the database accepts connections, and start the application
after that. `Migrant.toml` has `database_url = "env:DATABASE_URL"`:

```yaml
services:
  db:
    image: postgres:18
    environment:
      POSTGRES_PASSWORD: pass
      POSTGRES_DB: app
    healthcheck:
      test: pg_isready -h localhost -U postgres
      interval: 1s
      retries: 60
  migrate:
    image: jaemk/migrant:1.0.0-rc.12
    command: apply
    volumes: [".:/project"]
    environment:
      DATABASE_URL: postgres://postgres:pass@db/app
    depends_on:
      db: { condition: service_healthy }
  app:
    build: .
    depends_on:
      migrate: { condition: service_completed_successfully }
```

Without the `-h localhost` the check passes too early, while the image still creates the
database. For MySQL it is `mysqladmin ping -h 127.0.0.1`.

`docker compose run --rm migrate status` runs another command.

## Have someone else run the SQL

When only a DBA may change the schema, or reviews the SQL first, print what
`apply` would execute on that database:

```sh
migrant apply --dry-run --sql > changes.sql
```

After they have run all of it, record the migrations, with the same files as the
script was printed from:

```sh
migrant apply --fake
```

Add `--to TAG` to both for only a part of the migrations. Printing only reads the
database, and recording needs write access to the migrations table.

The script is for `psql`, `sqlite3`, or `mysql`. Have the client stop at the first
error (`psql -v ON_ERROR_STOP=1`, `sqlite3 -bail`). A MySQL procedure or trigger
whose body has a `;` needs `delimiter` lines around it.

## Apply migrations when an application starts

Embed the migrations in the binary and apply them before serving. `apply_async`
needs the `tokio` feature and `embed_migrations!` the `embed` feature:

```rust
use migrant_lib::{embed_migrations, Config, Migrator, Settings};

async fn migrate(database_url: &str) -> migrant_lib::Result<()> {
    let config = Config::with_settings(Settings::from_url(database_url)?)
        .use_migrations(embed_migrations!("migrations"))?;
    Migrator::with_config(&config).apply_async().await?;
    Ok(())
}
```

Instances that start together take turns. An instance of the old version that
restarts after the new one has migrated fails, since the database has a migration
it doesn't know. Set `.allow_unknown_tags(true)` to let it start. Add the build
script from [Migration types](migration-types.md#embeddedmigration) so that a new
migration rebuilds the crate.

To only check instead, and migrate from a deploy step, use
[`config.check_async()` and `pending_migrations_async()`](library.md#inspecting-status).

## Test an application's migrations

Apply, revert, and apply them again on an empty database. With SQLite it can be in
memory:

```rust
use migrant_lib::{embed_migrations, Config, Direction, Migrator, Settings};

#[test]
fn migrations_apply_and_revert() -> migrant_lib::Result<()> {
    let config = Config::with_settings(Settings::configure_sqlite().memory().build()?)
        .use_migrations(embed_migrations!("migrations"))?;
    Migrator::with_config(&config).apply()?;
    Migrator::with_config(&config).direction(Direction::Down).all().apply()?;
    Migrator::with_config(&config).apply()?;
    Ok(())
}
```

Tests that need the schema can do the same and use the database through
`config.with_sqlite_connection`. On a server, create a database for each test and
pass its URL to `Settings::from_url`.
