# Troubleshooting

## "has changed since it was applied" (ChecksumMismatch)

The `up.sql` of an applied migration was edited. Either:

- undo the edit, and make the change in a new migration
- run `migrant redo`, if it is the latest migration, this database is yours, and
  the edit should run
- run `migrant repair`, if the edit should not run, e.g. it only changes a comment

Line endings and a byte-order mark don't count as a change.

## "was applied out of order" (MigrationOrdering)

A migration with an earlier timestamp than an applied one is pending, usually from
a merged branch. See [Merge a branch with an earlier migration](recipes.md#merge-a-branch-with-an-earlier-migration).

## "is not among the available migrations" (MigrationNotFound)

The database has applied a migration that isn't in the migrations directory. It was
deleted or renamed, or the database was migrated from another branch or a newer
version of the project. Switch to the version that has it, or restore it. If it is
gone for good, `migrant repair` removes its record, and leaves what it did in the
database.

## "has no up migration to run" (EmptyUp)

The `up.sql` is blank, as `migrant new` creates it. Write it, or a comment if there
is nothing to run.

Versions before 1.0 recorded a blank migration as applied, and its SQL is then a
change to an applied migration once it is written. If it is the latest one, remove
the record without running the `down.sql`, and apply it:

```sh
migrant apply --down --fake
migrant apply
```

## "has no down migration to run" (EmptyDown)

The `down.sql` is missing or blank, so reverting the migration would leave its
changes in place. Write it, or a comment if there is nothing to undo.
`--allow-empty-down` only removes the record.

## The server can't be reached

"Connection refused" means that nothing listens at the host and port, and "failed to
lookup address information" that the host name is wrong. Check that the server runs,
and the host and port in what `migrant connect-string` prints. In a container
`localhost` is the container itself: use the name of the database's service, or
`host.docker.internal` for one on the host.

"early eof", "Connection reset by peer", or "server disconnected" is what connecting to a
container looks like until its server has started, which takes MySQL some 20 seconds for a
new database. [Docker Compose](recipes.md#docker-compose) and
[CI](recipes.md#check-migrations-in-ci) can wait for it.

## The URL is a connection pooler's

"The migration lock is held by another server connection", and "prepared statement
"s0" already exists" or "does not exist", come from a pooler that assigns a server
connection per transaction. Use the database's
[direct URL](backends.md#connection-poolers).

If later runs wait, such a run has left the lock on a connection that the pooler keeps
open. [End that session](#a-second-migrator-seems-to-hang).

## The database does not exist

migrant creates its own table and, for SQLite, the database file. Create a
PostgreSQL or MySQL database first. MySQL reports a missing database as "Access
denied for user ... to database" when the user has no rights to it.

```sh
createdb app
mysql -u root -p -e 'create database app'
```

## The database rejects the user

"password authentication failed" and "Access denied for user" are also what a
database says about a user that doesn't exist. For some names, MySQL 8 instead
causes "Unknown authentication protocol". `migrant connect-string` prints what
migrant connects with, including the password. A password with a `$`
needs [single quotes](configuration.md#environment-variables) in a `.env` file.

To create a user that can migrate an existing database `app`:

```sh
createuser --pwprompt app
psql app -c 'grant create on schema public to app'
mysql -u root -p -e "create user 'app'@'%' identified by '<password>'; grant all on app.* to 'app'@'%'"
```

Without the grant, PostgreSQL 15 and later says "permission denied for schema public".
The owner of a database (`createdb --owner app app`) doesn't need it.

## The `__migrant_migrations` table was created by an older version

migrant 0.x through 1.0.0-rc.2 created the tracking table with a single `tag`
column. `migrant apply` (or a library run) upgrades it in place, as does
`migrant setup` (or `Config::setup()`). Applied tags are kept, in the order they
were recorded. `status`, `list`, and other commands that only read report the
error until then.

## The table "exists but is not a migrations table"

`migrations_table` names a table migrant did not create. Set it to a name nothing
else uses.

## An applied migration is not found after upgrading from 0.x

Before 1.0.0-rc.3, a migration directory such as `20260505000000_s3_storage` was
recorded as `20260505000000_s3` (the name cut at its first `_`). From rc.4 an
applied tag also matches an available migration whose legacy-truncated form it
equals, so `list` and `apply` work without changes. Run `migrant setup` (or
`Config::setup()`) once to rewrite those rows to the full tag.

If two migrations share a timestamp and a name prefix before the first `_`
(`20260505000000_s3_storage` and `20260505000000_s3_cache`), a truncated
`20260505000000_s3` cannot be attributed to either. It is not rewritten and is
reported as an unknown applied tag. Update the row by hand to the intended full
tag:

```sql
update __migrant_migrations set tag = '20260505000000_s3_storage'
where tag = '20260505000000_s3';
```

## "cannot run inside a transaction block"

migrant wraps each migration in a transaction by default. Statements like
`CREATE INDEX CONCURRENTLY` and `VACUUM` cannot run there. Put the directive at the
top of that direction's SQL:

```sql
-- migrant:no-transaction
create index concurrently users_email on users (email);
```

See [Transactions](transactions.md).

## "unknown directive"

A comment line of the migration starts with `-- migrant:` but is neither
`-- migrant:no-transaction` nor `-- migrant:repeatable`. Correct it. Versions through
1.0.0-rc.10 ignored it, so a database can have applied the migration. Run
`migrant repair` there after correcting the `up.sql`.

## A MySQL migration failed halfway

MySQL commits each DDL statement, so the ones before the failure stay, and
applying the migration again fails at the first of them. The same goes for a
`-- migrant:no-transaction` migration on any database. On MySQL the error ends with
the number of the statement that failed, e.g. `(statement 3)`, unless it was the
first. Either undo the statements before it by hand, fix the migration, and run
`migrant apply`, or run the rest by hand and record it:

```sh
migrant apply --fake --step 1
```

Add `--down` if the migration was being reverted.

One DDL statement per migration avoids this. See
[Database backends](backends.md#mysql--mariadb).

## A second migrator seems to hang

Against PostgreSQL/MySQL, migrant takes an advisory lock for the run. A second
process blocks until the first releases it. This is expected: it prevents
concurrent runs from racing. See [Concurrency and locking](concurrency.md). If a
process truly died holding the lock, the database releases it when that session
ends. PostgreSQL only notices that once the statement that was running finishes. To
find the session that has a lock, and end it with `select pg_terminate_backend(<pid>)`:

```sql
select pid, application_name, state, query from pg_stat_activity
where pid in (select pid from pg_locks where locktype = 'advisory' and granted);
```

Against SQLite, a run waits while any other connection has the database locked,
e.g. an open write transaction in your application. Use `--lock-timeout SECS` (or
`Migrator::lock_timeout`) to fail instead.

## "requires the `postgres` cargo feature"

`cargo install migrant` builds only the features it is given, so this binary lacks that
database, or with `update` in the message, `migrant self update`. The hint after the
error has the command that adds it. A [release binary](install.md#binary-releases) has
all of them.

## `migrant self update` fails with "Archive extension 'tar' not supported"

Release candidates through 1.0.0-rc.7 can't unpack a release. Replace such a binary by
hand once.

## `migrant shell` cannot find the client

`shell` runs the database's own client: `sqlite3`, `psql`, or for MySQL and MariaDB
`mysqlsh`, `mysql`, or `mariadb`. Install a matching client and make sure it is on your
`PATH`. The Docker image has none of them.

## Wrong config is picked up

migrant searches upward from the current directory for `Migrant.toml`. Run
`migrant which-config` to see which file is active.
