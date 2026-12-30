//! Interactive and terminal-facing commands: `init`, `list`, `edit`, `shell`.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use migrant_lib::{
    Config, DbKind, Direction, FileMigration, Migratable, MigrationStatus, Migrator, Repair,
    Settings,
};
use serde::Serialize;

use crate::output::{self, Run, SCHEMA_VERSION};
use crate::status::StatusRow;
use crate::Result;

const CONFIG_FILE: &str = "Migrant.toml";

/// Print `msg` and read a trimmed line from stdin
fn prompt(msg: &str) -> Result<String> {
    out!("{}", msg);
    io::stdout().flush()?;
    let mut s = String::new();
    if io::stdin().read_line(&mut s)? == 0 {
        outln!();
        return Err("This command asks for input, and stdin is closed".into());
    }
    Ok(s.trim().to_string())
}

fn is_yes(answer: &str) -> bool {
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

/// The editor to run and its arguments: `$VISUAL`, then `$EDITOR`, then `vim`
/// (`notepad` on Windows)
fn editor_command() -> Vec<String> {
    ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|var| env::var(var).ok())
        .map(|value| split_command(&value))
        .find(|command| !command.is_empty())
        .unwrap_or_else(|| {
            let default = if cfg!(windows) { "notepad" } else { "vim" };
            vec![default.to_string()]
        })
}

/// Split a command into a program and its arguments at whitespace outside of
/// single or double quotes. A backslash is an ordinary character, as in a
/// Windows path. The path of an existing file is one program even with spaces
/// in it.
fn split_command(command: &str) -> Vec<String> {
    if Path::new(command).is_file() {
        return vec![command.to_string()];
    }
    let mut words = vec![];
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// Load the settings file at `path`, which an error about its contents names
pub fn load_config(path: &Path) -> Result<Config> {
    Config::from_settings_file(path).map_err(|e| {
        if e.is_config() && !e.to_string().contains(&*path.to_string_lossy()) {
            format!("{} (in {})", e, path.display()).into()
        } else {
            e.into()
        }
    })
}

/// Open `path` in the user's editor and wait for it to exit
pub fn open_in_editor(path: &Path) -> Result<()> {
    let command = editor_command();
    let editor = command.join(" ");
    outln!("Running: `{} {}`", editor, path.display());
    let status = Command::new(&command[0])
        .args(&command[1..])
        .arg(path)
        .spawn()
        .map_err(|e| format!("Error running editor `{}`: {}", editor, e))?
        .wait()?;
    if !status.success() {
        return Err(format!("Editor `{}` exited with {}", editor, status).into());
    }
    Ok(())
}

/// The migration whose full tag is `arg`, or else every one called `arg`, i.e.
/// `<timestamp>_<arg>`
fn named<'a>(migrations: &'a [FileMigration], arg: &str) -> Vec<&'a FileMigration> {
    if let Some(migration) = migrations.iter().find(|m| m.tag() == arg) {
        return vec![migration];
    }
    migrations
        .iter()
        .filter(|m| is_named(m.tag(), arg))
        .collect()
}

/// The migrations whose tag has `arg` anywhere in it
fn containing<'a>(migrations: &'a [FileMigration], arg: &str) -> Vec<&'a FileMigration> {
    migrations
        .iter()
        .filter(|m| m.tag().contains(arg))
        .collect()
}

fn join_tags(migrations: &[&FileMigration]) -> String {
    let tags: Vec<&str> = migrations.iter().map(|m| m.tag()).collect();
    tags.join(", ")
}

/// The full tags of the migrations that `name` is the tag or the name of
pub fn tags_named(config: &Config, name: &str) -> Result<Vec<String>> {
    let migrations = migrant_lib::discover_migrations(config.migration_location()?)?;
    Ok(named(&migrations, name)
        .into_iter()
        .map(|m| m.tag().to_owned())
        .collect())
}

/// Resolve an `apply --to` argument to a migration tag: a full tag, or the
/// name after a timestamp when exactly one migration has that name
pub fn resolve_tag(config: &Config, arg: &str) -> Result<String> {
    let migrations = migrant_lib::discover_migrations(config.migration_location()?)?;
    let named = named(&migrations, arg);
    match named.as_slice() {
        [migration] => Ok(migration.tag().to_owned()),
        [] => {
            let similar = containing(&migrations, arg);
            let similar = if similar.is_empty() {
                String::new()
            } else {
                format!(". Similar: {}", join_tags(&similar))
            };
            Err(format!("No migration is named `{}`{}", arg, similar).into())
        }
        _ => Err(format!(
            "`{}` names more than one migration: {}",
            arg,
            join_tags(&named)
        )
        .into()),
    }
}

/// Warn when the migrations directory doesn't exist, since a misconfigured
/// `migration_location` otherwise looks like a project with no migrations
pub fn warn_missing_migrations_dir(config: &Config) -> Result<()> {
    let location = config.migration_location()?;
    if !location.try_exists()? {
        log::warn!("migrations directory {} does not exist", location.display());
    }
    Ok(())
}

/// The tags of the repeatable migrations
pub fn repeatable_tags(statuses: &[MigrationStatus]) -> Vec<String> {
    let repeatable = statuses.iter().filter(|s| s.repeatable() && !s.missing());
    repeatable.map(|s| s.tag().to_owned()).collect()
}

/// Checks a `redo` before it reverts anything, for what would stop it from
/// applying the migrations again
pub struct RedoCheck<'a> {
    /// The tags that it reverts
    pub reverting: &'a [String],
    /// Whether it applies every migration, also a pending one
    pub all: bool,
    pub allow_unknown_tags: bool,
    pub allow_checksum_mismatch: bool,
    pub allow_empty_up: bool,
}

