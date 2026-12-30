/*!
Migration application
*/
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::time::{Duration, Instant};

use log::{info, warn};

use crate::config::Config;
use crate::connection::ConnConfig;
use crate::drivers::{SessionScope, TableState};
use crate::errors::*;
use crate::macros::{bail, err};
use crate::migratable::{BoxError, Migratable};
use crate::ops::{self, Repair};
use crate::DbKind;

/// Represents direction to apply migrations.
/// `Up`   -> up.sql
/// `Down` -> down.sql
///
/// Serializes as `"up"` or `"down"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Apply `up` migrations
    Up,
    /// Apply `down` migrations
    Down,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Direction::Up => write!(f, "Up"),
            Direction::Down => write!(f, "Down"),
        }
    }
}

/// Parses `up` and `down` in any case
impl std::str::FromStr for Direction {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "up" => Ok(Direction::Up),
            "down" => Ok(Direction::Down),
            _ => bail!(Config, "Invalid direction {:?}: expected `up` or `down`", s),
        }
    }
}

/// How a run handles a migration that fails to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ForceMode {
    /// A failed migration aborts the run with an error (default).
    #[default]
    Off,
    /// Continue past a failed migration and record it as applied anyway.
    /// The failed migration will *not* be retried on the next run.
    AcceptFailures,
    /// Continue past a failed migration without recording it. The migration
    /// is skipped for the remainder of this run and retried on the next run.
    ///
    /// Later migrations are then applied ahead of it, so a run returns
    /// [`Error::Config`] unless
    /// [`allow_out_of_order`](Migrator::allow_out_of_order) is set too.
    SkipFailures,
}

impl fmt::Display for ForceMode {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ForceMode::Off => write!(f, "off"),
            ForceMode::AcceptFailures => write!(f, "accept-failures"),
            ForceMode::SkipFailures => write!(f, "skip-failures"),
        }
    }
}

impl std::str::FromStr for ForceMode {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "off" => ForceMode::Off,
            "accept-failures" => ForceMode::AcceptFailures,
            "skip-failures" => ForceMode::SkipFailures,
            _ => bail!(
                Config,
                "Invalid force mode: `{}`. Expected one of: off, accept-failures, skip-failures",
                s
            ),
        })
    }
}

/// Summary of a migration run returned by [`Migrator::apply`].
///
/// `tags` holds the migration tags whose bookkeeping this run changed, in the
/// order they were processed: for an `Up` run the migrations applied, for a
/// `Down` run the migrations reverted. A `force`d `accept-failures` run includes
/// a tag it recorded despite the migration failing; a `skip-failures` run does
/// not include a skipped tag. An empty report means the database was already up
/// to date (or fully reverted) and nothing ran.
///
/// [`entries`](Report::entries) has every migration the run attempted,
/// including skipped failures, with its outcome and duration.
///
/// Serializes as `{ direction, entries, duration_ms }`, where each entry is
/// `{ tag, outcome, repeatable, duration_ms, error }`. The tag lists are left
/// out, since they follow from the entries.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Report {
    direction: Direction,
    entries: Vec<ReportEntry>,
    #[serde(skip)]
    tags: Vec<String>,
    #[serde(skip)]
    repeatable_tags: Vec<String>,
    #[serde(skip)]
    skipped_tags: Vec<String>,
    #[serde(rename = "duration_ms", serialize_with = "serialize_millis")]
    duration: Duration,
}

fn serialize_millis<S: serde::Serializer>(
    duration: &Duration,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_u64(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}

/// What happened to a migration a run attempted
///
/// Serializes as the variant's name in snake case, e.g. `"failed_skipped"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MigrationOutcome {
    /// Ran and recorded (applied `Up`, reverted `Down`)
    Applied,
    /// Recorded without running, under [`Migrator::fake`]
    Faked,
    /// Failed, and recorded anyway under [`ForceMode::AcceptFailures`]
    FailedRecorded,
    /// Failed and left unrecorded under [`ForceMode::SkipFailures`]; the next
    /// run retries it
    FailedSkipped,
    /// Selected by [`Migrator::plan`], which runs and records nothing
    Planned,
}

impl MigrationOutcome {
    /// `true` if the run changed the migration's bookkeeping row, or for
    /// `Planned`, would change it
    pub fn is_recorded(self) -> bool {
        !matches!(self, MigrationOutcome::FailedSkipped)
    }

    /// `true` if the migration failed (and a `force` mode continued past it)
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            MigrationOutcome::FailedRecorded | MigrationOutcome::FailedSkipped
        )
    }
}

/// A migration a run attempted, from [`Report::entries`]
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReportEntry {
    tag: String,
    outcome: MigrationOutcome,
    repeatable: bool,
    #[serde(rename = "duration_ms", serialize_with = "serialize_millis")]
    duration: Duration,
    error: Option<String>,
}

impl ReportEntry {
    /// The migration's tag
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// What happened to it
    pub fn outcome(&self) -> MigrationOutcome {
        self.outcome
    }

    /// `true` for a repeatable migration
    pub fn repeatable(&self) -> bool {
        self.repeatable
    }

    /// Time spent running the migration and writing its bookkeeping row
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// The failure a `force` mode continued past, if any
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl Report {
    fn new(direction: Direction) -> Self {
        Self {
            direction,
            entries: Vec::new(),
            tags: Vec::new(),
            repeatable_tags: Vec::new(),
            skipped_tags: Vec::new(),
            duration: Duration::ZERO,
        }
    }

    /// Every migration the run attempted, in order, including failures a
    /// `force` mode continued past.
    pub fn entries(&self) -> &[ReportEntry] {
        &self.entries
    }

    /// The tags that failed and were left unrecorded under
    /// [`ForceMode::SkipFailures`], in order. Not part of [`Report::tags`].
    pub fn skipped_tags(&self) -> &[String] {
        &self.skipped_tags
    }

    /// Wall time of the whole run, including waiting for the migration lock
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// The direction this run applied migrations in.
    pub fn direction(&self) -> Direction {
        self.direction
    }

    /// The migration tags whose bookkeeping this run changed, in order.
    ///
    /// A tag can appear because a repeatable migration was *re-run* rather than
    /// applied for the first time, so this is not a count of newly-applied
    /// migrations. Use [`Report::repeatable_tags`] to tell the two apart.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// The repeatable migration tags this run re-ran, in order. A subset of
    /// [`Report::tags`]; always empty for a `Down` run, which never selects a
    /// repeatable migration.
    pub fn repeatable_tags(&self) -> &[String] {
        &self.repeatable_tags
    }

    /// Add a migration this run attempted.
    fn push(&mut self, entry: ReportEntry) {
        if !entry.outcome.is_recorded() {
            self.skipped_tags.push(entry.tag.clone());
        } else {
            if entry.repeatable {
                self.repeatable_tags.push(entry.tag.clone());
            }
            self.tags.push(entry.tag.clone());
        }
        self.entries.push(entry);
    }

    /// `true` if no bookkeeping changed (the database was already up to date,
    /// or fully reverted for a `Down` run). A run whose only attempts were
    /// skipped failures is empty; see [`Report::skipped_tags`].
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    /// The number of migrations applied (`Up`) or reverted (`Down`), the
    /// length of [`Report::tags`].
    pub fn len(&self) -> usize {
        self.tags.len()
    }
}

/// Whether a run is made or only planned
#[derive(Debug, Clone, Copy)]
enum Mode<'a> {
    Apply,
    /// Plan it, as if the run `after` reports had been made
    Plan {
        after: Option<&'a Report>,
    },
}

/// Outcome of attempting the next migration in a run.
enum Step {
    /// A migration was attempted
    Ran(ReportEntry),
    /// Nothing was attempted: another process changed the applied state the
    /// migration was selected from
    Stale,
    /// No further migration is available in this direction.
    Complete,
}

/// Which `Up`-run consistency checks are bypassed on a run. Grouped so the
/// selection helpers stay within argument-count limits and pass the set as a
/// unit.
#[derive(Debug, Clone, Copy)]
struct StrictChecks {
    allow_unknown_tags: bool,
    allow_out_of_order: bool,
    allow_checksum_mismatch: bool,
}

/// The available migrations of a run, with each one's tag, kind, and checksum
/// computed once up front. `tag()`, `is_repeatable()`, and `checksum()` may
/// allocate or read files, so selection and the consistency checks, which
/// consult them for every migration on every step, read them from here.
struct Available<'a> {
    migrations: &'a [Box<dyn Migratable>],
    tags: Vec<String>,
    repeatable: Vec<bool>,
    checksums: Vec<Option<String>>,
    /// Tag -> position in definition order
    index: HashMap<String, usize>,
}

impl<'a> Available<'a> {
    fn new(migrations: &'a [Box<dyn Migratable>]) -> Self {
        let tags: Vec<String> = migrations.iter().map(|m| m.tag().to_owned()).collect();
        let index = tags
            .iter()
            .enumerate()
            .map(|(i, tag)| (tag.clone(), i))
            .collect();
        Self {
            migrations,
            repeatable: migrations.iter().map(|m| m.is_repeatable()).collect(),
            checksums: migrations.iter().map(|m| m.checksum()).collect(),
            tags,
            index,
        }
    }

    fn len(&self) -> usize {
        self.migrations.len()
    }

    fn get(&self, i: usize) -> &'a dyn Migratable {
        self.migrations[i].as_ref()
    }

    fn position(&self, tag: &str) -> Option<usize> {
        self.index.get(tag).copied()
    }
}

/// The recorded bookkeeping state that migration selection and the `Up`-run
/// consistency checks are decided against, grouped so it passes as a unit.
#[derive(Debug, Clone)]
struct AppliedState<'a> {
    /// Applied tags, in recorded application order
    tags: &'a [String],
    /// The applied tags, for membership tests
    set: HashSet<&'a str>,
    /// Checksum recorded per applied tag (`None` where the column is NULL)
    checksums: &'a HashMap<String, Option<String>>,
    /// Applied tags whose row is marked repeatable. Recognizes a recorded
    /// repeatable migration even when its tag is no longer available.
    repeatable: &'a HashSet<String>,
}

impl<'a> AppliedState<'a> {
    fn new(
        tags: &'a [String],
        checksums: &'a HashMap<String, Option<String>>,
        repeatable: &'a HashSet<String>,
    ) -> Self {
        Self {
            tags,
            set: tags.iter().map(String::as_str).collect(),
            checksums,
            repeatable,
        }
    }

    fn contains(&self, tag: &str) -> bool {
        self.set.contains(tag)
    }

    /// Whether the repeatable migration at `i` needs to re-run: it has no row
    /// yet, or its current checksum differs from the recorded one.
    fn is_stale(&self, available: &Available<'_>, i: usize) -> bool {
        match self.checksums.get(&available.tags[i]) {
            None => true,
            Some(recorded) => recorded.as_deref() != available.checksums[i].as_deref(),
        }
    }
}

/// The bookkeeping row a step writes for the migration it ran
#[derive(Debug, Clone, Copy)]
struct Record<'a> {
    tag: &'a str,
    checksum: Option<&'a str>,
    repeatable: bool,
}

/// Tags excluded from selection for the remainder of a run: those that failed
/// under `ForceMode::SkipFailures`, and the repeatable migrations already
/// re-run this run (a repeatable migration runs at most once per run, which
/// also keeps an `all` run from looping on one).
#[derive(Debug, Clone, Copy)]
struct RunExclusions<'a> {
    skipped: &'a HashSet<String>,
    ran_repeatable: &'a HashSet<String>,
}

/// Which of the migrations a run could attempt it is limited to
#[derive(Debug, Clone, Copy, Default)]
struct Selection<'a> {
    /// Run every repeatable migration, changed or not
    rerun_repeatable: bool,
    /// The versioned migration to stop at
    target: Option<&'a str>,
    /// The only tags to run
    only: Option<&'a HashSet<String>>,
}

