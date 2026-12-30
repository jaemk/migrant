/*!
Configuration
*/
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(feature = "sqlite")]
use std::sync::Mutex;
use std::time::Duration;

use log::{debug, info, warn};

use crate::drivers::{self, AppliedRecord, DbConnection, SessionScope, TableSetup, TableState};
use crate::errors::*;
use crate::macros::{bail, err};
use crate::migratable::{validate_migrations, Migratable};
use crate::{tags, DbKind, SQLITE_MEMORY_PATH};

mod builders;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
mod connect;
mod database_url;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
mod driver_access;
mod init;
mod settings;
mod shared;

pub(crate) use shared::Running;
use shared::SharedConn;

pub use builders::{MySqlSettingsBuilder, PostgresSettingsBuilder, SqliteSettingsBuilder};
pub use init::SettingsFileInitializer;
pub use settings::Settings;

/// Full project configuration
///
/// Holds connection settings, the set of migrations to manage, and a lazily
/// established database connection. The connection is opened on first use and
/// kept alive for the life of this `Config` and all of its clones -- this is
/// what makes in-memory sqlite databases (`:memory:`) usable: every operation
/// sees the same live database.
///
/// Runs on several threads with one `Config` or its clones take turns.
#[derive(Debug, Clone)]
pub struct Config {
    pub(crate) settings: Settings,
    pub(crate) settings_path: Option<PathBuf>,
    pub(crate) applied: Vec<String>,
    /// Checksum recorded per applied tag (`None` where the column is NULL),
    /// loaded alongside `applied`. Used to detect drift of an already-applied
    /// migration whose current checksum no longer matches what was recorded,
    /// and to decide whether a repeatable migration needs to re-run.
    pub(crate) recorded_checksums: HashMap<String, Option<String>>,
    /// Applied tags whose row is marked `is_repeatable`, loaded alongside
    /// `applied`. Lets the migrator recognize a recorded repeatable migration
    /// even when its tag is no longer in the available set.
    pub(crate) recorded_repeatable: HashSet<String>,
    /// `applied_at` per applied tag, in unix seconds, loaded alongside `applied`
    pub(crate) recorded_applied_at: HashMap<String, i64>,
    /// Full tag -> the legacy-truncated tag the database still records it
    /// under (see [`tags::legacy_truncated`]). `applied`, `recorded_checksums`
    /// and `recorded_repeatable` are keyed by the full tag; this maps it back
    /// to the row so removal and in-place updates still find it.
    pub(crate) legacy_recorded: HashMap<String, String>,
    pub(crate) migrations: Option<Vec<Box<dyn Migratable>>>,
    pub(crate) cli_compatible: bool,
    conn: Arc<SharedConn>,
    /// How to connect, if not by the settings
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    pub(crate) connector: Option<connect::Connector>,
}

// A migration's panic leaves the `Config` usable: the migrator rolls back the
// open transaction, and the connection's locks ignore poisoning. The fields that
// prevent the automatic impls are the user's migrations, which run through `&self`.
impl std::panic::UnwindSafe for Config {}
impl std::panic::RefUnwindSafe for Config {}

impl Config {
    fn from_parts(settings: Settings, settings_path: Option<PathBuf>) -> Self {
        Self {
            settings,
            settings_path,
            applied: vec![],
            recorded_checksums: HashMap::new(),
            recorded_repeatable: HashSet::new(),
            recorded_applied_at: HashMap::new(),
            legacy_recorded: HashMap::new(),
            migrations: None,
            cli_compatible: false,
            conn: Arc::default(),
            #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
            connector: None,
        }
    }

    /// Initialize a `Config` from a settings file at the given path.
    /// This does not query the database for applied migrations.
    ///
    /// Relative paths in the file are resolved from its directory. A relative
    /// `path` is itself resolved here, so changing the current directory later has
    /// no effect.
    pub fn from_settings_file<T: AsRef<Path>>(path: T) -> Result<Config> {
        let path = path.as_ref();
        let settings = Settings::from_file(path)?;
        let path = std::path::absolute(path)?;
        Ok(Self::from_parts(settings, Some(path)))
    }

