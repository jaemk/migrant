use clap::{Arg, ArgAction, ArgGroup, Command};

/// `--force[=<mode>]`: continue past failed migrations.
/// Bare `--force` means `accept-failures` (record the failed migration as
/// applied); `--force=skip-failures` continues without recording so the
/// migration is retried on the next run.
fn force_arg() -> Arg {
    Arg::new("force")
        .long("force")
        .num_args(0..=1)
        .require_equals(true)
        .value_parser(["accept-failures", "skip-failures"])
        .default_missing_value("accept-failures")
        .value_name("mode")
        .requires_if("skip-failures", "allow-out-of-order")
        .help(
            "Continue past failed migrations, and exit with status 4 if there were any. \
             `accept-failures` (the default) records a failed migration as applied; \
             `skip-failures` leaves it unrecorded so it is retried on the next run, and \
             requires `--allow-out-of-order`, since later migrations are applied ahead of it",
        )
}

/// `--no-sync`: disable the cross-process advisory lock (postgres/mysql).
fn no_sync_arg() -> Arg {
    Arg::new("no-sync")
        .long("no-sync")
        .action(ArgAction::SetTrue)
        .help(
            "Disable the cross-process advisory lock (postgres/mysql). Use only when \
             migration runs are serialized by an external mechanism",
        )
}

/// `--lock-timeout SECS`: stop waiting for the advisory lock, or a locked sqlite
/// database, after SECS.
fn lock_timeout_arg() -> Arg {
    Arg::new("lock-timeout")
        .long("lock-timeout")
        .value_name("SECS")
        .value_parser(clap::value_parser!(u64))
        .conflicts_with("no-sync")
        .help(
            "Fail if another run holds the advisory lock (postgres/mysql), or another \
             connection has the database locked (sqlite), for longer than SECS seconds, \
             instead of waiting",
        )
}

/// `--allow-unknown-tags`: tolerate applied tags absent from the available set.
fn allow_unknown_tags_arg() -> Arg {
    Arg::new("allow-unknown-tags")
        .long("allow-unknown-tags")
        .action(ArgAction::SetTrue)
        .help(
            "Tolerate applied migration tags that are not among the available migrations, \
             instead of aborting",
        )
}

/// `--allow-out-of-order`: tolerate applied migrations out of definition order.
fn allow_out_of_order_arg() -> Arg {
    Arg::new("allow-out-of-order")
        .long("allow-out-of-order")
        .action(ArgAction::SetTrue)
        .help(
            "Tolerate an applied migration that is out of order relative to definition \
             order, instead of aborting",
        )
}

/// `--rerun-repeatable`: re-run repeatable migrations even if their SQL is unchanged.
fn rerun_repeatable_arg() -> Arg {
    Arg::new("rerun-repeatable")
        .long("rerun-repeatable")
        .action(ArgAction::SetTrue)
        .help(
            "Re-run every repeatable migration even if its SQL has not changed, instead of \
             only the ones whose checksum differs",
        )
}

/// `--allow-checksum-mismatch`: tolerate an already-applied migration whose SQL changed.
fn allow_checksum_mismatch_arg() -> Arg {
    Arg::new("allow-checksum-mismatch")
        .long("allow-checksum-mismatch")
        .action(ArgAction::SetTrue)
        .help(
            "Tolerate an already-applied migration whose current checksum no longer matches \
             the recorded one, instead of aborting",
        )
}

/// `--allow-empty-down`: revert a migration that has nothing to run.
fn allow_empty_down_arg() -> Arg {
    Arg::new("allow-empty-down")
        .long("allow-empty-down")
        .action(ArgAction::SetTrue)
        .help(
            "Revert a migration whose down.sql is missing or blank by only removing its record, \
             instead of aborting",
        )
}

/// `--allow-empty-up`: apply a migration that has nothing to run.
fn allow_empty_up_arg() -> Arg {
    Arg::new("allow-empty-up")
        .long("allow-empty-up")
        .action(ArgAction::SetTrue)
        .help("Apply a migration whose up.sql is blank by only recording it, instead of aborting")
}

const RUN_FORMAT_HELP: &str =
    "Output format. `json` prints only what the run did, once it ends, including when it fails";

/// `--format <text|json>`
fn format_arg(help: &'static str) -> Arg {
    Arg::new("format")
        .long("format")
        .short('f')
        .value_parser(["text", "json"])
        .default_value("text")
        .value_name("format")
        .help(help)
}

