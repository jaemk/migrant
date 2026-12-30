// `outln!` and the like, which don't panic when the output is closed
#![warn(clippy::print_stdout, clippy::print_stderr)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use migrant_lib::{Config, DbKind, Direction, ForceMode, Migrator};

#[macro_use]
mod output;

mod cli;
mod commands;
mod status;
mod tui;
#[cfg(feature = "update")]
mod update;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Exit with this status and no error message. An error exits with 1, and clap
/// exits with 2 for invalid arguments.
#[derive(Debug)]
struct Exit(i32);

impl Exit {
    /// `status --check` found a database that is not up to date
    const NOT_CURRENT: Exit = Exit(3);
    /// A migration failed and `--force` continued past it
    const FORCED_FAILURES: Exit = Exit(4);
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit status {}", self.0)
    }
}

impl std::error::Error for Exit {}

fn main() {
    let matches = cli::parse();
    output::init_logger(matches.get_flag("quiet"), matches.get_count("verbose"));
    #[cfg(unix)]
    if std::process::id() == 1 {
        end_on_signals();
    }
    load_env_file();
    let result = env::current_dir()
        .map_err(Into::into)
        .and_then(|dir| run(&dir, &matches))
        .and_then(|()| {
            output::finish().map_err(|e| format!("could not write the output: {}", e).into())
        });
    if let Err(e) = result {
        if let Some(Exit(code)) = e.downcast_ref::<Exit>() {
            std::process::exit(*code);
        }
        errln!("Error: {}", e);
        if let Some(hint) = e.downcast_ref::<migrant_lib::Error>().and_then(hint) {
            errln!("hint: {}", hint);
        }
        std::process::exit(1);
    }
}

/// End on ctrl-c and `docker stop`. The first process of a container ignores a signal that it
/// has no handler for.
#[cfg(unix)]
fn end_on_signals() {
    use signal_hook::consts::{SIGINT, SIGTERM};
    for signal in [SIGINT, SIGTERM] {
        // the status that a shell gives for it
        let status = 128 + signal;
        let always = std::sync::Arc::new(true.into());
        if let Err(e) = signal_hook::flag::register_conditional_shutdown(signal, status, always) {
            log::debug!("Can't handle signal {}: {}", signal, e);
        }
    }
}

/// Set the variables of a `.env` file that are not set yet
fn load_env_file() {
    match dotenvy::dotenv() {
        Err(e) if e.not_found() => {}
        // The error has the line, which may hold a password.
        Err(dotenvy::Error::LineParse(..)) => log::warn!(
            "the `.env` file has a line that can't be read. It and the lines after it are ignored"
        ),
        Err(e) => log::warn!("the `.env` file can't be read: {}", e),
        Ok(_) => {}
    }
}

/// What to do about an error: for a failed strict check, the CLI flag that opts
/// out of it.
fn hint(err: &migrant_lib::Error) -> Option<String> {
    use migrant_lib::Error;
    let hint = match err {
        Error::FeatureRequired(feature) => return Some(feature_hint(feature)),
        Error::MigrationNotFound {
            direction: Direction::Up,
            ..
        } => Some(
            "restore the migration, or run `migrant repair` to forget it. \
             `--allow-unknown-tags` ignores it for one run",
        ),
        Error::MigrationNotFound { .. } => Some(
            "restore the migration to revert it, or run `migrant repair` to forget it and leave \
             its changes in place",
        ),
        Error::MigrationOrdering { .. } => {
            Some("pass `--allow-out-of-order` to apply the earlier pending migrations anyway")
        }
        Error::ChecksumMismatch { .. } => Some(
            "undo the change, run `migrant redo` if it is the latest migration and should run \
             again, or run `migrant repair` to keep the change without running it. \
             `--allow-checksum-mismatch` ignores it for one run",
        ),
        Error::EmptyDown { .. } => Some(
            "write its down.sql (a comment is enough if there is nothing to undo), or pass \
             `--allow-empty-down` to only remove its record",
        ),
        Error::EmptyUp { .. } => Some(
            "write its up.sql (a comment is enough if there is nothing to run), or pass \
             `--allow-empty-up` to only record it",
        ),
        Error::Config(message) if message.contains("not through a pooler") => Some(
            "use the database's direct URL. `--no-sync` runs without the lock, which is safe if \
             nothing else migrates the database at the same time",
        ),
        Error::Config(message)
            if message.contains("unknown option `sslrootcert`")
                || message.contains("Unknown URL parameter `ssl-ca'") =>
        {
            Some("set `ssl_cert_file` in the settings file in place of this parameter")
        }
        Error::Config(message)
            if message.contains("unknown option") || message.contains("Unknown URL parameter") =>
        {
            Some(
                "it is not a parameter of the driver. If the client of your application needs it, \
                 give migrant a URL without it in another variable",
            )
        }
        err if err.driver_error().is_some() => database_hint(&err.to_string()),
        _ => None,
    };
    hint.map(str::to_owned)
}

