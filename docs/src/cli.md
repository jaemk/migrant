# The CLI

`migrant` manages migrations that live under `<project-dir>/migrations/`, where
`project-dir` is the closest parent directory containing a `Migrant.toml`.
Applied migrations are tracked in a `__migrant_migrations` table. Commands are
run from anywhere inside the project; migrant searches upward for the config.
`migrant --config <path> <command>` (or a non-empty `MIGRANT_CONFIG=<path>`) uses that
settings file instead of searching. Relative paths in it still resolve against
its own directory.

Results are printed to stdout, and errors, warnings, and other messages to
stderr. With `--quiet` (`-q`) `apply`, `redo`, and `setup` print only errors, and
commands such as `status` only their result. `--verbose` (`-v`) adds debug
messages; `-vv` adds those of the database drivers. Both work before or after the
command.

## Project setup

`migrant init [--type <sqlite|postgres|mysql>] [--url <URL>] [--location <dir>] [--default-from-env] [--no-confirm]`
: Create a `Migrant.toml`, unless there is one already. Run interactively
  (without `--no-confirm`) it opens the file in your editor and then runs
  `setup`. For SQLite the file works as written, with the database in `app.db`. `--url` writes a `database_url` instead of a template to fill in, so
  there is nothing to edit. Keep a password out of the file and your shell
  history with `--type postgres --url env:DATABASE_URL`, which reads the variable
  whenever the file is used. `--default-from-env` seeds every value as an
  `env:VAR` reference instead of a literal (see
  [Configuration](configuration.md)).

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

