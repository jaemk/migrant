/*!
File-based migration management operations, compatible with the `migrant` CLI tool
*/
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use log::warn;
use serde::ser::{Serialize, SerializeStruct, Serializer};

use crate::config::Config;
use crate::errors::*;
use crate::macros::{bail, err};
use crate::migratable::{validate_migrations, Migratable};
use crate::migration::FileMigration;
use crate::migrator::Migrator;
use crate::util::{at_path, write_to_path};
use crate::{stamp, tags, CONFIG_FILE};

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

/// Discover the file migrations under a migration directory, the way the
/// `migrant` CLI and a [`Config`] without explicit migrations do, sorted by tag
/// (which is chronological).
///
/// Migration directories are directly in `dir`, are named
/// `<14-digit-timestamp>_<tag>`, and contain an `up.sql` file. A `.sql` file
/// anywhere else under `dir` is an error; a `dir` that doesn't exist holds no
/// migrations. A `down.sql` is optional: repeatable migrations have none, and
/// reverting a versioned migration without one fails unless
/// [`allow_empty_down`](crate::Migrator::allow_empty_down) is set. The result
/// can be passed to [`Config::use_migrations`] after boxing each one.
pub fn discover_migrations<T: AsRef<Path>>(dir: T) -> Result<Vec<FileMigration>> {
    search_for_migrations(dir.as_ref())
}

pub(crate) fn search_for_migrations(mig_root: &Path) -> Result<Vec<FileMigration>> {
    let mut migrations = vec![];
    // A project with no migrations yet may not have the directory.
    let exists = mig_root.try_exists();
    if exists.map_err(|e| at_path(e, "read directory", mig_root))? {
        for path in list_dir(mig_root)? {
            if path.is_dir() {
                migrations.extend(read_migration_dir(mig_root, &path)?);
            } else if is_sql_file(&path) {
                bail!(
                    Migration,
                    "{} is not in a migration directory. A migration is a directory in {} named \
                     `<timestamp>_<name>` with an up.sql; `migrant new` creates one",
                    path.display(),
                    mig_root.display()
                )
            }
        }
    }

    // Order chronologically: the 14-digit stamp prefix is fixed width, so the
    // full tag's string order is chronological, and same-second migrations are
    // ordered by name. That makes the result a total, deterministic order
    // independent of the directory listing order above. The migrator's strict
    // ordering check treats discovery order as authoritative, so it would
    // spuriously flag migrations whose order changed between runs.
    migrations.sort_by(|a, b| a.tag.cmp(&b.tag));
    Ok(migrations)
}

/// Read the migration in `dir`, a direct child of `mig_root`. `None` if there
/// are no `.sql` files in it.
fn read_migration_dir(mig_root: &Path, dir: &Path) -> Result<Option<FileMigration>> {
    let mut up = None;
    let mut down = None;
    let mut has_sql = false;
    for path in list_dir(dir)? {
        if path.is_dir() {
            if let Some(nested) = find_sql_file(&path)? {
                bail!(
                    Migration,
                    "{} is nested too deep: only directories directly in {} are migrations",
                    nested.display(),
                    mig_root.display()
                )
            }
        } else if is_sql_file(&path) {
            has_sql = true;
            match path.file_stem().and_then(OsStr::to_str) {
                Some("up") => up = Some(path),
                Some("down") => down = Some(path),
                _ => warn!("Ignoring unexpected sql file: {}", path.display()),
            }
        }
    }
    if !has_sql {
        return Ok(None);
    }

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
    if up.is_none() {
        bail!(
            Migration,
            "Migration directory {} has no up.sql",
            dir.display()
        )
    }
    // A missing `down.sql` is allowed: the migration simply has no down
    // direction to run. Repeatable migrations must have none at all.
    Ok(Some(FileMigration {
        up,
        down,
        tag: full_name.to_owned(),
        no_transaction: false,
        repeatable: false,
    }))
}

fn is_sql_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("sql"))
}