/// What to do about an error from the database, by its message
fn database_hint(message: &str) -> Option<&'static str> {
    if message.contains("cannot start a transaction within a transaction") {
        Some("each migration already runs in a transaction. Remove the `begin` and `commit`")
    } else if message.contains("inside a transaction") || message.contains("within a transaction") {
        Some(
            "each migration runs in a transaction, unless the file has the comment line \
             `-- migrant:no-transaction`. Postgres also runs several statements in one file as a \
             transaction, so give this one a migration of its own",
        )
    } else if message.contains("near 'DELIMITER") || message.contains("near 'delimiter") {
        Some(
            "`delimiter` is a command for the `mysql` client. Remove it, and end the body of a \
             procedure or trigger with `;`",
        )
    } else if message.contains("(statement ") {
        Some(
            "mysql commits a statement that changes the schema right away, so those before the \
             failed one can still be in place. Undo them before you run it again, or run the \
             rest by hand and record it with `migrant apply --fake --step 1` (add `--down` if it \
             was being reverted)",
        )
    } else if message.contains("syntax error at or near \"\\\"") {
        Some(
            "a line that starts with `\\` is a command for `psql`, e.g. the `\\restrict` in the \
             output of `pg_dump`. Remove it",
        )
    } else if message.contains("Unknown database")
        || (message.contains("FATAL: database ") && message.contains("does not exist"))
    {
        Some(
            "create the database, e.g. with `createdb <name>` or `mysql -e 'create database \
             <name>'`. migrant only creates its migrations table",
        )
    } else if message.contains("Access denied for user") && message.contains("to database") {
        // Mysql says this about a missing one too, unless the user has rights to it.
        Some(
            "the database doesn't exist, or the user has no rights to it. As an administrator, \
             run `create database <name>`, and `grant all on <name>.* to '<user>'@'%'`",
        )
    } else if message.contains("permission denied for schema") {
        Some(
            "the user can't create tables in it. Since version 15, postgres doesn't let every user \
             do that in `public`. As its owner, run `grant create on schema <schema> to <user>`",
        )
    } else if message.contains("Unknown authentication protocol") {
        // Mysql 8 doesn't say that a user is missing, but goes on with a method
        // that depends on the name.
        Some(
            "the user doesn't exist, or has an authentication plugin that migrant doesn't \
             support. `caching_sha2_password` and `mysql_native_password` work",
        )
    } else if message.contains("password authentication failed for user")
        || (message.contains("FATAL: role ") && message.contains("does not exist"))
        || message.contains("Access denied for user")
    {
        Some(
            "check the user and password, and that the user exists. Create one with \
             `createuser --pwprompt <name>` for postgres, or a `create user` statement for mysql",
        )
    } else if message.starts_with("error connecting to server")
        || message.contains("Could not connect")
    {
        Some(
            "check that the database server is running, and the host and port in the settings \
             file. `migrant which-config` prints its path",
        )
    } else if message.starts_with("error communicating with the server")
        || (message.starts_with("IoError {")
            && ["disconnected", "reset", "closed"]
                .iter()
                .any(|cause| message.contains(cause)))
    {
        // Docker accepts connections to a container before its server does.
        Some(
            "the server may still be starting, as in a new container. If it isn't, check the host \
             and port in the settings file. `migrant which-config` prints its path",
        )
    } else if message.starts_with("MySqlError {") && message.contains("GET_LOCK") {
        Some(
            "the cluster prohibits the lock that keeps runs apart. `--no-sync` runs without it, \
             which is safe if nothing else migrates the database at the same time",
        )
    } else if is_about_a_driver_statement(message) {
        Some(
            "the URL is for a connection pooler that switches server connections. Use the \
             database's direct URL",
        )
    } else {
        None
    }
}