pub fn build_cli() -> Command {
    Command::new("migrant")
        .version(env!("CARGO_PKG_VERSION"))
        .author("James K. <james@kominick.com>")
        .about("Postgres/SQLite/MySQL migration manager")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("config")
                .long("config")
                .short('c')
                .global(true)
                .value_name("PATH")
                .help(
                    "Settings file to use instead of searching for `Migrant.toml` upward from \
                     the current directory. Also read from `MIGRANT_CONFIG`",
                ),
        )
        .arg(
            Arg::new("quiet")
                .long("quiet")
                .short('q')
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print only errors and the output that a command is for"),
        )
        .arg(
            Arg::new("verbose")
                .long("verbose")
                .short('v')
                .global(true)
                .action(ArgAction::Count)
                .conflicts_with("quiet")
                .help("Print debug messages to stderr. Give it twice for the database drivers' too"),
        )
        .after_help(
            "Exit status:\n  \
             0  success\n  \
             1  error\n  \
             2  invalid arguments\n  \
             3  `status --check` found a database that is not up to date\n  \
             4  a migration failed and `--force` continued past it",
        )
        .subcommand(
            Command::new("self")
                .about("Self referential things")
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("update")
                        .about("Update to the latest binary release, replacing this binary")
                        .arg(
                            Arg::new("no_confirm")
                                .help("Skip download/update confirmation")
                                .long("no-confirm")
                                .short('y')
                                .action(ArgAction::SetTrue),
                        ),
                )
                .subcommand(
                    Command::new("completions")
                        .about("Print shell completions to stdout, or write them to --path")
                        .arg(
                            Arg::new("shell")
                                .required(true)
                                .value_parser(clap::value_parser!(clap_complete::Shell))
                                .help("Shell to generate completions for"),
                        )
                        .arg(
                            Arg::new("path")
                                .long("path")
                                .value_name("PATH")
                                .value_parser(clap::value_parser!(std::path::PathBuf))
                                .help("Write the completions to PATH instead of stdout"),
                        ),
                ),
        )
        .subcommand(
            Command::new("init")
                .about("Initialize project config")
                .arg(
                    Arg::new("type")
                        .long("type")
                        .short('t')
                        .value_parser(["sqlite", "postgres", "mysql"])
                        .help("Database type. Taken from `--url` if absent"),
                )
                .arg(
                    Arg::new("url")
                        .long("url")
                        .value_name("URL")
                        .help(
                            "Connect with URL, written to the file as `database_url`. \
                             `env:VAR` reads it from VAR whenever the file is used, and needs \
                             `--type`",
                        ),
                )
                .arg(
                    Arg::new("location")
                        .long("location")
                        .short('l')
                        .help("Directory to initialize in"),
                )
                .arg(
                    Arg::new("default-from-env")
                        .long("default-from-env")
                        .action(ArgAction::SetTrue)
                        .help("Whether to default all settings file values to `env:VAR` form"),
                )
                .arg(
                    Arg::new("no-confirm")
                        .long("no-confirm")
                        .short('y')
                        .action(ArgAction::SetTrue)
                        .help("Disable interactive prompts"),
                ),
        )
        .subcommand(Command::new("setup").about("Setup migration table"))
        .subcommand(
            Command::new("connect-string")
                .about("Print out the connection string for server databases (postgres/mysql), or file-path for sqlite"),
        )
        .subcommand(
            Command::new("list").about("List status of applied and available migrations"),
        )
        .subcommand(
            Command::new("status")
                .about("Report the applied/pending status of every managed migration")
                .arg(format_arg("Output format"))
                .arg(
                    Arg::new("check")
                        .long("check")
                        .action(ArgAction::SetTrue)
                        .help(
                            "Exit with status 3 when a migration is pending, changed since it \
                             was applied, applied out of order, or applied but not in the \
                             migrations directory",
                        ),
                ),
        )
        .subcommand(
            Command::new("check")
                .about(
                    "Check the migration files without connecting to a database: names, missing \
                     or blank files, and the rules for repeatable migrations",
                )
                .arg(
                    Arg::new("dir")
                        .value_name("DIR")
                        .value_parser(clap::value_parser!(std::path::PathBuf))
                        .help(
                            "Migrations directory to check, without reading a settings file. \
                             Defaults to the `migration_location` of the settings file",
                        ),
                )
                .arg(format_arg("Output format")),
        )
        .subcommand(
            Command::new("apply")
                .about(
                    "Applies pending migrations. Default direction is up, applying all pending \
                     migrations in one run; use `-d/--down` to revert the latest applied \
                     migration instead, or `--step N` to limit either direction to N \
                     migrations.",
                )
                .arg(
                    Arg::new("down")
                        .long("down")
                        .short('d')
                        .action(ArgAction::SetTrue)
                        .help("Applies `down.sql` migrations"),
                )
                .arg(
                    Arg::new("step")
                        .long("step")
                        .value_parser(clap::value_parser!(u64).range(1..))
                        .value_name("N")
                        .help(
                            "Apply at most N migrations in the chosen direction, stopping early \
                             if none remain",
                        ),
                )
                .arg(
                    Arg::new("all")
                        .long("all")
                        .action(ArgAction::SetTrue)
                        .conflicts_with("step")
                        .help(
                            "Run every remaining migration in the chosen direction (the default \
                             going up); with `--down`, revert every applied migration",
                        ),
                )
                .arg(
                    Arg::new("to")
                        .long("to")
                        .value_name("TAG")
                        .conflicts_with("all")
                        .help(
                            "Stop at migration TAG (a full tag, or its name without the \
                             timestamp). Going up, apply through TAG and skip repeatable \
                             migrations; with `--down`, revert everything applied after TAG",
                        ),
                )
                .arg(force_arg())
                .arg(
                    Arg::new("fake")
                        .long("fake")
                        .action(ArgAction::SetTrue)
                        .help("Updates the migration table without running the migration"),
                )
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .conflicts_with_all(["fake", "force"])
                        .help(
                            "Print the migrations this run would apply or revert, without \
                             running or recording them",
                        ),
                )
                .arg(
                    Arg::new("sql")
                        .long("sql")
                        .action(ArgAction::SetTrue)
                        .requires("dry-run")
                        .conflicts_with("format")
                        .help(
                            "With `--dry-run`, print the SQL that the run would execute, as a \
                             script. It doesn't record the migrations",
                        ),
                )
                .arg(format_arg(RUN_FORMAT_HELP))
                .arg(no_sync_arg())
                .arg(lock_timeout_arg())
                .arg(rerun_repeatable_arg())
                .arg(allow_unknown_tags_arg())
                .arg(allow_out_of_order_arg())
                .arg(allow_checksum_mismatch_arg())
                .arg(allow_empty_up_arg())
                .arg(allow_empty_down_arg()),
        )
        .subcommand(
            Command::new("redo")
                .about(
                    "Revert the latest migration and apply it again. `--step N` does the latest N, \
                     and `--all` every one",
                )
                .arg(
                    Arg::new("step")
                        .long("step")
                        .value_parser(clap::value_parser!(u64).range(1..))
                        .value_name("N")
                        .help("Revert the latest N migrations and apply them again"),
                )
                .arg(
                    Arg::new("all")
                        .long("all")
                        .short('a')
                        .action(ArgAction::SetTrue)
                        .conflicts_with("step")
                        .help("Revert every applied migration, then apply every migration"),
                )
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .conflicts_with("force")
                        .help(
                            "Print the migrations that would be reverted and applied, without \
                             running or recording them",
                        ),
                )
                .arg(format_arg(RUN_FORMAT_HELP))
                .arg(force_arg())
                .arg(no_sync_arg())
                .arg(lock_timeout_arg())
                .arg(rerun_repeatable_arg())
                .arg(allow_unknown_tags_arg())
                .arg(allow_out_of_order_arg())
                .arg(allow_checksum_mismatch_arg())
                .arg(allow_empty_up_arg())
                .arg(allow_empty_down_arg()),
        )
        .subcommand(
            Command::new("repair")
                .about(
                    "Make the migrations table match the migration files, without running any \
                     SQL: accept applied migrations that have changed, and forget ones that \
                     were deleted",
                )
                .arg(
                    Arg::new("tag")
                        .value_name("TAG")
                        .num_args(0..)
                        .help(
                            "Repair only these migrations (full tags, or names without the \
                             timestamp)",
                        ),
                )
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .help("Print what would change, without changing it"),
                )
                .arg(
                    format_arg(
                        "Output format. `json` doesn't ask for confirmation, so it needs \
                         `--no-confirm` or `--dry-run`",
                    )
                    .requires_if("json", "unasked"),
                )
                .group(
                    ArgGroup::new("unasked")
                        .args(["no-confirm", "dry-run"])
                        .multiple(true),
                )
                .arg(
                    Arg::new("no-confirm")
                        .long("no-confirm")
                        .short('y')
                        .action(ArgAction::SetTrue)
                        .help("Don't ask for confirmation"),
                )
                .arg(no_sync_arg())
                .arg(lock_timeout_arg()),
        )
        .subcommand(
            Command::new("new")
                .about("Create new migration up/down files")
                .arg(
                    Arg::new("tag")
                        .required(true)
                        .help("tag to use for new migration"),
                )
                .arg(
                    Arg::new("repeatable")
                        .long("repeatable")
                        .action(ArgAction::SetTrue)
                        .help(
                            "Create a repeatable migration: an `up.sql` carrying the \
                             `-- migrant:repeatable` directive and no `down.sql`. It re-runs \
                             whenever the file's checksum changes",
                        ),
                )
                .arg(
                    Arg::new("edit")
                        .long("edit")
                        .short('e')
                        .action(ArgAction::SetTrue)
                        .help("Open the new `up.sql` in `$VISUAL` or `$EDITOR`"),
                ),
        )
        .subcommand(Command::new("shell").about("Open a repl connection"))
        .subcommand(
            Command::new("edit")
                .about("Edit a migration file in `$VISUAL` or `$EDITOR`")
                .arg(Arg::new("tag").required(true).help(
                    "Migration to edit: a full tag, its name without the timestamp, or any \
                     part of its tag",
                ))
                .arg(
                    Arg::new("down")
                        .long("down")
                        .short('d')
                        .action(ArgAction::SetTrue)
                        .help("Edit the down.sql file"),
                ),
        )
        .subcommand(
            Command::new("which-config")
                .about("Display the path to the configuration file being used"),
        )
        .subcommand(
            Command::new("tui")
                .about("Interactive terminal UI for viewing and applying migrations"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_is_well_formed() {
        build_cli().debug_assert();
    }
}
