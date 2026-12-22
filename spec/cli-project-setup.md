# CLI Project Setup

init, setup, which-config, and connect-string subcommands for bootstrapping a project.

## CLIPRO-1

`migrant init` creates a `Migrant.toml` config file. Flags: `--type <sqlite|postgres|mysql>`
selects the database type, `--location <dir>` initializes in a specific directory, creating it,
`--default-from-env` seeds values as `env:VAR_NAME` references, `--no-confirm`/`-y` disables
interactive prompts. When the directory already has a `Migrant.toml` it is left alone, and `init`
is an error. A prompt with stdin closed is an error, here and in `edit`.

The sqlite template is ready to use as written, with `database_path = "app.db"`. Interactively the
template opens in the editor (CLIMIG-2) and then `setup` runs. When that fails, `init` says that the
file was written and to run `setup` after editing it. Coverage:
`init_does_not_overwrite_a_settings_file`, `init_non_interactive_creates_config`,
`init_opens_the_template_and_runs_setup`.

## CLIPRO-7

`migrant init --url <URL>` writes a file with that `database_url` (LIBRAR-6). The database type
comes from the URL, and a `--type` that disagrees is an error. `env:VAR` is written as it is and
needs `--type` (or the prompt for it), whether or not VAR is set. Interactively the editor is
skipped and `setup` runs. Coverage: `init_with_a_url`.

## CLIPRO-8

`migrant` and `migrant self` without a command print their help to stderr and exit with status 2.
Coverage: `no_command_prints_the_help`.

## CLIPRO-2

`migrant setup` verifies database credentials and creates the `__migrant_migrations`
tracking table if it does not exist. An existing table missing any current column (as
created by 0.x through 1.0.0-rc.2) is upgraded in place; see
[database-backends.md](database-backends.md) BACKEND-7. Applied tags recorded in the
legacy-truncated form (before 1.0.0-rc.3) are rewritten to the full tag; see BACKEND-8. It
prints the name of the table, and logs whether it was created or upgraded (CLIMIG-13).

## CLIPRO-3

`migrant which-config` prints the path of the active `Migrant.toml`. The active config is
found by searching upward from the current directory. When no config is found, every
subcommand except `init` (and `self`) errors with a pointer to `migrant init` rather than
starting the interactive config-creation flow. `which-config` doesn't read the file, so it works for
one that is invalid or refers to an unset variable. An error about the file's contents names it.
Coverage: `which_config_does_not_read_the_file`.

## CLIPRO-5

The global `--config <path>` (`-c`), before or after the command, selects the settings file instead
of searching; when it is absent, the `MIGRANT_CONFIG` environment variable does, unless it is empty. A relative path resolves against the
current directory, and a missing file is an error naming it. Paths inside the file still resolve
against its directory. `--config` with `init` is an error pointing at `init --location`.
Coverage: `tests/migrant.rs` `config_flag_and_env_select_the_settings_file`.

## CLIPRO-6

`migrant self completions <shell>` prints a completion script for `bash`, `zsh`, `fish`,
`elvish`, or `powershell` to stdout, or with `--path <path>` writes it to that file. Any other
shell is a usage error. It replaces `self bash-completions` ([bash-completions.md](bash-completions.md)).
Coverage: `tests/migrant.rs` `self_completions_cover_each_shell`.

## CLIPRO-4

`migrant connect-string` prints the database connection string (postgres/mysql), or the
database file path for SQLite. Only characters that a URL reserves are percent-encoded.

Coverage: `tests/migrant.rs` (kitchen_sink, no_config_errors_and_points_at_init,
init_non_interactive_creates_config, init_rejects_invalid_database_type,
setup_upgrades_legacy_migrations_table, setup_rewrites_legacy_truncated_tags) and backend
integration tests.