impl RedoCheck<'_> {
    pub fn run(&self, config: &Config, statuses: &[MigrationStatus]) -> Result<()> {
        let reverting = |status: &MigrationStatus| self.reverting.iter().any(|t| t == status.tag());
        for status in statuses {
            if status.repeatable() || reverting(status) {
                continue;
            }
            let (problem, flag) = if status.missing() && !self.allow_unknown_tags {
                ("is not in the migrations directory", "--allow-unknown-tags")
            } else if status.drifted() && !self.allow_checksum_mismatch {
                (
                    "has changed since it was applied",
                    "--allow-checksum-mismatch",
                )
            } else {
                continue;
            };
            return Err(format!(
                "Nothing was reverted, because the applied migration `{}` {}. Resolve it with \
                 `migrant repair`, or pass `{}` to redo anyway",
                status.tag(),
                problem,
                flag
            )
            .into());
        }
        let migrations = migrant_lib::discover_migrations(config.migration_location()?)?;
        let applying = migrations
            .iter()
            .filter(|m| self.all || self.reverting.iter().any(|tag| tag == m.tag()));
        for migration in applying {
            if !self.allow_empty_up && !migration.defines_up() {
                return Err(format!(
                    "Nothing was reverted, because the up.sql of `{}` is blank. Write it (a \
                     comment is enough if there is nothing to run), or pass `--allow-empty-up` to \
                     redo anyway",
                    migration.tag()
                )
                .into());
            }
            migration
                .validate()
                .map_err(|e| format!("Nothing was reverted. {}", e))?;
        }
        Ok(())
    }
}

/// Whether `arg` is `tag`, or its name after the timestamp
fn is_named(tag: &str, arg: &str) -> bool {
    tag == arg || tag.split_once('_').is_some_and(|(_, name)| name == arg)
}

/// The tag of the repair that `arg` is the tag of, or else the only one that it
/// is the name of
fn resolve_repair(repairs: &[Repair], arg: &str) -> Result<String> {
    if repairs.iter().any(|repair| repair.tag() == arg) {
        return Ok(arg.to_owned());
    }
    let named = repairs.iter().map(Repair::tag);
    let named: Vec<&str> = named.filter(|tag| is_named(tag, arg)).collect();
    match named.as_slice() {
        [tag] => Ok((*tag).to_owned()),
        [] => Err(format!("No applied migration named `{}` needs a repair", arg).into()),
        _ => Err(format!(
            "`{}` names more than one migration that needs a repair: {}",
            arg,
            named.join(", ")
        )
        .into()),
    }
}

/// Whether `repair` makes the repairs it finds
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairMode {
    /// Once the user agrees to them
    Ask,
    /// Without asking
    Unasked,
    /// No, it only lists them
    DryRun,
}

/// The document of `repair --format json`
#[derive(Serialize)]
struct RepairDocument<'a> {
    schema_version: u32,
    repairs: &'a [Repair],
    /// Whether they were made
    repaired: bool,
    #[serde(serialize_with = "output::serialize_error")]
    error: Option<Box<dyn std::error::Error>>,
}

/// Accept applied migrations that have changed, and forget ones that are gone,
/// after listing them. With `tags`, only those.
pub fn repair(
    config: &Config,
    migrator: &Migrator,
    tags: &[&String],
    mode: RepairMode,
    quiet: bool,
    json: bool,
) -> Result<()> {
    let mut repairs = config.repairs()?;
    if !tags.is_empty() {
        let mut selected = vec![];
        for tag in tags {
            selected.push(resolve_repair(&repairs, tag)?);
        }
        repairs.retain(|repair| selected.iter().any(|tag| tag == repair.tag()));
    }
    if json {
        let made = match mode {
            RepairMode::DryRun => Ok(()),
            _ => migrator.repair(&repairs),
        };
        let failed = made.is_err();
        let mut document = RepairDocument {
            schema_version: SCHEMA_VERSION,
            repairs: &repairs,
            repaired: mode != RepairMode::DryRun && !failed && !repairs.is_empty(),
            error: made.err().map(Into::into),
        };
        output::print_json(&document)?;
        return document.error.take().map_or(Ok(()), Err);
    }
    if repairs.is_empty() {
        if !quiet {
            outln!("Nothing to repair");
        }
        return Ok(());
    }
    if mode != RepairMode::Unasked || !quiet {
        for repair in &repairs {
            match repair {
                Repair::Forget { tag, .. } => {
                    outln!("Forget: {}  (not in the migrations directory)", tag);
                }
                _ => outln!("Accept: {}  (changed since applied)", repair.tag()),
            }
        }
    }
    match mode {
        RepairMode::DryRun => return Ok(()),
        RepairMode::Unasked => {}
        RepairMode::Ask => {
            outln!(
                "\nThis only changes the migrations table. No SQL is run or reverted, so the \
                 database must already be as the migrations describe."
            );
            if !is_yes(&prompt("Continue? [y/N] ")?) {
                return Err("Cancelled. Nothing was changed".into());
            }
        }
    }
    migrator.repair(&repairs)?;
    if !quiet {
        outln!("Repaired");
    }
    Ok(())
}

/// Print a `--dry-run` plan
pub fn print_plan(plan: &Run) {
    let verb = match plan.direction {
        Direction::Up => "apply",
        _ => "revert",
    };
    if plan.entries.is_empty() {
        outln!("Nothing to {}", verb);
    }
    for entry in &plan.entries {
        let note = if entry.repeatable() {
            " (repeatable)"
        } else {
            ""
        };
        outln!("Would {}: {}{}", verb, entry.tag(), note);
    }
}

