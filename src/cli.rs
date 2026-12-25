use clap::error::{ContextKind, ContextValue};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};

/// Heading of the options that bypass a check
const CHECKS: &str = "Allow what a run fails for otherwise";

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
        .value_name("MODE")
        .requires_if("skip-failures", "allow-out-of-order")
        .help(
            "Continue past failed migrations, and exit with status 4 if there were any. \
             `accept-failures` (the default) records a failed migration as applied. \
             `skip-failures` leaves it to the next run, and needs `--allow-out-of-order`",
        )
}

/// `--no-sync`: disable the cross-process advisory lock (postgres/mysql).
fn no_sync_arg() -> Arg {
    Arg::new("no-sync")
        .long("no-sync")
        .action(ArgAction::SetTrue)
        .help(
            "Don't take the lock that makes concurrent runs take turns (postgres/mysql), when \
             something else keeps them apart",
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
            "Fail when another run holds the lock, or another connection has the sqlite \
             database locked, for longer than SECS seconds, instead of waiting",
        )
}

fn check_arg(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help_heading(CHECKS)
        .help(help)
}

/// `--allow-unknown-tags`: tolerate applied tags absent from the available set.
fn allow_unknown_tags_arg() -> Arg {
    check_arg(
        "allow-unknown-tags",
        "An applied migration that is not in the migrations directory",
    )
}

/// `--allow-out-of-order`: tolerate applied migrations out of definition order.
fn allow_out_of_order_arg() -> Arg {
    check_arg(
        "allow-out-of-order",
        "An applied migration that comes after a pending one",
    )
}

/// `--allow-checksum-mismatch`: tolerate an already-applied migration whose SQL changed.
fn allow_checksum_mismatch_arg() -> Arg {
    check_arg(
        "allow-checksum-mismatch",
        "An applied migration whose SQL has changed",
    )
}

/// `--allow-empty-down`: revert a migration that has nothing to run.
fn allow_empty_down_arg() -> Arg {
    check_arg(
        "allow-empty-down",
        "Reverting a migration whose down.sql is missing or blank, which only removes its record",
    )
}

/// `--allow-empty-up`: apply a migration that has nothing to run.
fn allow_empty_up_arg() -> Arg {
    check_arg(
        "allow-empty-up",
        "Applying a migration whose up.sql is blank, which only adds its record",
    )
}

/// `--rerun-repeatable`: re-run repeatable migrations even if their SQL is unchanged.
fn rerun_repeatable_arg() -> Arg {
    Arg::new("rerun-repeatable")
        .long("rerun-repeatable")
        .action(ArgAction::SetTrue)
        .help("Run every repeatable migration, also one whose SQL is unchanged")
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
        .value_name("FORMAT")
        .help(help)
}

/// What to use for a command that `migrant` doesn't have, but other tools do
fn command_tip(name: &str) -> Option<&'static str> {
    Some(match name {
        "up" | "migrate" | "run" | "upgrade" | "deploy" => {
            "`migrant apply` applies the pending migrations"
        }
        "down" | "rollback" | "revert" | "undo" | "downgrade" => {
            "`migrant apply --down` reverts the latest migration"
        }
        "reset" | "refresh" | "fresh" => {
            "`migrant redo --all` reverts every migration and applies them again"
        }
        "create" | "generate" | "add" | "make" => "`migrant new <NAME>` creates a migration",
        "info" | "show" | "ls" | "history" => "`migrant status` shows what is applied and pending",
        "validate" | "verify" | "lint" => "`migrant check` checks the migration files",
        "console" | "repl" | "connect" | "db" => "`migrant shell` opens the database",
        "update" => "`migrant self update` replaces this binary with the latest release",
        "completions" | "completion" => "`migrant self completions <SHELL>` prints them",
        "version" => "`migrant --version` prints it",
        _ => return None,
    })
}

/// Parse the arguments of the process, or exit
pub fn parse() -> ArgMatches {
    build_cli().try_get_matches().unwrap_or_else(|mut error| {
        let tip = match error.get(ContextKind::InvalidSubcommand) {
            Some(ContextValue::String(name)) => command_tip(name),
            _ => None,
        };
        if let Some(tip) = tip {
            // Rather than a name that is only spelled like it.
            error.remove(ContextKind::SuggestedSubcommand);
            let tip = ContextValue::StyledStrs(vec![tip.into()]);
            error.insert(ContextKind::Suggested, tip);
        }
        error.exit()
    })
}

