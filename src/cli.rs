use clap::{Arg, ArgAction, Command};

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

pub fn build_cli() -> Command {
    Command::new("migrant")
        .version(env!("CARGO_PKG_VERSION"))
        .author("James K. <james@kominick.com>")
        .about("Postgres/SQLite/MySQL migration manager")
        .arg(
            Arg::new("config")
                .long("config")
                .short('c')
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
                )
                .subcommand(
                    // superseded by `completions bash`; kept for existing scripts
                    Command::new("bash-completions")
                        .hide(true)
                        .about("Generate bash completions & output to stdout or a file if specified")
                        .subcommand(
                            Command::new("install")
                                .about("Installs generated bash completions")
                                .arg(
                                    Arg::new("path")
                                        .help("Path to install bash completions at")
                                        .long("path")
                                        .default_value("/etc/bash_completion.d/migrant"),
                                ),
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
                        .help("Specify the database type (sqlite|postgres|mysql)"),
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
                .arg(
                    Arg::new("format")
                        .long("format")
                        .short('f')
                        .value_parser(["text", "json"])
                        .default_value("text")
                        .value_name("format")
                        .help("Output format: `text` (default) or `json`"),
                )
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
                .arg(no_sync_arg())
                .arg(lock_timeout_arg())
                .arg(rerun_repeatable_arg())
                .arg(allow_unknown_tags_arg())
                .arg(allow_out_of_order_arg())
                .arg(allow_checksum_mismatch_arg())
                .arg(allow_empty_down_arg()),
        )
        .subcommand(
            Command::new("redo")
                .about("Shortcut for running the latest `down` and `up` migration. Can be augmented with `all` and `force`")
                .arg(
                    Arg::new("all")
                        .long("all")
                        .short('a')
                        .action(ArgAction::SetTrue)
                        .help("Re-applies (down, then up) all applied migrations instead of only the latest"),
                )
                .arg(force_arg())
                .arg(no_sync_arg())
                .arg(lock_timeout_arg())
                .arg(rerun_repeatable_arg())
                .arg(allow_unknown_tags_arg())
                .arg(allow_out_of_order_arg())
                .arg(allow_checksum_mismatch_arg())
                .arg(allow_empty_down_arg()),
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
                ),
        )
        .subcommand(Command::new("shell").about("Open a repl connection"))
        .subcommand(
            Command::new("edit")
                .about("Edit a migration file by tag name")
                .arg(Arg::new("tag").required(true).help("Tag name"))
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