/// Whether the message is about a statement that the postgres driver prepared, not one of a
/// migration. It names them `s0`, `s1`, and so on.
fn is_about_a_driver_statement(message: &str) -> bool {
    message
        .split_once("prepared statement \"s")
        .and_then(|(_, rest)| rest.split_once('"'))
        .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// How to get a binary with `feature`, keeping the features this one has.
fn feature_hint(feature: &str) -> String {
    let mut features: Vec<&str> = [
        ("sqlite", cfg!(feature = "sqlite")),
        ("postgres", cfg!(feature = "postgres")),
        ("postgres-rustls", cfg!(feature = "postgres-rustls")),
        ("mysql", cfg!(feature = "mysql")),
        ("mysql-rustls", cfg!(feature = "mysql-rustls")),
        ("update", cfg!(feature = "update")),
        ("vendored-openssl", cfg!(feature = "vendored-openssl")),
    ]
    .into_iter()
    .filter_map(|(name, enabled)| enabled.then_some(name))
    .collect();
    let built_with = match features.as_slice() {
        [] => "no features".to_string(),
        features => format!("only: {}", features.join(", ")),
    };
    features.push(feature);
    format!(
        "this `migrant` was built with {}. Use a release binary, which has every database and \
         `self update`, or run `cargo install migrant --version {} --features '{}'`",
        built_with,
        env!("CARGO_PKG_VERSION"),
        features.join(" ")
    )
}

fn run(dir: &Path, matches: &clap::ArgMatches) -> Result<()> {
    if let Some(self_matches) = matches.subcommand_matches("self") {
        return run_self(self_matches);
    }

    if let Some(init_matches) = matches.subcommand_matches("init") {
        if matches.contains_id("config") {
            return Err("`--config` does not apply to `init`; use `init --location`".into());
        }
        let dir = init_matches
            .get_one::<String>("location")
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.to_owned());
        return commands::init(
            &dir,
            init_matches.get_one::<String>("type").map(String::as_str),
            init_matches.get_one::<String>("url").map(String::as_str),
            init_matches.get_flag("default-from-env"),
            !init_matches.get_flag("no-confirm"),
            matches.get_flag("quiet"),
        );
    }

    let quiet = matches.get_flag("quiet");
    if let Some(matches) = matches.subcommand_matches("check") {
        if let Some(migrations) = matches.get_one::<PathBuf>("dir") {
            return commands::check(&dir.join(migrations), quiet, wants_json(matches));
        }
    }

    // Path of the settings file: `--config`, then `MIGRANT_CONFIG`, then a
    // `Migrant.toml` found searching upward. Only `init` creates one;
    // everything else requires it to already exist.
    let explicit = matches
        .get_one::<String>("config")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("MIGRANT_CONFIG")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
        });
    let config_path = match explicit {
        Some(path) => {
            let path = dir.join(path);
            if !path.is_file() {
                let problem = if path.is_dir() {
                    "is a directory"
                } else {
                    "does not exist"
                };
                return Err(format!("Settings file `{}` {}", path.display(), problem).into());
            }
            path
        }
        None => match migrant_lib::search_for_settings_file(dir) {
            Some(path) => path,
            None => {
                return Err(format!(
                    "No `Migrant.toml` found in `{}` or any parent directory. \
                     Run `migrant init` to create one.",
                    dir.display()
                )
                .into())
            }
        },
    };
    // Useful for finding out why the file can't be used, so it isn't read.
    if matches.subcommand_matches("which-config").is_some() {
        let path = config_path
            .to_str()
            .ok_or_else(|| format!("PathError: Invalid utf8: {:?}", config_path))?;
        outln!("{}", path);
        return Ok(());
    }
    let config = commands::load_config(&config_path)?.use_cli_compatible_tags(true);

    if let Some("list" | "status" | "apply" | "redo" | "repair") = matches.subcommand_name() {
        commands::warn_missing_migrations_dir(&config)?;
    }
    match matches.subcommand() {
        Some(("setup", _)) => {
            commands::setup(&config, quiet)?;
        }
        Some(("connect-string", _)) => match config.database_type() {
            DbKind::Sqlite => {
                let path = config.database_path()?;
                let path = path
                    .to_str()
                    .ok_or_else(|| format!("PathError: Invalid utf8: {:?}", path))?;
                outln!("{}", path);
            }
            DbKind::Postgres | DbKind::MySql => {
                outln!("{}", config.connect_string()?);
            }
            _ => outln!("{}", config.connect_string()?), // DbKind is #[non_exhaustive]
        },
        Some(("list", _)) => {
            commands::list(&config)?;
        }
        Some(("status", matches)) => {
            let statuses = config.migration_statuses()?;
            let report = status::StatusReport::from_statuses(&statuses);
            if wants_json(matches) {
                outln!("{}", report.render_json()?);
            } else {
                outln!("{}", report.render_text());
            }
            if matches.get_flag("check") && !report.is_current() {
                return Err(Exit::NOT_CURRENT.into());
            }
        }
        Some(("new", matches)) => {
            let tag = matches.get_one::<String>("tag").expect("required arg");
            for existing in commands::tags_named(&config, tag)? {
                log::warn!(
                    "`{}` has the same name. `apply --to` will need the full tag",
                    existing
                );
            }
            let new_migration = if matches.get_flag("repeatable") {
                config.create_repeatable_migration(tag)?
            } else {
                config.create_migration(tag)?
            };
            outln!("Created: {}", new_migration.up_path().display());
            if let Some(down) = new_migration.down_path() {
                outln!("Created: {}", down.display());
            }
            if matches.get_flag("edit") {
                commands::open_in_editor(new_migration.up_path())?;
            }
        }
        Some(("check", matches)) => {
            commands::check(&config.migration_location()?, quiet, wants_json(matches))?;
        }
        Some(("apply", matches)) => {
            let json = wants_json(matches);
            // The run reads the applied migrations itself, after upgrading a
            // migrations table from an older version.
            let force = force_mode(matches)?;
            let fake = matches.get_flag("fake");
            let no_sync = matches.get_flag("no-sync");
            let allow_unknown_tags = matches.get_flag("allow-unknown-tags");
            let allow_out_of_order = matches.get_flag("allow-out-of-order");
            let allow_checksum_mismatch = matches.get_flag("allow-checksum-mismatch");
            let rerun_repeatable = matches.get_flag("rerun-repeatable");
            let direction = if matches.get_flag("down") {
                Direction::Down
            } else {
                Direction::Up
            };

            // Up defaults to applying every pending migration; down defaults to
            // reverting only the latest applied one. `--step N` bounds either.
            let mut migrator = lock_timeout(Migrator::with_config(&config), matches)
                .direction(direction)
                .force(force)
                .fake(fake)
                .synchronized(!no_sync)
                .rerun_repeatable(rerun_repeatable)
                .allow_unknown_tags(allow_unknown_tags)
                .allow_out_of_order(allow_out_of_order)
                .allow_checksum_mismatch(allow_checksum_mismatch)
                .allow_empty_up(matches.get_flag("allow-empty-up"))
                .allow_empty_down(matches.get_flag("allow-empty-down"));
            if let Some(&step) = matches.get_one::<u64>("step") {
                migrator = migrator.step(usize::try_from(step).unwrap_or(usize::MAX));
            }
            if matches.get_flag("all") {
                migrator = migrator.all();
            }
            if let Some(to) = matches.get_one::<String>("to") {
                migrator = migrator.target(commands::resolve_tag(&config, to)?);
            }
            let dry_run = matches.get_flag("dry-run");
            let run = if dry_run {
                output::planned(direction, migrator.plan())
            } else {
                output::apply(migrator, direction, quiet || json)
            };
            if json {
                run.print_json()?;
            }
            let run = run.finished()?;
            if matches.get_flag("sql") {
                commands::print_plan_sql(&config, &run)?;
            } else if dry_run && !json {
                commands::print_plan(&run);
            } else if !(dry_run || json || quiet) {
                if run.entries.is_empty() {
                    commands::print_plan(&run);
                }
                commands::list(&config)?;
            }
            if run.has_failures() {
                return Err(Exit::FORCED_FAILURES.into());
            }
        }
        Some(("redo", matches)) => redo(&config, matches, quiet)?,
        Some(("repair", matches)) => {
            let migrator = lock_timeout(Migrator::with_config(&config), matches)
                .synchronized(!matches.get_flag("no-sync"));
            let tags: Vec<&String> = matches.get_many("tag").unwrap_or_default().collect();
            let mode = if matches.get_flag("dry-run") {
                commands::RepairMode::DryRun
            } else if matches.get_flag("no-confirm") {
                commands::RepairMode::Unasked
            } else {
                commands::RepairMode::Ask
            };
            commands::repair(&config, &migrator, &tags, mode, quiet, wants_json(matches))?;
        }
        Some(("shell", _)) => {
            commands::shell(&config)?;
        }
        Some(("edit", matches)) => {
            let tag = matches.get_one::<String>("tag").expect("required arg");
            let up_down = if matches.get_flag("down") {
                Direction::Down
            } else {
                Direction::Up
            };
            commands::edit(&config, tag, up_down)?;
        }
        Some(("tui", _)) => {
            tui::run(&config)?;
        }
        _ => unreachable!("clap requires a subcommand"),
    };
    Ok(())
}