impl Selection<'_> {
    fn allows(&self, tag: &str) -> bool {
        self.only.is_none_or(|only| only.contains(tag))
    }
}

/// How many migrations a run may attempt
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Steps {
    /// Direction default: every pending migration `Up`, one `Down`
    Default,
    /// Every remaining migration
    All,
    /// At most this many
    Max(usize),
}

/// Migration applicator
///
/// By default each migration's SQL and its `__migrant_migrations` bookkeeping
/// row are applied in one transaction, so a failure leaves neither behind.
///
/// **MySQL caveat:** MySQL/MariaDB implicitly commit the current transaction on
/// most DDL (`CREATE TABLE`, `ALTER TABLE`, ...). A migration whose `up`/`down`
/// runs such DDL is therefore *not* atomic with its bookkeeping row on MySQL: if
/// a later statement in the same migration fails, the DDL that already ran is not
/// rolled back. Write MySQL DDL migrations to be individually safe to re-run
/// (idempotent), and prefer one schema change per migration. Postgres and sqlite
/// run DDL inside transactions and are unaffected.
#[derive(Debug, Clone)]
#[must_use = "a `Migrator` does nothing until `apply` is called"]
pub struct Migrator {
    config: Config,
    direction: Direction,
    force: ForceMode,
    fake: bool,
    steps: Steps,
    synchronized: bool,
    lock_timeout: Option<Duration>,
    allow_unknown_tags: bool,
    allow_out_of_order: bool,
    allow_checksum_mismatch: bool,
    allow_empty_down: bool,
    allow_empty_up: bool,
    rerun_repeatable: bool,
    target: Option<String>,
    only: Option<HashSet<String>>,
    observer: Option<Observer>,
}

/// A step of a migration run, passed to [`Migrator::on_progress`]
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Progress<'a> {
    /// A migration is about to run
    #[non_exhaustive]
    Started {
        /// The migration's tag
        tag: &'a str,
        /// The run's direction
        direction: Direction,
        /// [`Migratable::description`] for the direction
        description: &'a str,
        /// `true` when re-running a repeatable migration that already has a
        /// row
        rerun: bool,
    },
    /// A migration finished. The same entry is in the run's
    /// [`Report::entries`]. Not sent for a failure that aborts the run, which
    /// `apply` returns as an error instead.
    Finished(&'a ReportEntry),
}

type ObserverFn = dyn Fn(&Progress<'_>) + Send + Sync;

#[derive(Clone)]
struct Observer(std::sync::Arc<ObserverFn>);

impl fmt::Debug for Observer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Observer")
    }
}

impl Migrator {
    /// Initialize a new `Migrator` with a given `&Config`
    pub fn with_config(config: &Config) -> Self {
        Self {
            config: config.clone(),
            direction: Direction::Up,
            force: ForceMode::Off,
            fake: false,
            steps: Steps::Default,
            synchronized: true,
            lock_timeout: None,
            allow_unknown_tags: false,
            allow_out_of_order: false,
            allow_checksum_mismatch: false,
            allow_empty_down: false,
            allow_empty_up: false,
            rerun_repeatable: false,
            target: None,
            only: None,
            observer: None,
        }
    }

    /// Call `f` as each migration starts and finishes, for progress output.
    ///
    /// The library prints nothing itself. Every run also logs each migration
    /// through the `log` crate (`info` when it runs, `warn` when a `force` mode
    /// continues past a failure).
    ///
    /// [`Progress::Started`] comes after the migration's transaction began. On
    /// sqlite that holds the write lock, so `f` can't write to the same database
    /// through another connection then.
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// use migrant_lib::{Migrator, Progress};
    ///
    /// Migrator::with_config(config)
    ///     .on_progress(|progress| match progress {
    ///         Progress::Started { tag, .. } => eprintln!("running {tag}"),
    ///         Progress::Finished(entry) => {
    ///             eprintln!("{} {:?} in {:?}", entry.tag(), entry.outcome(), entry.duration())
    ///         }
    ///         _ => {}
    ///     })
    ///     .apply()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn on_progress<F>(mut self, f: F) -> Self
    where
        F: Fn(&Progress<'_>) + Send + Sync + 'static,
    {
        self.observer = Some(Observer(std::sync::Arc::new(f)));
        self
    }

    /// Set `direction`. Default is `Up`.
    /// `Up`   => run `up.sql`.
    /// `Down` => run `down.sql`.
    pub fn direction(mut self, dir: Direction) -> Self {
        self.direction = dir;
        self
    }

    /// Set how the run handles a migration that fails to apply.
    /// Default is `ForceMode::Off`: a failed migration aborts the run.
    ///
    /// `ForceMode::AcceptFailures` continues past a failed migration and
    /// records it as applied anyway, so it will *not* be retried on the next
    /// run. `ForceMode::SkipFailures` continues without recording it: the
    /// migration is skipped for the remainder of this run and retried on the
    /// next run, so it must be safe to re-attempt after a partial application.
    /// It requires [`allow_out_of_order`](Self::allow_out_of_order).
    pub fn force(mut self, force: ForceMode) -> Self {
        self.force = force;
        self
    }

    /// Set `fake` to fake application of migrations.
    /// Applied migrations table will be updated as if migrations were actually run.
    pub fn fake(mut self, fake: bool) -> Self {
        self.fake = fake;
        self
    }

    /// Run every remaining migration in the given `direction`. For a `Down`
    /// run this reverts every applied versioned migration.
    ///
    /// When neither this nor [`step`](Migrator::step) is set, an `Up` run
    /// applies every pending migration and a `Down` run reverts only the most
    /// recently applied one.
    pub fn all(mut self) -> Self {
        self.steps = Steps::All;
        self
    }

    /// Run at most `n` migrations in the given `direction`, stopping early when
    /// none remain. A migration that fails and is skipped under
    /// [`ForceMode::SkipFailures`] counts toward `n`.
    ///
    /// Overrides [`all`](Migrator::all); the last of the two set wins.
    pub fn step(mut self, n: usize) -> Self {
        self.steps = Steps::Max(n);
        self
    }

    /// Stop at the versioned migration tagged `tag`.
    ///
    /// An `Up` run applies the pending versioned migrations up to and
    /// including `tag`, in definition order, and runs no repeatable
    /// migrations. A `Down` run reverts the migrations applied after `tag`,
    /// most recent first, and leaves `tag` applied; it reverts all of them
    /// unless [`step`](Migrator::step) is set. `step` bounds either direction.
    ///
    /// `apply` returns `Error::Tag` when `tag` is not an available versioned
    /// migration, or for a `Down` run when it is not applied.
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// use migrant_lib::{Direction, Migrator};
    ///
    /// // roll back to `create-users`, keeping it applied
    /// Migrator::with_config(config)
    ///     .direction(Direction::Down)
    ///     .target("create-users")
    ///     .apply()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn target(mut self, tag: impl Into<String>) -> Self {
        self.target = Some(tag.into());
        self
    }

    /// Run only the migrations tagged `tags`, and leave every other one as it is.
    ///
    /// An `Up` run applies those that are pending, in the order any run would,
    /// and a `Down` run reverts those that are applied, most recent first (all
    /// of them unless [`step`](Migrator::step) is set). Naming migrations that a
    /// run would not get to yet is how to apply them out of order, so the check
    /// that [`allow_out_of_order`](Migrator::allow_out_of_order) turns off does
    /// not apply. The other checks do.
    ///
    /// `apply` returns `Error::Tag` when a tag is not an available migration. No
    /// tags run nothing.
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// use migrant_lib::{Direction, Migrator};
    ///
    /// // revert the latest migration and apply it again
    /// let reverted = Migrator::with_config(config)
    ///     .direction(Direction::Down)
    ///     .apply()?;
    /// Migrator::with_config(config).only(reverted.tags()).apply()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn only<I>(mut self, tags: I) -> Self
    where
        I: IntoIterator,
        I::Item: Into<String>,
    {
        self.only = Some(tags.into_iter().map(Into::into).collect());
        self
    }

    /// Serialize migration runs across processes using a database advisory lock.
    /// Default is `true`.
    ///
    /// When enabled, a run against a server database (postgres/mysql) takes a
    /// session-level advisory lock for its whole duration, so concurrent
    /// migrators -- for example several application instances booting at once --
    /// apply migrations one at a time instead of racing. The lock is released
    /// when the run finishes, and automatically by the database if the process
    /// dies mid-run.
    ///
    /// The lock belongs to a server connection. Through a postgres pooler that
    /// assigns one per transaction, a run is [`Error::Config`] when its
    /// transaction is not on the one that has the lock. In a cluster of mysql
    /// or mariadb servers, only runs on the same server wait for each other.
    ///
    /// Sqlite has no such lock, so this setting has no effect there. Each
    /// migration's transaction instead takes the database's write lock and
    /// checks that no other process has applied the migration meanwhile. A
    /// migration that runs outside a transaction is not protected.
    ///
    /// Disable it only when an outer mechanism already serializes migrations.
    pub fn synchronized(mut self, synchronized: bool) -> Self {
        self.synchronized = synchronized;
        self
    }

    /// Give up waiting for the advisory lock after `timeout`, failing the run
    /// with [`Error::LockTimeout`] before anything is applied. Default is to
    /// wait as long as another run holds it.
    ///
    /// On sqlite this bounds each wait for another connection's lock on the
    /// database, so a run can time out after applying some migrations. On a
    /// server database it has no effect when
    /// [`synchronized`](Self::synchronized) is off.
    pub fn lock_timeout(mut self, timeout: Duration) -> Self {
        self.lock_timeout = Some(timeout);
        self
    }

    /// Allow applied migration tags that are not among the available
    /// migrations. Default is `false`.
    ///
    /// By default an `Up` run aborts with [`Error::MigrationNotFound`] if the
    /// database records a tag that is not in the managed/available set -- for
    /// example a migration that was applied and later removed from the codebase,
    /// which usually signals the wrong migration set or database. Set this to
    /// `true` to tolerate such unknown tags and apply the remaining available
    /// migrations anyway.
    pub fn allow_unknown_tags(mut self, allow: bool) -> Self {
        self.allow_unknown_tags = allow;
        self
    }

    /// Allow applied migrations that are out of order relative to definition
    /// order. Default is `false`.
    ///
    /// By default an `Up` run aborts with [`Error::MigrationOrdering`] if a later
    /// migration (in definition order) was applied while an earlier one was not
    /// -- the situation that arises when a migration is merged behind others that
    /// already ran. Set this to `true` to apply the intervening un-applied
    /// migrations anyway.
    pub fn allow_out_of_order(mut self, allow: bool) -> Self {
        self.allow_out_of_order = allow;
        self
    }

    /// Allow an already-applied migration whose current checksum no longer
    /// matches the checksum recorded when it was applied. Default is `false`.
    ///
    /// By default an `Up` run aborts with [`Error::ChecksumMismatch`] before
    /// applying anything if an already-applied migration's up-SQL has changed
    /// since it was recorded -- the situation that arises when a migration file
    /// is edited after it has run somewhere. The comparison only fires when both
    /// the recorded and current checksums are present, so programmatic
    /// migrations (which record no checksum) and legacy rows recorded before
    /// checksums existed are never flagged. Set this to `true` to apply despite
    /// such drift. Independent of `allow_unknown_tags` and `allow_out_of_order`.
    pub fn allow_checksum_mismatch(mut self, allow: bool) -> Self {
        self.allow_checksum_mismatch = allow;
        self
    }