`migrant check [DIR]`
: Check the migration files without connecting to a database, e.g. in CI for a
  pull request. It fails for anything that would make a run fail before its SQL
  does (a misnamed directory, a missing `up.sql`, a `.sql` file in the wrong
  place, a file that isn't UTF-8, a repeatable migration with a `down.sql`) and
  for a blank `up.sql`. A blank `down.sql` is a warning. `DIR` is the migrations
  directory to check, and then no `Migrant.toml` or `env:VAR` it refers to is
  needed. To compare with a database use `status --check`.

`migrant apply [--down] [--step <N> | --all] [--to <TAG>] [--dry-run] [--format <text|json>] [--force[=<mode>]] [--fake] [--no-sync | --lock-timeout <SECS>] [--rerun-repeatable] [--allow-unknown-tags] [--allow-out-of-order] [--allow-checksum-mismatch] [--allow-empty-up] [--allow-empty-down]`
: Apply every pending migration. `--down` reverts instead of applying, and
  defaults to a single migration. `--step N` limits either direction to N, and
  `--all` runs every remaining one (`--down --all` reverts everything).
  `--to TAG` stops at a migration, named by its full tag or by its name without
  the timestamp: going up it applies through TAG and skips repeatable
  migrations; with `--down` it reverts everything applied after TAG and leaves
  TAG applied. `--step` still bounds it. `--dry-run` prints the migrations the
  run would apply or revert and changes nothing.
  Each migration is printed with its result, then the same list as `list`.
  `--format json` prints one
  document instead, once the run ends:
  `{ schema_version, direction, entries: [{ tag, outcome, repeatable,
  duration_ms, error }], duration_ms, error }`. `outcome` is `applied` (also for
  a reverted migration), `faked`, `failed_recorded`, `failed_skipped`, or, with
  `--dry-run`, `planned`. A run that fails prints it too, with the migrations
  that finished before the failure and the message in `error`. An error before
  the run, such as an invalid `Migrant.toml`, is only on stderr.
  `--force` continues past a failed migration: bare `--force` (or
  `--force=accept-failures`) records the failed migration as applied anyway, so
  it is not retried on later runs; `--force=skip-failures` leaves it unrecorded
  and retries it on the next run. That applies later migrations ahead of it, so
  it requires `--allow-out-of-order`, as does the next run. `--fake` records the
  migration as (un)applied without running its SQL. `--no-sync` disables the cross-process advisory lock
  that is otherwise on by default for PostgreSQL/MySQL; use it when migrations
  are already serialized by an external mechanism. `--lock-timeout SECS` fails
  the run, applying nothing, when another run holds that lock for longer than
  SECS seconds; without it the run waits. On SQLite it bounds each wait for
  another connection's lock on the database. `--rerun-repeatable` re-runs
  every repeatable migration even if its SQL is unchanged. The `--allow-*` flags
  each bypass one otherwise-fatal check: an applied tag missing from the
  migration set, a migration applied out of order, an already-applied migration
  whose SQL has changed since it was recorded, applying a migration whose
  `up.sql` is blank, and reverting one whose `down.sql` is missing or blank. The
  last two only add or remove the migration's record.

`migrant redo [--all] [--format <text|json>] [--force[=<mode>]] [--no-sync | --lock-timeout <SECS>] [--rerun-repeatable] [--allow-unknown-tags] [--allow-out-of-order] [--allow-checksum-mismatch] [--allow-empty-up] [--allow-empty-down]`
: Revert the latest migration and apply it again. Useful while iterating on a
  migration you are still writing. Other pending migrations stay pending.
  `--all` reverts every applied migration and then applies every migration. It
  reverts nothing when it could not apply it again because another applied
  migration has changed or is missing. `--no-sync`
  disables the advisory lock for both the down and up runs, and `--lock-timeout`
  bounds the wait for it in each. Repeatable
  migrations are forward-only, so the down phase skips them and targets the most
  recent versioned migration instead; the up phase then re-runs a repeatable
  migration only if its SQL changed, or unconditionally with
  `--rerun-repeatable`. `redo` prints a note naming the repeatable migrations it
  will not revert. `--format json` prints `{ schema_version, down, up }`, each
  run as `apply` prints it, with `up` null when `down` failed.

`migrant repair [TAG]... [--dry-run] [--no-confirm] [--no-sync | --lock-timeout <SECS>]`
: Make the migrations table match the migration files: accept each applied
  migration whose SQL has changed, by recording its current checksum, and forget
  each one that is no longer in the migrations directory. It lists them and asks
  first, unless `--no-confirm` is given. `TAG`s limit it to those migrations, and
  `--dry-run` only lists them. No SQL is run or reverted.

## Inspect and connect

`migrant shell`
: Open a database repl. Requires the matching client on your `PATH`: `sqlite3`
  for SQLite, `psql` for PostgreSQL, and for MySQL `mysqlsh` when installed,
  falling back to the classic `mysql` client. The password is passed out of band
  (`PGPASSWORD`/`MYSQL_PWD`), never on the command line.

`migrant tui`
: Interactive terminal UI for viewing and applying migrations. It lists them like
  `status`, with the state and SQL of the selected one. Keys: `j`/`k` (or
  Down/Up) move the selection, PgUp/PgDn scroll the SQL, `u` applies the next
  migration and `d` reverts the last, `a` applies all, `D` reverts all, `t`
  applies through the selected migration or, if it is applied, reverts everything
  after it, `r` refreshes from the database, and `q` (or Esc / Ctrl-C) quits.
  `a`, `D`, and `t` show what they would run and wait for `y`. A run waits 5
  seconds for another one's lock.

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

## Exit status

| status | meaning |
| --- | --- |
| 0 | success, including a run with nothing to do |
| 1 | an error, printed to stderr |
| 2 | invalid arguments, or no command |
| 3 | `status --check` found a database that is not up to date |
| 4 | a migration failed and `--force` continued past it |

## Behavior worth knowing

- Each migration and its bookkeeping row are applied in one transaction by
  default. See [Transactions](transactions.md) and the
  `-- migrant:no-transaction` directive for DDL that cannot run in a transaction.
- Runs against PostgreSQL/MySQL take an advisory lock so concurrent `migrant`
  processes serialize. On SQLite they take turns per migration. See
  [Concurrency and locking](concurrency.md).
