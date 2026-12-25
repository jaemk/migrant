# Quickstart

A SQLite project from scratch, then [the same with a server database](#postgresql-or-mysql).
Commands work from the directory with the `Migrant.toml` and any below it.

## 1. Initialize

```sh
migrant init --url sqlite:app.db
```

This writes a `Migrant.toml` after confirming where, and runs `setup`, which
creates the database and the `__migrant_migrations` table that records what has
been applied. Without options, `migrant init` asks for the database. See
[Configuration](configuration.md) for the file format.

## 2. Create a migration

```sh
migrant new create-users --edit
```

This creates a timestamped directory under `migrations/` with empty `up.sql` and
`down.sql` files, and opens the `up.sql` in `$VISUAL` or `$EDITOR`:

```
migrations/
  20260713094500_create-users/
    up.sql
    down.sql
```

Fill them in (`migrant edit create-users --down` opens the second). Do not add
your own `begin`/`commit`: migrant wraps each migration in a transaction (see
[Transactions](transactions.md)).

```sql
-- up.sql
create table users (id integer primary key, name text not null);
```

```sql
-- down.sql
drop table users;
```

## 3. Apply

```sh
migrant apply --dry-run     # print what would run
migrant apply               # apply every pending migration
migrant list                # show what is applied
```

While you are still writing a migration, edit it and run `migrant redo` to revert
it and apply it again. Once others have applied it, write a new one instead.

```sh
migrant apply --down        # revert the most recent migration
migrant apply --down --all  # revert everything
```

Commit `Migrant.toml` and `migrations/`, and ignore the database (`app.db`) and any
`.env`.

## PostgreSQL or MySQL

Create the database first, since migrant only creates its own table in it. Keep
the password out of `Migrant.toml` by reading the URL from a variable, which can
be in a `.env` file that isn't committed:

```sh
createdb app
echo 'DATABASE_URL=postgres://me:secret@localhost/app' >> .env
migrant init --type postgres --url env:DATABASE_URL
```

For MySQL:

```sh
mysql -u root -p -e 'create database app'
echo 'DATABASE_URL=mysql://me:secret@localhost/app' >> .env
migrant init --type mysql --url env:DATABASE_URL
```

To run the database in a container, see [Docker Compose](recipes.md#docker-compose).

Everything after that is the same. `migrant shell` opens `psql`, `mysql`, or
`sqlite3` on the database, and `migrant tui` is an interactive view of the
migrations.

Next: [The CLI](cli.md) for every command, [Writing migrations](migrations.md), and
[Recipes](recipes.md) for deploying, CI, and existing databases.
