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

In a deploy, `migrant status --check` exits with status 3 when the database
doesn't match the migrations, and `migrant apply --format json` reports what ran.