/// Print the SQL of an `apply --dry-run --sql` plan, as a script for the
/// database's own client
pub fn print_plan_sql(config: &Config, plan: &Run) -> Result<()> {
    let verb = match plan.direction {
        Direction::Up => "apply",
        _ => "revert",
    };
    if plan.entries.is_empty() {
        outln!("-- Nothing to {}", verb);
    }
    let migrations = migrant_lib::discover_migrations(config.migration_location()?)?;
    for (i, entry) in plan.entries.iter().enumerate() {
        let migration = migrations
            .iter()
            .find(|m| m.tag() == entry.tag())
            .ok_or_else(|| format!("`{}` was deleted while it was planned", entry.tag()))?;
        let path = match plan.direction {
            Direction::Up => migration.up_path(),
            _ => migration.down_path(),
        };
        // Without a file there is nothing to run, which the plan allowed.
        let sql = match path {
            Some(path) => {
                fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?
            }
            None => String::new(),
        };
        if i > 0 {
            outln!();
        }
        outln!("-- {}: {}", verb, entry.tag());
        let begin =
            migration
                .use_transaction(plan.direction)
                .then_some(match config.database_type() {
                    // `begin` starts a block in MariaDB's `ORACLE` mode.
                    DbKind::MySql => "start transaction;",
                    _ => "begin;",
                });
        out!("{}", script(&sql, begin));
        // As a run restores it, for the migrations that follow.
        match config.database_type() {
            DbKind::Postgres => {
                if sql.to_ascii_lowercase().contains("search_path") {
                    outln!("reset search_path;");
                }
                if may_change_role(&sql) {
                    outln!("reset role;");
                }
            }
            DbKind::MySql if may_change_database(&sql) => {
                let name = config.settings().database_name().unwrap_or_default();
                outln!("use `{}`;", name.replace('`', "``"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether `sql` has a `set role`, also with `local` or `session`, or as a call of `set_config`
fn may_change_role(sql: &str) -> bool {
    let sql = sql.to_ascii_lowercase();
    let words: Vec<&str> = sql
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .collect();
    words
        .windows(2)
        .any(|pair| matches!(pair, ["set" | "local" | "session" | "set_config", "role"]))
}

/// Whether a statement, or any other line, of `sql` starts with `use`
fn may_change_database(sql: &str) -> bool {
    sql.split([';', '\n']).any(|statement| {
        let mut words = statement
            .trim_start()
            .split(|c: char| !c.is_alphanumeric() && c != '_');
        words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("use"))
    })
}

/// `sql` as a part of a script: its last statement ended, and in a transaction
/// that `begin` starts if it runs in one
fn script(sql: &str, begin: Option<&str>) -> String {
    let sql = sql.strip_prefix('\u{feff}').unwrap_or(sql).trim();
    let last = sql
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("--"));
    // Only a comment has nothing to end. One can also follow the `;`, or end with one. Where a
    // string looks like a comment there is a second `;`, which the clients ignore.
    let ended = last.is_none_or(|line| {
        let code = line.split('#').next().unwrap_or_default();
        let code = code.split("--").next().unwrap_or_default();
        code.trim_end().ends_with(';')
    });
    let end = if ended { "" } else { "\n;" };
    match begin {
        Some(begin) => format!("{begin}\n{sql}{end}\ncommit;\n"),
        None => format!("{sql}{end}\n"),
    }
}

/// What `check` found in a migration
#[derive(Serialize)]
struct CheckedMigration {
    tag: String,
    /// What would make a run fail, or an `up.sql` that was never written
    problems: Vec<String>,
    /// What only matters to some runs
    warnings: Vec<String>,
}

/// The document of `check --format json`
#[derive(Serialize)]
struct CheckDocument<'a> {
    schema_version: u32,
    /// Whether no migration has a problem
    valid: bool,
    migrations: &'a [CheckedMigration],
}

/// Check the migrations in `dir` without a database, printing every problem
pub fn check(dir: &Path, quiet: bool, json: bool) -> Result<()> {
    if !dir.is_dir() {
        return Err(format!("migrations directory {} does not exist", dir.display()).into());
    }
    let migrations = migrant_lib::discover_migrations(dir)?;
    let checked: Vec<CheckedMigration> = migrations.iter().map(check_migration).collect();
    let invalid = checked.iter().filter(|m| !m.problems.is_empty()).count();
    if json {
        output::print_json(&CheckDocument {
            schema_version: SCHEMA_VERSION,
            valid: invalid == 0,
            migrations: &checked,
        })?;
    } else {
        for migration in &checked {
            for warning in &migration.warnings {
                log::warn!("{}", warning);
            }
            for problem in &migration.problems {
                log::error!("{}", problem);
            }
        }
    }
    if invalid > 0 {
        return Err(format!(
            "{} of {} migrations in {} can't be applied as they are",
            invalid,
            migrations.len(),
            dir.display()
        )
        .into());
    }
    if !quiet && !json {
        match migrations.len() {
            0 => outln!("No migrations in {}", dir.display()),
            1 => outln!("No problems in the migration in {}", dir.display()),
            n => outln!("No problems in the {} migrations in {}", n, dir.display()),
        }
    }
    Ok(())
}

fn check_migration(migration: &FileMigration) -> CheckedMigration {
    let mut problems = vec![];
    let mut warnings = vec![];
    // A file that can't be read is not blank, and `validate` reports it.
    if let Some(up) = migration.up_path().filter(|_| !migration.defines_up()) {
        problems.push(format!(
            "{} is blank. A comment is enough if there is nothing to run",
            up.display()
        ));
    }
    if let Some(down) = migration.down_path() {
        if !migration.defines_down() && !migration.is_repeatable() {
            warnings.push(format!(
                "{} is blank, so reverting the migration needs `--allow-empty-down`. A comment \
                 is enough if there is nothing to undo",
                down.display()
            ));
        }
    }
    if let Err(e) = migration.validate() {
        problems.push(e.to_string());
    }
    CheckedMigration {
        tag: migration.tag().to_owned(),
        problems,
        warnings,
    }
}

/// Write a `Migrant.toml` to `dir`, which must not have one.
///
/// With a `url`, the file has it as its `database_url`. Otherwise the file is a
/// template to fill in.
///
/// When `interactive`, the location is confirmed, the database type and how to
/// connect are prompted for if they aren't given, and `setup` runs. The template
/// opens in the editor if it still has to be filled in.
pub fn init(
    dir: &Path,
    db_type: Option<&str>,
    url: Option<&str>,
    env_defaults: bool,
    interactive: bool,
    quiet: bool,
) -> Result<()> {
    let db_kind = match (db_type, url) {
        (Some(db_type), _) => Some(db_type.parse::<DbKind>()?),
        (None, Some(url)) if !url.starts_with("env:") => {
            Some(Settings::from_url(url)?.database_type())
        }
        _ => None,
    };
    check_no_settings_file(dir)?;
    let dir = if interactive {
        confirm_config_dir(dir)?
    } else {
        dir.to_owned()
    };
    let db_kind = match db_kind {
        Some(kind) => kind,
        None if interactive => prompt_for_database_type()?,
        None => return Err("Say which database with `--type` or `--url`".into()),
    };
    let database = match url {
        Some(url) => Database::Url(url.to_owned()),
        None if interactive && !env_defaults => prompt_for_database(db_kind)?,
        None => Database::Template,
    };

    let initializer = Config::init_in(&dir).with_env_defaults(env_defaults);
    let path = initializer.path();
    let initializer = match db_kind {
        DbKind::Sqlite => {
            let options = Settings::configure_sqlite();
            initializer.with_sqlite_options(match &database {
                Database::Url(url) => options.database_url(url),
                Database::File(file) => options.database_path(file),
                Database::Template => options,
            })
        }
        DbKind::Postgres => {
            let options = Settings::configure_postgres();
            initializer.with_postgres_options(match &database {
                Database::Url(url) => options.database_url(url),
                _ => options,
            })
        }
        DbKind::MySql => {
            let options = Settings::configure_mysql();
            initializer.with_mysql_options(match &database {
                Database::Url(url) => options.database_url(url),
                _ => options,
            })
        }
        other => return Err(format!("unsupported database type: {}", other).into()),
    };

    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {}", dir.display(), e))?;
    initializer.initialize()?;
    if !quiet {
        outln!("Created: {}", path.display());
    }
    if !interactive {
        if !quiet {
            match (&database, db_kind) {
                (Database::Template, DbKind::Sqlite) if !env_defaults => outln!(
                    "The database will be `app.db` next to it, unless you change `database_path`. \
                     Then run `migrant setup`"
                ),
                (Database::Template, _) if !env_defaults => {
                    outln!("Fill in the database settings, then run `migrant setup`");
                }
                _ => outln!("Next, run `migrant setup`"),
            }
        }
        return Ok(());
    }

    let set_up = || {
        if matches!(database, Database::Template) {
            open_in_editor(&path)?;
        }
        setup(&load_config(&path)?, quiet)
    };
    set_up().inspect_err(|_| {
        errln!(
            "`{}` was written, but not set up. Fix the problem below, then run `migrant setup`",
            path.display()
        );
    })?;
    if !quiet {
        outln!("Next, create a migration with `migrant new <NAME>`");
    }
    Ok(())
}

/// How a new settings file says where the database is
enum Database {
    Url(String),
    /// Only for sqlite
    File(String),
    /// By settings to fill in
    Template,
}

fn check_no_settings_file(dir: &Path) -> Result<()> {
    let path = dir.join(CONFIG_FILE);
    if path.try_exists()? {
        return Err(format!(
            "`{}` already exists. Edit it, or delete it first",
            path.display()
        )
        .into());
    }
    Ok(())
}

/// Connect to the database and create or upgrade the migrations table, which
/// the library logs
pub fn setup(config: &Config, quiet: bool) -> Result<()> {
    config.setup()?;
    if !quiet {
        outln!(
            "Setup complete. Applied migrations are recorded in `{}`",
            config.migrations_table()
        );
    }
    Ok(())
}

/// Confirm the settings file location, returning the directory to write it to
fn confirm_config_dir(dir: &Path) -> Result<PathBuf> {
    outln!("This creates {}", dir.join(CONFIG_FILE).display());
    let ans = prompt("Is this ok? [Y/n] ")?;
    if ans.is_empty() || is_yes(&ans) {
        return Ok(dir.to_owned());
    }
    let ans = prompt("Directory to create it in, or nothing to cancel: ")?;
    if ans.is_empty() {
        return Err("Cancelled. Nothing was created".into());
    }
    let mut chosen = dir.join(ans);
    if chosen.file_name() == Some(CONFIG_FILE.as_ref()) {
        chosen.pop();
    }
    check_no_settings_file(&chosen)?;
    Ok(chosen)
}

fn prompt_for_database_type() -> Result<DbKind> {
    loop {
        let answer = prompt("Database type (sqlite, postgres, or mysql): ")?;
        match answer.parse::<DbKind>() {
            Ok(kind) => return Ok(kind),
            Err(_) => outln!("Enter one of sqlite, postgres, or mysql"),
        }
    }
}

fn prompt_for_database(kind: DbKind) -> Result<Database> {
    if kind == DbKind::Sqlite {
        let file = prompt("Database file, from the directory of the `Migrant.toml` [app.db]: ")?;
        return Ok(match file.as_str() {
            "" => Database::File("app.db".into()),
            url if url.starts_with("sqlite:") => Database::Url(file),
            _ => Database::File(file),
        });
    }
    outln!(
        "Database URL, e.g. {}://user:password@localhost/app, or env:DATABASE_URL to read it from \
         that variable or a `.env` file",
        kind
    );
    loop {
        let url = prompt("URL, or nothing to fill in a template: ")?;
        if url.is_empty() {
            return Ok(Database::Template);
        }
        if url.starts_with("env:") {
            return Ok(Database::Url(url));
        }
        match Settings::from_url(&url) {
            Ok(settings) if settings.database_type() == kind => return Ok(Database::Url(url)),
            Ok(settings) => outln!("That is a {} URL", settings.database_type()),
            Err(e) => outln!("{}", e),
        }
    }
}

/// Print the applied and available migrations
pub fn list(config: &Config) -> Result<()> {
    let statuses = config.migration_statuses()?;
    if statuses.is_empty() {
        if config.is_explicit() {
            outln!("No migrations specified");
        } else {
            outln!(
                "No migrations in {}. Create one with `migrant new <NAME>`",
                config.migration_location()?.display()
            );
        }
        return Ok(());
    }
    outln!("Current Migration Status:");
    for mig in &statuses {
        outln!(" -> {}", StatusRow::from(mig).render_text());
    }
    Ok(())
}

/// Open the up or down file of the migration that `arg` is the tag or name of,
/// or else whose tag contains it, prompting for a selection when several match.
pub fn edit(config: &Config, arg: &str, direction: Direction) -> Result<()> {
    let migrations = migrant_lib::discover_migrations(config.migration_location()?)?;
    let mut matches = named(&migrations, arg);
    if matches.is_empty() {
        matches = containing(&migrations, arg);
    }
    let mig = match matches.as_slice() {
        [] => return Err(format!("No migration is named `{}`", arg).into()),
        [migration] => migration,
        _ => select_from_matches(arg, &matches)?,
    };
    let file = match direction {
        Direction::Up => mig.up_path(),
        Direction::Down => mig.down_path(),
    };
    let file =
        file.ok_or_else(|| format!("`{}` has no {} migration file", mig.tag(), direction))?;
    open_in_editor(file)
}

fn select_from_matches<'a>(tag: &str, matches: &[&'a FileMigration]) -> Result<&'a FileMigration> {
    outln!("Migrations matching `{}`:", tag);
    for (row, mig) in matches.iter().enumerate() {
        outln!("  {}) {}", row + 1, mig.tag());
    }
    loop {
        let answer = prompt(&format!("Open which one? [1-{}] ", matches.len()))?;
        let chosen = answer.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        match chosen.and_then(|i| matches.get(i)) {
            Some(migration) => return Ok(migration),
            None => outln!("Enter a number from 1 to {}", matches.len()),
        }
    }
}

