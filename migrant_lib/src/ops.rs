/*!
File-based migration management operations, compatible with the `migrant` CLI tool
*/
use std::collections::HashMap;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use log::warn;
use walkdir::WalkDir;

use crate::config::{Config, DbSettings};
use crate::errors::*;
use crate::macros::{bail, err};
use crate::migratable::{validate_migrations, Migratable};
use crate::migration::FileMigration;
use crate::migrator::Direction;
use crate::util::{open_file_in_fg, prompt};
use crate::{stamp, tags, DbKind, CONFIG_FILE};

/// Search for a `Migrant.toml` settings file in the given directory
/// and all of its parent directories
pub fn search_for_settings_file<T: AsRef<Path>>(base: T) -> Option<PathBuf> {
    let mut dir = Some(base.as_ref());
    while let Some(d) = dir {
        let candidate = d.join(CONFIG_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = d.parent();
    }
    None
}

/// Search for available migrations in the given migration directory
///
/// Migration directories are expected to be named `<14-digit-timestamp>_<tag>`
/// and contain an `up.sql` file. A `down.sql` is optional: a migration without
/// one is a no-op in the down direction (reverting it removes its bookkeeping
/// row without running SQL), which is the shape repeatable migrations require.
///
/// Intended only for use with `FileMigration`s not managed directly in source
/// with `Config::use_migrations`.
pub(crate) fn search_for_migrations(mig_root: &Path) -> Result<Vec<FileMigration>> {
    // collect any .sql files into a Map<parent-dir, Vec<up&down files>>
    let mut files: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    for entry in WalkDir::new(mig_root).into_iter().filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.extension() != Some(OsStr::new("sql")) {
            continue;
        }
        let Some(parent) = path.parent() else {
            continue;
        };
        files
            .entry(parent.to_path_buf())
            .or_default()
            .push(path.to_path_buf());
    }

    // transform up&down files into a Vec<FileMigration>
    let mut migrations = vec![];
    for (dir, migs) in &files {
        let full_name = dir
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| err!(Path, "Error extracting file-name from: {:?}", dir))?;
        if !tags::is_valid_full_tag(full_name) {
            return Err(Error::tag_error(
                full_name,
                format!(
                    "migration directory {} must be named `[0-9]{{14}}_[a-z0-9_-]+`",
                    dir.display()
                ),
            ));
        }
        let (stamp, _) = full_name
            .split_once('_')
            .ok_or_else(|| Error::tag_error(full_name, "must follow `<timestamp>_<tag>`"))?;
        if !stamp::is_valid(stamp) {
            return Err(Error::tag_error(
                full_name,
                format!(
                    "timestamp `{}` must be a valid UTC date-time `YYYYMMDDhhmmss`",
                    stamp
                ),
            ));
        }

        let mut up = None;
        let mut down = None;
        for mig in migs {
            match mig.file_stem().and_then(OsStr::to_str) {
                Some("up") => up = Some(mig.clone()),
                Some("down") => down = Some(mig.clone()),
                _ => warn!("Ignoring unexpected sql file: {:?}", mig),
            }
        }
        if up.is_none() {
            bail!(
                Migration,
                "Migration directory {} has no up.sql",
                dir.display()
            )
        }
        // A missing `down.sql` is allowed: the migration simply has no down
        // direction to run. Repeatable migrations must have none at all.
        migrations.push(FileMigration {
            up,
            down,
            tag: full_name.to_owned(),
            no_transaction: false,
            repeatable: false,
        });
    }

    // Order chronologically: the 14-digit stamp prefix is fixed width, so the
    // full tag's string order is chronological, and same-second migrations are
    // ordered by name. That makes the result a total, deterministic order
    // independent of the HashMap iteration order above. Without the tiebreak,
    // migrations sharing a stamp second would keep the random HashMap order,
    // and the migrator's strict ordering check (which treats discovery order
    // as authoritative) would spuriously flag them as out-of-order.
    migrations.sort_by(|a, b| a.tag.cmp(&b.tag));
    Ok(migrations)
}

/// The status of a single migration
#[derive(Debug, Clone)]
pub struct MigrationStatus {
    tag: String,
    applied: bool,
    repeatable: bool,
    pending: bool,
    applied_at: Option<SystemTime>,
    checksum: Option<String>,
    recorded_checksum: Option<String>,
}

