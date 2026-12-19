use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use migrant_lib::{Config, DbKind, Direction, ForceMode, Migrator};

mod cli;
mod commands;
mod output;
mod status;
mod tui;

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

#[cfg(feature = "update")]
static APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    dotenvy::dotenv().ok();
    let matches = cli::build_cli().get_matches();
    output::init_logger(matches.get_flag("quiet"), matches.get_count("verbose"));
    let result = env::current_dir()
        .map_err(Into::into)
        .and_then(|dir| run(&dir, &matches));
    if let Err(e) = result {
        if let Some(Exit(code)) = e.downcast_ref::<Exit>() {
            std::process::exit(*code);
        }
        eprintln!("Error: {}", e);
        if let Some(hint) = e.downcast_ref::<migrant_lib::Error>().and_then(hint) {
            eprintln!("hint: {}", hint);
        }
        std::process::exit(1);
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
        } => Some("pass `--allow-unknown-tags` to ignore applied migrations that no longer exist"),
        Error::MigrationOrdering { .. } => {
            Some("pass `--allow-out-of-order` to apply the earlier pending migrations anyway")
        }
        Error::ChecksumMismatch { .. } => Some(
            "revert the change to the migration, or pass `--allow-checksum-mismatch` to apply \
             despite it",
        ),
        Error::EmptyDown { .. } => Some(
            "write its down.sql (a comment is enough if there is nothing to undo), or pass \
             `--allow-empty-down` to only remove its record",
        ),
        _ => None,
    };
    hint.map(str::to_owned)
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
        "this `migrant` was built with {}. Use a release binary, which supports every database, \
         or run `cargo install migrant --features '{}'`",
        built_with,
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
        );
    }

    let quiet = matches.get_flag("quiet");
    if let Some(migrations) = matches
        .subcommand_matches("check")
        .and_then(|matches| matches.get_one::<PathBuf>("dir"))
    {
        return commands::check(&dir.join(migrations), quiet);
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
                return Err(format!("Settings file `{}` does not exist", path.display()).into());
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
    let config = Config::from_settings_file(&config_path)?.use_cli_compatible_tags(true);

    if let Some("list" | "status" | "apply" | "redo") = matches.subcommand_name() {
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
                println!("{}", path);
            }
            DbKind::Postgres | DbKind::MySql => {
                println!("{}", config.connect_string()?);
            }
            _ => println!("{}", config.connect_string()?), // DbKind is #[non_exhaustive]
        },
        Some(("list", _)) => {
            // load applied migrations from the database
            let config = config.reload()?;

            commands::list(&config)?;
        }
        Some(("status", matches)) => {
            // load applied migrations from the database
            let config = config.reload()?;

            let statuses = config.migration_statuses()?;
            let report = status::StatusReport::from_statuses(&statuses);
            if wants_json(matches) {
                println!("{}", report.render_json()?);
            } else {
                println!("{}", report.render_text());
            }
            if matches.get_flag("check") && !report.is_current() {
                return Err(Exit::NOT_CURRENT.into());
            }
        }
        Some(("new", matches)) => {
            // load applied migrations from the database
            let config = config.reload()?;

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
            println!("Created: {}", new_migration.up_path().display());
            if let Some(down) = new_migration.down_path() {
                println!("Created: {}", down.display());
            }
            if !quiet {
                commands::list(&config)?;
            }
        }
        Some(("check", _)) => {
            commands::check(&config.migration_location()?, quiet)?;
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
                output::plan(&migrator, direction)
            } else {
                output::apply(migrator, direction, quiet || json)
            };
            if json {
                run.print_json()?;
            }
            let run = run.finished()?;
            if dry_run && !json {
                commands::print_plan(&run);
            } else if !(dry_run || json || quiet) {
                commands::list(&config.reload()?)?;
            }
            if run.has_failures() {
                return Err(Exit::FORCED_FAILURES.into());
            }
        }
        Some(("redo", matches)) => {
            // load applied migrations from the database
            let config = config.reload()?;

            let json = wants_json(matches);
            let quiet = quiet || json;
            let force = force_mode(matches)?;
            let all = matches.get_flag("all");
            let no_sync = matches.get_flag("no-sync");
            let allow_unknown_tags = matches.get_flag("allow-unknown-tags");
            let allow_out_of_order = matches.get_flag("allow-out-of-order");
            let allow_checksum_mismatch = matches.get_flag("allow-checksum-mismatch");
            let rerun_repeatable = matches.get_flag("rerun-repeatable");

            warn_redo_skips_repeatable(&config, rerun_repeatable)?;
            // Without `--all`, redo reverts and re-applies one migration.
            let steps = |migrator: Migrator| {
                let migrator = lock_timeout(migrator, matches);
                if all {
                    migrator.all()
                } else {
                    migrator.step(1)
                }
            };

            let down = steps(Migrator::with_config(&config))
                .force(force)
                .synchronized(!no_sync)
                .allow_unknown_tags(allow_unknown_tags)
                .allow_out_of_order(allow_out_of_order)
                .allow_checksum_mismatch(allow_checksum_mismatch)
                .allow_empty_down(matches.get_flag("allow-empty-down"));
            let down = output::apply(down, Direction::Down, quiet);
            if json && down.failed() {
                output::print_redo_json(&down, None)?;
            }
            let down = down.finished()?;
            let config = config.reload()?;
            if !quiet {
                commands::list(&config)?;
            }

            let up = steps(Migrator::with_config(&config))
                .force(force)
                .synchronized(!no_sync)
                .rerun_repeatable(rerun_repeatable)
                .allow_unknown_tags(allow_unknown_tags)
                .allow_out_of_order(allow_out_of_order)
                .allow_checksum_mismatch(allow_checksum_mismatch);
            let up = output::apply(up, Direction::Up, quiet);
            if json {
                output::print_redo_json(&down, Some(&up))?;
            }
            let up = up.finished()?;
            if !quiet {
                commands::list(&config.reload()?)?;
            }
            if down.has_failures() || up.has_failures() {
                return Err(Exit::FORCED_FAILURES.into());
            }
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
        Some(("which-config", _)) => {
            let path = config_path
                .to_str()
                .ok_or_else(|| format!("PathError: Invalid utf8: {:?}", config_path))?;
            println!("{}", path);
        }
        Some(("tui", _)) => {
            tui::run(&config)?;
        }
        _ => unreachable!("clap requires a subcommand"),
    };
    Ok(())
}