/// Revert the latest migrations and apply them again
fn redo(config: &Config, matches: &clap::ArgMatches, quiet: bool) -> Result<()> {
    let json = wants_json(matches);
    let dry_run = matches.get_flag("dry-run");
    let quiet = quiet || json;
    let force = force_mode(matches)?;
    let all = matches.get_flag("all");
    let allow_unknown_tags = matches.get_flag("allow-unknown-tags");
    let allow_checksum_mismatch = matches.get_flag("allow-checksum-mismatch");
    let allow_empty_up = matches.get_flag("allow-empty-up");
    let rerun_repeatable = matches.get_flag("rerun-repeatable");
    let migrator = lock_timeout(Migrator::with_config(config), matches)
        .force(force)
        .synchronized(!matches.get_flag("no-sync"))
        .rerun_repeatable(rerun_repeatable)
        .allow_unknown_tags(allow_unknown_tags)
        .allow_out_of_order(matches.get_flag("allow-out-of-order"))
        .allow_checksum_mismatch(allow_checksum_mismatch)
        .allow_empty_up(allow_empty_up)
        .allow_empty_down(matches.get_flag("allow-empty-down"));

    let down = migrator.clone().direction(Direction::Down);
    let down = if all {
        down.all()
    } else {
        let step = matches.get_one::<u64>("step").copied().unwrap_or(1);
        down.step(usize::try_from(step).unwrap_or(usize::MAX))
    };
    // Find out what would stop either half before reverting anything.
    let mut repeatable = vec![];
    let ready = down.plan().map_err(Into::into).and_then(|plan| {
        let statuses = config.migration_statuses()?;
        if !rerun_repeatable {
            note_redo_skips_repeatable(&statuses);
        }
        repeatable = commands::repeatable_tags(&statuses);
        let check = commands::RedoCheck {
            reverting: plan.tags(),
            all,
            allow_unknown_tags,
            allow_checksum_mismatch,
            allow_empty_up,
        };
        check.run(config, &statuses)?;
        Ok(plan)
    });
    // The up half applies what was reverted, which needn't be the first pending
    // migration, and then the repeatable ones that are due.
    let up = |reverted: &[String]| {
        if all {
            migrator.clone().all()
        } else {
            migrator.clone().only(reverted.iter().chain(&repeatable))
        }
    };

    if dry_run {
        let (down, up) = match ready {
            Ok(plan) => {
                let up = up(plan.tags()).plan_after(&plan);
                let down = output::planned(Direction::Down, Ok(plan));
                (down, Some(output::planned(Direction::Up, up)))
            }
            Err(e) => (output::Run::not_started(Direction::Down, e), None),
        };
        if json {
            output::print_redo_json(&down, up.as_ref())?;
        }
        let down = down.finished()?;
        let up = up.map(output::Run::finished).transpose()?;
        let runs: Vec<_> = [Some(down), up].into_iter().flatten().collect();
        if !json && runs.iter().all(|run| run.entries.is_empty()) {
            outln!("Nothing to redo");
        } else if !json {
            for run in runs.iter().filter(|run| !run.entries.is_empty()) {
                commands::print_plan(run);
            }
        }
        return Ok(());
    }

    let down = match ready {
        Ok(_) => output::apply(down, Direction::Down, quiet),
        Err(e) => output::Run::not_started(Direction::Down, e),
    };
    if json && down.failed() {
        output::print_redo_json(&down, None)?;
    }
    let down = down.finished()?;
    let up = output::apply(up(&down.recorded_tags()), Direction::Up, quiet);
    if json {
        output::print_redo_json(&down, Some(&up))?;
    }
    let up = up.finished()?;
    if !quiet {
        if down.entries.is_empty() && up.entries.is_empty() {
            outln!("Nothing to redo");
        }
        commands::list(config)?;
    }
    if down.has_failures() || up.has_failures() {
        return Err(Exit::FORCED_FAILURES.into());
    }
    Ok(())
}