    /// Allow a `Down` run to revert a migration that has nothing to run in the
    /// down direction, only removing its record. Default is `false`.
    ///
    /// By default a `Down` run stops with [`Error::EmptyDown`] when it reaches
    /// one (see
    /// [`Migratable::defines_down`](crate::Migratable::defines_down)), since
    /// what the migration created stays in place and applying it again is likely
    /// to fail. Set this to `true` to go on past such migrations, for example to
    /// revert everything with [`all`](Self::all). A `fake` run doesn't need it.
    pub fn allow_empty_down(mut self, allow: bool) -> Self {
        self.allow_empty_down = allow;
        self
    }

    /// Allow an `Up` run to apply a migration that has nothing to run in the up
    /// direction, only recording it. Default is `false`.
    ///
    /// By default an `Up` run stops with [`Error::EmptyUp`] when it reaches one
    /// (see [`Migratable::defines_up`](crate::Migratable::defines_up)), since it
    /// is likely unfinished, and writing its SQL once it is recorded is a
    /// checksum mismatch. Set this to `true` to record such migrations, for
    /// example ones applied before this check existed. A `fake` run doesn't need
    /// it.
    pub fn allow_empty_up(mut self, allow: bool) -> Self {
        self.allow_empty_up = allow;
        self
    }

    /// Re-run every repeatable migration on this `Up` run, whether or not its
    /// checksum changed. Default is `false`.
    ///
    /// Normally a repeatable migration re-runs only when its up-SQL changed
    /// (see [`Migratable::is_repeatable`](crate::Migratable::is_repeatable)),
    /// so re-running an unedited one otherwise means touching its SQL. Set this
    /// to `true` to run them all regardless, for example to re-seed after
    /// restoring a database. Everything else is unchanged: they still run after
    /// the pending versioned migrations, still at most once per run, and each
    /// still records its checksum afterwards.
    ///
    /// Has no effect on a `Down` run, which never selects a repeatable
    /// migration.
    pub fn rerun_repeatable(mut self, rerun: bool) -> Self {
        self.rerun_repeatable = rerun;
        self
    }

    /// Apply migrations using the current configuration.
    ///
    /// Returns a [`Report`] of the migration tags whose bookkeeping this run
    /// changed (applied for `Up`, reverted for `Down`), in order. When the
    /// database is already up to date (or fully reverted) nothing runs and the
    /// report is empty ([`Report::is_empty`]) -- this is not an error.
    ///
    /// An `Up` run on a database without a `__migrant_migrations` table
    /// creates it first, as [`Config::setup`] would, so a fresh database needs
    /// no separate `setup` call. A `Down` run there reverts nothing and
    /// returns an empty report. A run in either direction upgrades a table
    /// created by an older version, also as `setup` would.
    ///
    /// This blocks the calling thread. The postgres driver runs its own tokio
    /// runtime, so calling `apply` from async code on a tokio runtime thread
    /// panics with "Cannot start a runtime from within a runtime"; use
    /// `apply_async` (`tokio` feature) or `tokio::task::spawn_blocking` there.
    pub fn apply(&self) -> Result<Report> {
        self.run(Mode::Apply)
    }