/// Warn that `redo` will not revert the applied repeatable migrations.
///
/// `redo` is the command people reach for while iterating on a migration, but a
/// repeatable migration is forward-only: the down phase walks past it to the
/// most recent *versioned* migration, so `redo` can revert and re-apply
/// something the user did not mean to touch. Say so before running rather than
/// leaving them to infer it from the reverted tag.
///
/// Silent when nothing is affected, or when `--rerun-repeatable` already makes
/// the up phase re-run them.
fn warn_redo_skips_repeatable(config: &migrant_lib::Config, rerun_repeatable: bool) -> Result<()> {
    if rerun_repeatable {
        return Ok(());
    }
    let applied_repeatable = config
        .migration_statuses()?
        .into_iter()
        .filter(|s| s.repeatable() && s.applied() && !s.missing())
        .map(|s| s.tag().to_string())
        .collect::<Vec<_>>();
    if applied_repeatable.is_empty() {
        return Ok(());
    }
    log::info!(
        "Note: `redo` does not revert repeatable migrations ({}); it targets the most \
         recent versioned migration instead. The up phase re-runs a repeatable migration \
         only if its SQL changed -- pass `--rerun-repeatable` to run them regardless.",
        applied_repeatable.join(", ")
    );
    Ok(())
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
        match compl_matches.get_one::<PathBuf>("path") {
            Some(path) => {
                let mut file = fs::File::create(path)?;
                clap_complete::generate(shell, &mut cli::build_cli(), "migrant", &mut file);
                eprintln!("** Wrote {} completions to {}", shell, path.display());
            }
            None => {
                clap_complete::generate(shell, &mut cli::build_cli(), "migrant", &mut io::stdout());
            }
        }
        return Ok(());
    }

    unreachable!("clap requires a subcommand")
}