    /// Initialize a `Config` using an explicitly created `Settings` object.
    /// This alleviates the need for a settings file.
    /// This does not query the database for applied migrations.
    ///
    /// Its migrations are those given to [`use_migrations`](Self::use_migrations), or
    /// else the files in [`migration_location`](Self::migration_location), which is
    /// `migrations` in the current directory by default.
    ///
    /// ```rust,no_run
    /// # use migrant_lib::{Settings, Config};
    /// # fn main() { run().unwrap(); }
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let settings = Settings::configure_sqlite()
    ///     .database_path("/absolute/path/to/db.db")
    ///     .migration_location("/absolute/path/to/migration_dir")
    ///     .build()?;
    /// let config = Config::with_settings(settings);
    /// migrant_lib::Migrator::with_config(&config).apply()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_settings(settings: Settings) -> Config {
        Self::from_parts(settings, None)
    }

    /// Initialize a new settings file in the given directory
    pub fn init_in<T: AsRef<Path>>(dir: T) -> SettingsFileInitializer {
        SettingsFileInitializer::new(dir.as_ref())
    }

    /// Run a closure with the live database connection, establishing
    /// the connection first if necessary.
    pub(crate) fn with_conn<T>(&self, f: impl FnOnce(&mut DbConnection) -> Result<T>) -> Result<T> {
        let mut held = self.conn.hold()?;
        if held.is_none() {
            *held = Some(DbConnection::connect(self)?);
        }
        self.run_with_held(&mut held, f)
    }

    /// Like [`with_conn`](Self::with_conn), for cleaning up a session: without a
    /// connection there is none, so this doesn't connect. Errors are ignored, since
    /// the server cleans up after a session that ends.
    fn with_open_conn(&self, f: impl FnOnce(&mut DbConnection) -> Result<()>) {
        if let Ok(mut held) = self.conn.hold() {
            if held.is_some() {
                let _ = self.run_with_held(&mut held, f);
            }
        }
    }

    /// Run a closure with the established connection in `held`
    fn run_with_held<T>(
        &self,
        held: &mut Option<DbConnection>,
        f: impl FnOnce(&mut DbConnection) -> Result<T>,
    ) -> Result<T> {
        let conn = held.as_mut().expect("the connection is established");
        let res = f(conn);
        if res.is_err()
            && self.database_type() != DbKind::Sqlite
            // A failed statement in the migrator's transaction is the
            // migration's to handle: rolling back here would drop its earlier
            // work behind its back. The migrator rolls back if it fails.
            && !self.conn.in_transaction()
        {
            // A server error may leave the connection stuck in an
            // aborted-transaction state. Recover it in place with a rollback
            // rather than dropping it, so session-scoped state -- notably the
            // migration advisory lock -- survives the error and is still held
            // when a `force`d run continues past it. Only if the rollback fails
            // (a genuinely dead connection) do we drop it, so the next
            // operation reconnects. Sqlite is excluded: its driver handles
            // rollback and an in-memory database would be lost if dropped.
            if conn.rollback().is_err() {
                *held = None;
                self.conn.bump_generation();
            }
        }
        res
    }

    /// Run a closure with the live database connection, establishing it first if
    /// necessary, passing the closure's own error type through.
    ///
    /// Unlike [`with_conn`](Config::with_conn), an error does not trigger the
    /// in-place rollback: this hands the connection to migration code, whose
    /// failure the migrator rolls back itself.
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    pub(crate) fn with_raw_conn<T, E: From<Error>>(
        &self,
        f: impl FnOnce(&mut DbConnection) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mut held = self.conn.hold()?;
        if held.is_none() {
            *held = Some(DbConnection::connect(self)?);
        }
        f(held.as_mut().expect("connection just established"))
    }

    /// Drop a server database connection so the next use reconnects. Sqlite
    /// keeps its connection, since an in-memory database lives in it.
    ///
    /// The async methods call this on the blocking thread: the postgres client
    /// blocks on its own runtime when dropped, which panics if the last
    /// `Config` holding it is dropped on a tokio runtime thread.
    #[cfg(feature = "tokio")]
    pub(crate) fn close_server_connection(&self) {
        if self.database_type() == DbKind::Sqlite {
            return;
        }
        // A run on another clone needs the connection. If it is an async one, it
        // closes it.
        let Some(_running) = self.conn.try_start_run() else {
            return;
        };
        let Ok(mut held) = self.conn.hold() else {
            return;
        };
        if held.take().is_some() {
            self.conn.bump_generation();
        }
    }

    /// Run `f` with a clone of this config on tokio's blocking thread pool,
    /// closing the connection before returning as
    /// [`close_server_connection`](Self::close_server_connection) describes
    #[cfg(feature = "tokio")]
    pub(crate) async fn run_blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Config) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let config = self.clone();
        crate::blocking::run(move || {
            let result = f(&config);
            config.close_server_connection();
            result
        })
        .await
    }

    /// End a server connection's transaction, if there is a connection, dropping
    /// the connection if that fails. Sqlite reports its own errors.
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    pub(crate) fn rollback_if_connected(&self) {
        let Ok(mut held) = self.conn.hold() else {
            return;
        };
        if held.as_mut().is_some_and(|conn| conn.rollback().is_err()) {
            *held = None;
            self.conn.bump_generation();
        }
    }

    /// Generation of the current connection. Changes whenever an established
    /// connection had to be dropped (see `SharedConn`).
    pub(crate) fn connection_generation(&self) -> u64 {
        self.conn.generation()
    }

    /// Execute a batch of sql statements on the database, without a leading
    /// byte-order mark
    pub(crate) fn execute_sql(&self, sql: &str) -> Result<()> {
        let sql = crate::migration::strip_bom(sql);
        self.with_conn(|conn| conn.execute_batch(sql))
    }

    /// Hold off other runs with this `Config` and its clones, which share a
    /// session, until the guard drops. Waits up to `timeout` for one in progress.
    pub(crate) fn start_run(&self, timeout: Option<Duration>) -> Result<Running<'_>> {
        self.conn.start_run(timeout)
    }

    /// What a migration can change for the rest of the session, and is restored
    /// after it. `None` on sqlite.
    pub(crate) fn session_scope(&self) -> Result<Option<SessionScope>> {
        self.with_conn(|conn| conn.session_scope())
    }

    /// Set it back to what [`session_scope`](Self::session_scope) returned
    pub(crate) fn restore_session_scope(&self, scope: Option<&SessionScope>) -> Result<()> {
        match scope {
            Some(scope) => self.with_conn(|conn| conn.restore_session_scope(scope)),
            None => Ok(()),
        }
    }

    /// Roll back what a failed migration left open, and set the session's scope back
    /// to what [`session_scope`](Self::session_scope) returned, if the connection
    /// survived the failure
    pub(crate) fn recover_session(&self, scope: Option<&SessionScope>) {
        self.rollback_transaction();
        if let Some(scope) = scope {
            self.with_open_conn(|conn| conn.restore_session_scope(scope));
        }
    }

    /// Begin a transaction on the live connection, returning its
    /// [`transaction_id`](Self::transaction_id)
    pub(crate) fn begin_transaction(&self) -> Result<Option<i64>> {
        let id = self.with_conn(|conn| {
            conn.begin()?;
            conn.transaction_id()
        })?;
        self.conn.set_in_transaction(true);
        Ok(id)
    }

    /// Identifies the open transaction: the value changes once the transaction
    /// [`begin_transaction`](Self::begin_transaction) opened has ended. MySQL
    /// always returns the same value, since its DDL commits implicitly.
    pub(crate) fn transaction_id(&self) -> Result<Option<i64>> {
        self.with_conn(|conn| conn.transaction_id())
    }

    /// Whether a migration that ran without a transaction left one of its own
    /// open, which mysql commits instead
    pub(crate) fn left_transaction_open(&self) -> Result<bool> {
        self.with_conn(|conn| conn.left_transaction_open())
    }

    /// Commit the current transaction on the live connection
    pub(crate) fn commit_transaction(&self) -> Result<()> {
        self.conn.set_in_transaction(false);
        self.with_conn(|conn| conn.commit())
    }

    /// Roll back the current transaction on the live connection.
    ///
    /// Best-effort: this runs on error paths where the connection may already
    /// have been torn down (which itself rolls back the transaction on server
    /// databases), so failures to issue an explicit `rollback` are ignored.
    pub(crate) fn rollback_transaction(&self) {
        self.conn.set_in_transaction(false);
        self.with_open_conn(|conn| conn.rollback());
    }

    /// Acquire the session-level advisory lock that serializes migration runs.
    /// Blocks until the lock is available, or until `timeout` passes. No-op
    /// for sqlite.
    pub(crate) fn acquire_migration_lock(&self, timeout: Option<Duration>) -> Result<()> {
        self.with_conn(|conn| conn.acquire_lock(timeout))
    }

    /// Release the migration advisory lock.
    ///
    /// Best-effort: server databases release session-level locks automatically
    /// when the connection drops, so failures to issue an explicit unlock are
    /// ignored.
    pub(crate) fn release_migration_lock(&self) {
        self.with_open_conn(|conn| conn.release_lock());
    }

    /// Return a shared handle to the live sqlite connection,
    /// establishing the connection first if necessary.
    ///
    /// This is the same connection used to apply migrations. It is kept
    /// alive by this `Config` and all of its clones, so for in-memory
    /// (`:memory:`) databases this is the way to query the migrated
    /// database from application code:
    ///
    /// ```rust,no_run
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let settings = migrant_lib::Settings::configure_sqlite().memory().build()?;
    /// let config = migrant_lib::Config::with_settings(settings);
    /// migrant_lib::Migrator::with_config(&config).apply()?;
    /// let conn = config.sqlite_connection()?;
    /// let conn = conn.lock().unwrap();
    /// let n: i64 = conn.query_row("select count(*) from users", [], |r| r.get(0))?;
    /// # let _ = n;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "sqlite")]
    pub fn sqlite_connection(&self) -> Result<Arc<Mutex<rusqlite::Connection>>> {
        self.with_conn(|conn| match conn {
            DbConnection::Sqlite(s) => Ok(s.handle()),
            #[allow(unreachable_patterns)]
            _ => Err(err!(
                Config,
                "Cannot get a sqlite connection for database-type: {}",
                self.database_type()
            )),
        })
    }

    /// Define an explicit set of `Migratable` migrations to use.
    ///
    /// The order of definition is the order in which they will be applied.
    ///
    /// **Note:** When using explicit migrations, make sure any toggling of `Config::use_cli_compatible_tags`
    /// happens **before** the call to `Config::use_migrations`.
    ///
    /// # Example
    ///
    /// The following uses a migrant config file for connection configuration and
    /// explicitly defines migrations with `use_migrations`.
    ///
    /// ```rust,no_run
    /// use migrant_lib::{
    ///     Config, search_for_settings_file,
    ///     EmbeddedMigration, FileMigration, FnMigration
    /// };
    ///
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// mod migrations {
    ///     pub struct Custom;
    ///     impl Custom {
    ///         pub fn up(_: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    ///             print!(" <[Up!]>");
    ///             Ok(())
    ///         }
    ///         pub fn down(_: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    ///             print!(" <[Down!]>");
    ///             Ok(())
    ///         }
    ///     }
    /// }
    ///
    /// let p = search_for_settings_file(&std::env::current_dir()?)
    ///     .ok_or_else(|| "Settings file not found")?;
    /// let config = Config::from_settings_file(&p)?;
    /// # #[cfg(any(feature="sqlite", feature="postgres", feature="mysql"))]
    /// let config = config.use_migrations(&[
    ///     EmbeddedMigration::with_tag("create-users-table")
    ///         .up(include_str!("../../migrations/embedded/create_users_table/up.sql"))
    ///         .down(include_str!("../../migrations/embedded/create_users_table/down.sql"))
    ///         .boxed(),
    ///     FileMigration::with_tag("create-places-table")
    ///         .up("migrations/embedded/create_places_table/up.sql")
    ///         .down("migrations/embedded/create_places_table/down.sql")
    ///         .boxed(),
    ///     FnMigration::with_tag("custom")
    ///         .up(migrations::Custom::up)
    ///         .down(migrations::Custom::down)
    ///         .boxed(),
    /// ])?;
    /// migrant_lib::Migrator::with_config(&config).apply()?;
    /// # Ok(())
    /// # }
    /// # fn main() { run().unwrap(); }
    /// ```
    pub fn use_migrations<T: AsRef<[Box<dyn Migratable>]>>(
        mut self,
        migrations: T,
    ) -> Result<Self> {
        let migrations = migrations.as_ref();
        let mut seen = HashSet::with_capacity(migrations.len());
        for mig in migrations {
            let tag = mig.tag();
            if self.cli_compatible {
                if !tags::is_valid_full_tag(tag) {
                    return Err(Error::tag_error(
                        tag,
                        "with `cli_compatible=true` tags must be timestamped, \
                         following `[0-9]{14}_[a-z0-9_-]+`",
                    ));
                }
            } else if !tags::is_valid_opt_stamped_tag(tag) {
                return Err(Error::tag_error(
                    tag,
                    "tags may only contain `[a-z0-9-]` or, when prefixed with a \
                     timestamp, follow `[0-9]{14}_[a-z0-9_-]+`",
                ));
            }
            if !seen.insert(tag) {
                return Err(Error::tag_error(tag, "tags must be unique"));
            }
        }
        // A repeatable migration needs a checksum and must not define a down
        // direction; reject an unusable declaration here rather than at apply
        // time.
        validate_migrations(migrations)?;
        self.migrations = Some(migrations.to_vec());
        Ok(self)
    }

    /// Migrations are explicitly defined
    pub fn is_explicit(&self) -> bool {
        self.migrations.is_some()
    }

    /// Toggle cli compatible tag validation.
    ///
    /// Takes and returns `self` so it can be chained directly onto
    /// construction, before `use_migrations`:
    ///
    /// ```rust,no_run
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let config = migrant_lib::Config::from_settings_file("Migrant.toml")?
    ///     .use_cli_compatible_tags(true);
    /// # let _ = config;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// **Note:** Because both `Config::use_migrations` and `Config::reload`
    /// depend on the tag format in use, set this **before** calling either.
    ///
    /// Defaults to `false`. When `true`, a tag without a timestamp, which the
    /// migrant CLI can't work with, is an [`Error::Tag`]. Tags must then follow
    /// `[0-9]{14}_[a-z0-9_-]+`, as those of `embed_migrations!` and of files from
    /// the CLI do in any case. This changes nothing but the validation.
    #[must_use]
    pub fn use_cli_compatible_tags(mut self, compat: bool) -> Self {
        self.cli_compatible = compat;
        self
    }

    /// Check the current cli compatibility
    pub fn is_cli_compatible(&self) -> bool {
        self.cli_compatible
    }

    /// Check that migration tags conform to naming requirements.
    /// If CLI compatibility is enabled, then tags must be prefixed with a timestamp
    /// following: `[0-9]{14}_[a-z0-9_-]+` (the migrant CLI tool and
    /// `Config::create_migration` generate names containing only `[a-z0-9-]`).
    /// When CLI compatibility is disabled (default), tags may only contain
    /// `[a-z0-9-]`, but can still be optionally prefixed with a timestamp
    /// following: `[0-9]{14}_[a-z0-9_-]+`.
    fn check_saved_tag(&self, tag: &str) -> Result<()> {
        if self.cli_compatible {
            if !tags::is_valid_full_tag(tag) {
                return Err(Error::tag_error(
                    tag,
                    "recorded in the database, but CLI-compatible tags must follow \
                     `[0-9]{14}_[a-z0-9_-]+`",
                ));
            }
        } else if !tags::is_valid_opt_stamped_tag(tag) {
            return Err(Error::tag_error(
                tag,
                "recorded in the database, but tags may only contain `[a-z0-9-]` or \
                 follow `[0-9]{14}_[a-z0-9_-]+`",
            ));
        }
        Ok(())
    }

    /// Read the settings file again, if the `Config` was initialized from one,
    /// and return a new `Config` with the same migrations, and the same function to
    /// connect with, if it has one. It keeps the connection unless the settings
    /// changed.
    ///
    /// Only a changed settings file needs this. Runs, and methods such as
    /// [`migration_statuses`](Config::migration_statuses), read the applied
    /// migrations from the database each time.
    ///
    /// **Note:** Make sure any calls to `Config::use_cli_compatible_tags` happen
    /// **before** any calls to `Config::reload` since this is dependent on the
    /// tag format being used: it fails when a recorded tag doesn't have it.
    pub fn reload(&self) -> Result<Config> {
        let mut config = match self.settings_path.as_ref() {
            Some(path) => {
                #[cfg_attr(
                    not(any(feature = "sqlite", feature = "postgres", feature = "mysql")),
                    allow(unused_mut)
                )]
                let mut reloaded = Config::from_settings_file(path)?;
                #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
                if let Some(connector) = &self.connector {
                    reloaded = reloaded.with_connector(connector.clone())?;
                }
                // `from_settings_file` builds a fresh, unconnected config. If the
                // settings on disk are unchanged, carry over our live connection
                // so that in-memory (`:memory:`) databases -- whose entire state
                // lives in the connection handle -- are not silently discarded.
                // If the settings changed, keep the fresh connection so the
                // reloaded config connects using the new settings.
                if reloaded.settings == self.settings {
                    reloaded.conn = Arc::clone(&self.conn);
                }
                reloaded
            }
            None => self.clone(),
        };
        config.cli_compatible = self.cli_compatible;
        config.migrations = self.migrations.clone();
        config.refresh_applied()?;
        Ok(config)
    }

    /// [`reload`](Self::reload) on tokio's blocking thread pool, for async code.
    /// A server database connection is closed before returning, as with
    /// [`setup_async`](Self::setup_async).
    #[cfg(feature = "tokio")]
    pub async fn reload_async(&self) -> Result<Config> {
        self.run_blocking(|config| {
            let reloaded = config.reload()?;
            // It has a connection of its own if the settings file changed.
            reloaded.close_server_connection();
            Ok(reloaded)
        })
        .await
    }

    /// Re-read applied migrations from the database in place, without
    /// re-reading the settings file or touching the live connection (unlike
    /// `Config::reload`). Used by the migrator so a run stays on the
    /// connection its advisory lock was acquired on.
    pub(crate) fn refresh_applied(&mut self) -> Result<()> {
        let records = self.load_applied_records()?;
        self.set_applied(records);
        Ok(())
    }

    /// [`refresh_applied`](Self::refresh_applied), waiting as
    /// [`wait_while_locked`](Self::wait_while_locked) does
    pub(crate) fn refresh_applied_waiting(&mut self, timeout: Option<Duration>) -> Result<()> {
        let records = self.wait_while_locked(timeout, || self.load_applied_records())?;
        self.set_applied(records);
        Ok(())
    }

    /// Whether the migrations table no longer holds what the in-memory applied
    /// state says, because another process changed it
    pub(crate) fn applied_state_changed(&self) -> Result<bool> {
        let records = self.load_applied_records()?;
        Ok(records.len() != self.applied.len()
            || records.iter().zip(&self.applied).any(|(record, tag)| {
                record.tag != self.recorded_tag(tag)
                    || self.recorded_checksums.get(tag) != Some(&record.checksum)
            }))
    }

    /// Replace the in-memory applied state with `records` read from the database
    fn set_applied(&mut self, mut records: Vec<AppliedRecord>) {
        // Tags recorded by versions before 1.0.0-rc.3 are truncated at the first
        // `_` of the name. Match them to the available migration they belong to
        // so everything downstream (list, apply, down, the unknown-tag check)
        // sees the full tag. `setup` rewrites the rows themselves.
        self.legacy_recorded.clear();
        if let Some(available) = self.available_tags() {
            let applied: Vec<String> = records.iter().map(|r| r.tag.clone()).collect();
            let plan = tags::plan_legacy_matches(&applied, &available);
            for tag in &plan.ambiguous {
                warn!(
                    "Applied tag `{}` is the legacy-truncated form of more than one \
                     available migration, so it cannot be matched",
                    tag
                );
            }
            for (legacy, full) in plan.rewrites {
                debug!("Matching legacy tag `{}` to `{}`", legacy, full);
                for record in records.iter_mut().filter(|r| r.tag == legacy) {
                    record.tag = full.clone();
                }
                self.legacy_recorded.insert(full, legacy);
            }
        }
        self.applied = records.iter().map(|r| r.tag.clone()).collect();
        self.recorded_repeatable = records
            .iter()
            .filter(|r| r.repeatable)
            .map(|r| r.tag.clone())
            .collect();
        self.recorded_applied_at = records
            .iter()
            .filter_map(|r| Some((r.tag.clone(), r.applied_at?)))
            .collect();
        self.recorded_checksums = records.into_iter().map(|r| (r.tag, r.checksum)).collect();
    }

    /// Reflect a bookkeeping row this process just inserted or updated in the
    /// in-memory applied state, as `refresh_applied` would read it back.
    pub(crate) fn note_applied(&mut self, tag: &str, checksum: Option<&str>, repeatable: bool) {
        let checksum = checksum.map(str::to_owned);
        if self
            .recorded_checksums
            .insert(tag.to_owned(), checksum)
            .is_none()
        {
            self.applied.push(tag.to_owned());
        }
        if repeatable {
            self.recorded_repeatable.insert(tag.to_owned());
        }
        // The database stamps the row with its own clock; this process's clock
        // stands in until the next refresh reads it back.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        self.recorded_applied_at.insert(tag.to_owned(), now);
    }

    /// Reflect a bookkeeping row this process just deleted in the in-memory
    /// applied state, as `refresh_applied` would read it back.
    pub(crate) fn note_reverted(&mut self, tag: &str) {
        self.applied.retain(|t| t != tag);
        self.recorded_checksums.remove(tag);
        self.recorded_repeatable.remove(tag);
        self.recorded_applied_at.remove(tag);
        self.legacy_recorded.remove(tag);
    }

    /// Load the applied migrations from the database migration table.
    ///
    /// The records are returned in recorded application order (`order by id`),
    /// which is authoritative -- no re-sorting is done. Each tag is still
    /// validated against the active naming rules. The checksum is `None` where
    /// the column is NULL (programmatic migrations, or legacy rows). A database
    /// without a migrations table has nothing applied.
    pub(crate) fn load_applied_records(&self) -> Result<Vec<AppliedRecord>> {
        match self.table_state()? {
            TableState::Missing => return Ok(Vec::new()),
            TableState::Outdated(missing) => bail!(
                Migration,
                "the `{}` table was created by an older version of migrant (it has no {}). \
                 Upgrade it with `migrant setup`, `Config::setup`, or by applying migrations",
                self.migrations_table(),
                missing.join(", ")
            ),
            TableState::Current => {}
        }

        let records = self.with_conn(|conn| conn.applied_records())?;
        for record in &records {
            self.check_saved_tag(&record.tag)?;
        }
        Ok(records)
    }

    /// Whether the `__migrant_migrations` table exists and has every column. A
    /// sqlite database file that doesn't exist has no table, and is not created
    /// by asking.
    pub(crate) fn table_state(&self) -> Result<TableState> {
        if self.sqlite_file_missing()? {
            return Ok(TableState::Missing);
        }
        self.with_conn(|conn| conn.table_state())
    }

    /// Whether this is a sqlite database whose file doesn't exist yet.
    /// Connecting creates it.
    fn sqlite_file_missing(&self) -> Result<bool> {
        // The application's own function decides that.
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        if self.connector.is_some() {
            return Ok(false);
        }
        if !cfg!(feature = "sqlite")
            || self.database_type() != DbKind::Sqlite
            || self.settings.inner.is_memory_sqlite()
            || self.conn.hold()?.is_some()
        {
            return Ok(false);
        }
        // If the path can't be checked, connecting reports why.
        Ok(!self.database_path()?.try_exists().unwrap_or(true))
    }

    /// Run `f`, and while it fails because another connection has the sqlite
    /// database locked, wait and run it again. Fails with
    /// [`Error::LockTimeout`] once `timeout` passes, if there is one. On a
    /// server database this only runs `f`.
    pub(crate) fn wait_while_locked<T>(
        &self,
        timeout: Option<Duration>,
        mut f: impl FnMut() -> Result<T>,
    ) -> Result<T> {
        if self.database_type() != DbKind::Sqlite {
            return f();
        }
        // A statement waits out sqlite's own busy timeout (5 seconds unless the
        // application changed it) before it fails, which could overrun
        // `timeout`, so that wait is turned off meanwhile.
        let busy_timeout = if timeout.is_some() && !self.sqlite_file_missing()? {
            Some(self.with_conn(|conn| conn.set_busy_timeout(Duration::ZERO))?)
        } else {
            None
        };
        let mut waiting = false;
        let res = drivers::poll(timeout, || match f() {
            Err(e) if drivers::is_sqlite_locked(&e) => {
                if !waiting {
                    info!("Waiting for another connection to unlock the sqlite database");
                    waiting = true;
                }
                Ok(None)
            }
            res => res.map(Some),
        });
        if let Some(busy_timeout) = busy_timeout {
            self.with_conn(|conn| conn.set_busy_timeout(busy_timeout))?;
        }
        res
    }

    /// Insert given tag (its optional checksum, and whether it is repeatable)
    /// into the database migration table. `applied_at` is populated by the
    /// column default.
    pub(crate) fn insert_migration_tag(
        &self,
        tag: &str,
        checksum: Option<&str>,
        repeatable: bool,
    ) -> Result<()> {
        self.with_conn(|conn| conn.insert_tag(tag, checksum, repeatable))
    }

    /// Update an already-recorded tag's checksum and `applied_at` in place,
    /// used when a repeatable migration re-runs.
    pub(crate) fn update_migration_tag(&self, tag: &str, checksum: Option<&str>) -> Result<()> {
        let recorded = self.recorded_tag(tag);
        self.with_conn(|conn| conn.update_tag(recorded, checksum))
    }

    /// Replace the checksum recorded for a tag, and nothing else in its row
    pub(crate) fn set_migration_checksum(&self, tag: &str, checksum: &str) -> Result<()> {
        let recorded = self.recorded_tag(tag);
        self.with_conn(|conn| conn.set_checksum(recorded, checksum))
    }

    /// Remove a given tag from the database migration table
    pub(crate) fn delete_migration_tag(&self, tag: &str) -> Result<()> {
        let recorded = self.recorded_tag(tag);
        self.with_conn(|conn| conn.remove_tag(recorded))
    }

    /// The tag a migration's row is recorded under: the legacy-truncated tag
    /// if `setup` has not rewritten it yet, otherwise the tag itself.
    fn recorded_tag<'a>(&'a self, tag: &'a str) -> &'a str {
        self.legacy_recorded.get(tag).map_or(tag, String::as_str)
    }

    /// The full tags of the migrations being managed, or `None` if they cannot
    /// be determined (no migration location is configured, or it cannot be
    /// searched). Callers that only use this to match legacy tags treat `None`
    /// as "nothing to match against".
    fn available_tags(&self) -> Option<Vec<String>> {
        match self.migrations {
            Some(ref migrations) => Some(migrations.iter().map(|m| m.tag().to_owned()).collect()),
            None => {
                let location = self.migration_location().ok()?;
                let found = crate::ops::search_for_migrations(&location).ok()?;
                Some(found.into_iter().map(|m| m.tag).collect())
            }
        }
    }

    /// Rewrite applied tags recorded in the legacy-truncated form (see
    /// [`tags::legacy_truncated`]) to the full tag of the migration they belong
    /// to. Tags that match more than one available migration are left as is.
    fn rewrite_legacy_tags(&self) -> Result<()> {
        let Some(available) = self.available_tags() else {
            return Ok(());
        };
        let applied: Vec<String> = self
            .with_conn(|conn| conn.applied_records())?
            .into_iter()
            .map(|r| r.tag)
            .collect();
        let plan = tags::plan_legacy_matches(&applied, &available);
        for tag in &plan.ambiguous {
            warn!(
                "Applied tag `{}` is the legacy-truncated form of more than one \
                 available migration; leaving it as is",
                tag
            );
        }
        for (legacy, full) in &plan.rewrites {
            self.with_conn(|conn| conn.rename_tag(legacy, full))?;
            info!("Rewrote legacy applied tag `{}` to `{}`", legacy, full);
        }
        Ok(())
    }

    /// [`setup`](Self::setup) on tokio's blocking thread pool, for async code.
    /// The postgres driver panics when called directly from a tokio runtime
    /// thread.
    ///
    /// A server database connection is closed before returning, so the
    /// `Config` can be dropped on a runtime thread; the next use reconnects.
    #[cfg(feature = "tokio")]
    pub async fn setup_async(&self) -> Result<bool> {
        self.run_blocking(Config::setup).await
    }

    /// Confirm the database can be accessed and setup the database
    /// migrations table if it doesn't already exist
    ///
    /// A table created by an earlier version (0.x through 1.0.0-rc.2, a single
    /// `tag` column) is upgraded in place to the current schema, keeping its
    /// applied tags. Applied tags recorded before 1.0.0-rc.3, which truncated
    /// a timestamped tag's name at its first `_` (`20260505000000_s3` for
    /// `20260505000000_s3_storage`), are rewritten to the full tag of the
    /// available migration they belong to, unless that is ambiguous. Returns
    /// `true` only if the table was created.
    ///
    /// Like every `Config` method that touches the database, this blocks; see
    /// `setup_async` (`tokio` feature) for async code.
    pub fn setup(&self) -> Result<bool> {
        let _running = self.start_run(None)?;
        self.setup_table()
    }

    /// [`setup`](Self::setup) for the run that is in progress
    pub(crate) fn setup_table(&self) -> Result<bool> {
        debug!("Connecting to the {} database", self.database_type());
        // Connecting creates a missing sqlite file and its directory, and
        // surfaces any server connection failure as `Error::Driver`.
        self.with_conn(|_| Ok(()))?;

        let outcome = self.with_conn(|conn| conn.setup_migration_table())?;
        let table = self.migrations_table();
        match outcome {
            TableSetup::Created => {
                info!("Created the `{}` table", table);
            }
            TableSetup::Upgraded => {
                info!("Upgraded the `{}` table to the current schema", table);
            }
            TableSetup::Current => {
                debug!("The `{}` table already exists", table);
            }
        }
        if outcome != TableSetup::Created {
            self.rewrite_legacy_tags()?;
        }
        Ok(outcome == TableSetup::Created)
    }

    /// Return the absolute path to the directory containing migration folders
    ///
    /// The location returned is dependent on whether an absolute or relative path
    /// was provided to `migration_location` in either a settings file or settings builder.
    /// If an absolute path was provided, that same path is returned.
    /// If a relative path was provided, the path returned will be relative
    /// to either the settings file's directory if a settings file exists, or
    /// the current directory.
    pub fn migration_location(&self) -> Result<PathBuf> {
        let path = self
            .settings
            .inner
            .migration_location()
            .unwrap_or_else(|| PathBuf::from("migrations"));
        if path.is_absolute() {
            Ok(path)
        } else {
            Ok(self.relative_base_dir()?.join(path))
        }
    }

    /// The directory that relative settings paths are resolved against:
    /// the settings file's directory if one exists, the current directory otherwise
    fn relative_base_dir(&self) -> Result<PathBuf> {
        match self.settings_path.as_ref() {
            Some(settings_path) => Ok(settings_path
                .parent()
                .ok_or_else(|| err!(Path, "Unable to determine parent path: {:?}", settings_path))?
                .to_owned()),
            None => Ok(env::current_dir()?),
        }
    }

    /// Return the connection settings
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Return the database type
    pub fn database_type(&self) -> DbKind {
        self.settings.inner.db_kind()
    }

    /// Return the name of the table that records applied migrations
    /// (`__migrant_migrations` unless `migrations_table` is set).
    pub fn migrations_table(&self) -> &str {
        self.settings.inner.migrations_table()
    }

    #[cfg(feature = "sqlite")]
    pub(crate) fn database_path_string(&self) -> Result<String> {
        let path = self.database_path()?;
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| err!(Path, "Invalid utf8 path: {:?}", path))
    }

    /// Return the absolute path to the database file. This is intended for
    /// sqlite databases only. In-memory sqlite databases return `:memory:`.
    ///
    /// A relative path is resolved like [`migration_location`](Config::migration_location):
    /// relative to the settings file's directory if a settings file exists, or
    /// the current directory otherwise.
    pub fn database_path(&self) -> Result<PathBuf> {
        if self.settings.inner.is_memory_sqlite() {
            return Ok(PathBuf::from(SQLITE_MEMORY_PATH));
        }
        let path = self.settings.inner.database_path()?;
        if path.is_absolute() {
            Ok(path)
        } else {
            Ok(self.relative_base_dir()?.join(path))
        }
    }

    /// Generate a database connection string.
    /// Not intended for file-based databases (sqlite)
    pub fn connect_string(&self) -> Result<String> {
        self.settings.inner.connect_string()
    }

    /// Return the root certificate file to verify the server with, if one was
    /// set (postgres and mysql only).
    ///
    /// A relative path is resolved like [`migration_location`](Config::migration_location).
    pub fn ssl_cert_file(&self) -> Option<PathBuf> {
        let path = self.settings.inner.ssl_cert_file()?;
        match self.relative_base_dir() {
            // Joining an absolute path replaces the base.
            Ok(base) => Some(base.join(path)),
            Err(_) => Some(path),
        }
    }
}
