# CLI Migration Management

new, edit, list, apply, and redo subcommands for creating and running migrations.

## CLIMIG-1

`migrant new <tag>` generates a timestamped up/down migration file pair under the configured
migration location. `--repeatable` instead generates only an `up.sql`, seeded with the
`-- migrant:repeatable` directive (see
[repeatable-migrations.md](repeatable-migrations.md) REPEAT-10). When other migrations have the
same name after their timestamp, it warns on stderr naming each, since `apply --to <name>`
(CLIMIG-9) is then ambiguous. It doesn't connect to the database. `--edit` (`-e`) opens the new
`up.sql` in the editor (CLIMIG-2). Coverage: `new_needs_no_database`,
`edit_opens_the_named_migration`.

## CLIMIG-2

`migrant edit <tag>` opens the migration's up file in the editor; `--down` selects the down
file instead. The argument is looked up as for `apply --to` (CLIMIG-9), and when that finds nothing,
as a part of a tag. Several matches are a prompt to choose one, and none is an error.

The editor is the first of `$VISUAL` and `$EDITOR` that is not blank, else `vim` (`notepad` on
Windows). The value is split into a program and arguments at whitespace outside of quotes, with no
other shell syntax, unless it is the path of an existing file. Coverage:
`edit_opens_the_named_migration`, `editor_commands_split_into_arguments`.

## CLIMIG-3

`migrant list` displays all managed migrations, and applied ones that are missing, with the
marks and annotations of `status` (CLIMIG-6).

## CLIMIG-4

`migrant apply` applies all pending migrations by default. Flags: `--step N` applies exactly
N migrations instead of all of them; `--down` reverses direction (unapplies) and defaults to
a single step unless `--step N` is also given; `--fake` marks migrations applied/unapplied
without executing their SQL. `--force[=<mode>]` continues past failed migrations: bare
`--force` (or `--force=accept-failures`) records a failed migration as applied so it is not
retried; `--force=skip-failures` leaves it unrecorded, skips it for the rest of the run, and
retries it on the next run, and is a usage error without `--allow-out-of-order` (MIGRATOR-3).

## CLIMIG-8

`migrant apply --all` runs every remaining migration in the chosen direction, so
`apply --down --all` reverts every applied versioned migration. Going up it matches the
default. `--all` conflicts with `--step`. It has no short form, which would make reverting everything
`apply -da`. Coverage: `apply_down_all_reverts_everything`.

## CLIMIG-9

`migrant apply --to TAG` runs `Migrator::target` (MIGRATOR-11). TAG is a full tag, or the name
after the timestamp when exactly one migration has it; a name shared by several migrations is
an error listing them, and one that no migration has is an error listing the tags that contain it.
`--to` conflicts with `--all` and combines with `--step` and `--down`.
Coverage: `tests/migrant.rs` `apply_to_stops_at_the_named_migration`.

## CLIMIG-10

`migrant apply --dry-run` prints `Would apply: <tag>` (or `Would revert: <tag>` with `--down`)
for each migration `Migrator::plan` (MIGRATOR-12) selects, marking repeatable ones, or
`Nothing to apply`/`Nothing to revert`. It changes nothing and conflicts with `--fake` and
`--force`. Coverage: `tests/migrant.rs` `apply_dry_run_prints_the_plan_without_applying`.

## CLIMIG-5

`migrant redo` unapplies the latest migration, then applies it again with `Migrator::only`
(MIGRATOR-14), whether or not an earlier migration is pending or a later one is applied. The up half
also covers the repeatable migrations (REPEAT-4). `--step N` covers the latest N migrations. `--all`
reverts every applied migration and then applies every migration, and conflicts with `--step`.
Down-migrations run in reverse application order.

It fails before reverting anything when the plan of the down half fails, or for what would fail the
up half: another applied migration that is missing or has changed, or a migration to apply whose
`up.sql` is blank, unless `--allow-unknown-tags`, `--allow-checksum-mismatch`, or `--allow-empty-up`
is given, or one that `FileMigration::validate()` rejects (MIGTYPE-18). With `--all` the last two include
pending migrations. With nothing applied it prints
`Nothing to redo`.

`--dry-run` makes the same checks and prints the plan of each half as in CLIMIG-10, that of the up half
from `Migrator::plan_after` (MIGRATOR-18). It changes nothing and conflicts with `--force`. Coverage:
`redo_applies_what_it_reverted`, `redo_reverts_nothing_when_it_could_not_apply_it_again`,
`redo_covers_the_latest_migrations_and_has_a_dry_run`.

`redo` warns when it will not revert applied repeatable migrations (see
[repeatable-migrations.md](repeatable-migrations.md) REPEAT-13).

## CLIMIG-6