/// Note that `redo` will not revert the applied repeatable migrations.
///
/// `redo` is the command people reach for while iterating on a migration, but a
/// repeatable migration is forward-only: the down phase walks past it to the
/// most recent *versioned* migration, so `redo` can revert and re-apply
/// something the user did not mean to touch. Say so before running rather than
/// leaving them to infer it from the reverted tag.
///
/// Silent when nothing is affected. `--rerun-repeatable` already makes the up
/// phase re-run them.
fn note_redo_skips_repeatable(statuses: &[migrant_lib::MigrationStatus]) {
    let applied_repeatable = statuses
        .iter()
        .filter(|s| s.repeatable() && s.applied() && !s.missing())
        .map(|s| s.tag())
        .collect::<Vec<_>>();
    if applied_repeatable.is_empty() {
        return;
    }
    log::info!(
        "Note: `redo` does not revert repeatable migrations ({}); it targets the most \
         recent versioned migration instead. The up phase re-runs a repeatable migration \
         only if its SQL changed -- pass `--rerun-repeatable` to run them regardless.",
        applied_repeatable.join(", ")
    );
}

/// Whether `--format json` is given
fn wants_json(matches: &clap::ArgMatches) -> bool {
    matches
        .get_one::<String>("format")
        .is_some_and(|format| format == "json")
}