impl MigrationStatus {
    /// The full migration tag
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// Whether the migration is currently applied, i.e. has a bookkeeping row.
    ///
    /// A repeatable migration that has run at least once is `applied` even when
    /// it is [`pending`](MigrationStatus::pending) a re-run.
    pub fn applied(&self) -> bool {
        self.applied
    }

    /// Whether the migration is repeatable: it re-runs whenever its up-SQL
    /// checksum changes, instead of applying exactly once. See
    /// [`Migratable::is_repeatable`](crate::Migratable::is_repeatable).
    pub fn repeatable(&self) -> bool {
        self.repeatable
    }

    /// Whether the migration would run on the next `Up` run: a versioned
    /// migration that is not yet applied, or a repeatable migration whose
    /// current checksum differs from the recorded one (or that has never run).
    pub fn pending(&self) -> bool {
        self.pending
    }

    /// When the migration was applied (for a repeatable migration, when it
    /// last ran), as recorded by the database. `None` when not applied.
    pub fn applied_at(&self) -> Option<SystemTime> {
        self.applied_at
    }

    /// The migration's current checksum (see
    /// [`Migratable::checksum`](crate::Migratable::checksum))
    pub fn checksum(&self) -> Option<&str> {
        self.checksum.as_deref()
    }

    /// The checksum recorded when the migration was applied. `None` when not
    /// applied, or when the row has no checksum (programmatic migrations and
    /// rows recorded before checksums existed).
    pub fn recorded_checksum(&self) -> Option<&str> {
        self.recorded_checksum.as_deref()
    }

    /// Whether an applied versioned migration has changed since it was
    /// applied: both checksums are known and differ. An `Up` run fails on it
    /// with [`Error::ChecksumMismatch`](crate::Error::ChecksumMismatch) unless
    /// [`allow_checksum_mismatch`](crate::Migrator::allow_checksum_mismatch) is
    /// set. Always `false` for a repeatable migration, where a change is
    /// reported by [`pending`](MigrationStatus::pending) instead.
    pub fn drifted(&self) -> bool {
        !self.repeatable
            && matches!(
                (&self.recorded_checksum, &self.checksum),
                (Some(recorded), Some(current)) if recorded != current
            )
    }
}

/// Return the status of all migrations being managed: either those explicitly
/// defined on the config, or file-migrations under `migration_location`.
///
/// Applied state is read from the database on each call, so no
/// `Config::reload` is needed after a `Migrator` run.
pub fn migration_statuses(config: &Config) -> Result<Vec<MigrationStatus>> {
    let mut config = config.clone();
    config.refresh_applied()?;
    let available: Vec<Box<dyn Migratable>> = match config.migrations {
        Some(ref migs) => migs.clone(),
        None => {
            let location = config.migration_location()?;
            search_for_migrations(&location)?
                .into_iter()
                .map(|m| m.boxed())
                .collect()
        }
    };
    // Report the same errors a run would, so `status`/`list` never render an
    // unusable migration set as healthy and leave `apply` to be the one that
    // fails.
    validate_migrations(&available)?;
    Ok(available
        .into_iter()
        .map(|m| {
            let tag = m.tag().to_owned();
            let checksum = m.checksum();
            // Every applied tag has an entry (`None` for a NULL checksum).
            let recorded = config.recorded_checksums.get(&tag);
            let applied = recorded.is_some();
            let repeatable = m.is_repeatable();
            // A repeatable migration is due whenever its recorded checksum no
            // longer matches its current one (or it has never run); a versioned
            // one is due only until it is applied.
            let pending = match recorded {
                None => true,
                Some(recorded) => repeatable && recorded.as_deref() != checksum.as_deref(),
            };
            let applied_at = config
                .recorded_applied_at
                .get(&tag)
                .and_then(|&secs| u64::try_from(secs).ok())
                .map(|secs| UNIX_EPOCH + Duration::from_secs(secs));
            MigrationStatus {
                recorded_checksum: recorded.cloned().flatten(),
                tag,
                applied,
                repeatable,
                pending,
                applied_at,
                checksum,
            }
        })
        .collect())
}