`migrant status` reports every managed migration with its applied/pending state plus summary
counts (total, applied, pending, drifted, missing, out_of_order). `pending`, per row and in the summary, means the
next `apply` runs it: a migration with no row yet, or an applied repeatable migration whose
SQL changed (counted in both `applied` and `pending`). `--format text` (the default) prints a
summary line followed by a `[✓]`/`[ ]` row per migration; a repeatable migration is annotated
`(repeatable)` and, when due to re-run, marked `[~]` with `(repeatable, will re-run)`. A
drifted migration (DRIFT-7) is annotated `(changed since applied)`, and one applied while an
earlier migration is not `(applied out of order)`. An applied migration that is not among the
managed ones (LIBRAR-15) is listed after them, marked `[!]` with
`(applied, not in migrations)`. The summary line reports the drifted, missing, and
out-of-order counts only when they are non-zero. `--format json` prints the same data as
pretty-printed JSON
(`{ schema_version, total, applied, pending, drifted, missing, out_of_order, migrations:
[{ tag, applied, repeatable, pending, drifted, missing, out_of_order, applied_at, checksum,
recorded_checksum }] }`, `applied_at` in unix seconds) for scripting. `schema_version` is 1, and
changes only when a field is removed or changes meaning. `--check` prints the
report as usual, then exits with status 3 (and no error message) when a migration is pending,
drifted, out of order, or missing, except a missing repeatable one, which runs ignore
(REPEAT-5); other failures still exit 1. `status`, `list`, and `tui` render rows through
`StatusRow`. Coverage: `status_check_exits_3_when_out_of_date`,
`status_and_list_show_an_applied_migration_that_is_missing`.

## CLIMIG-11

`list`, `status`, `apply`, and `redo` warn on stderr when the migrations directory doesn't
exist, and otherwise treat it as empty. Coverage: `migrations_directory_problems_are_reported`.

## CLIMIG-14

Exit status: 0 for success (including nothing to do), 1 for an error, 2 for invalid arguments, 3
when `status --check` finds a database that is not up to date, and 4 when an `apply` or either half
of a `redo` continued past a failed migration under `--force`, after the run completes. 3 and 4
print no further error message. Coverage: `status_check_exits_3_when_out_of_date`,
`force_modes_through_the_cli`, `run_output_and_verbosity`.

## CLIMIG-13

`apply` and `redo` print `Applying: <tag>`, `Re-applying: <tag>` (a repeatable migration with a
row), or `Reverting: <tag>` to stdout as each migration starts, through `Migrator::on_progress`
(MIGRATOR-4), and its result on the same line: `✓`, `✓ (fake)`, `✗` (the run aborts),
`✗ (recorded)`, or `✗ (skipped)`. A failure that `--force` continues past is also printed to
stderr with its error. The `list` output follows, once after both runs of `redo`. When `apply` ran
nothing, `Nothing to apply` or `Nothing to revert` comes before it.

Records the library and CLI log at `info` and above go to stderr, warnings prefixed `Warning: `
and printed once per command, except the migrator's own, which the above covers. The global
`--quiet`/`-q` limits them to errors, and drops what `apply`, `redo`, `setup`, and the list after
`new` print to stdout; output that is a command's purpose stays. The global `--verbose`/`-v` adds
`debug`, and twice, `trace` and other crates' records. They conflict. `tui` logs nothing.
Coverage: `run_output_and_verbosity`, `force_modes_through_the_cli`.

## CLIMIG-15

`apply --format json` and `redo --format json` print one JSON document to stdout when the run ends,
in place of the progress and list of CLIMIG-13, and of the plan with `--dry-run`. `apply` prints
`{ schema_version, direction, entries, duration_ms, error }`, with entries as `ReportEntry`
serializes (LIBRAR-18). When an error ends the run, `error` is its message, `entries` has the
migrations that finished before it, and the error is also printed to stderr with exit status 1.
`redo` prints `{ schema_version, down, up }`, `up` being null when the down run failed, or when the
checks of CLIMIG-5 did, whose message is then the `error` of `down`. `schema_version` is 1, and
changes as in CLIMIG-6. An error before the run, such as an invalid settings file, prints no
document. One from connecting to the database is part of the run.
Coverage: `runs_print_json`.

## CLIMIG-16

`migrant check [DIR]` validates the migrations in DIR, or in the configured migration location,
without connecting to a database. With DIR it reads no settings file. It fails with status 1 for a
missing directory, for the first error of discovery (MIGTYPE-12), and after listing every migration
that has a blank `up.sql` or that `FileMigration::validate()` rejects (MIGTYPE-18): a file that can't be
read as UTF-8, an unknown directive, or a repeatable declaration that is rejected (REPEAT-7).
A blank `down.sql` is a warning. Coverage: `check_validates_migration_files_without_a_database`.

## CLIMIG-17