/// Apply `--lock-timeout SECS` when given
fn lock_timeout(migrator: Migrator, matches: &clap::ArgMatches) -> Migrator {
    match matches.get_one::<u64>("lock-timeout") {
        Some(&secs) => migrator.lock_timeout(std::time::Duration::from_secs(secs)),
        None => migrator,
    }
}

/// Map the optional-valued `--force[=<mode>]` flag to a `ForceMode`.
/// Bare `--force` carries the default-missing-value `accept-failures`.
fn force_mode(matches: &clap::ArgMatches) -> Result<ForceMode> {
    Ok(match matches.get_one::<String>("force") {
        None => ForceMode::Off,
        Some(mode) => mode.parse::<ForceMode>()?,
    })
}

fn run_self(self_matches: &clap::ArgMatches) -> Result<()> {
    if let Some(update_matches) = self_matches.subcommand_matches("update") {
        update(update_matches)?;
        return Ok(());
    }

    if let Some(compl_matches) = self_matches.subcommand_matches("completions") {
        let shell = *compl_matches
            .get_one::<clap_complete::Shell>("shell")
            .expect("required arg");
        let mut script = vec![];
        clap_complete::generate(shell, &mut cli::build_cli(), "migrant", &mut script);
        match compl_matches.get_one::<PathBuf>("path") {
            Some(path) => {
                // The directory a shell reads them from often doesn't exist yet.
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
                }
                fs::write(path, script).map_err(|e| format!("{}: {}", path.display(), e))?;
                errln!("Wrote {} completions to {}", shell, path.display());
            }
            None => out!("{}", String::from_utf8(script)?),
        }
        return Ok(());
    }

    unreachable!("clap requires a subcommand")
}

#[cfg(feature = "update")]
fn update(matches: &clap::ArgMatches) -> Result<()> {
    update::update(matches.get_flag("no_confirm"), matches.get_flag("quiet"))
}