pub fn build_cli() -> Command {
    Command::new("migrant")
        .version(env!("CARGO_PKG_VERSION"))
        .author("James K. <james@kominick.com>")
        .about("Database migrations for SQLite, PostgreSQL, MySQL, and MariaDB")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("config")
                .long("config")
                .short('c')
                .global(true)
                .help_heading("Global options")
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
                .help_heading("Global options")
                .action(ArgAction::SetTrue)
                .help("Print only errors and the output that a command is for"),
        )
        .arg(
            Arg::new("verbose")
                .long("verbose")
                .short('v')
                .global(true)
                .help_heading("Global options")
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
            Command::new("init")
                .about("Create a `Migrant.toml`, and the migrations table")
                .long_about(
                    "Create a `Migrant.toml`, and the migrations table.\n\nAsks for what isn't given. \
                     With `--no-confirm` it only writes the file, and `migrant setup` does the rest",
                )
                .arg(
                    Arg::new("type")
                        .long("type")
                        .short('t')
                        .value_name("TYPE")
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
                        .value_name("DIR")
                        .help("Directory to create the file in, instead of the current one"),
                )
                .arg(
                    Arg::new("default-from-env")
                        .long("default-from-env")
                        .action(ArgAction::SetTrue)
                        .help("Write each setting as `env:VAR`, which reads it from a variable"),
                )
                .arg(
                    Arg::new("no-confirm")
                        .long("no-confirm")
                        .short('y')
                        .action(ArgAction::SetTrue)
                        .help("Only write the file, and ask nothing"),
                ),
        )
        .subcommand(
            Command::new("setup")
                .about("Create or upgrade the migrations table")
                .long_about(
                    "Create or upgrade the migrations table, which checks the connection. `apply` \
                     does it too",
                ),
        )
        .subcommand(
            Command::new("new")
                .about("Create a migration")
                .arg(
                    Arg::new("tag")
                        .required(true)
                        .value_name("NAME")
                        .help("Name of the migration, e.g. `create-users`. A timestamp is added"),
                )
                .arg(
                    Arg::new("repeatable")
                        .long("repeatable")
                        .action(ArgAction::SetTrue)
                        .help(
                            "Create a repeatable migration, which runs again whenever its SQL \
                             changes and has no `down.sql`",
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
        .subcommand(
            Command::new("edit")
                .about("Open a migration in `$VISUAL` or `$EDITOR`")
                .arg(Arg::new("tag").value_name("TAG").required(true).help(
                    "Migration to edit: a full tag, its name without the timestamp, or any \
                     part of its tag",
                ))
                .arg(
                    Arg::new("down")
                        .long("down")
                        .short('d')
                        .action(ArgAction::SetTrue)
                        .help("Open its down.sql instead of its up.sql"),
                ),
        )
        .subcommand(
            Command::new("check")
                .about("Check the migration files without a database")
                .long_about(
                    "Check the migration files without a database: names, missing or blank files, \
                     directives, and the rules for repeatable migrations",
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
                .about("Apply every pending migration, or revert the latest with `--down`")
                .arg(
                    Arg::new("down")
                        .long("down")
                        .short('d')
                        .action(ArgAction::SetTrue)
                        .help("Revert instead of applying, by default only the latest migration"),
                )
                .arg(
                    Arg::new("step")
                        .long("step")
                        .value_parser(clap::value_parser!(u64).range(1..))
                        .value_name("N")
                        .help("Run at most N migrations"),
                )
                .arg(
                    Arg::new("all")
                        .long("all")
                        .action(ArgAction::SetTrue)
                        .conflicts_with("step")
                        .help(
                            "Run every remaining migration, which is the default going up. With \
                             `--down`, revert everything",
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
                        .help("Record the migrations as applied or reverted without running their SQL"),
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
                .about("Revert the latest migration and apply it again")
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
            Command::new("status")
                .about("Show which migrations are applied and pending, as text or JSON")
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
            Command::new("list").about("List the migrations"),
        )
        .subcommand(
            Command::new("tui")
                .about("View and apply migrations in an interactive terminal UI"),
        )
        .subcommand(
            Command::new("repair")
                .about("Accept changed migrations and forget deleted ones, without running SQL")
                .long_about(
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
            Command::new("shell")
                .about("Open the database in `sqlite3`, `psql`, `mysqlsh`, `mysql`, or `mariadb`"),
        )
        .subcommand(
            Command::new("connect-string")
                .about("Print the connection string with its password, or the path for sqlite"),
        )
        .subcommand(
            Command::new("which-config")
                .about("Print the path of the settings file in use"),
        )
        .subcommand(
            Command::new("self")
                .about("Update this binary, or print shell completions")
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_is_well_formed() {
        build_cli().debug_assert();
    }
}