/// Preview the managed migrations that would run on the next `Up` run, in the
/// order they would be applied: pending versioned migrations first (definition
/// order for explicit migrations, timestamp order for file migrations), then
/// the pending repeatable migrations.
///
/// This does not apply anything. Applied state is read from the database on
/// each call, as with [`migration_statuses`].
pub fn pending_migrations(config: &Config) -> Result<Vec<String>> {
    let statuses = migration_statuses(config)?;
    let (repeatable, versioned): (Vec<_>, Vec<_>) = statuses
        .into_iter()
        .filter(|status| status.pending)
        .partition(|status| status.repeatable);
    Ok(versioned
        .into_iter()
        .chain(repeatable)
        .map(|status| status.tag)
        .collect())
}

/// List the currently applied and available migrations under `migration_location`
pub fn list(config: &Config) -> Result<()> {
    let statuses = migration_statuses(config)?;
    if statuses.is_empty() {
        if config.is_explicit() {
            println!("No migrations specified");
        } else {
            println!(
                "No migrations found under {:?}",
                config.migration_location()?
            );
        }
        return Ok(());
    }
    println!("Current Migration Status:");
    for mig in &statuses {
        println!(
            " -> [{x}] {name}{note}",
            x = mark(mig),
            name = mig.tag,
            note = note(mig)
        );
    }
    Ok(())
}

/// The status mark for a migration row: applied, pending, or a repeatable
/// migration that is due to re-run.
fn mark(status: &MigrationStatus) -> char {
    match (status.applied, status.pending) {
        (true, true) => '~',
        (true, false) => '✓',
        (false, _) => ' ',
    }
}

/// The trailing annotation for a migration row. Empty for versioned migrations.
/// A repeatable migration that has never run "will run"; only one with a
/// recorded row it no longer matches "will re-run".
fn note(status: &MigrationStatus) -> &'static str {
    if status.drifted() {
        return "  (changed since applied)";
    }
    match (status.repeatable, status.pending, status.applied) {
        (false, _, _) => "",
        (true, true, true) => "  (repeatable, will re-run)",
        (true, true, false) => "  (repeatable, will run)",
        (true, false, _) => "  (repeatable)",
    }
}

/// The migration directory and files created by [`create_migration`] or
/// [`create_repeatable_migration`].
#[derive(Debug, Clone)]
pub struct NewMigration {
    dir: PathBuf,
    up: PathBuf,
    down: Option<PathBuf>,
}

impl NewMigration {
    /// The created migration directory (`<migration_location>/<stamp>_<tag>`)
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The created `up.sql` file path
    pub fn up_path(&self) -> &Path {
        &self.up
    }

    /// The created `down.sql` file path, `None` for a repeatable migration
    /// (which is forward-only and has no down direction)
    pub fn down_path(&self) -> Option<&Path> {
        self.down.as_deref()
    }
}

/// Create a new migration with the given tag, returning the paths that were
/// created.
///
/// Generated tags will follow the format `{DT-STAMP}_{TAG}`
///
/// Intended only for use when running in "migrant CLI compatibility mode"
/// where migrations (`FileMigration`s) are all files with names following
/// the expected timestamp formatted name.
pub fn create_migration(config: &Config, tag: &str) -> Result<NewMigration> {
    let (mig_dir, up) = create_migration_dir(config, tag)?;
    let down = mig_dir.join("down.sql");
    fs::File::create(&down)?;
    Ok(NewMigration {
        dir: mig_dir,
        up,
        down: Some(down),
    })
}

/// Create a new repeatable migration with the given tag, returning the paths
/// that were created.
///
/// Only an `up.sql` is created, seeded with the `-- migrant:repeatable`
/// directive: a repeatable migration re-runs whenever that file's checksum
/// changes and is forward-only, so it must not have a down direction. See
/// [`Migratable::is_repeatable`](crate::Migratable::is_repeatable).
pub fn create_repeatable_migration(config: &Config, tag: &str) -> Result<NewMigration> {
    let (mig_dir, up) = create_migration_dir(config, tag)?;
    fs::write(
        &up,
        format!("-- {}\n", crate::migration::REPEATABLE_DIRECTIVE),
    )?;
    Ok(NewMigration {
        dir: mig_dir,
        up,
        down: None,
    })
}

