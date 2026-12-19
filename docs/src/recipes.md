# Recipes

## Adopt an existing database

Write a first migration with the current schema, e.g. from `pg_dump --schema-only`,
so that a new database gets it too. On each database that already has the schema,
record the migration without running it:

```sh
migrant apply --fake --to baseline
```

`--to` keeps later migrations out of it. They are applied as usual afterwards.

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
   with a new timestamp.
3. On each existing database, while nothing else runs migrations, forget the old
   ones and record the new one:

   ```sql
   delete from __migrant_migrations;
   ```

   ```sh
   migrant apply --fake --to schema
   ```

Keep repeatable migrations as they are. Their rows are deleted too, so the next
`apply` runs them again.

## Check migrations in CI

`migrant check migrations` checks the files of a pull request without a database
or a `Migrant.toml`. To test the SQL, apply and revert it on an empty one:

```sh
migrant apply
migrant apply --down --all
migrant apply
```

In a deploy, `migrant status --check` exits with status 3 when the database
doesn't match the migrations, and `migrant apply --format json` reports what ran.