/// Open the database's own shell utility.
///
/// | database    | program                                              |
/// |-------------|------------------------------------------------------|
/// | `postgres`  | `psql`                                               |
/// | `sqlite`    | `sqlite3`                                            |
/// | `mysql`     | the first installed of `mysqlsh`, `mysql`, `mariadb` |
///
/// It replaces this process on unix. A parent that waits for it would be ended by the ctrl-c
/// that cancels a query, which leaves the client without the terminal.
pub fn shell(config: &Config) -> Result<()> {
    let path = env::var_os("PATH").unwrap_or_default();
    let spec = build_shell_command(config, || mysql_client(&path))?;
    if spec.may_lack_tls {
        log::warn!(
            "`{}` can't require TLS without verifying the server, so the connection has none if \
             the server doesn't offer it",
            spec.program
        );
    }
    let mut command = Command::new(&spec.program);
    #[cfg(unix)]
    let _option_file = match &spec.option_file {
        Some(contents) => {
            use std::os::fd::AsRawFd;
            let pipe = inherited_pipe(contents)?;
            // An option only accepted as the first one
            command.arg(format!(
                "--defaults-extra-file=/dev/fd/{}",
                pipe.as_raw_fd()
            ));
            Some(pipe)
        }
        None => None,
    };
    command.args(&spec.args).envs(spec.envs);
    let error = run_in_place(command)?;
    if error.kind() != io::ErrorKind::NotFound {
        return Err(format!("Error running `{}`: {}", spec.program, error).into());
    }
    let programs = match config.database_type() {
        DbKind::MySql => "any of `mysqlsh`, `mysql`, and `mariadb`".to_string(),
        _ => format!("`{}`", spec.program),
    };
    Err(format!("Can't find {programs}, which `shell` opens, on your `PATH`").into())
}