/// Find the greatest `cli-v<version>` release among a set of release tags,
/// returning the version with the `prefix` stripped.
///
/// GitHub releases are normally listed newest-first, but a backport (e.g.
/// `cli-v0.14.1`) published after a newer release (e.g. `cli-v0.15.0`) can
/// still appear first in the list. Rather than relying on list order, every
/// `<prefix>*` entry is compared with `self_update::version::bump_is_greater`
/// and the maximum is returned. Tags that don't start with `prefix` (such as
/// `lib-v*` library releases) are ignored.
#[cfg(feature = "update")]
fn latest_cli_release<'a, I>(versions: I, prefix: &str) -> Result<Option<&'a str>>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut max: Option<&'a str> = None;
    for version in versions {
        let Some(stripped) = version.strip_prefix(prefix) else {
            continue;
        };
        max = Some(match max {
            None => stripped,
            Some(current) => {
                if self_update::version::bump_is_greater(current, stripped)? {
                    stripped
                } else {
                    current
                }
            }
        });
    }
    Ok(max)
}

/// CLI release tags are prefixed (`cli-v<version>`) to distinguish them from
/// library releases (`lib-v<version>`), so the latest CLI release is resolved
/// manually instead of relying on self_update's plain-semver tag handling.
#[cfg(feature = "update")]
fn update(matches: &clap::ArgMatches) -> Result<()> {
    static TAG_PREFIX: &str = "cli-v";

    let releases = self_update::backends::github::ReleaseList::configure()
        .repo_owner("jaemk")
        .repo_name("migrant")
        .build()?
        .fetch()?;
    let latest = latest_cli_release(releases.iter().map(|r| r.version.as_str()), TAG_PREFIX)?;
    let latest = match latest {
        Some(v) => v,
        None => {
            println!("No `{}*` releases available", TAG_PREFIX);
            return Ok(());
        }
    };

    if !self_update::version::bump_is_greater(APP_VERSION, latest)? {
        println!("Already up to date [v{}]!", APP_VERSION);
        return Ok(());
    }

    let mut builder = self_update::backends::github::Update::configure();
    builder
        .repo_owner("jaemk")
        .repo_name("migrant")
        .target(self_update::get_target())
        .bin_name("migrant")
        .target_version_tag(&format!("{}{}", TAG_PREFIX, latest))
        .show_download_progress(true)
        .no_confirm(matches.get_flag("no_confirm"))
        .current_version(APP_VERSION);

    if matches.get_flag("quiet") {
        builder.show_output(false).show_download_progress(false);
    }

    builder.build()?.update()?;
    println!("Updated to {}!", latest);
    Ok(())
}

#[cfg(not(feature = "update"))]
fn update(_: &clap::ArgMatches) -> Result<()> {
    Err("This executable was not compiled with `self_update` features enabled via `--features update`".into())
}

#[cfg(all(test, feature = "update"))]
mod update_tests {
    use super::latest_cli_release;

    #[test]
    fn backport_listed_first_still_yields_max() {
        // A backport published after the newer release can sort first in
        // GitHub's release list; the max must still be picked regardless of
        // list order.
        let versions = ["cli-v0.14.1", "cli-v0.15.0"];
        let latest = latest_cli_release(versions, "cli-v").unwrap();
        assert_eq!(latest, Some("0.15.0"));

        // Order reversed should give the same result.
        let versions = ["cli-v0.15.0", "cli-v0.14.1"];
        let latest = latest_cli_release(versions, "cli-v").unwrap();
        assert_eq!(latest, Some("0.15.0"));
    }

    #[test]
    fn no_cli_v_entries_yields_none() {
        let versions = ["lib-v1.0.0", "lib-v1.1.0"];
        let latest = latest_cli_release(versions, "cli-v").unwrap();
        assert_eq!(latest, None);

        let latest = latest_cli_release(std::iter::empty(), "cli-v").unwrap();
        assert_eq!(latest, None);
    }

    #[test]
    fn mixed_lib_v_tags_are_ignored() {
        let versions = ["lib-v2.0.0", "cli-v0.14.0", "lib-v1.9.9", "cli-v0.13.0"];
        let latest = latest_cli_release(versions, "cli-v").unwrap();
        assert_eq!(latest, Some("0.14.0"));
    }
}
