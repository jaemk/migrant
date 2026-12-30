# The CLI

`migrant` manages migrations that live under `<project-dir>/migrations/`, where
`project-dir` is the closest parent directory containing a `Migrant.toml`.
Applied migrations are tracked in a `__migrant_migrations` table. Commands are
run from anywhere inside the project; migrant searches upward for the config.
`migrant --config <path> <command>` (or a non-empty `MIGRANT_CONFIG=<path>`) uses that
settings file instead of searching. Relative paths in it still resolve against
its own directory. `-c` is short for `--config`, which can also follow the command.

Results are printed to stdout, and errors, warnings, and other messages to
stderr. With `--quiet` (`-q`) `apply`, `redo`, and `setup` print only errors, and
commands such as `status` only their result. `--verbose` (`-v`) adds debug
messages; `-vv` adds those of the database drivers. Both work before or after the
command.

## Project setup

`migrant init [--type <sqlite|postgres|mysql>] [--url <URL>] [--location <dir>] [--default-from-env] [--no-confirm]`
: Create a `Migrant.toml`, unless there is one already, and run `setup`. It asks
  for what isn't given: where to put the file, the database type, and the SQLite
  file or the URL of the server. Without a URL it opens a template in your editor,
  with separate settings to fill in. `--no-confirm` (`-y`) asks nothing and only
  writes the file. Keep a password out of the file and your shell history with
  `--type postgres --url env:DATABASE_URL`, which reads the variable whenever the
  file is used. `--default-from-env` writes every setting as an `env:VAR`
  reference (see [Configuration](configuration.md)).

`migrant setup`
: Verify database credentials and create the `__migrant_migrations` table if it
  is missing. A table created by migrant 0.x through 1.0.0-rc.2 (a single `tag`
  column) is upgraded in place to the current schema, keeping its applied tags.
  Applied tags recorded before 1.0.0-rc.3, which cut a timestamped name at its
  first `_` (`20260505000000_s3` for `20260505000000_s3_storage`), are rewritten
  to the full tag. An ambiguous truncated tag is left as is.

`migrant which-config`
: Print the path of the active `Migrant.toml`, without reading it.

`migrant connect-string`
: Print the connection string (server databases) or the database file path
  (SQLite).

## Migrations

`migrant new <tag> [--repeatable] [--edit]`
: Generate a timestamped `<stamp>_<tag>/` directory with empty `up.sql` and
  `down.sql`. Tags may contain `[a-z0-9-]`. `--repeatable` instead writes only an
  `up.sql`, seeded with the `-- migrant:repeatable` directive, for a migration
  that re-runs whenever its SQL changes (see
  [Writing migrations](migrations.md)). Warns when another migration has the
  same name, since `apply --to` then needs the full tag. `--edit` (`-e`) opens
  the `up.sql` in your editor.

`migrant edit <tag> [--down]`
: Open the `up.sql` (or `down.sql` with `--down`) of a migration in `$VISUAL`,
  else `$EDITOR`, else `vim` (`notepad` on Windows). The variable can have
  arguments, e.g. `code --wait`. `<tag>` is a full tag, its name without the
  timestamp, or any part of a tag, with a choice when several match.

`migrant list`
: List the migrations with the same marks and annotations as `status`.

`migrant status [--format <text|json>] [--check]`
: Report every managed migration with its applied/pending state and summary
  counts. `--format text` (the default) prints a summary line plus a
  `[✓]`/`[ ]`/`[~]`/`[!]` row per migration; `--format json` prints the same
  data as JSON for scripting:
  `{ schema_version, total, applied, pending, drifted, missing, out_of_order,
  migrations: [{ tag, applied, repeatable, pending, drifted, missing,
  out_of_order, applied_at, checksum, recorded_checksum }] }`, with `applied_at` in unix seconds and
  `schema_version` 1 until a field is removed or changes meaning. `pending`
  means the next `apply` runs it. A repeatable migration is annotated, and marked
  `[~]` when it is due to re-run (counted as both applied and pending). An
  applied migration whose SQL changed is annotated `(changed since applied)`, and
  one applied while an earlier migration is not, `(applied out of order)`. An
  applied migration that is not in the migrations directory is listed last,
  marked `[!]`. `--check` exits with status 3 when anything is pending or `apply`
  would fail one of its consistency checks, for CI and deploy gates.