`apply` and `redo` accept `--allow-empty-up`, which sets `Migrator::allow_empty_up` (MIGRATOR-15)
for the up run. Without it, `Error::EmptyUp` is followed by a `hint:` line naming the flag and the
alternative of writing the `up.sql`. Coverage: `applying_a_blank_up_file_needs_the_flag`.

## CLIMIG-12

`apply` and `redo` accept `--allow-empty-down`, which sets `Migrator::allow_empty_down`
(MIGRATOR-13) for the down run. Without it, `Error::EmptyDown` is followed by a `hint:` line
naming the flag and the alternative of writing a `down.sql`. Coverage:
`reverting_an_empty_down_needs_the_flag`.

## CLIMIG-18

`migrant repair [TAG]...` lists what `Config::repairs` finds (MIGRATOR-16) as `Accept: <tag>` and
`Forget: <tag>` lines, asks for confirmation, and makes the repairs. A TAG, a full tag or the name
after the timestamp, limits it to that migration, and is an error when it doesn't need a repair. So
is a name shared by several migrations that need one, listing them. `--no-confirm`/`-y` doesn't ask, `--dry-run` only lists, and `--no-sync` and
`--lock-timeout` are as for `apply`. Any answer but `y` or `yes` changes nothing and exits with status 1.
Coverage: `repair_accepts_changes_and_forgets_deleted_migrations`.

## CLIMIG-19

`migrant apply --dry-run --sql` prints the SQL that the run would execute in place of the list of
migrations, in order, as a script for the database's client. Each migration starts with a comment
naming it, has its last statement ended with `;`, and is between `begin;` (`start transaction;` on
MySQL) and `commit;` if the run would wrap it in a transaction. A comment that ends in `;` doesn't end
the statement before it. On Postgres, `reset search_path;` follows one that mentions it and `reset role;`
one that may set the role, and on MySQL, a `use` of the configured database follows one that has a
`use`, since a run restores them (TXN-10). The script doesn't have migrant's own statements, so running it does
not record the migrations. With nothing to run it is only a comment. `--sql` without `--dry-run`, or
with `--format`, is a usage error. Coverage: `apply_dry_run_sql_prints_a_script`,
`scripts_end_their_last_statement`, `use_statements_are_found`, `role_changes_are_found`, and
`tests/server_dbs.rs`.

## CLIMIG-20

Output that can't be written because its reader is gone is dropped, and the command goes on, so
`apply | head` applies every migration. Any other failure to write to stdout is an error at the end,
with exit status 1. Coverage: `closed_output_does_not_stop_a_run`.

## CLIMIG-21

`check --format json` prints `{ schema_version, valid, migrations: [{ tag, problems, warnings }] }` in
place of the messages of CLIMIG-16. A missing directory or an error of discovery prints no document.
`repair --format json` prints `{ schema_version, repairs, repaired, error }`, with `repairs` as `Repair`
serializes (LIBRAR-18). `repaired` is true when repairs were made. It doesn't ask, so without
`--no-confirm` or `--dry-run` it is a usage error. In both, an error is also printed to stderr with
exit status 1, and `schema_version` is 1 and changes as in CLIMIG-6. Coverage: `check_prints_json`,
`repair_prints_json`.

## CLIMIG-7

`apply` and `redo` accept `--allow-unknown-tags`, `--allow-out-of-order`, and
`--allow-checksum-mismatch`, all off by default. `--allow-unknown-tags` permits a run when the
database has an applied tag not present in the defined migration set, instead of erroring.
`--allow-out-of-order` permits a run to apply migrations out of their defined order, instead of
erroring. `--allow-checksum-mismatch` permits a run when an already-applied migration's SQL has
changed since it was recorded (see [checksum-drift-detection.md](checksum-drift-detection.md)),
instead of erroring. When a run fails one of these checks, the CLI prints a `hint:` line after the
error saying how to resolve it, and naming the flag that opts out. So do a database error for SQL
that can't run in a transaction, naming the `-- migrant:no-transaction` directive, and one for a
database that doesn't exist, a server that can't be reached or is still starting, a user it rejects,
a mysql migration that failed after its first statement, a `delimiter` line, a mysql cluster that
prohibits the lock, the URL of a connection pooler or for another client, or a root certificate in
`database_params` (`sql_that_needs_no_transaction_has_a_hint`, `database_errors_have_hints`, and
`a_server_that_is_not_up_has_a_hint`, `a_url_for_another_client_has_a_hint`, and
`a_root_certificate_among_the_parameters_has_a_hint` in `tests/server_dbs.rs`).

Coverage: `tests/migrant.rs` (kitchen_sink, new_rejects_invalid_tag,
apply_fake_records_without_running, force_modes_through_the_cli, status_reports_text_and_json),
backend integration tests, unit tests in `migrant_lib/src/ops.rs` and `src/status.rs`.