/// Replace this process with `command`, or return why it can't be run
#[cfg(unix)]
fn run_in_place(mut command: Command) -> Result<io::Error> {
    use std::os::unix::process::CommandExt;
    Ok(command.exec())
}

/// Run `command` and exit with its status, or return why it can't be run
#[cfg(not(unix))]
fn run_in_place(mut command: Command) -> Result<io::Error> {
    match command.status() {
        Ok(status) => Err(crate::Exit(status.code().unwrap_or(1)).into()),
        Err(error) => Ok(error),
    }
}

/// A pipe that `contents` can be read from, also by the program that replaces this one
#[cfg(unix)]
fn inherited_pipe(contents: &str) -> Result<io::PipeReader> {
    let (reader, mut writer) = io::pipe()?;
    // This doesn't wait for a reader, since a pipe holds more than a password.
    writer.write_all(contents.as_bytes())?;
    rustix::io::fcntl_setfd(&reader, rustix::io::FdFlags::empty()).map_err(io::Error::from)?;
    Ok(reader)
}

/// A database shell invocation: the program, its arguments, and extra
/// environment variables.
///
/// The password is carried in `envs` or `option_file`, never in `args`, so it
/// does not appear in the process' `argv` (`/proc/<pid>/cmdline`), which other
/// local users can read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ShellCommandSpec {
    program: String,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    /// The contents of an option file for `mysqlsh`, which doesn't read the password from an
    /// environment variable. It asks for the password on windows, which has no `/dev/fd`.
    #[cfg_attr(not(unix), allow(dead_code))]
    option_file: Option<String>,
    /// Whether the client can connect without the TLS that the settings require
    may_lack_tls: bool,
}

/// A client for mysql and mariadb
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MySqlClient {
    /// MySQL Shell, `mysqlsh`
    Shell,
    /// `mysql`
    Classic,
    /// MariaDB's, installed as this program. Its TLS options are its own.
    MariaDb(&'static str),
}

/// Whether a directory in `path`, a `$PATH` value, has the program `name`
/// (`name.exe` on Windows)
fn program_in(path: &OsStr, name: &str) -> bool {
    let file = format!("{}{}", name, env::consts::EXE_SUFFIX);
    env::split_paths(path).any(|dir| dir.join(&file).is_file())
}

/// The client to open: MySQL Shell when installed, or else `mysql`, which is MariaDB's on
/// e.g. Debian, or `mariadb`, which MariaDB only installs under that name since version 11
fn mysql_client(path: &OsStr) -> MySqlClient {
    let is_mariadb = |program: &str| {
        Command::new(program)
            .arg("--version")
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("MariaDB"))
    };
    if program_in(path, "mysqlsh") {
        MySqlClient::Shell
    } else if program_in(path, "mysql") && is_mariadb("mysql") {
        MySqlClient::MariaDb("mysql")
    } else if !program_in(path, "mysql") && program_in(path, "mariadb") {
        MySqlClient::MariaDb("mariadb")
    } else {
        MySqlClient::Classic
    }
}

/// The options that have `client` do what migrant does with `mode` and `root_cert`. A root
/// certificate without a mode is not checked by any of the clients, where migrant verifies
/// with it.
fn mysql_tls_args(client: MySqlClient, mode: Option<&str>, root_cert: Option<&str>) -> Vec<String> {
    let mode = mode
        .map(str::to_ascii_uppercase)
        .or(root_cert.map(|_| "VERIFY_IDENTITY".to_string()));
    let root_cert = root_cert.map(|path| format!("--ssl-ca={path}"));
    if !matches!(client, MySqlClient::MariaDb(_)) {
        let mode = mode.map(|mode| format!("--ssl-mode={mode}"));
        return mode.into_iter().chain(root_cert).collect();
    }
    // It either verifies the server, or uses TLS if the server offers it.
    match (mode.as_deref(), root_cert) {
        (Some("DISABLED"), _) => vec!["--skip-ssl".into()],
        (None | Some("PREFERRED"), _) | (Some("REQUIRED"), None) => {
            vec!["--skip-ssl-verify-server-cert".into()]
        }
        (_, root_cert) => ["--ssl-verify-server-cert".to_string()]
            .into_iter()
            .chain(root_cert)
            .collect(),
    }
}