#[cfg(not(feature = "update"))]
fn update(_: &clap::ArgMatches) -> Result<()> {
    Err(migrant_lib::Error::FeatureRequired("update").into())
}

#[cfg(test)]
mod tests {
    use super::{database_hint, hint};

    #[test]
    fn a_connection_pooler_has_a_hint() {
        let config_hint = |message: &str| hint(&migrant_lib::Error::Config(message.into()));
        let pooler = "Connect to postgres directly, not through a pooler that assigns a connection";
        let found = config_hint(pooler).expect("a hint");
        assert!(found.contains("--no-sync"), "{found}");
        assert_eq!(config_hint("`database_name` is empty"), None);
    }

    #[test]
    fn database_errors_have_hints() {
        let transaction = Some("no-transaction");
        let create = Some("createdb");
        let user = Some("createuser");
        for (message, hint) in [
            (
                "ERROR: VACUUM cannot run inside a transaction block",
                transaction,
            ),
            ("cannot VACUUM from within a transaction", transaction),
            (
                "cannot start a transaction within a transaction",
                Some("Remove the `begin`"),
            ),
            (
                "ERROR: syntax error at or near \"\\\" (line 5)",
                Some("`\\restrict`"),
            ),
            ("ERROR: syntax error at or near \"\\\\x\"", None),
            ("FATAL: database \"app\" does not exist", create),
            (
                "MySqlError { ERROR 1049 (42000): Unknown database 'app' }",
                create,
            ),
            (
                "FATAL: password authentication failed for user \"me\"",
                user,
            ),
            ("FATAL: role \"me\" does not exist", user),
            (
                "MySqlError { ERROR 1045 (28000): Access denied for user 'me'@'localhost' (using \
                 password: YES) }",
                user,
            ),
            (
                "MySqlError { ERROR 1044 (42000): Access denied for user 'me'@'%' to database \
                 'app' }",
                Some("grant all on"),
            ),
            (
                "DriverError { Unknown authentication protocol: `sha256_password` }",
                Some("the user doesn't exist"),
            ),
            (
                "ERROR: permission denied for schema public",
                Some("grant create on schema"),
            ),
            (
                "MySqlError { ERROR 1064 (42000): You have an error in your SQL syntax; check the \
                 manual for the right syntax to use near 'DELIMITER ;;' at line 1 } (statement 2)",
                Some("client"),
            ),
            (
                "MySqlError { ERROR 1146 (42S02): Table 'app.nope' doesn't exist } (statement 2)",
                Some("record it with"),
            ),
            (
                "error connecting to server: Connection refused (os error 111)",
                Some("server is running"),
            ),
            (
                "error connecting to server: failed to lookup address information: Name or \
                 service not known",
                Some("server is running"),
            ),
            (
                "DriverError { Could not connect: connection timeout }",
                Some("server is running"),
            ),
            (
                "error communicating with the server: early eof",
                Some("still be starting"),
            ),
            ("IoError { server disconnected }", Some("still be starting")),
            (
                "MySqlError { ERROR 1105 (HY000): Percona-XtraDB-Cluster prohibits use of \
                 GET_LOCK with pxc_strict_mode = ENFORCING }",
                Some("--no-sync"),
            ),
            (
                "MySqlError { ERROR 1146 (42S02): Table 'app.nope' doesn't exist }",
                None,
            ),
            ("IoError { permission denied }", None),
            // The server went away during a run.
            (
                "MigrationFailed: `a` (Up): error communicating with the server: early eof",
                None,
            ),
            (
                "MigrationFailed: `a` (Up): IoError { server disconnected }",
                None,
            ),
            (
                "ERROR: prepared statement \"s0\" already exists",
                Some("direct URL"),
            ),
            ("ERROR: prepared statement \"stmt\" does not exist", None),
            ("ERROR: relation \"users\" does not exist", None),
            ("ERROR: role \"me\" does not exist", None),
            ("ERROR: schema \"database \" does not exist", None),
        ] {
            let found = database_hint(message);
            assert_eq!(found.is_some(), hint.is_some(), "{message}");
            assert!(found.unwrap_or_default().contains(hint.unwrap_or_default()));
        }
    }
}