/// Create the timestamped migration directory and its (empty) `up.sql`,
/// returning both paths.
fn create_migration_dir(config: &Config, tag: &str) -> Result<(PathBuf, PathBuf)> {
    if !tags::is_valid_simple_tag(tag) {
        return Err(Error::tag_error(tag, "tags may only contain `[a-z0-9-]`"));
    }
    let folder = format!("{stamp}_{tag}", stamp = stamp::now(), tag = tag);

    let mig_dir = config.migration_location()?.join(folder);
    fs::create_dir_all(&mig_dir)?;

    let up = mig_dir.join("up.sql");
    fs::File::create(&up)?;
    Ok((mig_dir, up))
}

/// Open a repl connection to the given `Config` settings
///
/// Note, the respective database shell utility is expected to be available in `$PATH`.
///
/// | Database    |    Utility                                                 |
/// |-------------|------------------------------------------------------------|
/// | `postgres`  | `psql`                                                     |
/// | `sqlite`    | `sqlite3`                                                  |
/// | `mysql`     | `mysqlsh` (`mysql-shell`) if installed, otherwise `mysql`  |
///
pub fn shell(config: &Config) -> Result<()> {
    let spec = build_shell_command(config, program_on_path("mysqlsh"))?;
    let mut command = Command::new(&spec.program);
    command.args(&spec.args);
    for (key, value) in &spec.envs {
        command.env(key, value);
    }
    command
        .spawn()
        .map_err(|e| {
            err!(
                ShellCommand,
                "Error running command `{}`. Is it available on your PATH? -> {}",
                spec.program,
                e
            )
        })?
        .wait()?;
    Ok(())
}

/// A fully-resolved database shell invocation: the program to run, its
/// arguments, and any extra environment variables it should be spawned with.
///
/// Secrets (the database password) are carried out-of-band in `envs` rather
/// than in `args`, so they never appear in the process' `argv`
/// (`/proc/<pid>/cmdline`), which is world-readable to other local users.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellCommandSpec {
    program: String,
    args: Vec<String>,
    envs: Vec<(String, String)>,
}

/// Check whether an executable with the given name exists on `$PATH`.
fn program_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

/// Build the shell invocation for the given `Config` without spawning anything.
///
/// `mysqlsh_available` selects the mysql client: MySQL Shell (`mysqlsh`) when
/// it is installed, otherwise the classic `mysql` client.
///
/// This is factored out of `shell()` so the command construction (in
/// particular, that the password is kept out of `argv`) is unit-testable
/// without a live database or an installed shell utility.
fn build_shell_command(config: &Config, mysqlsh_available: bool) -> Result<ShellCommandSpec> {
    match config.database_type() {
        DbKind::Sqlite => {
            if config.settings.inner.is_memory_sqlite() {
                bail!(
                    ShellCommand,
                    "shell is not supported for in-memory sqlite databases"
                )
            }
            let db_path = config.database_path_string()?;
            Ok(ShellCommandSpec {
                program: "sqlite3".to_string(),
                args: vec![db_path],
                envs: vec![],
            })
        }
        DbKind::Postgres => {
            let (uri, password) = connect_uri_without_password(config)?;
            // psql reads the password from `PGPASSWORD` when present.
            Ok(ShellCommandSpec {
                program: "psql".to_string(),
                args: vec![uri],
                envs: vec![("PGPASSWORD".to_string(), password)],
            })
        }
        DbKind::MySql => {
            let (uri, password) = connect_uri_without_password(config)?;
            // Both clients honor `MYSQL_PWD` for classic-protocol password auth.
            if mysqlsh_available {
                Ok(ShellCommandSpec {
                    program: "mysqlsh".to_string(),
                    args: vec!["--sql".to_string(), "--uri".to_string(), uri],
                    envs: vec![("MYSQL_PWD".to_string(), password)],
                })
            } else {
                // The classic `mysql` client does not accept a URI; build its
                // flags from the settings directly.
                let server = match &config.settings.inner {
                    DbSettings::MySql(s) => s,
                    _ => unreachable!("database_type checked above"),
                };
                Ok(ShellCommandSpec {
                    program: "mysql".to_string(),
                    args: vec![
                        "-h".to_string(),
                        server.host_or_default(),
                        "-P".to_string(),
                        server.port_or_default("3306"),
                        "-u".to_string(),
                        server.database_user.clone(),
                        "-D".to_string(),
                        server.database_name.clone(),
                    ],
                    envs: vec![("MYSQL_PWD".to_string(), password)],
                })
            }
        }
    }
}