/// The paths in `dir`, sorted so that errors don't depend on listing order
fn list_dir(dir: &Path) -> Result<Vec<PathBuf>> {
    let list = || {
        let mut paths = fs::read_dir(dir)?
            .map(|entry| Ok(entry?.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.sort();
        Ok(paths)
    };
    list().map_err(|e| at_path(e, "read directory", dir).into())
}

/// The first `.sql` file at any depth in `dir`, not following symlinks, which
/// could form a cycle
fn find_sql_file(dir: &Path) -> Result<Option<PathBuf>> {
    for path in list_dir(dir)? {
        if is_sql_file(&path) {
            return Ok(Some(path));
        }
        if path.is_dir() && !path.is_symlink() {
            if let Some(found) = find_sql_file(&path)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

/// The status of a single migration
///
/// Serializes to a map with a key for each accessor, like a row of
/// `migrant status --format json`, with `applied_at` in unix seconds.
#[derive(Debug, Clone)]
pub struct MigrationStatus {
    tag: String,
    applied: bool,
    repeatable: bool,
    pending: bool,
    missing: bool,
    out_of_order: bool,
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
    /// [`Migratable::is_repeatable`].
    pub fn repeatable(&self) -> bool {
        self.repeatable
    }

    /// Whether the migration would run on the next `Up` run: a versioned
    /// migration that is not yet applied, or a repeatable migration whose
    /// current checksum differs from the recorded one (or that has never run).
    pub fn pending(&self) -> bool {
        self.pending
    }

    /// Whether the migration is recorded as applied but is not among those
    /// being managed. An `Up` run fails on a versioned one with
    /// [`Error::MigrationNotFound`](crate::Error::MigrationNotFound) unless
    /// [`allow_unknown_tags`](crate::Migrator::allow_unknown_tags) is set. A
    /// removed repeatable migration is also reported here, but runs ignore it.
    pub fn missing(&self) -> bool {
        self.missing
    }

    /// Whether the migration is applied while an earlier one in definition
    /// order is not. An `Up` run fails on it with
    /// [`Error::MigrationOrdering`](crate::Error::MigrationOrdering) unless
    /// [`allow_out_of_order`](crate::Migrator::allow_out_of_order) is set.
    /// Always `false` for a repeatable migration.
    pub fn out_of_order(&self) -> bool {
        self.out_of_order
    }

    /// When the migration was applied (for a repeatable migration, when it
    /// last ran), as recorded by the database. `None` when not applied.
    pub fn applied_at(&self) -> Option<SystemTime> {
        self.applied_at
    }

    /// The migration's current checksum (see
    /// [`Migratable::checksum`](crate::Migratable::checksum)). `None` when it
    /// is [`missing`](MigrationStatus::missing).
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

impl Serialize for MigrationStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_struct("MigrationStatus", 10)?;
        map.serialize_field("tag", &self.tag)?;
        map.serialize_field("applied", &self.applied)?;
        map.serialize_field("repeatable", &self.repeatable)?;
        map.serialize_field("pending", &self.pending)?;
        map.serialize_field("drifted", &self.drifted())?;
        map.serialize_field("missing", &self.missing)?;
        map.serialize_field("out_of_order", &self.out_of_order)?;
        map.serialize_field("applied_at", &self.applied_at.and_then(unix_seconds))?;
        map.serialize_field("checksum", &self.checksum)?;
        map.serialize_field("recorded_checksum", &self.recorded_checksum)?;
        map.end()
    }
}

/// `None` before 1970
fn unix_seconds(time: SystemTime) -> Option<u64> {
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

fn serialize_unix_seconds<S: Serializer>(
    time: &Option<SystemTime>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    time.and_then(unix_seconds).serialize(serializer)
}

/// A migration recorded as applied in the database, from
/// [`Config::applied_migrations`]
///
/// Serializes to a map with a key for each accessor, with `applied_at` in unix
/// seconds.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AppliedMigration {
    tag: String,
    #[serde(serialize_with = "serialize_unix_seconds")]
    applied_at: Option<SystemTime>,
    checksum: Option<String>,
    repeatable: bool,
    known: bool,
}

impl AppliedMigration {
    /// The full migration tag
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// When the migration was applied (for a repeatable migration, when it
    /// last ran), as recorded by the database
    pub fn applied_at(&self) -> Option<SystemTime> {
        self.applied_at
    }

    /// The checksum recorded when the migration was applied. `None` for
    /// programmatic migrations and rows recorded before checksums existed.
    pub fn checksum(&self) -> Option<&str> {
        self.checksum.as_deref()
    }

    /// Whether the migration was repeatable when it was recorded
    pub fn repeatable(&self) -> bool {
        self.repeatable
    }

    /// Whether the migration is among those the [`Config`] manages
    pub fn known(&self) -> bool {
        self.known
    }
}

/// A change to the migrations table that resolves a difference between it and
/// the migrations being managed, from [`Config::repairs`] for
/// [`Migrator::repair`].
///
/// Serializes as a map tagged by `"action"` (`"accept_change"` or `"forget"`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Repair {
    /// Record the current checksum of an applied migration that has changed.
    /// Its SQL is not run.
    #[non_exhaustive]
    AcceptChange {
        /// Tag of the changed migration
        tag: String,
        /// Checksum recorded when it was applied
        recorded: String,
        /// Checksum of its current up-SQL
        current: String,
    },
    /// Remove the record of an applied migration that is not among those being
    /// managed. What it did to the database stays in place.
    #[non_exhaustive]
    Forget {
        /// Tag recorded as applied
        tag: String,
    },
}

impl Repair {
    /// The tag of the migration whose record is changed
    pub fn tag(&self) -> &str {
        match self {
            Repair::AcceptChange { tag, .. } | Repair::Forget { tag } => tag,
        }
    }
}

impl Config {
    /// Return the status of all migrations being managed: either those
    /// explicitly defined on the config, or file-migrations under
    /// `migration_location`. Applied migrations that are not among them follow
    /// in the order they were applied, marked
    /// [`missing`](MigrationStatus::missing).
    ///
    /// Applied state is read from the database on each call, so no
    /// `Config::reload` is needed after a `Migrator` run. A database without
    /// a `__migrant_migrations` table has nothing applied.
    pub fn migration_statuses(&self) -> Result<Vec<MigrationStatus>> {
        migration_statuses(self)
    }

    /// Return the migrations the database records as applied, in the order
    /// they were applied, including any the config does not manage. Read from
    /// the database on each call, as with
    /// [`migration_statuses`](Config::migration_statuses).
    pub fn applied_migrations(&self) -> Result<Vec<AppliedMigration>> {
        let mut config = self.clone();
        config.refresh_applied()?;
        let available = available_migrations(&config)?;
        Ok(applied_migrations(&config, &available))
    }

    /// Run the consistency checks an `Up` run starts with, without planning or
    /// applying anything. The error is the one the run would return:
    ///
    /// - [`Error::MigrationNotFound`]: an applied migration is not among those
    ///   being managed
    /// - [`Error::MigrationOrdering`]: a migration was applied while an earlier
    ///   one was not
    /// - [`Error::ChecksumMismatch`]: an applied migration has changed
    ///
    /// Pending migrations are not an error; see
    /// [`pending_migrations`](Config::pending_migrations).
    pub fn check(&self) -> Result<()> {
        Migrator::check_consistency(self)
    }

    /// Find the changes to the migrations table that make it match the migrations
    /// being managed, for [`Migrator::repair`]: accepting each applied migration
    /// that has changed ([`drifted`](MigrationStatus::drifted)), and forgetting
    /// each one that is gone ([`missing`](MigrationStatus::missing)).
    ///
    /// Read from the database on each call, as with
    /// [`migration_statuses`](Config::migration_statuses), and changes nothing.
    pub fn repairs(&self) -> Result<Vec<Repair>> {
        let statuses = self.migration_statuses()?;
        Ok(statuses.into_iter().filter_map(repair_for).collect())
    }

    /// Preview the managed migrations that would run on the next `Up` run, in
    /// the order they would be applied: pending versioned migrations first
    /// (definition order for explicit migrations, timestamp order for file
    /// migrations), then the pending repeatable migrations.
    ///
    /// This does not apply anything. Applied state is read from the database
    /// on each call, as with [`migration_statuses`](Config::migration_statuses).
    pub fn pending_migrations(&self) -> Result<Vec<String>> {
        pending_migrations(self)
    }

    /// [`migration_statuses`](Config::migration_statuses) on tokio's blocking
    /// thread pool, for async code. A server database connection is closed before
    /// returning, as with [`setup_async`](Config::setup_async).
    #[cfg(feature = "tokio")]
    pub async fn migration_statuses_async(&self) -> Result<Vec<MigrationStatus>> {
        self.run_blocking(Config::migration_statuses).await
    }

    /// [`applied_migrations`](Config::applied_migrations) on tokio's blocking
    /// thread pool, for async code. A server database connection is closed before
    /// returning, as with [`setup_async`](Config::setup_async).
    #[cfg(feature = "tokio")]
    pub async fn applied_migrations_async(&self) -> Result<Vec<AppliedMigration>> {
        self.run_blocking(Config::applied_migrations).await
    }

    /// [`pending_migrations`](Config::pending_migrations) on tokio's blocking
    /// thread pool, for async code. A server database connection is closed before
    /// returning, as with [`setup_async`](Config::setup_async).
    #[cfg(feature = "tokio")]
    pub async fn pending_migrations_async(&self) -> Result<Vec<String>> {
        self.run_blocking(Config::pending_migrations).await
    }

    /// [`check`](Config::check) on tokio's blocking thread pool, for async code.
    /// A server database connection is closed before returning, as with
    /// [`setup_async`](Config::setup_async).
    #[cfg(feature = "tokio")]
    pub async fn check_async(&self) -> Result<()> {
        self.run_blocking(Config::check).await
    }

    /// [`repairs`](Config::repairs) on tokio's blocking thread pool, for async
    /// code. A server database connection is closed before returning, as with
    /// [`setup_async`](Config::setup_async).
    #[cfg(feature = "tokio")]
    pub async fn repairs_async(&self) -> Result<Vec<Repair>> {
        self.run_blocking(Config::repairs).await
    }

    /// Create a new migration with the given tag under `migration_location`,
    /// returning the paths that were created.
    ///
    /// Generated tags follow the format `{DT-STAMP}_{TAG}`. Intended for
    /// "migrant CLI compatibility mode", where migrations (`FileMigration`s)
    /// are all files with names following the expected timestamp format.
    pub fn create_migration(&self, tag: &str) -> Result<NewMigration> {
        create_migration(self, tag)
    }

    /// Create a new repeatable migration with the given tag, returning the
    /// paths that were created.
    ///
    /// Only an `up.sql` is created, seeded with the `-- migrant:repeatable`
    /// directive: a repeatable migration re-runs whenever that file's checksum
    /// changes and is forward-only, so it has no down direction. See
    /// [`Migratable::is_repeatable`].
    pub fn create_repeatable_migration(&self, tag: &str) -> Result<NewMigration> {
        create_repeatable_migration(self, tag)
    }
}

fn repair_for(status: MigrationStatus) -> Option<Repair> {
    if status.missing {
        return Some(Repair::Forget { tag: status.tag });
    }
    if !status.drifted() {
        return None;
    }
    Some(Repair::AcceptChange {
        tag: status.tag,
        recorded: status.recorded_checksum?,
        current: status.checksum?,
    })
}

/// The migrations a config manages: either those explicitly defined on it, or
/// file migrations discovered under `migration_location`.
///
/// Explicit sets are validated when registered, but file-discovered ones
/// declare themselves repeatable through a directive in their SQL, so the same
/// rules are enforced here. Runs and status queries both load the set through
/// this, so an unusable one fails in either.
pub(crate) fn available_migrations(config: &Config) -> Result<Vec<Box<dyn Migratable>>> {
    let migrations: Vec<Box<dyn Migratable>> = match config.migrations {
        Some(ref migrations) => migrations.clone(),
        None => search_for_migrations(&config.migration_location()?)?
            .into_iter()
            .map(|m| m.boxed())
            .collect(),
    };
    validate_migrations(&migrations)?;
    Ok(migrations)
}

fn migration_statuses(config: &Config) -> Result<Vec<MigrationStatus>> {
    let mut config = config.clone();
    config.refresh_applied()?;
    let available = available_migrations(&config)?;
    let mut statuses = Vec::with_capacity(available.len());
    // Whether a versioned migration earlier in definition order is un-applied,
    // which makes any later applied one out of order.
    let mut gap = false;
    for m in &available {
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
        gap |= !applied && !repeatable;
        statuses.push(MigrationStatus {
            recorded_checksum: recorded.cloned().flatten(),
            applied_at: recorded_at(&config, &tag),
            tag,
            applied,
            repeatable,
            pending,
            missing: false,
            out_of_order: gap && applied && !repeatable,
            checksum,
        });
    }
    let missing = applied_migrations(&config, &available)
        .into_iter()
        .filter(|m| !m.known)
        .map(|m| MigrationStatus {
            tag: m.tag,
            applied: true,
            repeatable: m.repeatable,
            pending: false,
            missing: true,
            out_of_order: false,
            applied_at: m.applied_at,
            checksum: None,
            recorded_checksum: m.checksum,
        });
    statuses.extend(missing);
    Ok(statuses)
}

/// The applied migrations loaded on `config`, in recorded order
fn applied_migrations(config: &Config, available: &[Box<dyn Migratable>]) -> Vec<AppliedMigration> {
    let known: HashSet<&str> = available.iter().map(|m| m.tag()).collect();
    config
        .applied
        .iter()
        .map(|tag| AppliedMigration {
            tag: tag.clone(),
            applied_at: recorded_at(config, tag),
            checksum: config.recorded_checksums.get(tag).cloned().flatten(),
            repeatable: config.recorded_repeatable.contains(tag),
            known: known.contains(tag.as_str()),
        })
        .collect()
}

/// When the database recorded `tag` as applied
fn recorded_at(config: &Config, tag: &str) -> Option<SystemTime> {
    let secs = u64::try_from(*config.recorded_applied_at.get(tag)?).ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}

fn pending_migrations(config: &Config) -> Result<Vec<String>> {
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

/// The migration directory and files created by
/// [`Config::create_migration`] or [`Config::create_repeatable_migration`].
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

fn create_migration(config: &Config, tag: &str) -> Result<NewMigration> {
    let (mig_dir, up) = create_migration_dir(config, tag)?;
    let down = mig_dir.join("down.sql");
    write_to_path(&down, b"")?;
    Ok(NewMigration {
        dir: mig_dir,
        up,
        down: Some(down),
    })
}

fn create_repeatable_migration(config: &Config, tag: &str) -> Result<NewMigration> {
    let (mig_dir, up) = create_migration_dir(config, tag)?;
    let sql = format!("-- {}\n", crate::migration::REPEATABLE_DIRECTIVE);
    write_to_path(&up, sql.as_bytes())?;
    Ok(NewMigration {
        dir: mig_dir,
        up,
        down: None,
    })
}

/// The valid tag closest to `tag`, `None` if it has no letters or digits
fn simple_tag(tag: &str) -> Option<String> {
    // `CreateUsers` is two words.
    let mut spaced = String::new();
    let mut after_lower = false;
    for c in tag.chars() {
        if after_lower && c.is_ascii_uppercase() {
            spaced.push('-');
        }
        after_lower = c.is_ascii_lowercase();
        spaced.push(c.to_ascii_lowercase());
    }
    let words = spaced.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    (!words.is_empty()).then(|| words.join("-"))
}

/// Create the timestamped migration directory and its (empty) `up.sql`,
/// returning both paths.
fn create_migration_dir(config: &Config, tag: &str) -> Result<(PathBuf, PathBuf)> {
    if !tags::is_valid_simple_tag(tag) {
        let mut reason = String::from("tags may only contain `[a-z0-9-]`");
        if let Some(similar) = simple_tag(tag) {
            reason.push_str(&format!(", e.g. `{similar}`"));
        }
        return Err(Error::tag_error(tag, reason));
    }
    let folder = format!("{stamp}_{tag}", stamp = stamp::now(), tag = tag);

    let location = config.migration_location()?;
    fs::create_dir_all(&location).map_err(|e| at_path(e, "create directory", &location))?;
    let mig_dir = location.join(folder);
    // Fails if it exists (the same tag twice in one second), so the files
    // created in it can't truncate another migration's.
    fs::create_dir(&mig_dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => {
            err!(Migration, "{} already exists", mig_dir.display())
        }
        _ => at_path(e, "create directory", &mig_dir).into(),
    })?;

    let up = mig_dir.join("up.sql");
    write_to_path(&up, b"")?;
    Ok((mig_dir, up))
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
            missing: false,
            out_of_order: false,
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
            missing: false,
            out_of_order: false,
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
            missing: false,
            out_of_order: false,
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
        assert!(err.to_string().ends_with("e.g. `bad-tag`"), "{err}");
        for (tag, similar) in [
            ("add_users", Some("add-users")),
            ("CreateUsers", Some("create-users")),
            ("ADD Users2Orgs", Some("add-users2orgs")),
            ("--", None),
            ("é", None),
        ] {
            assert_eq!(simple_tag(tag).as_deref(), similar);
        }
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

    fn write(root: &Path, rel: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "select 1;").unwrap();
    }

    // MIGTYPE-12
    #[test]
    fn migration_search_reads_only_direct_children() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(
            search_for_migrations(&root.join("missing"))
                .unwrap()
                .is_empty(),
            "a missing directory holds no migrations"
        );

        write(root, "20190101000000_first/up.sql");
        write(root, "20190101000000_first/notes/README.md");
        write(root, "README.md");
        // Switching branches leaves empty directories behind.
        fs::create_dir_all(root.join("20190101000001_empty")).unwrap();
        assert_eq!(search_for_migrations(root).unwrap().len(), 1);

        write(root, "archive/old/20180101000000_old/up.sql");
        let err = search_for_migrations(root).unwrap_err();
        assert!(err.is_migration(), "{err:?}");
        let msg = err.to_string();
        assert!(msg.contains("20180101000000_old"), "{msg}");
        assert!(msg.contains("nested too deep"), "{msg}");
    }

    // MIGTYPE-12
    #[test]
    fn migration_search_rejects_a_stray_sql_file() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "schema.sql");
        let err = search_for_migrations(dir.path()).unwrap_err();
        assert!(err.is_migration(), "{err:?}");
        let msg = err.to_string();
        assert!(msg.contains("schema.sql"), "{msg}");
        assert!(msg.contains("not in a migration directory"), "{msg}");
    }

    // MIGTYPE-12
    #[test]
    fn migration_search_accepts_sql_in_any_case() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "20190101000000_first/up.SQL");
        let migs = search_for_migrations(dir.path()).unwrap();
        assert_eq!(migs[0].tag(), "20190101000000_first");
        write(dir.path(), "20190101000001_second/UP.SQL");
        let err = search_for_migrations(dir.path()).unwrap_err();
        assert!(err.to_string().contains("has no up.sql"), "{err}");
    }

    // LIBRAR-7
    #[test]
    fn create_migration_errors_name_the_path() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the migrations directory should be.
        let location = dir.path().join("not-a-directory");
        fs::write(&location, "").unwrap();
        let settings = crate::config::Settings::configure_sqlite()
            .database_path("/abs/some.db")
            .migration_location(&location)
            .build()
            .unwrap();
        let err = create_migration(&Config::with_settings(settings), "first").unwrap_err();
        assert!(err.is_io(), "{err:?}");
        assert!(err.to_string().contains("not-a-directory"), "{err}");
    }

    // LIBRAR-7
    #[test]
    fn create_migration_does_not_overwrite_an_existing_one() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::config::Settings::configure_sqlite()
            .database_path("/abs/some.db")
            .migration_location(dir.path())
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        // The stamp has second resolution, so two calls in one second collide.
        let collision = (0..10).find_map(|_| {
            let first = create_migration(&config, "twice").unwrap();
            fs::write(first.up_path(), "select 1;").unwrap();
            let second = create_migration(&config, "twice");
            assert_eq!(fs::read_to_string(first.up_path()).unwrap(), "select 1;");
            match second {
                Err(e) => Some(e),
                Ok(_) => {
                    // The clock ticked between the calls.
                    std::thread::sleep(Duration::from_millis(1010));
                    None
                }
            }
        });
        let err = collision.expect("two calls in one second");
        assert!(err.is_migration(), "{err:?}");
        assert!(err.to_string().contains("already exists"), "{err}");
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
}