/// An option file of the mysql clients with `password`
fn mysql_option_file(password: &str) -> String {
    let password = password
        .replace('\\', r"\\")
        .replace('"', r#"\""#)
        .replace('\n', r"\n");
    format!("[client]\npassword=\"{password}\"\n")
}

fn decode(s: &str) -> Result<String> {
    Ok(percent_encoding::percent_decode_str(s)
        .decode_utf8()?
        .into_owned())
}

/// Whether a connection parameter is the ssl mode, in the spellings
/// `migrant_lib` accepts
fn is_ssl_mode(key: &str) -> bool {
    key.replace(['-', '_'], "").eq_ignore_ascii_case("sslmode")
}

/// Build the shell invocation for `config` without spawning anything.
///
/// `mysql_client` is only called for mysql, since it can run a program.
fn build_shell_command(
    config: &Config,
    mysql_client: impl FnOnce() -> MySqlClient,
) -> Result<ShellCommandSpec> {
    if config.database_type() == DbKind::Sqlite {
        let path = config.database_path()?;
        if path == Path::new(":memory:") {
            return Err("shell is not supported for in-memory sqlite databases".into());
        }
        let path = path
            .to_str()
            .ok_or_else(|| format!("PathError: Invalid utf8: {:?}", path))?;
        return Ok(ShellCommandSpec {
            program: "sqlite3".to_string(),
            args: vec![path.to_string()],
            ..Default::default()
        });
    }

    let mut url = url::Url::parse(&config.connect_string()?)?;
    let mut password = decode(url.password().unwrap_or_default())?;
    url.set_password(None)
        .map_err(|_| "Unable to strip password from database connection string")?;
    if config.database_type() == DbKind::Postgres {
        // The driver, and psql, prefer one that is a parameter.
        let query = url.query().unwrap_or_default().to_string();
        let (passwords, others): (Vec<_>, Vec<_>) = query
            .split('&')
            .partition(|param| param.starts_with("password="));
        if let Some((_, value)) = passwords.last().and_then(|param| param.split_once('=')) {
            password = decode(value)?;
            let others = others.join("&");
            url.set_query((!others.is_empty()).then_some(&others));
        }
    }
    // Without a password, the client keeps its own ways to find one, e.g.
    // `PGPASSWORD` or `.pgpass`.
    let password_env = |name: &str| match password.as_str() {
        "" => vec![],
        password => vec![(name.to_string(), password.to_string())],
    };
    let ssl_mode = url
        .query_pairs()
        .find(|(key, _)| is_ssl_mode(key))
        .map(|(_, value)| value.into_owned());
    let ssl_cert_file = config
        .ssl_cert_file()
        .map(|path| path.to_string_lossy().into_owned());
    match config.database_type() {
        // psql reads the password from `PGPASSWORD`.
        DbKind::Postgres => {
            let mut envs = password_env("PGPASSWORD");
            if let Some(path) = ssl_cert_file {
                envs.push(("PGSSLROOTCERT".to_string(), path));
                if ssl_mode.is_none() {
                    envs.push(("PGSSLMODE".to_string(), "verify-full".to_string()));
                }
            } else if ssl_mode.is_some_and(|mode| mode.eq_ignore_ascii_case("verify-full")) {
                // Its default is a file in the home directory.
                envs.push(("PGSSLROOTCERT".to_string(), "system".to_string()));
            }
            Ok(ShellCommandSpec {
                program: "psql".to_string(),
                args: vec![url.to_string()],
                envs,
                ..Default::default()
            })
        }
        DbKind::MySql => {
            let client = mysql_client();
            let mut options = mysql_tls_args(client, ssl_mode.as_deref(), ssl_cert_file.as_deref());
            // The parameters are the driver's. `mysqlsh` fails on one it doesn't
            // know, and the ssl mode is an argument already.
            url.set_query(None);
            let mut params = config.settings().database_params();
            if let Some((_, socket)) = params.find(|(key, _)| *key == "socket") {
                // The clients only use a socket for this host.
                url.set_host(Some("localhost"))?;
                url.set_port(None)
                    .map_err(|_| "Unable to strip port from database connection string")?;
                options.push(format!("--socket={}", socket));
            }
            let program = match client {
                MySqlClient::Shell => "mysqlsh",
                MySqlClient::Classic => "mysql",
                MySqlClient::MariaDb(program) => program,
            };
            let mut args = if client == MySqlClient::Shell {
                vec!["--sql".to_string(), "--uri".to_string(), url.to_string()]
            } else {
                // The others don't accept a URI, or the brackets that an IPv6
                // address has in one.
                let host = url.host_str().unwrap_or("localhost");
                vec![
                    "-h".to_string(),
                    decode(host.trim_matches(['[', ']']))?,
                    "-P".to_string(),
                    url.port().unwrap_or(3306).to_string(),
                    "-u".to_string(),
                    decode(url.username())?,
                    "-D".to_string(),
                    decode(url.path().trim_start_matches('/'))?,
                ]
            };
            args.append(&mut options);
            let (envs, option_file) = match client {
                MySqlClient::Shell if password.is_empty() => (vec![], None),
                MySqlClient::Shell => (vec![], Some(mysql_option_file(&password))),
                _ => (password_env("MYSQL_PWD"), None),
            };
            Ok(ShellCommandSpec {
                program: program.to_string(),
                args,
                envs,
                option_file,
                may_lack_tls: matches!(client, MySqlClient::MariaDb(_))
                    && ssl_cert_file.is_none()
                    && ssl_mode.is_some_and(|mode| mode.eq_ignore_ascii_case("required")),
            })
        }
        other => Err(format!("shell is not supported for {}", other).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A password with characters that must be percent-encoded in a URL: `@`
    // becomes `%40` and the space becomes `%20`. If the raw or encoded form
    // ever leaks into `argv`, these tests catch it.
    const RAW_PASSWORD: &str = "p@ss w";
    const ENCODED_PASSWORD: &str = "p%40ss%20w";

    fn postgres_config() -> Config {
        let settings = Settings::configure_postgres()
            .database_name("mydb")
            .database_user("myuser")
            .database_password(RAW_PASSWORD)
            .database_host("localhost")
            .database_port(5432)
            .build()
            .unwrap();
        Config::with_settings(settings)
    }

    fn mysql_config() -> Config {
        let settings = Settings::configure_mysql()
            .database_name("mydb")
            .database_user("myuser")
            .database_password(RAW_PASSWORD)
            .database_host("localhost")
            .database_port(3306)
            .build()
            .unwrap();
        Config::with_settings(settings)
    }

    /// Finding a client can run it, so other databases don't look for one.
    fn no_client() -> MySqlClient {
        panic!("only mysql needs one of its clients")
    }

    fn assert_no_password_in_args(args: &[String]) {
        for arg in args {
            assert!(
                !arg.contains(RAW_PASSWORD),
                "raw password leaked into argv: {:?}",
                arg
            );
            assert!(
                !arg.contains(ENCODED_PASSWORD),
                "encoded password leaked into argv: {:?}",
                arg
            );
        }
    }

    fn has_env(spec: &ShellCommandSpec, key: &str) -> bool {
        spec.envs.iter().any(|(k, v)| k == key && v == RAW_PASSWORD)
    }

    #[test]
    fn scripts_end_their_last_statement() {
        let begin = Some("begin;");
        for (sql, begin, expected) in [
            ("select 1;\n", begin, "begin;\nselect 1;\ncommit;\n"),
            ("\u{feff}select 1", begin, "begin;\nselect 1\n;\ncommit;\n"),
            (
                "select 1 -- one\n-- done\n",
                None,
                "select 1 -- one\n-- done\n;\n",
            ),
            ("select 1;\n\n-- done", None, "select 1;\n\n-- done\n"),
            ("select 1; -- done", None, "select 1; -- done\n"),
            ("select 1; -- a -- b", None, "select 1; -- a -- b\n"),
            ("select 1 -- done;", None, "select 1 -- done;\n;\n"),
            ("select 1 # done;", None, "select 1 # done;\n;\n"),
            ("select '--';", None, "select '--';\n;\n"),
            ("-- nothing", None, "-- nothing\n"),
        ] {
            assert_eq!(script(sql, begin), expected, "{sql:?}");
        }
    }

    #[test]
    fn role_changes_are_found() {
        for (sql, expected) in [
            ("set role app;", true),
            ("select 1;\nSET LOCAL\n  ROLE \"app\";", true),
            ("set session role = app;", true),
            ("select pg_catalog.set_config('role', 'app', false);", true),
            ("create role app; alter role app login;", false),
            ("update users set role_id = 1;", false),
        ] {
            assert_eq!(may_change_role(sql), expected, "{sql:?}");
        }
    }

    #[test]
    fn use_statements_are_found() {
        for (sql, expected) in [
            ("use other;", true),
            ("select 1; USE `other`", true),
            ("select 1;\n  use`other`;", true),
            ("select use_count from users;", false),
            ("use_count;", false),
            ("", false),
        ] {
            assert_eq!(may_change_database(sql), expected, "{sql:?}");
        }
    }

    #[test]
    fn editor_commands_split_into_arguments() {
        for (command, words) in [
            ("vim", &["vim"][..]),
            ("  code  -w\t--new-window ", &["code", "-w", "--new-window"]),
            (
                r#""C:\Program Files\ed\ed.exe" -w"#,
                &[r"C:\Program Files\ed\ed.exe", "-w"],
            ),
            (
                r#"emacs --eval '(say "hi")' ''"#,
                &["emacs", "--eval", r#"(say "hi")"#, ""],
            ),
            (r#"ed --name="a b""#, &["ed", "--name=a b"]),
            ("  ", &[]),
        ] {
            assert_eq!(split_command(command), words, "{command}");
        }

        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("my editor");
        std::fs::write(&spaced, "").unwrap();
        let spaced = spaced.to_str().unwrap();
        assert_eq!(split_command(spaced), [spaced]);
    }

    #[test]
    fn programs_are_found_with_the_platform_suffix() {
        let empty = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = format!("mysqlsh{}", env::consts::EXE_SUFFIX);
        std::fs::write(dir.path().join(file), "").unwrap();

        let path = env::join_paths([empty.path(), dir.path()]).unwrap();
        assert!(program_in(&path, "mysqlsh"));
        assert!(!program_in(&path, "mysql"));
        assert!(!program_in(OsStr::new(""), "mysqlsh"));
    }

    #[test]
    fn postgres_shell_keeps_password_out_of_argv() {
        let spec = build_shell_command(&postgres_config(), no_client).unwrap();
        assert_eq!(spec.program, "psql");
        assert_no_password_in_args(&spec.args);
        assert!(spec.args.iter().any(|a| a.starts_with("postgres://")));
        assert!(has_env(&spec, "PGPASSWORD"), "{:?}", spec.envs);

        // The driver takes it as a parameter too.
        for (query, expected) in [
            ("password=p%40ss%20w", "postgres://me@localhost:5432/app"),
            (
                "connect_timeout=5&password=p%40ss%20w&options=-c%20a%3Db",
                "postgres://me@localhost:5432/app?connect_timeout=5&options=-c%20a%3Db",
            ),
        ] {
            let url = format!("postgres://me:other@localhost:5432/app?{query}");
            let config = Config::with_settings(Settings::from_url(&url).unwrap());
            let spec = build_shell_command(&config, no_client).unwrap();
            assert_eq!(spec.args, [expected]);
            assert!(has_env(&spec, "PGPASSWORD"), "{:?}", spec.envs);
        }
    }

    #[test]
    fn shell_without_a_password_leaves_the_client_to_find_one() {
        for (url, client) in [
            ("postgres://me@localhost/app", MySqlClient::Classic),
            ("mysql://me@localhost/app", MySqlClient::Classic),
            ("mysql://me@localhost/app", MySqlClient::Shell),
        ] {
            let config = Config::with_settings(Settings::from_url(url).unwrap());
            let spec = build_shell_command(&config, || client).unwrap();
            assert!(spec.envs.is_empty(), "{:?}", spec.envs);
            assert_eq!(spec.option_file, None);
        }
    }

    // SHELL-1
    #[test]
    fn an_option_file_has_any_password() {
        for (password, line) in [
            ("secret", r#"password="secret""#),
            (r#"a#b "c\d'e"#, r#"password="a#b \"c\\d'e""#),
            ("a\nb\\", r#"password="a\nb\\""#),
        ] {
            assert_eq!(mysql_option_file(password), format!("[client]\n{line}\n"));
        }
    }

    #[test]
    fn shell_connects_with_the_configured_tls() {
        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("ca.pem");
        let ca_arg = format!("--ssl-ca={}", ca.display());

        let postgres = |params: &[(&str, &str)]| {
            let settings = Settings::configure_postgres()
                .database_url("postgres://me@localhost/app")
                .database_params(params)
                .ssl_cert_file(&ca)
                .build()
                .unwrap();
            build_shell_command(&Config::with_settings(settings), no_client).unwrap()
        };
        let cert_env = ("PGSSLROOTCERT".to_string(), ca.display().to_string());
        let mode_env = ("PGSSLMODE".to_string(), "verify-full".to_string());
        assert_eq!(postgres(&[]).envs, [cert_env.clone(), mode_env]);
        assert_eq!(postgres(&[("sslmode", "verify-ca")]).envs, [cert_env]);

        let envs = |params: &str| {
            let url = format!("postgres://me@localhost/app?{params}");
            let config = Config::with_settings(Settings::from_url(&url).unwrap());
            build_shell_command(&config, no_client).unwrap().envs
        };
        let system = [("PGSSLROOTCERT".to_string(), "system".to_string())];
        assert_eq!(envs("sslmode=verify-full"), system);
        assert_eq!(envs("sslrootcert=system"), system);
        assert_eq!(envs("sslmode=require"), []);

        let mysql = |mode: &str, with_ca: bool, client: MySqlClient| {
            let mut settings =
                Settings::configure_mysql().database_url(format!("mysql://me@localhost/app{mode}"));
            if with_ca {
                settings = settings.ssl_cert_file(&ca);
            }
            let config = Config::with_settings(settings.build().unwrap());
            build_shell_command(&config, || client).unwrap()
        };
        for client in [MySqlClient::Classic, MySqlClient::Shell] {
            let args = mysql("?ssl-mode=required", false, client).args;
            assert_eq!(args.last().unwrap(), "--ssl-mode=REQUIRED");
            let args = mysql("", true, client).args;
            assert!(
                args.ends_with(&["--ssl-mode=VERIFY_IDENTITY".into(), ca_arg.clone()]),
                "{args:?}"
            );
            let args = mysql("", false, client).args;
            assert!(!args.iter().any(|a| a.contains("ssl")), "{args:?}");
        }

        // SHELL-5
        let mariadb = |mode: &str, with_ca: bool| {
            let spec = mysql(mode, with_ca, MySqlClient::MariaDb("mariadb"));
            assert_eq!(spec.program, "mariadb");
            (spec.args[8..].to_vec(), spec.may_lack_tls)
        };
        let any = "--skip-ssl-verify-server-cert".to_string();
        let verify = "--ssl-verify-server-cert".to_string();
        assert_eq!(mariadb("", false), (vec![any.clone()], false));
        assert_eq!(
            mariadb("?ssl-mode=preferred", true),
            (vec![any.clone()], false)
        );
        assert_eq!(mariadb("?ssl-mode=required", false), (vec![any], true));
        assert_eq!(
            mariadb("?ssl-mode=disabled", false),
            (vec!["--skip-ssl".to_string()], false)
        );
        assert_eq!(
            mariadb("?ssl-mode=VERIFY_IDENTITY", false),
            (vec![verify.clone()], false)
        );
        for mode in ["", "?ssl-mode=required", "?ssl-mode=verify_ca"] {
            assert_eq!(
                mariadb(mode, true),
                (vec![verify.clone(), ca_arg.clone()], false),
                "{mode}"
            );
        }
    }

    #[test]
    fn mysqlsh_shell_keeps_password_out_of_argv() {
        let spec = build_shell_command(&mysql_config(), || MySqlClient::Shell).unwrap();
        assert_eq!(spec.program, "mysqlsh");
        assert_no_password_in_args(&spec.args);
        assert!(spec.args.iter().any(|a| a.starts_with("mysql://")));
        // It ignores `MYSQL_PWD`.
        assert_eq!(spec.envs, []);
        assert_eq!(spec.option_file, Some(mysql_option_file(RAW_PASSWORD)));
    }

    #[test]
    fn mysql_classic_shell_fallback_keeps_password_out_of_argv() {
        let spec = build_shell_command(&mysql_config(), || MySqlClient::Classic).unwrap();
        assert_eq!(spec.program, "mysql");
        assert_no_password_in_args(&spec.args);
        assert_eq!(
            spec.args,
            vec![
                "-h",
                "localhost",
                "-P",
                "3306",
                "-u",
                "myuser",
                "-D",
                "mydb"
            ]
        );
        assert!(has_env(&spec, "MYSQL_PWD"), "{:?}", spec.envs);
    }

    #[test]
    fn mysql_classic_shell_decodes_url_components() {
        let settings = Settings::configure_mysql()
            .database_name("my db")
            .database_user("my user")
            .database_password(RAW_PASSWORD)
            .database_host("db.local")
            .database_port(3307)
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        let spec = build_shell_command(&config, || MySqlClient::Classic).unwrap();
        assert_eq!(
            spec.args,
            vec!["-h", "db.local", "-P", "3307", "-u", "my user", "-D", "my db"]
        );

        let settings = Settings::from_url("mysql://me@[::1]/app").unwrap();
        let config = Config::with_settings(settings);
        let spec = build_shell_command(&config, || MySqlClient::Classic).unwrap();
        assert_eq!(spec.args[..2], ["-h", "::1"]);
        let spec = build_shell_command(&config, || MySqlClient::Shell).unwrap();
        assert_eq!(spec.args[2], "mysql://me@[::1]:3306/app");
    }

    // SHELL-3
    #[test]
    fn mysql_shells_get_the_socket_and_no_driver_parameters() {
        let args = |params: &str, client: MySqlClient| {
            let url = format!("mysql://me@db:3307/app?{params}");
            let config = Config::with_settings(Settings::from_url(&url).unwrap());
            build_shell_command(&config, || client).unwrap().args
        };
        let params = "sslmode=required&tcp_connect_timeout_ms=1000";
        assert_eq!(
            args(params, MySqlClient::Shell),
            [
                "--sql",
                "--uri",
                "mysql://me@db:3307/app",
                "--ssl-mode=REQUIRED"
            ]
        );
        let params = "socket=%2Ftmp%2Fmy%20sql.sock";
        assert_eq!(
            args(params, MySqlClient::Shell)[2..],
            ["mysql://me@localhost/app", "--socket=/tmp/my sql.sock"]
        );
        let classic = args(params, MySqlClient::Classic);
        assert_eq!(classic[..2], ["-h", "localhost"]);
        assert_eq!(classic.last().unwrap(), "--socket=/tmp/my sql.sock");
    }

    #[test]
    fn sqlite_shell_opens_database_path() {
        // A tempdir path is absolute on every platform; `/tmp` is not on Windows.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("some.db");
        let settings = Settings::configure_sqlite()
            .database_path(&db)
            .build()
            .unwrap();
        let spec = build_shell_command(&Config::with_settings(settings), no_client).unwrap();
        assert_eq!(spec.program, "sqlite3");
        assert_eq!(spec.args, vec![db.to_str().unwrap()]);
        assert!(spec.envs.is_empty());
    }

    #[test]
    fn in_memory_sqlite_shell_errors() {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let res = build_shell_command(&Config::with_settings(settings), no_client);
        assert!(res.is_err(), "expected an error, got {:?}", res);
    }
}