`migrant check [DIR] [--format <text|json>]`
: Check the migration files without connecting to a database, e.g. in CI for a
  pull request. It fails for anything that would make a run fail before its SQL
  does (a misnamed directory, a missing `up.sql`, a `.sql` file in the wrong
  place, a file that isn't UTF-8, an unknown `-- migrant:` directive, a repeatable
  migration with a `down.sql`) and for a blank `up.sql`. A blank `down.sql` is a warning. `DIR` is the migrations
  directory to check, and then no `Migrant.toml` or `env:VAR` it refers to is
  needed. To compare with a database use `status --check`. `--format json` is
  described [below](#json-output).

`migrant apply [options]`
: Apply every pending migration, or revert with `--down`. Each migration is
  printed with its result, then the same list as `list`.

| option | |
| --- | --- |
| `--down`, `-d` | revert instead of applying. Reverts one migration by default |
| `--step N` | run at most N migrations |
| `--all` | run every remaining migration. `--down --all` reverts everything |
| `--to TAG` | stop at a migration, given by its full tag or its name without the timestamp. Going up, apply through TAG and skip repeatable migrations. With `--down`, revert everything applied after TAG |
| `--dry-run` | print what would run, and change nothing |
| `--dry-run --sql` | print the SQL that would run, as a script. It doesn't record the migrations, see [Have someone else run the SQL](recipes.md#have-someone-else-run-the-sql) |
| `--format json` | print one document when the run ends, see [below](#json-output) |
| `--fake` | record the migration as applied or reverted without running its SQL |
| `--force[=MODE]` | continue past a failed migration. `accept-failures` (the default) records it as applied. `skip-failures` leaves it to the next run, and needs `--allow-out-of-order`, as does the next run |
| `--rerun-repeatable` | run every repeatable migration, also one whose SQL is unchanged |
| `--lock-timeout SECS` | fail when another run holds the lock for longer, instead of waiting. On SQLite, when another connection has the database locked |
| `--no-sync` | don't take the lock (PostgreSQL and MySQL), when something else keeps runs apart |

Each of these flags bypasses a check that otherwise fails the run:

| flag | allows |
| --- | --- |
| `--allow-unknown-tags` | an applied migration that is not in the migrations directory |
| `--allow-out-of-order` | an applied migration that comes after a pending one |
| `--allow-checksum-mismatch` | an applied migration whose SQL has changed |
| `--allow-empty-up` | applying a migration whose `up.sql` is blank, which only adds its record |
| `--allow-empty-down` | reverting a migration whose `down.sql` is missing or blank, which only removes its record |

See [Troubleshooting](troubleshooting.md) for what to do about each one.

`migrant redo [--step N | --all] [--dry-run] [options]`
: Revert the latest migration and apply it again, while you are still writing it.
  Other pending migrations stay pending. `--step N` does the latest N, and
  `--all` reverts every applied migration and then applies every migration.
  `--dry-run` prints what both halves would run, and changes nothing. It reverts nothing when another applied
  migration has changed or is missing, or a migration it would apply has a blank
  `up.sql` or an unknown directive, since it could not finish. Takes the
  `--format`, `--force`, `--rerun-repeatable`, `--lock-timeout`, `--no-sync`, and
  `--allow-*` options of `apply`. Repeatable migrations are not reverted, which it
  prints a note about, and one is only run again when its SQL changed or with
  `--rerun-repeatable`.

`migrant repair [TAG]... [--dry-run] [--no-confirm] [--format <text|json>] [--no-sync | --lock-timeout <SECS>]`
: Make the migrations table match the migration files: accept each applied
  migration whose SQL has changed, by recording its current checksum, and forget
  each one that is no longer in the migrations directory. It lists them and asks
  first, unless `--no-confirm` (`-y`) is given. `TAG`s, full tags or names without
  the timestamp, limit it to those migrations, and `--dry-run` only lists them. No
  SQL is run or reverted. `--format json` is described [below](#json-output), and
  needs `--no-confirm` or `--dry-run`.

## Inspect and connect

`migrant shell`
: Open a database repl with the project's settings. It needs the client on your `PATH`:
  `sqlite3` for SQLite, `psql` for PostgreSQL, and the first one found of `mysqlsh`, `mysql`,
  and `mariadb` for MySQL and MariaDB. The password is never on the command line (on Windows,
  `mysqlsh` asks for it). To verify the server, MySQL's clients need an `ssl_cert_file`.
  MariaDB's client can't require TLS without verifying the server, so for `ssl-mode=REQUIRED`
  it connects without TLS when the server has none, after a warning.

`migrant tui`
: Interactive terminal UI for viewing and applying migrations. It lists them like
  `status`, with the state and SQL of the selected one. Keys: `j`/`k` (or
  Down/Up) move the selection, `g`/`G` (or Home/End) select the first and last,
  PgUp/PgDn scroll the SQL, `u` applies the next
  migration and `d` reverts the last, `a` applies all, `D` reverts all, `t`
  applies through the selected migration or, if it is applied, reverts everything
  after it, `r` refreshes from the database, and `q` (or Esc / Ctrl-C) quits.
  All but `u` show what they would run and wait for `y`, and run nothing if that has
  changed by then. Quitting during a run takes effect when it ends. A run waits 5 seconds for another one's lock.

## Maintenance

`migrant self update [--no-confirm]`
: Replace the running binary with the latest GitHub release, or prerelease if it
  is one. Only works when the
  binary was built with the `update` feature (release binaries are; a plain
  `cargo install` is not).

`migrant self completions <bash|zsh|fish|elvish|powershell> [--path <path>]`
: Print a completion script for the shell to stdout, or write it to `--path`.
  e.g. `migrant self completions zsh --path ~/.zfunc/_migrant` or
  `migrant self completions fish --path ~/.config/fish/completions/migrant.fish`.

## JSON output

`apply --format json` prints, in place of everything else on stdout:

```json
{
  "schema_version": 1,
  "direction": "up",
  "entries": [
    {
      "tag": "20260713094500_create-users",
      "outcome": "applied",
      "repeatable": false,
      "duration_ms": 3,
      "error": null
    }
  ],
  "duration_ms": 12,
  "error": null
}
```

`outcome` is `applied` (also for a reverted migration), `faked`,
`failed_recorded`, `failed_skipped`, or, with `--dry-run`, `planned`. A run that
fails prints it too, with the migrations that finished before the failure and the
message in `error`. An error before the run, such as an invalid `Migrant.toml`, is
only on stderr.

`redo --format json` prints `{ schema_version, down, up }`, each run as above, with
`up` null when `down` failed, also when it reverted nothing because it could not
finish. With `--dry-run` the outcomes are `planned`.

`check --format json` prints
`{ schema_version, valid, migrations: [{ tag, problems, warnings }] }`, with the
messages of each migration as lists of strings. `valid` is false, and the exit
status 1, when any has a problem. When the migrations directory is missing or has a
misnamed or misplaced file, the error is only on stderr.

`repair --format json` prints `{ schema_version, repairs, repaired, error }`. Each
of `repairs` is `{ action: "accept_change", tag, recorded, current }`, with the two
checksums, or `{ action: "forget", tag }`. `repaired` is whether they were made: it
is false with `--dry-run`, when there are none, and when they failed with the
message in `error`.

`schema_version` is 1 until a field is removed or changes meaning.

## Exit status

| status | meaning |
| --- | --- |
| 0 | success, including a run with nothing to do |
| 1 | an error, printed to stderr |
| 2 | invalid arguments, or no command |
| 3 | `status --check` found a database that is not up to date |
| 4 | a migration failed and `--force` continued past it |

`migrant shell` exits with the status of the client that it opens.

## Compatibility

Commands, options, exit statuses, `Migrant.toml` keys, and `-- migrant:` directives keep working
through 1.x. A minor release can add to them, and to the JSON output. The text output can change in any
release, so scripts should read the JSON output or the exit status.

## Behavior worth knowing

- Each migration and its bookkeeping row are applied in one transaction by
  default. See [Transactions](transactions.md) and the
  `-- migrant:no-transaction` directive for DDL that cannot run in a transaction.
- A command named as in other tools, e.g. `migrant up` or `migrant rollback`, is an
  error that names the one that does it.
- Runs against PostgreSQL/MySQL take an advisory lock so concurrent `migrant`
  processes serialize. On SQLite they take turns per migration. See
  [Concurrency and locking](concurrency.md).