    /// Preview what [`apply`](Self::apply) would do, without running or
    /// recording anything.
    ///
    /// The report lists the migrations an `apply` with the same settings
    /// would run, in order, each with [`MigrationOutcome::Planned`]. It runs
    /// the same checks as `apply` (unknown tags, ordering, checksum drift, empty
    /// migrations, a bad `target`) and returns their errors. It takes no
    /// migration lock and creates no migrations table, so another migrator can
    /// change the outcome before the real run.
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// for tag in migrant_lib::Migrator::with_config(config).plan()?.tags() {
    ///     println!("would apply {tag}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn plan(&self) -> Result<Report> {
        self.run(Mode::Plan { after: None })
    }

    /// [`plan`](Self::plan) as if the run that `earlier` reports, usually a plan
    /// itself, had been made.
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// use migrant_lib::{Direction, Migrator};
    ///
    /// // what reverting the latest migration and applying it again would run
    /// let down = Migrator::with_config(config)
    ///     .direction(Direction::Down)
    ///     .plan()?;
    /// let up = Migrator::with_config(config)
    ///     .only(down.tags())
    ///     .plan_after(&down)?;
    /// # let _ = up;
    /// # Ok(())
    /// # }
    /// ```
    pub fn plan_after(&self, earlier: &Report) -> Result<Report> {
        self.run(Mode::Plan {
            after: Some(earlier),
        })
    }

    /// Change the migrations table as `repairs` say, without running any
    /// migration. Get them from [`Config::repairs`], and leave out any that
    /// should not be made.
    ///
    /// Either all of them are made or none. It is an [`Error::Migration`] if one
    /// no longer applies because the table has changed since. Of the run
    /// settings only [`synchronized`](Self::synchronized) and
    /// [`lock_timeout`](Self::lock_timeout) are used.
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// use migrant_lib::{Migrator, Repair};
    ///
    /// // accept edits to applied migrations, but keep the record of deleted ones
    /// let mut repairs = config.repairs()?;
    /// repairs.retain(|repair| matches!(repair, Repair::AcceptChange { .. }));
    /// Migrator::with_config(config).repair(&repairs)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn repair(&self, repairs: &[Repair]) -> Result<()> {
        if repairs.is_empty() {
            return Ok(());
        }
        let _running = self.config.start_run(self.lock_timeout)?;
        let mut config = self.config.clone();
        let _lock = self.lock(&config)?;
        config.wait_while_locked(self.lock_timeout, || config.begin_transaction())?;
        let repaired = Self::repair_records(&mut config, repairs);
        if repaired.is_err() {
            config.rollback_transaction();
        }
        repaired
    }

    /// Make `repairs` in the open transaction and commit it
    fn repair_records(config: &mut Config, repairs: &[Repair]) -> Result<()> {
        config.refresh_applied()?;
        for repair in repairs {
            let record = config.recorded_checksums.get(repair.tag());
            let applies = match repair {
                Repair::AcceptChange { recorded, .. } => record == Some(&Some(recorded.clone())),
                Repair::Forget { .. } => record.is_some(),
            };
            if !applies {
                bail!(
                    Migration,
                    "The record of `{}` has changed since the repair was planned. Nothing was \
                     repaired",
                    repair.tag()
                )
            }
            match repair {
                Repair::AcceptChange { tag, current, .. } => {
                    config.set_migration_checksum(tag, current)?;
                    info!("Accepted the change to {}", tag);
                }
                Repair::Forget { tag } => {
                    config.delete_migration_tag(tag)?;
                    info!("Removed the record of {}", tag);
                }
            }
        }
        config.commit_transaction()
    }

    /// Take the migration advisory lock, unless this run doesn't use one
    fn lock(&self, config: &Config) -> Result<Option<MigrationLock>> {
        if !self.synchronized || config.database_type() == DbKind::Sqlite {
            return Ok(None);
        }
        config.acquire_migration_lock(self.lock_timeout)?;
        Ok(Some(MigrationLock::new(config)))
    }

    /// [`apply`](Self::apply) on tokio's blocking thread pool, for async code.
    ///
    /// ```rust,no_run
    /// # async fn run(config: migrant_lib::Config) -> migrant_lib::Result<()> {
    /// let report = migrant_lib::Migrator::with_config(&config)
    ///     .apply_async()
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// A panic in a migration resumes on the awaiting task. A server database
    /// connection is closed before returning, so the `Config` can be dropped
    /// on a runtime thread; the next use reconnects.
    #[cfg(feature = "tokio")]
    pub async fn apply_async(self) -> Result<Report> {
        crate::blocking::run(move || {
            let result = self.apply();
            self.config.close_server_connection();
            result
        })
        .await
    }

    /// [`plan`](Self::plan) on tokio's blocking thread pool, for async code. A
    /// server database connection is closed before returning, as with
    /// [`apply_async`](Self::apply_async).
    #[cfg(feature = "tokio")]
    pub async fn plan_async(self) -> Result<Report> {
        crate::blocking::run(move || {
            let result = self.plan();
            self.config.close_server_connection();
            result
        })
        .await
    }

    /// [`plan_after`](Self::plan_after) on tokio's blocking thread pool, for
    /// async code. A server database connection is closed before returning, as
    /// with [`apply_async`](Self::apply_async).
    #[cfg(feature = "tokio")]
    pub async fn plan_after_async(self, earlier: &Report) -> Result<Report> {
        let earlier = earlier.clone();
        crate::blocking::run(move || {
            let result = self.plan_after(&earlier);
            self.config.close_server_connection();
            result
        })
        .await
    }

    /// [`repair`](Self::repair) on tokio's blocking thread pool, for async
    /// code. A server database connection is closed before returning, as with
    /// [`apply_async`](Self::apply_async).
    #[cfg(feature = "tokio")]
    pub async fn repair_async(self, repairs: &[Repair]) -> Result<()> {
        let repairs = repairs.to_vec();
        crate::blocking::run(move || {
            let result = self.repair(&repairs);
            self.config.close_server_connection();
            result
        })
        .await
    }

    /// The most migrations this run may attempt, `None` for no limit
    fn step_limit(&self) -> Option<usize> {
        match self.steps {
            Steps::All => None,
            Steps::Max(n) => Some(n),
            Steps::Default if self.target.is_some() || self.only.is_some() => None,
            Steps::Default => match self.direction {
                Direction::Up => None,
                Direction::Down => Some(1),
            },
        }
    }

    /// Apply migrations until none remain or the step limit is reached. A
    /// `plan` run selects them the same way but only updates the in-memory
    /// applied state.
    fn run(&self, mode: Mode<'_>) -> Result<Report> {
        let plan = matches!(mode, Mode::Plan { .. });
        let started = Instant::now();
        if self.force == ForceMode::SkipFailures && !self.allow_out_of_order {
            bail!(
                Config,
                "`ForceMode::SkipFailures` applies migrations ahead of a failed one, so it \
                 requires `allow_out_of_order(true)`"
            )
        }
        let limit = self.step_limit();
        if limit == Some(0) {
            return Ok(Report::new(self.direction));
        }
        let _running = if plan {
            None
        } else {
            Some(self.config.start_run(self.lock_timeout)?)
        };
        let mut config = self.config.clone();

        // For server databases, take the migration advisory lock so concurrent
        // migrators (e.g. several app instances booting at once) serialize
        // instead of racing. Acquire it *before* re-reading applied state so we
        // observe any migrations a peer committed while we were waiting and
        // don't re-run them. Sqlite has no such lock; there each migration takes
        // the write lock and re-checks the applied state (see `begin_step`).
        let lock = if plan { None } else { self.lock(&config)? };
        // Generation of the connection the lock was taken on. If that
        // connection is ever dropped and re-established mid-run, the session
        // -- and the advisory lock with it -- is gone, so a synchronized run
        // must abort rather than continue unserialized.
        let lock_generation = lock.as_ref().map(|_| config.connection_generation());

        // A database that was never set up has no migrations table. An `Up`
        // run creates it, as `setup` would; a `Down` run reads it as nothing
        // applied. Either upgrades a table from an older version. This runs
        // under the lock so concurrent migrators don't race to do it.
        if !plan {
            let needs_setup =
                match config.wait_while_locked(self.lock_timeout, || config.table_state())? {
                    TableState::Missing => self.direction == Direction::Up,
                    TableState::Outdated(_) => true,
                    TableState::Current => false,
                };
            if needs_setup {
                config.wait_while_locked(self.lock_timeout, || config.setup_table())?;
            }
        }

        // Re-read applied state from the database on the (locked) connection.
        // This intentionally does not use `Config::reload`, which re-reads the
        // settings file and can swap in a *new* connection if the settings
        // changed -- the whole run must stay on the connection the lock was
        // acquired on. It also means consumers don't need to remember to call
        // `Config::reload` themselves before applying.
        if plan {
            config.refresh_applied()?;
        } else {
            config.refresh_applied_waiting(self.lock_timeout)?;
        }

        // The available set and the applied state are read once per run. The
        // run's own bookkeeping writes keep the applied state current (see
        // `record_tag`), and the advisory lock keeps other migrators out, so
        // nothing needs re-reading between steps. The exception is sqlite, where
        // a step reports the state as `Stale`.
        let migrations = ops::available_migrations(&config)?;
        let available = Available::new(&migrations);
        if let Mode::Plan { after: Some(after) } = mode {
            Self::note_run(&mut config, &available, after);
        }
        if let Some(target) = &self.target {
            Self::check_target(self.direction, &available, &config.applied, target)?;
        }
        // The smallest, so the error is the same each time.
        let unknown = self.only.iter().flatten();
        if let Some(tag) = unknown
            .filter(|tag| available.position(tag).is_none())
            .min()
        {
            return Err(Error::tag_error(tag, "not an available migration"));
        }

        // Tags that failed under `ForceMode::SkipFailures`, excluded from
        // migration selection for the remainder of this run.
        let mut skipped = HashSet::new();
        // Repeatable tags already re-run this run. A repeatable migration runs
        // at most once per run, so an `all` run cannot loop on one whose
        // bookkeeping did not end up matching (a `fake` or force-recorded run
        // still records, but this keeps the loop bounded regardless).
        let mut ran_repeatable = HashSet::new();
        let mut report = Report::new(self.direction);
        // Applied and skipped migrations both count as an attempt.
        let mut attempts = 0;
        loop {
            self.check_lock_still_held(&config, lock_generation)?;
            match self.apply_next(
                &mut config,
                &available,
                &mut skipped,
                &ran_repeatable,
                lock_generation,
                plan,
            )? {
                Step::Ran(entry) => {
                    if entry.repeatable && entry.outcome.is_recorded() {
                        ran_repeatable.insert(entry.tag.clone());
                    }
                    report.push(entry);
                }
                Step::Stale => {
                    config.refresh_applied_waiting(self.lock_timeout)?;
                    // A down run would pass a target that is no longer applied.
                    if let Some(target) = &self.target {
                        Self::check_target(self.direction, &available, &config.applied, target)?;
                    }
                    continue;
                }
                Step::Complete => break,
            }
            attempts += 1;
            if limit.is_some_and(|limit| attempts >= limit) {
                break;
            }
        }
        report.duration = started.elapsed();
        Ok(report)
    }

    /// Bail out of a synchronized run if the connection the advisory lock was
    /// acquired on has been dropped and re-established: the lock died with the
    /// original session, so continuing would run unserialized.
    fn check_lock_still_held(&self, config: &Config, lock_generation: Option<u64>) -> Result<()> {
        if let Some(generation) = lock_generation {
            if config.connection_generation() != generation {
                bail!(
                    Migration,
                    "The database connection was lost mid-run and re-established; \
                     the migration advisory lock was released with the original \
                     session. Aborting this run -- re-run migrations."
                )
            }
        }
        Ok(())
    }

    /// Run every `Up`-run strictness check against the database's current
    /// applied state (see [`Config::check`])
    pub(crate) fn check_consistency(config: &Config) -> Result<()> {
        let mut config = config.clone();
        config.refresh_applied()?;
        let migrations = ops::available_migrations(&config)?;
        Self::check_applied_consistency(
            &Available::new(&migrations),
            &AppliedState::new(
                &config.applied,
                &config.recorded_checksums,
                &config.recorded_repeatable,
            ),
            &HashSet::new(),
            StrictChecks {
                allow_unknown_tags: false,
                allow_out_of_order: false,
                allow_checksum_mismatch: false,
            },
        )
    }

    /// A target must be an available versioned migration, and an applied one
    /// for a `Down` run.
    fn check_target(
        direction: Direction,
        available: &Available<'_>,
        applied: &[String],
        target: &str,
    ) -> Result<()> {
        match available.position(target) {
            None => Err(Error::tag_error(target, "not an available migration")),
            Some(i) if available.repeatable[i] => Err(Error::tag_error(
                target,
                "a run can't stop at a repeatable migration",
            )),
            Some(_) if direction == Direction::Down && !applied.iter().any(|t| t == target) => Err(
                Error::tag_error(target, "not applied, so a down run can't stop at it"),
            ),
            Some(_) => Ok(()),
        }
    }

    /// Return the next available up or down migration, excluding any tags
    /// skipped earlier in this run (`ForceMode::SkipFailures`) or already re-run
    /// this run (repeatable migrations).
    ///
    /// For an `Up` run this first enforces the strictness checks (unknown applied
    /// tags, out-of-order application, checksum drift) unless they have been
    /// opted out of. Pending versioned migrations are selected first, in
    /// definition order; only once none remain are the stale repeatable
    /// migrations selected, also in definition order. `rerun_repeatable` treats
    /// every repeatable migration as stale.
    ///
    /// A `target` (checked by `check_target`) stops an `Up` run after it and
    /// before the repeatable migrations, and a `Down` run when it is the most
    /// recently applied migration. `only` passes over every other migration.
    fn next_available<'a>(
        direction: Direction,
        available: &Available<'a>,
        state: &AppliedState<'_>,
        exclusions: RunExclusions<'_>,
        checks: StrictChecks,
        selection: Selection<'_>,
    ) -> Result<Option<&'a dyn Migratable>> {
        let target = selection.target;
        Ok(match direction {
            Direction::Up => {
                Self::check_applied_consistency(available, state, exclusions.skipped, checks)?;
                let end = target
                    .and_then(|t| available.position(t))
                    .map_or(available.len(), |i| i + 1);
                let pending = (0..end).find(|&i| {
                    let tag = &available.tags[i];
                    !available.repeatable[i]
                        && !state.contains(tag)
                        && !exclusions.skipped.contains(tag)
                        && selection.allows(tag)
                });
                if let Some(i) = pending {
                    return Ok(Some(available.get(i)));
                }
                if target.is_some() {
                    return Ok(None);
                }
                // Every pending versioned migration has been applied, so the
                // repeatable migrations whose SQL changed (or that have never
                // run) go next. `rerun_repeatable` takes them all.
                (0..available.len())
                    .find(|&i| {
                        let tag = &available.tags[i];
                        available.repeatable[i]
                            && !exclusions.skipped.contains(tag)
                            && !exclusions.ran_repeatable.contains(tag)
                            && selection.allows(tag)
                            && (selection.rerun_repeatable || state.is_stale(available, i))
                    })
                    .map(|i| available.get(i))
            }
            Direction::Down => {
                // Recorded application order is authoritative, so the most
                // recently applied migration is the last applied tag. Walk
                // backwards, skipping tags that failed earlier this run, and
                // return the corresponding available migration. A target tag
                // absent from the available set is a hard error, matching the
                // previous behavior.
                for tag in state.tags.iter().rev() {
                    if target == Some(tag.as_str()) {
                        break;
                    }
                    if exclusions.skipped.contains(tag) || !selection.allows(tag) {
                        continue;
                    }
                    match available.position(tag) {
                        // Repeatable migrations are forward-only: a `Down` run
                        // neither reverts them nor removes their bookkeeping
                        // row. The available set is authoritative on kind for a
                        // tag it still defines, so a migration converted back to
                        // versioned is reverted normally despite what its row
                        // recorded.
                        Some(i) if available.repeatable[i] => continue,
                        Some(i) => return Ok(Some(available.get(i))),
                        // Absent from the available set, so only the recorded
                        // row says what kind it was: a repeatable one is not
                        // part of the versioned sequence and is skipped rather
                        // than treated as a missing down target.
                        None if state.repeatable.contains(tag) => continue,
                        None => {
                            return Err(Error::MigrationNotFound {
                                tag: tag.clone(),
                                direction: Direction::Down,
                            })
                        }
                    }
                }
                None
            }
        })
    }

    /// Enforce the `Up`-run strictness checks against the applied set. Tags in
    /// `skipped` (failed earlier this run under `ForceMode::SkipFailures`) count
    /// as neither applied nor blocking, so a `skip-failures` run is not
    /// self-defeating.
    fn check_applied_consistency(
        available: &Available<'_>,
        state: &AppliedState<'_>,
        skipped: &HashSet<String>,
        checks: StrictChecks,
    ) -> Result<()> {
        if !checks.allow_unknown_tags {
            for tag in state.tags {
                if skipped.contains(tag) {
                    continue;
                }
                // A repeatable tag is not part of the versioned sequence, so a
                // recorded repeatable row is never an unknown versioned tag
                // even once it is gone from the available set.
                if state.repeatable.contains(tag) {
                    continue;
                }
                if available.position(tag).is_none() {
                    return Err(Error::MigrationNotFound {
                        tag: tag.clone(),
                        direction: Direction::Up,
                    });
                }
            }
        }
        if !checks.allow_out_of_order {
            // Walk definition order tracking the first un-applied (and un-skipped)
            // migration. An applied migration appearing after it was applied out
            // of order.
            let mut first_unapplied: Option<&str> = None;
            for (tag, &repeatable) in available.tags.iter().zip(&available.repeatable) {
                if skipped.contains(tag) {
                    continue;
                }
                // Repeatable migrations run after the versioned sequence and
                // re-run repeatedly, so they take no part in its ordering.
                if repeatable {
                    continue;
                }
                if state.contains(tag) {
                    if let Some(earlier) = first_unapplied {
                        return Err(Error::MigrationOrdering {
                            tag: tag.clone(),
                            pending: earlier.to_owned(),
                        });
                    }
                } else if first_unapplied.is_none() {
                    first_unapplied = Some(tag);
                }
            }
        }
        if !checks.allow_checksum_mismatch {
            // Compare each already-applied migration's current checksum against
            // the checksum recorded when it was applied. The checksum map is
            // keyed by applied tag, so a lookup hit means the migration is both
            // applied and available. The comparison only fires when both the
            // recorded and current checksums are present -- a null on either
            // side (programmatic migration, or a legacy/backfilled row) is not a
            // mismatch.
            for (i, tag) in available.tags.iter().enumerate() {
                if skipped.contains(tag) {
                    continue;
                }
                // For a repeatable migration a changed checksum is the signal to
                // re-run, not drift. This walks the available migrations, which
                // are authoritative on kind: a migration converted back to
                // versioned is drift-checked again even though its recorded row
                // still says repeatable.
                if available.repeatable[i] {
                    continue;
                }
                if let Some(Some(recorded)) = state.checksums.get(tag) {
                    if let Some(current) = &available.checksums[i] {
                        if recorded != current {
                            return Err(Error::ChecksumMismatch {
                                tag: tag.clone(),
                                recorded: recorded.clone(),
                                current: current.clone(),
                            });
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Try applying the next available migration in the specified `Direction`.
    /// With `plan`, only record it in the in-memory applied state.
    fn apply_next(
        &self,
        config: &mut Config,
        available: &Available<'_>,
        skipped: &mut HashSet<String>,
        ran_repeatable: &HashSet<String>,
        lock_generation: Option<u64>,
        plan: bool,
    ) -> Result<Step> {
        let state = AppliedState::new(
            &config.applied,
            &config.recorded_checksums,
            &config.recorded_repeatable,
        );
        let next = match Self::next_available(
            self.direction,
            available,
            &state,
            RunExclusions {
                skipped,
                ran_repeatable,
            },
            StrictChecks {
                allow_unknown_tags: self.allow_unknown_tags,
                allow_out_of_order: self.allow_out_of_order || self.only.is_some(),
                allow_checksum_mismatch: self.allow_checksum_mismatch,
            },
            Selection {
                rerun_repeatable: self.rerun_repeatable,
                target: self.target.as_deref(),
                only: self.only.as_ref(),
            },
        )? {
            Some(next) => next,
            None => return Ok(Step::Complete),
        };

        let tag = next.tag().to_owned();
        if !self.fake {
            match self.direction {
                Direction::Up if !self.allow_empty_up && !next.defines_up() => {
                    return Err(Error::EmptyUp { tag });
                }
                Direction::Down if !self.allow_empty_down && !next.defines_down() => {
                    return Err(Error::EmptyDown { tag });
                }
                _ => {}
            }
        }
        let index = available
            .position(&tag)
            .expect("the selected migration is available");
        let repeatable = available.repeatable[index];
        let checksum = available.checksums[index].clone();
        if plan {
            match self.direction {
                Direction::Up => config.note_applied(&tag, checksum.as_deref(), repeatable),
                Direction::Down => config.note_reverted(&tag),
            }
            return Ok(Step::Ran(ReportEntry {
                tag,
                outcome: MigrationOutcome::Planned,
                repeatable,
                duration: Duration::ZERO,
                error: None,
            }));
        }
        // A repeatable migration that already has a bookkeeping row is being
        // re-run rather than applied for the first time.
        let rerun = repeatable && config.recorded_checksums.contains_key(&tag);
        let verb = if rerun { "Re-applying" } else { "Applying" };
        let description = next.description(self.direction);
        let announce = || {
            info!("{}[{}]: {}", verb, self.direction, tag);
            self.emit(&Progress::Started {
                tag: &tag,
                direction: self.direction,
                description: &description,
                rerun,
            });
        };
        // Restored after the migration, which can change it, so that its record
        // and the migrations after it are not affected.
        let scope = if self.fake {
            None
        } else {
            config.session_scope()?
        };
        let Some(transaction) = self.begin_step(config, next)? else {
            return Ok(Step::Stale);
        };

        let started = Instant::now();
        let entry = |tag: String, outcome, error| {
            let entry = ReportEntry {
                tag,
                outcome,
                repeatable,
                duration: started.elapsed(),
                error,
            };
            self.finished(&entry);
            Step::Ran(entry)
        };
        let record = Record {
            tag: &tag,
            checksum: checksum.as_deref(),
            repeatable,
        };
        if self.fake {
            announce();
            self.record_tag(config, &record)?;
            return Ok(entry(tag, MigrationOutcome::Faked, None));
        }

        // A panic resumes once the transaction is rolled back, so it can't leave
        // it open on the connection this `Config` shares with its clones.
        let applied = panic::catch_unwind(AssertUnwindSafe(|| {
            announce();
            self.apply_and_record(config, next, &record, transaction, scope.as_ref())
        }));
        let applied = match applied {
            Ok(applied) => applied,
            Err(payload) => {
                config.recover_session(scope.as_ref());
                panic::resume_unwind(payload)
            }
        };

        match applied {
            Ok(()) => {
                self.note_record(config, &record);
                Ok(entry(tag, MigrationOutcome::Applied, None))
            }
            Err(source) => {
                // Also ends a transaction a migration opened itself. This keeps
                // the session, and the advisory lock it holds.
                config.recover_session(scope.as_ref());
                let msg = message(source.as_ref());
                match self.force {
                    ForceMode::Off => Err(Error::MigrationFailed {
                        tag,
                        direction: self.direction,
                        source,
                    }),
                    ForceMode::AcceptFailures => {
                        // The failure may have killed the connection; recording
                        // the tag would silently reconnect without the advisory
                        // lock, so verify the locked session is still alive first.
                        self.check_lock_still_held(config, lock_generation)?;
                        // The transaction (if any) was rolled back, so this
                        // bookkeeping row stands alone.
                        self.record_tag(config, &record)?;
                        Ok(entry(tag, MigrationOutcome::FailedRecorded, Some(msg)))
                    }
                    ForceMode::SkipFailures => {
                        skipped.insert(tag.clone());
                        Ok(entry(tag, MigrationOutcome::FailedSkipped, Some(msg)))
                    }
                }
            }
        }
    }

    /// Open the transaction that wraps the migration's SQL and its bookkeeping
    /// row, so they commit or roll back together, unless the migration opts out
    /// for this direction (see `Migratable::use_transaction`) or is only being
    /// recorded.
    ///
    /// Returns the transaction's id, or `None` if `next` was selected from an
    /// applied state that is out of date. That happens on sqlite, where no lock
    /// covers the run: another migrator can apply or revert migrations until the
    /// transaction takes the write lock. A migration without a transaction is
    /// checked too, but nothing holds off another migrator after the check.
    fn begin_step(
        &self,
        config: &Config,
        next: &dyn Migratable,
    ) -> Result<Option<Option<Option<i64>>>> {
        let transaction = if !self.fake && next.use_transaction(self.direction) {
            let id = config.wait_while_locked(self.lock_timeout, || config.begin_transaction())?;
            Some(id)
        } else {
            None
        };
        if config.database_type() != DbKind::Sqlite {
            return Ok(Some(transaction));
        }
        let changed =
            config.wait_while_locked(self.lock_timeout, || config.applied_state_changed());
        if !matches!(changed, Ok(false)) && transaction.is_some() {
            config.rollback_transaction();
        }
        Ok((!changed?).then_some(transaction))
    }

    /// Apply the migration in the current direction and write its bookkeeping
    /// row, then commit the `transaction` the caller opened for both, if any (the
    /// id from [`Config::begin_transaction`]). `scope` is what
    /// [`Config::session_scope`] was before. On an error the caller rolls back.
    fn apply_and_record(
        &self,
        config: &Config,
        next: &dyn Migratable,
        record: &Record<'_>,
        transaction: Option<Option<i64>>,
        scope: Option<&SessionScope>,
    ) -> std::result::Result<(), BoxError> {
        let conn = ConnConfig::new(config, record.tag, self.direction);
        match self.direction {
            Direction::Up => next.apply_up(conn),
            Direction::Down => next.apply_down(conn),
        }?;
        if let Some(id) = transaction {
            if config.transaction_id()? != id {
                return Err(err!(
                    Migration,
                    "the migration ended the transaction it runs in, so its changes may \
                     already be committed. Remove its `commit` or `rollback`, or run it \
                     outside a transaction with a `-- migrant:no-transaction` comment line"
                )
                .into());
            }
        } else if config.left_transaction_open()? {
            // The record would be a part of it, and both would be lost.
            return Err(err!(
                Migration,
                "the migration left a transaction open, which is rolled back. End it with `commit`"
            )
            .into());
        }
        config.restore_session_scope(scope)?;
        self.write_record(config, record)?;
        if transaction.is_some() {
            config.commit_transaction()?;
        }
        Ok(())
    }

    /// Record the migration outside its own transaction, in the table and in
    /// `config`'s applied state.
    ///
    /// On sqlite another migrator can have recorded it since it was selected, so
    /// the write lock is taken to look for that record, which is kept.
    fn record_tag(&self, config: &mut Config, record: &Record<'_>) -> Result<()> {
        config.wait_while_locked(self.lock_timeout, || {
            if config.database_type() != DbKind::Sqlite {
                return self.write_record(config, record);
            }
            config.begin_transaction()?;
            let written = self
                .write_missing_record(config, record)
                .and_then(|()| config.commit_transaction());
            if written.is_err() {
                config.rollback_transaction();
            }
            written
        })?;
        self.note_record(config, record);
        Ok(())
    }

    /// [`write_record`](Self::write_record), unless another migrator applied the
    /// migration and recorded it
    fn write_missing_record(&self, config: &Config, record: &Record<'_>) -> Result<()> {
        let is_new = !config.recorded_checksums.contains_key(record.tag);
        if self.direction == Direction::Up && is_new {
            let records = config.load_applied_records()?;
            if records.iter().any(|r| r.tag == record.tag) {
                return Ok(());
            }
        }
        self.write_record(config, record)
    }

    /// Record the migration as applied (`Up`) or un-applied (`Down`) in the
    /// `__migrant_migrations` table. An `Up` record carries the migration's
    /// checksum (`None` for programmatic migrations, stored as NULL) and whether
    /// it is repeatable.
    ///
    /// A repeatable migration that already has a row is updated in place rather
    /// than inserted again, so it keeps one row (and its recorded application
    /// order) across re-runs.
    fn write_record(&self, config: &Config, record: &Record<'_>) -> Result<()> {
        let Record {
            tag,
            checksum,
            repeatable,
        } = *record;
        match self.direction {
            Direction::Up if repeatable && config.recorded_checksums.contains_key(tag) => {
                config.update_migration_tag(tag, checksum)
            }
            Direction::Up => config.insert_migration_tag(tag, checksum, repeatable),
            Direction::Down => config.delete_migration_tag(tag),
        }
    }

    /// Reflect a written (and committed) record in `config`'s applied state, so
    /// later steps of the run see it without re-reading the table
    fn note_record(&self, config: &mut Config, record: &Record<'_>) {
        match self.direction {
            Direction::Up => config.note_applied(record.tag, record.checksum, record.repeatable),
            Direction::Down => config.note_reverted(record.tag),
        }
    }

    /// Reflect every record that `report`'s run changed in `config`'s applied
    /// state
    fn note_run(config: &mut Config, available: &Available<'_>, report: &Report) {
        for entry in report.entries.iter().filter(|e| e.outcome.is_recorded()) {
            match report.direction {
                Direction::Up => {
                    let checksum = available
                        .position(&entry.tag)
                        .and_then(|i| available.checksums[i].as_deref());
                    config.note_applied(&entry.tag, checksum, entry.repeatable);
                }
                Direction::Down => config.note_reverted(&entry.tag),
            }
        }
    }

    fn emit(&self, progress: &Progress<'_>) {
        if let Some(Observer(f)) = &self.observer {
            f(progress);
        }
    }

    /// Log a finished migration and pass it to the observer
    fn finished(&self, entry: &ReportEntry) {
        match (entry.outcome, entry.error.as_deref()) {
            (outcome, Some(error)) if outcome.is_failure() => warn!(
                "{} [{}] failed and continued as {:?} after {:?}: {}",
                entry.tag, self.direction, outcome, entry.duration, error
            ),
            (outcome, _) => info!(
                "{} [{}] {:?} in {:?}",
                entry.tag, self.direction, outcome, entry.duration
            ),
        }
        self.emit(&Progress::Finished(entry));
    }
}

/// RAII guard that releases the migration advisory lock when dropped, so the
/// lock is freed on every exit path from a synchronized run (success, an early
/// `?` error, or a panic). Holds a `Config` clone, which shares the same live
/// connection the lock was taken on.
struct MigrationLock {
    config: Config,
}

impl MigrationLock {
    fn new(config: &Config) -> Self {
        Self {
            config: config.clone(),
        }
    }
}

impl Drop for MigrationLock {
    fn drop(&mut self) {
        self.config.release_migration_lock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::EmbeddedMigration;

    fn available(tags: &[&str]) -> Vec<Box<dyn Migratable>> {
        tags.iter()
            .map(|t| EmbeddedMigration::with_tag(t).boxed())
            .collect()
    }

    fn tags(strs: &[&str]) -> Vec<String> {
        strs.iter().map(|s| (*s).to_owned()).collect()
    }

    fn no_skips() -> HashSet<String> {
        HashSet::new()
    }

    fn skips(strs: &[&str]) -> HashSet<String> {
        strs.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Empty recorded-checksum map: tag-only embedded migrations record no
    /// checksum, so the drift check is a no-op for these selection tests.
    fn no_checksums() -> HashMap<String, Option<String>> {
        HashMap::new()
    }

    /// No applied row is marked repeatable.
    fn no_repeatable() -> HashSet<String> {
        HashSet::new()
    }

    /// All consistency checks enabled (no opt-outs) -- the migrator default.
    fn all_checks() -> StrictChecks {
        StrictChecks {
            allow_unknown_tags: false,
            allow_out_of_order: false,
            allow_checksum_mismatch: false,
        }
    }

    /// Nothing excluded: no run-skipped tags and no repeatable migration run yet.
    fn no_exclusions<'a>(
        skipped: &'a HashSet<String>,
        ran_repeatable: &'a HashSet<String>,
    ) -> RunExclusions<'a> {
        RunExclusions {
            skipped,
            ran_repeatable,
        }
    }

    /// Strict selection with all opt-outs off -- the default the migrator uses.
    fn next_strict<'a>(
        direction: Direction,
        available: &'a [Box<dyn Migratable>],
        applied: &[String],
        skipped: &HashSet<String>,
    ) -> Result<Option<&'a dyn Migratable>> {
        let checksums = no_checksums();
        let repeatable = no_repeatable();
        let ran = no_skips();
        Migrator::next_available(
            direction,
            &Available::new(available),
            &AppliedState::new(applied, &checksums, &repeatable),
            no_exclusions(skipped, &ran),
            all_checks(),
            Selection::default(),
        )
    }

    /// Selection with a specific set of check opt-outs, nothing else excluded.
    fn next_with_checks<'a>(
        direction: Direction,
        available: &'a [Box<dyn Migratable>],
        applied: &[String],
        checks: StrictChecks,
    ) -> Result<Option<&'a dyn Migratable>> {
        let checksums = no_checksums();
        let repeatable = no_repeatable();
        let skipped = no_skips();
        let ran = no_skips();
        Migrator::next_available(
            direction,
            &Available::new(available),
            &AppliedState::new(applied, &checksums, &repeatable),
            no_exclusions(&skipped, &ran),
            checks,
            Selection::default(),
        )
    }

    /// Selection against a full recorded state, for the repeatable cases where
    /// the recorded checksums decide what runs next.
    fn next_with_state<'a>(
        direction: Direction,
        available: &'a [Box<dyn Migratable>],
        applied: &[String],
        checksums: &HashMap<String, Option<String>>,
        ran_repeatable: &HashSet<String>,
    ) -> Result<Option<&'a dyn Migratable>> {
        next_with_state_rerunning(
            direction,
            available,
            applied,
            checksums,
            ran_repeatable,
            false,
        )
    }

    /// As `next_with_state`, with control over the `rerun_repeatable` override.
    fn next_with_state_rerunning<'a>(
        direction: Direction,
        available: &'a [Box<dyn Migratable>],
        applied: &[String],
        checksums: &HashMap<String, Option<String>>,
        ran_repeatable: &HashSet<String>,
        rerun_repeatable: bool,
    ) -> Result<Option<&'a dyn Migratable>> {
        let repeatable = no_repeatable();
        let skipped = no_skips();
        Migrator::next_available(
            direction,
            &Available::new(available),
            &AppliedState::new(applied, checksums, &repeatable),
            no_exclusions(&skipped, ran_repeatable),
            all_checks(),
            Selection {
                rerun_repeatable,
                ..Selection::default()
            },
        )
    }

    #[test]
    fn owned_setters_chain_and_apply_each_value() {
        // The setters take owned `self` and return owned `Self`, so a full
        // configuration chains from `with_config` through to a value without an
        // intermediate `mut` binding, and every setter must carry its value.
        let settings = crate::config::Settings::configure_sqlite()
            .memory()
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        let migrator = Migrator::with_config(&config)
            .direction(Direction::Down)
            .force(ForceMode::AcceptFailures)
            .fake(true)
            .all()
            .synchronized(false)
            .allow_unknown_tags(true)
            .allow_out_of_order(true);
        assert_eq!(migrator.direction, Direction::Down);
        assert_eq!(migrator.force, ForceMode::AcceptFailures);
        assert!(migrator.fake);
        assert_eq!(migrator.steps, Steps::All);
        assert!(!migrator.synchronized);
        assert!(migrator.allow_unknown_tags);
        assert!(migrator.allow_out_of_order);
    }

    #[test]
    fn force_mode_parses_and_rejects_unknown_modes_as_config_errors() {
        for (name, mode) in [
            ("off", ForceMode::Off),
            ("accept-failures", ForceMode::AcceptFailures),
            ("skip-failures", ForceMode::SkipFailures),
        ] {
            assert_eq!(name.parse::<ForceMode>().unwrap(), mode);
            assert_eq!(mode.to_string(), name);
        }
        assert_eq!(
            "Skip-Failures".parse::<ForceMode>().unwrap(),
            ForceMode::SkipFailures
        );
        let err = "sometimes".parse::<ForceMode>().unwrap_err();
        assert!(err.is_config(), "expected Error::Config, got: {err:?}");
    }

    #[test]
    fn strictness_defaults_are_false() {
        let settings = crate::config::Settings::configure_sqlite()
            .memory()
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        let migrator = Migrator::with_config(&config);
        assert!(!migrator.allow_unknown_tags);
        assert!(!migrator.allow_out_of_order);
    }

    #[test]
    fn step_limit_defaults_to_all_up_and_one_down() {
        let settings = crate::config::Settings::configure_sqlite()
            .memory()
            .build()
            .unwrap();
        let config = Config::with_settings(settings);
        let up = Migrator::with_config(&config);
        assert_eq!(None, up.step_limit());
        let down = Migrator::with_config(&config).direction(Direction::Down);
        assert_eq!(Some(1), down.step_limit());
        assert_eq!(None, down.clone().all().step_limit());
        assert_eq!(Some(1), up.clone().step(1).step_limit());
        assert_eq!(Some(3), up.clone().all().step(3).step_limit());
        assert_eq!(None, up.step(3).all().step_limit());
    }

    #[test]
    fn up_picks_first_unapplied_in_definition_order() {
        let avail = available(&["a", "b", "c"]);
        let applied = tags(&["a"]);
        let next = next_strict(Direction::Up, &avail, &applied, &no_skips())
            .unwrap()
            .expect("expected an un-applied migration");
        assert_eq!(next.tag(), "b");
    }

    #[test]
    fn up_returns_none_when_all_applied() {
        let avail = available(&["a", "b"]);
        let applied = tags(&["a", "b"]);
        let next = next_strict(Direction::Up, &avail, &applied, &no_skips()).unwrap();
        assert!(next.is_none());
    }

    #[test]
    fn up_skips_run_skipped_tags() {
        let avail = available(&["a", "b", "c"]);
        let applied = tags(&["a"]);
        // `b` failed under skip-failures earlier in the run: `c` is next.
        let next = next_strict(Direction::Up, &avail, &applied, &skips(&["b"]))
            .unwrap()
            .expect("expected an un-applied migration");
        assert_eq!(next.tag(), "c");
    }

    #[test]
    fn up_with_all_remaining_skipped_returns_none() {
        let avail = available(&["a", "b"]);
        let applied = tags(&["a"]);
        let next = next_strict(Direction::Up, &avail, &applied, &skips(&["b"])).unwrap();
        assert!(next.is_none());
    }

    #[test]
    fn down_picks_last_applied_in_recorded_order() {
        let avail = available(&["a", "b", "c", "d"]);
        // Recorded application order is authoritative: `b` is the most recently
        // applied migration (last in the recorded list) even though it comes
        // before `c` in definition order. Down must target `applied.last()` = `b`,
        // not the definition-order-last applied tag `c`.
        let applied = tags(&["a", "c", "b"]);
        let next = next_strict(Direction::Down, &avail, &applied, &no_skips())
            .unwrap()
            .expect("expected a down migration");
        assert_eq!(next.tag(), "b");
    }

    #[test]
    fn down_skips_run_skipped_tags() {
        let avail = available(&["a", "b", "c"]);
        let applied = tags(&["a", "b", "c"]);
        // `c`'s down failed under skip-failures: `b` is next.
        let next = next_strict(Direction::Down, &avail, &applied, &skips(&["c"]))
            .unwrap()
            .expect("expected a down migration");
        assert_eq!(next.tag(), "b");
    }

    #[test]
    fn down_with_all_applied_skipped_returns_none() {
        let avail = available(&["a", "b"]);
        let applied = tags(&["a", "b"]);
        let next = next_strict(Direction::Down, &avail, &applied, &skips(&["a", "b"])).unwrap();
        assert!(next.is_none());
    }

    #[test]
    fn down_with_empty_applied_returns_none() {
        let avail = available(&["a", "b"]);
        let applied: Vec<String> = Vec::new();
        let next = next_strict(Direction::Down, &avail, &applied, &no_skips()).unwrap();
        assert!(next.is_none());
    }

    #[test]
    fn down_with_applied_tags_absent_from_available_errors() {
        let avail = available(&["a", "b"]);
        let applied = tags(&["x", "y"]);
        match next_strict(Direction::Down, &avail, &applied, &no_skips()) {
            Err(Error::MigrationNotFound { .. }) => {}
            Err(other) => panic!("expected MigrationNotFound, got: {:?}", other),
            Ok(_) => panic!("expected MigrationNotFound error, got Ok"),
        }
    }

    #[test]
    fn up_unknown_applied_tag_errors_by_default() {
        let avail = available(&["a", "b"]);
        // `x` is applied but not among the available migrations.
        let applied = tags(&["a", "x"]);
        match next_strict(Direction::Up, &avail, &applied, &no_skips()).map(|o| o.map(|m| m.tag()))
        {
            Err(Error::MigrationNotFound { .. }) => {}
            other => panic!("expected MigrationNotFound, got: {:?}", other),
        }
    }

    #[test]
    fn up_unknown_applied_tag_allowed_when_opted_out() {
        let avail = available(&["a", "b"]);
        let applied = tags(&["a", "x"]);
        // With `allow_unknown_tags`, the unknown `x` is ignored and the next
        // available migration `b` is selected.
        let next = next_with_checks(
            Direction::Up,
            &avail,
            &applied,
            StrictChecks {
                allow_unknown_tags: true,
                ..all_checks()
            },
        )
        .unwrap()
        .expect("expected an un-applied migration");
        assert_eq!(next.tag(), "b");
    }

    #[test]
    fn up_out_of_order_applied_tag_errors_by_default() {
        let avail = available(&["a", "b", "c"]);
        // `c` is applied while the earlier `b` is not: out of order.
        let applied = tags(&["a", "c"]);
        match next_strict(Direction::Up, &avail, &applied, &no_skips()).map(|o| o.map(|m| m.tag()))
        {
            Err(Error::MigrationOrdering { tag, pending, .. }) => {
                assert_eq!(tag, "c", "the out-of-order tag");
                assert_eq!(pending, "b", "the earlier unapplied tag");
            }
            other => panic!("expected MigrationOrdering, got: {:?}", other),
        }
    }

    #[test]
    fn up_out_of_order_allowed_when_opted_out() {
        let avail = available(&["a", "b", "c"]);
        let applied = tags(&["a", "c"]);
        // With `allow_out_of_order`, the intervening `b` is selected next.
        let next = next_with_checks(
            Direction::Up,
            &avail,
            &applied,
            StrictChecks {
                allow_out_of_order: true,
                ..all_checks()
            },
        )
        .unwrap()
        .expect("expected an un-applied migration");
        assert_eq!(next.tag(), "b");
    }

    #[test]
    fn up_skipped_tags_do_not_trigger_ordering_or_unknown_errors() {
        // A `skip-failures` run must not be self-defeating: a tag in the skipped
        // set counts as neither applied (so no ordering violation) nor blocking.
        let avail = available(&["a", "b", "c"]);
        let applied = tags(&["a"]);
        // `b` failed and was skipped this run; selecting past it to `c` must not
        // raise an out-of-order error even though `b` (unapplied) precedes `c`.
        let next = next_strict(Direction::Up, &avail, &applied, &skips(&["b"]))
            .unwrap()
            .expect("expected an un-applied migration");
        assert_eq!(next.tag(), "c");
    }

    #[test]
    fn up_unknown_takes_precedence_over_out_of_order() {
        // The applied set contains *both* an unknown tag (`x`, not among the
        // available migrations) and an out-of-order condition (`c` applied while
        // the earlier `a`/`b` are not). With both checks enabled (the default),
        // the unknown-tag check runs first, so `MigrationNotFound` -- not
        // `MigrationOrdering` -- is the error that surfaces.
        let avail = available(&["a", "b", "c"]);
        let applied = tags(&["x", "c"]);
        match next_strict(Direction::Up, &avail, &applied, &no_skips()) {
            Err(Error::MigrationNotFound { .. }) => {}
            other => panic!(
                "unknown-tag check must take precedence over ordering, got: {:?}",
                other.map(|o| o.map(|m| m.tag()))
            ),
        }
    }

    #[test]
    fn up_allow_unknown_still_enforces_ordering_independently() {
        // Opting out of the unknown-tag check must not also disable the ordering
        // check: with the same set, once `x` is tolerated the still-active
        // ordering check catches `c` applied ahead of the earlier migrations.
        let avail = available(&["a", "b", "c"]);
        let applied = tags(&["x", "c"]);
        match next_with_checks(
            Direction::Up,
            &avail,
            &applied,
            StrictChecks {
                allow_unknown_tags: true,
                ..all_checks()
            },
        ) {
            Err(Error::MigrationOrdering { .. }) => {}
            other => panic!(
                "ordering check must remain active when only unknown tags are allowed, got: {:?}",
                other.map(|o| o.map(|m| m.tag()))
            ),
        }
    }

    #[test]
    fn up_allow_out_of_order_still_enforces_unknown_independently() {
        // The mirror case: opting out of the ordering check must not disable the
        // unknown-tag check. `x` is unknown and must still raise
        // `MigrationNotFound` even with `allow_out_of_order`.
        let avail = available(&["a", "b"]);
        let applied = tags(&["a", "x"]);
        match next_with_checks(
            Direction::Up,
            &avail,
            &applied,
            StrictChecks {
                allow_out_of_order: true,
                ..all_checks()
            },
        ) {
            Err(Error::MigrationNotFound { .. }) => {}
            other => panic!(
                "unknown-tag check must remain active when only ordering is allowed, got: {:?}",
                other.map(|o| o.map(|m| m.tag()))
            ),
        }
    }

    #[test]
    fn up_skipped_unknown_tag_does_not_raise_not_found() {
        // A tag in the `skipped` set is excluded from the unknown-tag check too
        // (not only the ordering check): a skipped tag that happens not to be
        // among the available migrations must not raise `MigrationNotFound`.
        let avail = available(&["a", "b"]);
        let applied = tags(&["a", "ghost"]);
        let next = next_strict(Direction::Up, &avail, &applied, &skips(&["ghost"]))
            .unwrap()
            .expect("expected an un-applied migration");
        assert_eq!(next.tag(), "b");
    }

    #[test]
    fn down_does_not_run_the_up_consistency_checks() {
        // The strictness checks are `Up`-only. A `Down` run against an
        // out-of-order applied set must not raise `MigrationOrdering`; it simply
        // targets the most-recently-applied migration by recorded order.
        let avail = available(&["a", "b", "c"]);
        // `c` was applied while `b` was not: an out-of-order set for an Up run.
        let applied = tags(&["a", "c"]);
        let next = next_strict(Direction::Down, &avail, &applied, &no_skips())
            .unwrap()
            .expect("expected a down migration");
        assert_eq!(next.tag(), "c");
    }

    #[test]
    fn down_last_applied_skipped_earlier_unknown_errors() {
        // Down walks recorded order backwards skipping the run-skipped tags. When
        // the most-recently-applied tag is skipped and the next-back tag is not
        // among the available migrations, that unknown tag is the selection
        // target and Down errors with `MigrationNotFound` (Down does not consult
        // the Up-only unknown-tag opt-out).
        let avail = available(&["a", "b"]);
        // Recorded order: `x` (unknown) then `b`; `b` was skipped this run.
        let applied = tags(&["x", "b"]);
        match next_strict(Direction::Down, &avail, &applied, &skips(&["b"])) {
            Err(Error::MigrationNotFound { .. }) => {}
            other => panic!(
                "expected MigrationNotFound for the unknown down target, got: {:?}",
                other.map(|o| o.map(|m| m.tag()))
            ),
        }
    }

    /// Available migrations carrying up-SQL, so each reports a real `checksum()`.
    fn available_with_up(pairs: &[(&str, &str)]) -> Vec<Box<dyn Migratable>> {
        pairs
            .iter()
            .map(|(tag, up)| EmbeddedMigration::with_tag(tag).up(up.to_string()).boxed())
            .collect()
    }

    fn recorded(pairs: &[(&str, Option<&str>)]) -> HashMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(tag, sum)| ((*tag).to_owned(), sum.map(|s| s.to_owned())))
            .collect()
    }

    /// Run the Up consistency checks with only the drift check able to fire.
    fn check_drift(
        available: &[Box<dyn Migratable>],
        applied: &[String],
        recorded: &HashMap<String, Option<String>>,
        allow_checksum_mismatch: bool,
    ) -> Result<()> {
        let repeatable = no_repeatable();
        Migrator::check_applied_consistency(
            &Available::new(available),
            &AppliedState::new(applied, recorded, &repeatable),
            &no_skips(),
            StrictChecks {
                allow_checksum_mismatch,
                ..all_checks()
            },
        )
    }

    #[test]
    fn up_checksum_mismatch_aborts_by_default() {
        let avail = available_with_up(&[("a", "select 1;")]);
        let applied = tags(&["a"]);
        // `a` was recorded with a different checksum than its current up-SQL.
        let recorded = recorded(&[("a", Some("stale-checksum"))]);
        match check_drift(&avail, &applied, &recorded, false) {
            Err(Error::ChecksumMismatch {
                tag,
                recorded,
                current,
                ..
            }) => {
                assert_eq!(tag, "a");
                assert_eq!(recorded, "stale-checksum");
                assert_eq!(current, crate::migration::sql_checksum(b"select 1;"));
            }
            other => panic!("expected ChecksumMismatch, got: {other:?}"),
        }
    }

    #[test]
    fn up_checksum_match_passes() {
        let avail = available_with_up(&[("a", "select 1;")]);
        let applied = tags(&["a"]);
        // Record the migration's actual current checksum: no drift.
        let current = avail[0].checksum().expect("embedded up-SQL has a checksum");
        let recorded = recorded(&[("a", Some(&current))]);
        check_drift(&avail, &applied, &recorded, false).expect("matching checksum must pass");
    }

    #[test]
    fn up_null_recorded_checksum_skips_drift_check() {
        // A recorded NULL checksum (programmatic migration, or a legacy row) is
        // not comparable, so it is skipped rather than treated as a mismatch.
        let avail = available_with_up(&[("a", "select 1;")]);
        let applied = tags(&["a"]);
        let recorded = recorded(&[("a", None)]);
        check_drift(&avail, &applied, &recorded, false).expect("null recorded checksum skips");
    }

    #[test]
    fn up_null_current_checksum_skips_drift_check() {
        // A tag-only migration reports no current checksum, so there is nothing
        // to compare against a recorded value: skipped, not a mismatch.
        let avail = available(&["a"]);
        let applied = tags(&["a"]);
        let recorded = recorded(&[("a", Some("anything"))]);
        check_drift(&avail, &applied, &recorded, false).expect("null current checksum skips");
    }

    #[test]
    fn up_checksum_mismatch_allowed_when_opted_out() {
        let avail = available_with_up(&[("a", "select 1;")]);
        let applied = tags(&["a"]);
        let recorded = recorded(&[("a", Some("stale-checksum"))]);
        check_drift(&avail, &applied, &recorded, true)
            .expect("allow_checksum_mismatch applies despite drift");
    }

    #[test]
    fn up_checksum_drift_of_unapplied_migration_is_ignored() {
        // Drift only concerns already-applied migrations. A recorded checksum for
        // a tag that is not applied (absent from the applied set, so not in the
        // recorded map) never fires the check.
        let avail = available_with_up(&[("a", "select 1;"), ("b", "select 2;")]);
        let applied = tags(&["a"]);
        let current = avail[0].checksum().unwrap();
        let recorded = recorded(&[("a", Some(&current))]);
        // `b` is pending; its checksum is irrelevant to drift.
        check_drift(&avail, &applied, &recorded, false).expect("pending migration is not checked");
    }

    /// A mixed available set: versioned migrations plus repeatable ones,
    /// identified by the trailing `repeatable` flag of each entry.
    fn available_mixed(entries: &[(&str, &str, bool)]) -> Vec<Box<dyn Migratable>> {
        entries
            .iter()
            .map(|(tag, up, repeatable)| {
                let m = EmbeddedMigration::with_tag(tag).up(up.to_string());
                if *repeatable { m.repeatable() } else { m }.boxed()
            })
            .collect()
    }

    /// The current checksum of the available migration with the given tag.
    fn current_sum(available: &[Box<dyn Migratable>], tag: &str) -> String {
        available
            .iter()
            .find(|m| m.tag() == tag)
            .expect("tag is available")
            .checksum()
            .expect("embedded up-SQL has a checksum")
    }

    // REPEAT-5
    #[test]
    fn up_runs_pending_versioned_migrations_before_repeatable_ones() {
        // `seed` is repeatable and stale (never run), but the pending versioned
        // `b` must still be selected first: repeatables run after the versioned
        // sequence even when they come earlier in definition order.
        let avail = available_mixed(&[
            ("seed", "insert into roles values ('admin');", true),
            ("a", "select 1;", false),
            ("b", "select 2;", false),
        ]);
        let applied = tags(&["a"]);
        let checksums = recorded(&[("a", Some(&current_sum(&avail, "a")))]);
        let next = next_with_state(Direction::Up, &avail, &applied, &checksums, &no_skips())
            .unwrap()
            .expect("expected a migration");
        assert_eq!(next.tag(), "b");
    }

    // REPEAT-1
    #[test]
    fn up_runs_a_repeatable_migration_that_has_never_run() {
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", true)]);
        let applied = tags(&["a"]);
        // Only `a` has a row; `seed` has never run, so it is stale.
        let checksums = recorded(&[("a", Some(&current_sum(&avail, "a")))]);
        let next = next_with_state(Direction::Up, &avail, &applied, &checksums, &no_skips())
            .unwrap()
            .expect("expected the repeatable migration");
        assert_eq!(next.tag(), "seed");
    }

    // REPEAT-1
    #[test]
    fn up_reruns_a_repeatable_migration_whose_checksum_changed() {
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", true)]);
        let applied = tags(&["a", "seed"]);
        // `seed` ran before with different SQL: its recorded checksum no longer
        // matches, which is the signal to re-run it (not drift).
        let checksums = recorded(&[
            ("a", Some(&current_sum(&avail, "a"))),
            ("seed", Some("checksum-of-the-old-sql")),
        ]);
        let next = next_with_state(Direction::Up, &avail, &applied, &checksums, &no_skips())
            .unwrap()
            .expect("expected the repeatable migration to re-run");
        assert_eq!(next.tag(), "seed");
    }

    // REPEAT-1
    #[test]
    fn up_skips_a_repeatable_migration_whose_checksum_is_unchanged() {
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", true)]);
        let applied = tags(&["a", "seed"]);
        let checksums = recorded(&[
            ("a", Some(&current_sum(&avail, "a"))),
            ("seed", Some(&current_sum(&avail, "seed"))),
        ]);
        let next =
            next_with_state(Direction::Up, &avail, &applied, &checksums, &no_skips()).unwrap();
        assert!(
            next.is_none(),
            "an up-to-date repeatable migration must not re-run"
        );
    }

    // REPEAT-12
    #[test]
    fn rerun_repeatable_runs_an_unchanged_repeatable_migration() {
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", true)]);
        let applied = tags(&["a", "seed"]);
        // Both checksums match, so nothing is stale.
        let checksums = recorded(&[
            ("a", Some(&current_sum(&avail, "a"))),
            ("seed", Some(&current_sum(&avail, "seed"))),
        ]);
        assert!(
            next_with_state(Direction::Up, &avail, &applied, &checksums, &no_skips())
                .unwrap()
                .is_none(),
            "nothing is stale without the override"
        );

        let next = next_with_state_rerunning(
            Direction::Up,
            &avail,
            &applied,
            &checksums,
            &no_skips(),
            true,
        )
        .unwrap()
        .expect("the override re-runs it regardless of checksum");
        assert_eq!(next.tag(), "seed");
    }

    // REPEAT-12
    #[test]
    fn rerun_repeatable_still_runs_each_at_most_once_and_leaves_versioned_alone() {
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", true)]);
        // `a` is not applied, so it is selected first even with the override:
        // the override only makes repeatable migrations eligible, it does not
        // reorder the run or re-apply versioned migrations.
        let next = next_with_state_rerunning(
            Direction::Up,
            &avail,
            &tags(&[]),
            &no_checksums(),
            &no_skips(),
            true,
        )
        .unwrap()
        .expect("expected the pending versioned migration");
        assert_eq!(next.tag(), "a");

        // An applied versioned migration is never re-selected by the override.
        let applied = tags(&["a", "seed"]);
        let checksums = recorded(&[
            ("a", Some(&current_sum(&avail, "a"))),
            ("seed", Some(&current_sum(&avail, "seed"))),
        ]);
        // Once `seed` has run this run, the override does not select it again,
        // so an `all` run still terminates.
        let ran = skips(&["seed"]);
        assert!(
            next_with_state_rerunning(Direction::Up, &avail, &applied, &checksums, &ran, true)
                .unwrap()
                .is_none(),
            "the override must not defeat the once-per-run guard"
        );
    }

    // REPEAT-12
    #[test]
    fn rerun_repeatable_has_no_effect_on_a_down_run() {
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", true)]);
        let applied = tags(&["a", "seed"]);
        let next = next_with_state_rerunning(
            Direction::Down,
            &avail,
            &applied,
            &no_checksums(),
            &no_skips(),
            true,
        )
        .unwrap()
        .expect("expected a down migration");
        assert_eq!(
            next.tag(),
            "a",
            "a Down run never selects a repeatable migration, override or not"
        );
    }

    // REPEAT-1
    #[test]
    fn up_runs_a_repeatable_migration_at_most_once_per_run() {
        // Having re-run `seed` this run, it is excluded for the rest of the run
        // even though the recorded checksum here still looks stale. This is what
        // keeps an `all` run from looping on a single repeatable migration.
        let avail = available_mixed(&[("seed", "select 2;", true)]);
        let applied = tags(&["seed"]);
        let checksums = recorded(&[("seed", Some("stale"))]);
        let ran = skips(&["seed"]);
        let next = next_with_state(Direction::Up, &avail, &applied, &checksums, &ran).unwrap();
        assert!(next.is_none(), "a repeatable migration runs once per run");
    }

    // REPEAT-5
    #[test]
    fn up_runs_stale_repeatable_migrations_in_definition_order() {
        let avail =
            available_mixed(&[("seed-b", "select 2;", true), ("seed-a", "select 1;", true)]);
        // Neither has ever run, so both are stale; definition order decides.
        let next = next_with_state(
            Direction::Up,
            &avail,
            &tags(&[]),
            &no_checksums(),
            &no_skips(),
        )
        .unwrap()
        .expect("expected a repeatable migration");
        assert_eq!(next.tag(), "seed-b");
    }

    // REPEAT-4
    #[test]
    fn down_never_selects_a_repeatable_migration() {
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", true)]);
        // `seed` was applied most recently, but a Down run walks past it to the
        // versioned `a`.
        let applied = tags(&["a", "seed"]);
        let next = next_with_state(
            Direction::Down,
            &avail,
            &applied,
            &no_checksums(),
            &no_skips(),
        )
        .unwrap()
        .expect("expected a down migration");
        assert_eq!(next.tag(), "a");
    }

    // REPEAT-4
    #[test]
    fn down_with_only_repeatable_migrations_applied_returns_none() {
        let avail = available_mixed(&[("seed", "select 2;", true)]);
        let applied = tags(&["seed"]);
        let next = next_with_state(
            Direction::Down,
            &avail,
            &applied,
            &no_checksums(),
            &no_skips(),
        )
        .unwrap();
        assert!(
            next.is_none(),
            "there is nothing to revert when only repeatable rows are recorded"
        );
    }

    /// Run the Up consistency checks against a state that also carries the
    /// applied tags recorded as repeatable.
    fn check_with_recorded_repeatable(
        available: &[Box<dyn Migratable>],
        applied: &[String],
        checksums: &HashMap<String, Option<String>>,
        recorded_repeatable: &HashSet<String>,
    ) -> Result<()> {
        Migrator::check_applied_consistency(
            &Available::new(available),
            &AppliedState::new(applied, checksums, recorded_repeatable),
            &no_skips(),
            all_checks(),
        )
    }

    // REPEAT-2
    #[test]
    fn repeatable_checksum_change_is_not_drift() {
        // The same recorded-vs-current mismatch that aborts a versioned run is
        // the expected re-run signal for a repeatable migration, so the drift
        // check must not fire on it.
        let avail = available_mixed(&[("seed", "select 2;", true)]);
        let applied = tags(&["seed"]);
        let checksums = recorded(&[("seed", Some("checksum-of-the-old-sql"))]);
        check_with_recorded_repeatable(&avail, &applied, &checksums, &no_repeatable())
            .expect("a repeatable migration's changed checksum is not drift");
    }

    // REPEAT-5
    #[test]
    fn repeatable_migrations_do_not_trigger_the_ordering_check() {
        // `seed` is repeatable, applied, and sits before the un-applied `b` in
        // definition order. For a versioned migration that is an out-of-order
        // violation; a repeatable one takes no part in the versioned sequence.
        let avail = available_mixed(&[
            ("a", "select 1;", false),
            ("seed", "select 2;", true),
            ("b", "select 3;", false),
        ]);
        let applied = tags(&["seed"]);
        let checksums = recorded(&[("seed", Some(&current_sum(&avail, "seed")))]);
        check_with_recorded_repeatable(&avail, &applied, &checksums, &no_repeatable())
            .expect("a repeatable migration is not part of the versioned ordering");
    }

    // REPEAT-5
    #[test]
    fn a_removed_repeatable_tag_is_not_an_unknown_tag() {
        // `seed` was recorded as repeatable and has since been dropped from the
        // available set. Its row is recognized by the `is_repeatable` column, so
        // it is not reported as an unknown versioned tag.
        let avail = available_mixed(&[("a", "select 1;", false)]);
        let applied = tags(&["a", "seed"]);
        let checksums = recorded(&[("a", Some(&current_sum(&avail, "a")))]);
        let recorded_repeatable = skips(&["seed"]);
        check_with_recorded_repeatable(&avail, &applied, &checksums, &recorded_repeatable)
            .expect("a recorded repeatable row is never an unknown versioned tag");

        // A removed *versioned* tag is still an error, so the exemption is not
        // blanket.
        match check_with_recorded_repeatable(&avail, &applied, &checksums, &no_repeatable()) {
            Err(Error::MigrationNotFound { .. }) => {}
            other => panic!("expected MigrationNotFound for a removed versioned tag: {other:?}"),
        }
    }

    // REPEAT-6
    #[test]
    fn the_available_set_outranks_a_stale_recorded_kind() {
        // A migration recorded as repeatable that is now declared versioned
        // must be drift-checked again: the available set is authoritative on
        // kind for a tag it still defines, so the recorded flag cannot become a
        // one-way door that disables drift detection forever.
        let avail = available_with_up(&[("a", "select 1;")]);
        let applied = tags(&["a"]);
        let recorded = recorded(&[("a", Some("checksum-from-when-it-was-repeatable"))]);
        let still_marked_repeatable = skips(&["a"]);
        match check_with_recorded_repeatable(&avail, &applied, &recorded, &still_marked_repeatable)
        {
            Err(Error::ChecksumMismatch { .. }) => {}
            other => panic!("a now-versioned migration must be drift-checked: {other:?}"),
        }
    }

    // REPEAT-4, REPEAT-6
    #[test]
    fn down_reverts_a_migration_converted_back_to_versioned() {
        // Mirror case for selection: the row still says repeatable, but the
        // available set now declares it versioned, so Down targets it.
        let avail = available_mixed(&[("a", "select 1;", false), ("seed", "select 2;", false)]);
        let applied = tags(&["a", "seed"]);
        let checksums = no_checksums();
        let still_marked_repeatable = skips(&["seed"]);
        let skipped = no_skips();
        let ran = no_skips();
        let next = Migrator::next_available(
            Direction::Down,
            &Available::new(&avail),
            &AppliedState::new(&applied, &checksums, &still_marked_repeatable),
            no_exclusions(&skipped, &ran),
            all_checks(),
            Selection::default(),
        )
        .unwrap()
        .expect("expected a down migration");
        assert_eq!(
            next.tag(),
            "seed",
            "the available set decides kind for a tag it still defines"
        );
    }

    // REPEAT-5
    #[test]
    fn down_skips_a_removed_repeatable_tag_instead_of_erroring() {
        // The tag is gone from the available set, so only its recorded row says
        // what it was. A repeatable one is skipped rather than raising
        // MigrationNotFound for a down target that never existed.
        let avail = available_mixed(&[("a", "select 1;", false)]);
        let applied = tags(&["a", "seed"]);
        let checksums = no_checksums();
        let recorded_repeatable = skips(&["seed"]);
        let skipped = no_skips();
        let ran = no_skips();
        let next = Migrator::next_available(
            Direction::Down,
            &Available::new(&avail),
            &AppliedState::new(&applied, &checksums, &recorded_repeatable),
            no_exclusions(&skipped, &ran),
            all_checks(),
            Selection::default(),
        )
        .unwrap()
        .expect("expected a down migration");
        assert_eq!(next.tag(), "a");
    }

    // REPEAT-8
    #[test]
    fn report_separates_repeatable_tags_from_the_full_tag_list() {
        let entry = |tag: &str, outcome, repeatable| ReportEntry {
            tag: tag.to_string(),
            outcome,
            repeatable,
            duration: Duration::ZERO,
            error: None,
        };
        let mut report = Report::new(Direction::Up);
        report.push(entry("a", MigrationOutcome::Applied, false));
        report.push(entry("seed", MigrationOutcome::Applied, true));
        report.push(entry("bad", MigrationOutcome::FailedSkipped, false));
        report.push(entry("forced", MigrationOutcome::FailedRecorded, true));
        assert_eq!(report.tags(), ["a", "seed", "forced"]);
        assert_eq!(report.repeatable_tags(), ["seed", "forced"]);
        assert_eq!(report.skipped_tags(), ["bad"]);
        assert_eq!(report.entries().len(), 4);
        assert_eq!(report.len(), 3);
        assert!(!report.is_empty());

        let mut skipped_only = Report::new(Direction::Up);
        skipped_only.push(entry("bad", MigrationOutcome::FailedSkipped, false));
        assert!(skipped_only.is_empty(), "no bookkeeping changed");
        assert_eq!(skipped_only.entries().len(), 1);
    }
}