/// Return `(connect_uri, raw_password)` for a server database `Config`.
///
/// The returned URI has its password component stripped so it is safe to pass
/// as a command-line argument. The password is returned separately as its raw
/// (non-percent-encoded) value, taken straight from the settings so it never
/// round-trips through URL encoding.
fn connect_uri_without_password(config: &Config) -> Result<(String, String)> {
    let raw_password = match &config.settings.inner {
        DbSettings::Postgres(s) | DbSettings::MySql(s) => s.database_password.clone(),
        DbSettings::Sqlite(_) => String::new(),
    };
    let mut url = url::Url::parse(&config.connect_string()?)?;
    url.set_password(None).map_err(|_| {
        err!(
            ShellCommand,
            "Unable to strip password from database connection string"
        )
    })?;
    Ok((url.to_string(), raw_password))
}

/// Get user's selection of a set of migrations
fn select_from_matches<'a>(tag: &str, matches: &'a [FileMigration]) -> Result<&'a FileMigration> {
    let min = 1;
    let max = matches.len();
    loop {
        println!("* Migrations matching `{}`:", tag);
        for (row, mig) in matches.iter().enumerate() {
            println!("    {}) {}", row + 1, mig.tag());
        }
        print!("\n Please select a migration [1-{}] >> ", max);
        io::stdout().flush()?;
        let mut s = String::new();
        io::stdin().read_line(&mut s)?;
        match s.trim().parse::<usize>() {
            Err(e) => {
                println!("\nError: {}", e);
                continue;
            }
            Ok(n) if min <= n && n <= max => return Ok(&matches[n - 1]),
            Ok(_) => {
                println!("\nPlease select a number between 1-{}", max);
                continue;
            }
        }
    }
}

/// Open a migration file containing `tag` in its name
///
/// In the case of ambiguous names, the user will be prompted for a selection.
///
/// Intended only for use with `FileMigration`s that were created by
/// `migrant_lib::create_migration` or `migrant` CLI (migration files with names
/// that follow the expected timestamp format), NOT those managed directly in
/// source with `Config::use_migrations`.
pub fn edit(config: &Config, tag: &str, up_down: Direction) -> Result<()> {
    let mig_dir = config.migration_location()?;

    let available = search_for_migrations(&mig_dir)?;
    if available.is_empty() {
        println!("No migrations found under {:?}", mig_dir);
        return Ok(());
    }

    let matches = available
        .into_iter()
        .filter(|m| m.tag.contains(tag))
        .collect::<Vec<_>>();
    let mig = match matches.len() {
        0 => bail!(Config, "No migrations found with tag: {}", tag),
        1 => &matches[0],
        _ => {
            println!("* Multiple tags found!");
            select_from_matches(tag, matches.as_slice())?
        }
    };
    let file = match up_down {
        Direction::Up => &mig.up,
        Direction::Down => &mig.down,
    };
    let file = file
        .as_ref()
        .ok_or_else(|| err!(Migration, "`{}` has no {} migration file", mig.tag, up_down))?;
    let file_path = file
        .to_str()
        .ok_or_else(|| err!(Path, "Invalid utf8 path: {:?}", file))?;

    let editor = env::var("EDITOR").unwrap_or_else(|_| "vim".to_string());
    println!("* Running: `{} {}`", editor, file_path);
    let _ = prompt(" -- Press [ENTER] to open now or [CTRL+C] to exit and edit manually")?;
    open_file_in_fg(&editor, file_path)
        .map_err(|e| err!(Migration, "Error editing migrant file: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_file_search_walks_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nested = root.join("a/b/c");
        fs::create_dir_all(&nested).unwrap();
        assert!(search_for_settings_file(&nested).is_none());

        fs::write(root.join(CONFIG_FILE), "database_type = \"sqlite\"").unwrap();
        let found = search_for_settings_file(&nested).unwrap();
        assert_eq!(found, root.join(CONFIG_FILE));
    }

    #[test]
    fn migration_status_accessors_read_private_fields() {
        // `tag`/`applied` are private; the public accessors are the only outside
        // read path and must reflect the constructed values.
        let at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let status = MigrationStatus {
            tag: "20200101000000_first".to_string(),
            applied: true,
            repeatable: false,
            pending: false,
            applied_at: Some(at),
            checksum: Some("a".to_string()),
            recorded_checksum: Some("a".to_string()),
        };
        assert_eq!(status.tag(), "20200101000000_first");
        assert!(status.applied());
        assert!(!status.repeatable());
        assert!(!status.pending());
        assert_eq!(status.applied_at(), Some(at));
        assert_eq!(status.checksum(), Some("a"));
        assert_eq!(status.recorded_checksum(), Some("a"));
        assert!(!status.drifted());

        let unapplied = MigrationStatus {
            tag: "20200102000000_second".to_string(),
            applied: false,
            repeatable: false,
            pending: true,
            applied_at: None,
            checksum: Some("b".to_string()),
            recorded_checksum: None,
        };
        assert_eq!(unapplied.tag(), "20200102000000_second");
        assert!(!unapplied.applied());
        assert!(unapplied.pending());
        assert!(!unapplied.drifted(), "nothing recorded to drift from");

        // An applied versioned migration whose SQL changed has drifted.
        let changed = MigrationStatus {
            checksum: Some("b".to_string()),
            ..status.clone()
        };
        assert!(changed.drifted());
        assert!(!changed.pending());

        // A repeatable migration that has run but whose SQL has since changed
        // is both applied and pending; the change is not drift.
        let re_run = MigrationStatus {
            tag: "20200103000000_seed".to_string(),
            applied: true,
            repeatable: true,
            pending: true,
            applied_at: Some(at),
            checksum: Some("new".to_string()),
            recorded_checksum: Some("old".to_string()),
        };
        assert!(re_run.applied());
        assert!(re_run.repeatable());
        assert!(re_run.pending());
        assert!(!re_run.drifted());
    }

    #[test]
    fn create_migration_returns_created_paths() {
        // Use an absolute migration_location so no settings file is needed.
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::config::Settings::configure_sqlite()
            .database_path("/abs/some.db")
            .migration_location(dir.path())
            .build()
            .unwrap();
        let config = Config::with_settings(settings);

        let created = create_migration(&config, "add-widgets").unwrap();

        // The returned paths are the ones that now exist on disk.
        let down = created
            .down_path()
            .expect("a versioned migration has a down");
        assert!(created.dir().is_dir(), "the migration dir must be created");
        assert!(created.up_path().is_file(), "up.sql must be created");
        assert!(down.is_file(), "down.sql must be created");
        assert_eq!(created.up_path().file_name().unwrap(), "up.sql");
        assert_eq!(down.file_name().unwrap(), "down.sql");
        assert_eq!(created.up_path().parent().unwrap(), created.dir());
        assert_eq!(down.parent().unwrap(), created.dir());
        // The generated folder is `<14-digit-stamp>_<tag>`.
        let folder = created.dir().file_name().unwrap().to_str().unwrap();
        assert!(
            folder.ends_with("_add-widgets"),
            "folder must be stamped and tagged: {folder}"
        );
        let (stamp, _) = folder.split_once('_').unwrap();
        assert_eq!(14, stamp.len(), "stamp must be 14 digits: {stamp}");
        assert!(stamp.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn create_migration_rejects_invalid_tag() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::config::Settings::configure_sqlite()
            .database_path("/abs/some.db")
            .migration_location(dir.path())
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        let err = create_migration(&config, "Bad Tag!").unwrap_err();
        assert!(err.is_tag(), "expected Error::Tag, got: {err:?}");
        assert_eq!(err.tag(), Some("Bad Tag!"));
    }

    #[test]
    fn migration_search_finds_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (folder, up, down) in [
            ("20200101000000_second", "select 2;", "select -2;"),
            ("20190101000000_first", "select 1;", "select -1;"),
        ] {
            let d = root.join(folder);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("up.sql"), up).unwrap();
            fs::write(d.join("down.sql"), down).unwrap();
        }
        let migs = search_for_migrations(root).unwrap();
        assert_eq!(2, migs.len());
        assert_eq!("20190101000000_first", migs[0].tag());
        assert_eq!("20200101000000_second", migs[1].tag());
    }

    #[test]
    fn migration_search_orders_same_second_migrations_deterministically() {
        // Several migrations sharing the same timestamp second. Their discovery
        // order must be a total, deterministic order (stamp then tag), not the
        // random HashMap iteration order -- otherwise repeated searches within a
        // run disagree and the migrator's strict ordering check spuriously fails.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Same second `20200101000000`, tags intentionally not in sorted order
        // on disk-creation order.
        let tags_in = [
            "20200101000000_delta",
            "20200101000000_alpha",
            "20200101000000_charlie",
            "20200101000000_bravo",
        ];
        for folder in tags_in {
            let d = root.join(folder);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("up.sql"), "select 1;").unwrap();
            fs::write(d.join("down.sql"), "select 1;").unwrap();
        }

        let expected = vec![
            "20200101000000_alpha".to_string(),
            "20200101000000_bravo".to_string(),
            "20200101000000_charlie".to_string(),
            "20200101000000_delta".to_string(),
        ];

        // Repeated independent searches (each builds a fresh HashMap with a new
        // random seed) must all agree on the tag-sorted total order.
        for _ in 0..16 {
            let order = search_for_migrations(root)
                .unwrap()
                .into_iter()
                .map(|m| m.tag)
                .collect::<Vec<_>>();
            assert_eq!(
                expected, order,
                "same-second migrations must resolve to a deterministic tag-sorted order"
            );
        }
    }

    // MIGTYPE-9
    #[test]
    fn migration_search_requires_up_but_not_down() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // A directory with only `up.sql` is a valid migration with no down
        // direction, which is the shape a repeatable migration must have.
        let up_only = root.join("20190101000000_first");
        fs::create_dir_all(&up_only).unwrap();
        fs::write(up_only.join("up.sql"), "select 1;").unwrap();
        let migs = search_for_migrations(root).unwrap();
        assert_eq!(1, migs.len());
        assert_eq!("20190101000000_first", migs[0].tag());
        assert!(
            !migs[0].defines_down(),
            "a migration with no down.sql defines no down direction"
        );

        // A missing `up.sql` is still an error.
        let down_only = root.join("20190101000001_second");
        fs::create_dir_all(&down_only).unwrap();
        fs::write(down_only.join("down.sql"), "select 1;").unwrap();
        assert!(search_for_migrations(root).is_err());
    }

    #[test]
    fn migration_search_rejects_an_invalid_calendar_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // 14 digits, so the tag format matches, but there is no month 13.
        let bad = root.join("20191301000000_first");
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("up.sql"), "select 1;").unwrap();
        let err = search_for_migrations(root).unwrap_err();
        assert!(err.is_tag(), "expected tag error, got: {:?}", err);
        assert_eq!(err.tag(), Some("20191301000000_first"));
        assert!(err.to_string().contains("20191301000000"), "{}", err);
    }

    // REPEAT-3, REPEAT-10
    #[test]
    fn discovered_migrations_declare_repeatable_through_the_directive() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let versioned = root.join("20190101000000_first");
        fs::create_dir_all(&versioned).unwrap();
        fs::write(versioned.join("up.sql"), "select 1;").unwrap();
        fs::write(versioned.join("down.sql"), "select -1;").unwrap();

        let repeatable = root.join("20190101000001_seed-roles");
        fs::create_dir_all(&repeatable).unwrap();
        fs::write(
            repeatable.join("up.sql"),
            "-- migrant:repeatable\nselect 2;",
        )
        .unwrap();

        let migs = search_for_migrations(root).unwrap();
        assert_eq!(2, migs.len());
        assert!(!migs[0].is_repeatable(), "no directive, so not repeatable");
        assert!(
            migs[1].is_repeatable(),
            "the up-file directive declares the migration repeatable"
        );
    }

    // REPEAT-10
    #[test]
    fn create_repeatable_migration_writes_only_a_seeded_up_file() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::config::Settings::configure_sqlite()
            .database_path("/abs/some.db")
            .migration_location(dir.path())
            .build()
            .unwrap();
        let config = Config::with_settings(settings);

        let created = create_repeatable_migration(&config, "seed-roles").unwrap();

        assert!(created.up_path().is_file(), "up.sql must be created");
        assert_eq!(
            None,
            created.down_path(),
            "a repeatable migration has no down direction"
        );
        assert!(
            !created.dir().join("down.sql").exists(),
            "no down.sql may be written"
        );

        // The seeded up file declares the migration repeatable, so a discovery
        // of this directory reports it as such.
        let up = fs::read_to_string(created.up_path()).unwrap();
        assert_eq!("-- migrant:repeatable\n", up);
        let migs = search_for_migrations(dir.path()).unwrap();
        assert_eq!(1, migs.len());
        assert!(migs[0].is_repeatable());
        assert!(!migs[0].defines_down());
    }

    // A password with characters that must be percent-encoded in a URL: `@`
    // becomes `%40` and the space becomes `%20`. If the raw or encoded form
    // ever leaks into `argv`, these tests catch it.
    const RAW_PASSWORD: &str = "p@ss w";
    const ENCODED_PASSWORD: &str = "p%40ss%20w";

    fn postgres_config() -> Config {
        let settings = crate::config::Settings::configure_postgres()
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
        let settings = crate::config::Settings::configure_mysql()
            .database_name("mydb")
            .database_user("myuser")
            .database_password(RAW_PASSWORD)
            .database_host("localhost")
            .database_port(3306)
            .build()
            .unwrap();
        Config::with_settings(settings)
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

    #[test]
    fn postgres_shell_keeps_password_out_of_argv() {
        let spec = build_shell_command(&postgres_config(), true).unwrap();
        assert_eq!(spec.program, "psql");
        assert_no_password_in_args(&spec.args);
        // The connect uri is still present as an argument (sans password).
        assert!(spec.args.iter().any(|a| a.starts_with("postgres://")));
        // The raw password is delivered out-of-band via PGPASSWORD.
        assert!(
            spec.envs
                .iter()
                .any(|(k, v)| k == "PGPASSWORD" && v == RAW_PASSWORD),
            "PGPASSWORD with raw password not found in {:?}",
            spec.envs
        );
    }

    #[test]
    fn mysqlsh_shell_keeps_password_out_of_argv() {
        let spec = build_shell_command(&mysql_config(), true).unwrap();
        assert_eq!(spec.program, "mysqlsh");
        assert_no_password_in_args(&spec.args);
        assert!(spec.args.iter().any(|a| a.starts_with("mysql://")));
        // The raw password is delivered out-of-band via MYSQL_PWD.
        assert!(
            spec.envs
                .iter()
                .any(|(k, v)| k == "MYSQL_PWD" && v == RAW_PASSWORD),
            "MYSQL_PWD with raw password not found in {:?}",
            spec.envs
        );
    }

    #[test]
    fn mysql_classic_shell_fallback_keeps_password_out_of_argv() {
        // Without mysqlsh installed, the classic `mysql` client is used with
        // explicit host/port/user/db flags; the password stays in MYSQL_PWD.
        let spec = build_shell_command(&mysql_config(), false).unwrap();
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
        assert!(
            spec.envs
                .iter()
                .any(|(k, v)| k == "MYSQL_PWD" && v == RAW_PASSWORD),
            "MYSQL_PWD with raw password not found in {:?}",
            spec.envs
        );
    }

    #[test]
    fn sqlite_shell_opens_database_path() {
        let settings = crate::config::Settings::configure_sqlite()
            .database_path("/tmp/some.db")
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        let spec = build_shell_command(&config, false).unwrap();
        assert_eq!(spec.program, "sqlite3");
        assert_eq!(spec.args, vec!["/tmp/some.db"]);
        assert!(spec.envs.is_empty());
    }

    #[test]
    fn in_memory_sqlite_shell_errors() {
        let settings = crate::config::Settings::configure_sqlite()
            .memory()
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        let res = build_shell_command(&config, true);
        assert!(
            res.is_err(),
            "expected an error for in-memory sqlite, got {:?}",
            res
        );
    }
}
