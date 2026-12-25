/*!
Embedded / programmable migrations
*/
use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::connection::ConnConfig;
use crate::errors::*;
use crate::macros::bail;
use crate::migratable::{validate_migrations, BoxError, Migratable};
use crate::migrator::Direction;
use crate::util::read_from_path;

/// SQL comment directive that opts a single migration direction out of the
/// migrator's automatic transaction wrapping.
///
/// Placed on its own `--` comment line in a direction's SQL (an `up.sql` /
/// `down.sql` file, or the embedded string for that direction), e.g:
///
/// ```sql
/// -- migrant:no-transaction
/// create index concurrently users_email on users (email);
/// ```
pub(crate) const NO_TRANSACTION_DIRECTIVE: &str = "migrant:no-transaction";

/// SQL comment directive that declares a migration repeatable: its up-direction
/// re-runs whenever its checksum changes, instead of applying exactly once.
///
/// Placed on its own `--` comment line in the up-direction SQL, e.g:
///
/// ```sql
/// -- migrant:repeatable
/// insert into roles (name) values ('admin') on conflict do nothing;
/// ```
///
/// The directive line is part of the up-SQL, so it is included in the migration's
/// checksum like any other byte.
pub(crate) const REPEATABLE_DIRECTIVE: &str = "migrant:repeatable";

/// UTF-8 encoding of the byte-order mark some Windows editors put at the start
/// of a file.
const BOM: &str = "\u{feff}";

/// `sql` without a leading byte-order mark, which postgres rejects as a syntax
/// error.
pub(crate) fn strip_bom(sql: &str) -> &str {
    sql.strip_prefix(BOM).unwrap_or(sql)
}

/// The lowercase hex sha256 that fingerprints a migration's up-direction SQL in
/// the `checksum` bookkeeping column.
///
/// A leading byte-order mark is dropped and `\r\n` is hashed as `\n`, so the same
/// migration checked out with either line ending (git's `core.autocrlf`) has one
/// checksum. Every other byte counts.
pub(crate) fn sql_checksum(sql: &[u8]) -> String {
    let sql = sql.strip_prefix(BOM.as_bytes()).unwrap_or(sql);
    let mut hasher = Sha256::new();
    let mut rest = sql;
    while let Some(at) = rest.windows(2).position(|pair| pair == b"\r\n") {
        hasher.update(&rest[..at]);
        // Leave the `\n` to be hashed with what follows it.
        rest = &rest[at + 1..];
    }
    hasher.update(rest);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{:02x}", byte);
    }
    out
}

/// Whether `sql` is only whitespace, like the files that `migrant new` creates
fn is_blank(sql: &str) -> bool {
    strip_bom(sql).trim().is_empty()
}

/// Whether the file at `path` has SQL to run. One that can't be read counts, so
/// that applying it reports why.
fn file_defines(path: &Option<PathBuf>) -> bool {
    path.as_ref()
        .is_some_and(|path| std::fs::read_to_string(path).map_or(true, |sql| !is_blank(&sql)))
}

/// Return `true` if `sql` carries `directive` on a comment line. It is matched
/// case-insensitively as the first token of a `--` line comment, so a trailing
/// explanation is allowed (`-- migrant:no-transaction (enum add)`).
pub(crate) fn sql_declares(sql: &str, directive: &str) -> bool {
    strip_bom(sql).lines().any(|line| {
        matches!(
            line.trim()
                .strip_prefix("--")
                .and_then(|rest| rest.split_whitespace().next()),
            Some(token) if token.eq_ignore_ascii_case(directive)
        )
    })
}

/// Return `true` if `sql` carries the [`NO_TRANSACTION_DIRECTIVE`].
pub(crate) fn sql_opts_out_of_transaction(sql: &str) -> bool {
    sql_declares(sql, NO_TRANSACTION_DIRECTIVE)
}

/// Return `true` if `sql` carries the [`REPEATABLE_DIRECTIVE`].
pub(crate) fn sql_declares_repeatable(sql: &str) -> bool {
    sql_declares(sql, REPEATABLE_DIRECTIVE)
}

/// Fail on a `-- migrant:` comment line that isn't a directive, e.g. a misspelled
/// one, which would otherwise be ignored. `source` says where `sql` is from.
///
/// This is only checked when the SQL is about to run: the file of an applied
/// migration can't be corrected without changing its checksum.
fn check_directives(sql: &str, source: &str) -> Result<()> {
    let known = [NO_TRANSACTION_DIRECTIVE, REPEATABLE_DIRECTIVE];
    for (i, line) in strip_bom(sql).lines().enumerate() {
        let Some(comment) = line.trim().strip_prefix("--") else {
            continue;
        };
        let mut words = comment.split_whitespace();
        let mut directive = words.next().unwrap_or_default().to_ascii_lowercase();
        if directive == "migrant:" {
            // `migrant: repeatable` is a mistake, and other text is a comment.
            directive.push_str(&words.next().unwrap_or_default().to_ascii_lowercase());
            if !known.contains(&directive.as_str()) {
                continue;
            }
        } else if !directive.starts_with("migrant:") || known.contains(&directive.as_str()) {
            continue;
        }
        bail!(
            Migration,
            "unknown directive `{}` at line {} of {}: expected `-- {}` or `-- {}`",
            line.trim(),
            i + 1,
            source,
            NO_TRANSACTION_DIRECTIVE,
            REPEATABLE_DIRECTIVE
        )
    }
    Ok(())
}

/// Read the SQL file at `path` to run it
fn read_sql(path: &Path) -> Result<String> {
    let sql = read_from_path(path)?;
    check_directives(&sql, &path.display().to_string())?;
    Ok(sql)
}

/// Whether the migration file at `path` declares `directive`. A missing or
/// unreadable file is treated as not declaring it; the subsequent apply
/// surfaces any real read error.
fn file_declares(path: &Option<PathBuf>, directive: &str) -> bool {
    match path {
        Some(p) => std::fs::read_to_string(p)
            .map(|sql| sql_declares(&sql, directive))
            .unwrap_or(false),
        None => false,
    }
}

/// Define a migration that uses SQL statements saved in files.
///
/// *Note:* Files defined in this migration must be present at run-time.
/// File paths can be absolute or relative. Relative file paths are relative
/// to the directory from which the program is run.
///
/// *Note:* By default the migrator wraps this migration's SQL and its
/// bookkeeping row in a single transaction, so do **not** add your own
/// `begin`/`commit` to the SQL. To opt a direction out (for statements a backend
/// refuses to run in a transaction block, e.g. `VACUUM` or a Postgres `CREATE
/// INDEX CONCURRENTLY`), put the directive
/// `-- migrant:no-transaction` on a comment line in that direction's SQL file,
/// or call [`no_transaction`](FileMigration::no_transaction) to opt out both
/// directions. A file directive takes precedence over the builder flag, so it
/// works for migrations discovered from disk by the `migrant` CLI.
///
/// *Note:* The down direction is optional, but a `Down` run fails with
/// [`Error::EmptyDown`] at a migration whose down file is missing or blank, unless
/// [`allow_empty_down`](crate::Migrator::allow_empty_down) is set. An `Up` run
/// fails with [`Error::EmptyUp`] at a blank up file, unless [`allow_empty_up`](crate::Migrator::allow_empty_up) is set. A file
/// holding a comment runs, changing nothing.
#[derive(Clone, Debug)]
#[must_use = "a migration does nothing until a `Config` uses it"]
pub struct FileMigration {
    /// The full tag. For a file-discovered migration this is the directory name,
    /// `<YYYYMMDDhhmmss>_<name>`, whose fixed-width stamp makes string order
    /// chronological.
    pub(crate) tag: String,
    pub(crate) up: Option<PathBuf>,
    pub(crate) down: Option<PathBuf>,
    pub(crate) no_transaction: bool,
    pub(crate) repeatable: bool,
}

impl FileMigration {
    /// Create a new `FileMigration` with a given tag
    pub fn with_tag(tag: &str) -> Self {
        Self {
            tag: tag.to_owned(),
            up: None,
            down: None,
            no_transaction: false,
            repeatable: false,
        }
    }

    /// Declare this migration repeatable: its up file re-runs whenever the
    /// file's checksum changes, instead of applying exactly once.
    ///
    /// Equivalent to putting the `-- migrant:repeatable` directive on a comment
    /// line in the up file, which is the form the `migrant` CLI can pick up from
    /// disk. A repeatable migration must have an up file and must not define a
    /// down file; both are checked when the migration set is registered. See
    /// [`Migratable::is_repeatable`].
    pub fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    /// Opt both of this migration's directions out of the migrator's automatic
    /// transaction wrapping.
    ///
    /// Use this for statements a backend refuses to run inside a transaction
    /// block, such as Postgres `CREATE INDEX CONCURRENTLY`. For per-direction
    /// control, put the `-- migrant:no-transaction` directive on a comment line
    /// in the relevant SQL file instead; a file directive takes precedence over
    /// this flag. When opted out, that direction's SQL and its bookkeeping row
    /// are no longer applied atomically.
    pub fn no_transaction(mut self) -> Self {
        self.no_transaction = true;
        self
    }

    /// Define the file to use for running `up` migrations.
    ///
    /// *Note:* Files defined in this migration must be present at run-time; a
    /// missing file surfaces as an error when the migration is applied. File
    /// paths can be absolute or relative. Relative file paths are relative to
    /// the directory from which the program is run.
    pub fn up<T: AsRef<Path>>(mut self, up_file: T) -> Self {
        self.up = Some(up_file.as_ref().to_owned());
        self
    }

    /// Define the file to use for running `down` migrations.
    ///
    /// *Note:* Files defined in this migration must be present at run-time; a
    /// missing file surfaces as an error when the migration is applied. File
    /// paths can be absolute or relative. Relative file paths are relative to
    /// the directory from which the program is run.
    pub fn down<T: AsRef<Path>>(mut self, down_file: T) -> Self {
        self.down = Some(down_file.as_ref().to_owned());
        self
    }

    /// Box this migration up so it can be stored with other migrations
    pub fn boxed(self) -> Box<dyn Migratable> {
        Box::new(self)
    }

    /// The migration's tag, without importing [`Migratable`]
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// The up file, if set
    pub fn up_path(&self) -> Option<&Path> {
        self.up.as_deref()
    }

    /// The down file, if set
    pub fn down_path(&self) -> Option<&Path> {
        self.down.as_deref()
    }

    /// Check the files without a database, for what would make a run fail before
    /// it executes their SQL: a file that can't be read, an unknown `-- migrant:`
    /// directive, or a repeatable migration with a down direction.
    ///
    /// A blank file is not an error here. See
    /// [`defines_up`](Migratable::defines_up) and
    /// [`defines_down`](Migratable::defines_down).
    pub fn validate(&self) -> Result<()> {
        for path in [&self.up, &self.down].into_iter().flatten() {
            read_sql(path)?;
        }
        validate_migrations(&[self.clone().boxed()])
    }
}

impl Migratable for FileMigration {
    fn apply_up(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        if let Some(ref up) = self.up {
            conn.execute(&read_sql(up)?)?;
        }
        Ok(())
    }

    fn apply_down(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        if let Some(ref down) = self.down {
            conn.execute(&read_sql(down)?)?;
        }
        Ok(())
    }

    fn tag(&self) -> &str {
        FileMigration::tag(self)
    }

    fn checksum(&self) -> Option<String> {
        // A missing or unreadable file yields `None`; the apply path surfaces any
        // real read error.
        let up = self.up.as_ref()?;
        let bytes = std::fs::read(up).ok()?;
        Some(sql_checksum(&bytes))
    }

    fn description(&self, direction: Direction) -> String {
        let file = match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        };
        file.as_ref()
            .map(|p| format!("{:?}", p))
            .unwrap_or_else(|| self.tag.clone())
    }

    fn use_transaction(&self, direction: Direction) -> bool {
        let file = match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        };
        // A directive in the migration file takes precedence over the
        // builder-level `no_transaction` flag.
        if file_declares(file, NO_TRANSACTION_DIRECTIVE) {
            return false;
        }
        !self.no_transaction
    }

    fn is_repeatable(&self) -> bool {
        // Either form declares it, so migrations discovered from disk (which
        // have no builder call) can declare themselves repeatable. Unlike
        // `no_transaction` there is no precedence: neither can un-declare the
        // other.
        file_declares(&self.up, REPEATABLE_DIRECTIVE) || self.repeatable
    }

    fn defines_up(&self) -> bool {
        file_defines(&self.up)
    }

    fn defines_down(&self) -> bool {
        file_defines(&self.down)
    }
}

/// Define an embedded migration
///
/// SQL statements provided to `EmbeddedMigration` will be embedded in
/// the executable so no files are required at run-time. The
/// standard [`include_str!`](https://doc.rust-lang.org/std/macro.include_str.html) macro
/// can be used to embed contents of files, or a string literal can be provided.
///
/// *Note:* By default the migrator wraps this migration's SQL and its
/// bookkeeping row in a single transaction, so do **not** add your own
/// `begin`/`commit` to the SQL. To opt a direction out (for statements a backend
/// refuses to run in a transaction block, e.g. `VACUUM` or a Postgres `CREATE
/// INDEX CONCURRENTLY`), put the directive
/// `-- migrant:no-transaction` on a comment line in that direction's SQL (it
/// travels with an `include_str!`ed file), or call
/// [`no_transaction`](EmbeddedMigration::no_transaction) to opt out both
/// directions. A directive in the SQL takes precedence over the builder flag.
///
/// A database feature (`postgres` / `sqlite` / `mysql`) is required to
/// apply this type of migration.
///
/// # Example
///
/// ```rust,no_run
/// # use migrant_lib::EmbeddedMigration;
/// # fn main() { run().unwrap(); }
/// # fn run() -> Result<(), Box<dyn std::error::Error>> {
/// EmbeddedMigration::with_tag("create-users-table")
///     .up(include_str!("../migrations/embedded/create_users_table/up.sql"))
///     .down(include_str!("../migrations/embedded/create_users_table/down.sql"));
/// # Ok(())
/// # }
/// ```
///
/// ```rust,no_run
/// # use migrant_lib::EmbeddedMigration;
/// # fn main() { run().unwrap(); }
/// # fn run() -> Result<(), Box<dyn std::error::Error>> {
/// EmbeddedMigration::with_tag("create-places-table")
///     .up("create table places(id integer);")
///     .down("drop table places;");
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[must_use = "a migration does nothing until a `Config` uses it"]
pub struct EmbeddedMigration {
    pub(crate) tag: String,
    pub(crate) up: Option<Cow<'static, str>>,
    pub(crate) down: Option<Cow<'static, str>>,
    pub(crate) no_transaction: bool,
    pub(crate) repeatable: bool,
}

impl EmbeddedMigration {
    /// Create a new `EmbeddedMigration` with the given tag
    pub fn with_tag(tag: &str) -> Self {
        Self {
            tag: tag.to_owned(),
            up: None,
            down: None,
            no_transaction: false,
            repeatable: false,
        }
    }

    /// Declare this migration repeatable: its up-SQL re-runs whenever its
    /// checksum changes, instead of applying exactly once.
    ///
    /// Equivalent to putting the `-- migrant:repeatable` directive on a comment
    /// line in the up-SQL, which travels with an `include_str!`ed file. A
    /// repeatable migration must have up-SQL and must not define a down
    /// direction; both are checked when the migration set is registered. See
    /// [`Migratable::is_repeatable`].
    ///
    /// ```rust,no_run
    /// # use migrant_lib::EmbeddedMigration;
    /// EmbeddedMigration::with_tag("seed-roles")
    ///     .repeatable()
    ///     .up("insert into roles (name) values ('admin') on conflict do nothing;");
    /// ```
    pub fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    /// Opt both of this migration's directions out of the migrator's automatic
    /// transaction wrapping.
    ///
    /// Use this for statements a backend refuses to run inside a transaction
    /// block, such as Postgres `CREATE INDEX CONCURRENTLY`. For per-direction
    /// control, put the `-- migrant:no-transaction` directive on a comment line
    /// in the relevant direction's SQL instead; a directive in the SQL takes
    /// precedence over this flag. When opted out, that direction's SQL and its
    /// bookkeeping row are no longer applied atomically.
    pub fn no_transaction(mut self) -> Self {
        self.no_transaction = true;
        self
    }

    /// `&'static str` or `String` of statements to use for `up` migrations
    pub fn up<T: Into<Cow<'static, str>>>(mut self, stmt: T) -> Self {
        self.up = Some(stmt.into());
        self
    }

    /// `&'static str` or `String` of statements to use for `down` migrations
    pub fn down<T: Into<Cow<'static, str>>>(mut self, stmt: T) -> Self {
        self.down = Some(stmt.into());
        self
    }

    /// Box this migration up so it can be stored with other migrations
    pub fn boxed(self) -> Box<dyn Migratable> {
        Box::new(self)
    }

    /// The migration's tag, without importing [`Migratable`]
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// The up SQL, if set
    pub fn up_sql(&self) -> Option<&str> {
        self.up.as_deref()
    }

    /// The down SQL, if set
    pub fn down_sql(&self) -> Option<&str> {
        self.down.as_deref()
    }
}

impl Migratable for EmbeddedMigration {
    fn apply_up(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        if let Some(ref up) = self.up {
            check_directives(up, "the up SQL")?;
            conn.execute(up.as_ref())?;
        }
        Ok(())
    }

    fn apply_down(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        if let Some(ref down) = self.down {
            check_directives(down, "the down SQL")?;
            conn.execute(down.as_ref())?;
        }
        Ok(())
    }

    fn tag(&self) -> &str {
        &self.tag
    }

    fn checksum(&self) -> Option<String> {
        self.up.as_ref().map(|up| sql_checksum(up.as_bytes()))
    }

    fn use_transaction(&self, direction: Direction) -> bool {
        let sql = match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        };
        // A directive embedded in this direction's SQL takes precedence over the
        // builder-level `no_transaction` flag.
        let declared = match sql {
            Some(s) => sql_opts_out_of_transaction(s),
            None => false,
        };
        if declared {
            return false;
        }
        !self.no_transaction
    }

    fn is_repeatable(&self) -> bool {
        // Either form declares it; neither can un-declare the other.
        let declared = match self.up {
            Some(ref up) => sql_declares_repeatable(up),
            None => false,
        };
        declared || self.repeatable
    }

    fn defines_up(&self) -> bool {
        self.up.as_ref().is_some_and(|up| !is_blank(up))
    }

    fn defines_down(&self) -> bool {
        self.down.as_ref().is_some_and(|down| !is_blank(down))
    }
}

/// No-op to use with `FnMigration`
pub fn noop(_: ConnConfig) -> std::result::Result<(), BoxError> {
    Ok(())
}

mod private {
    /// Sealing marker for [`MigrationFn`](super::MigrationFn)
    pub trait Sealed {}
}

/// A function usable as an [`FnMigration`] direction:
/// `Fn(ConnConfig) -> Result<(), E>` where `E` converts into a [`BoxError`]
/// (any `std::error::Error + Send + Sync`, `anyhow::Error`, or a `BoxError`
/// itself).
///
/// Implemented automatically for every such `Send + Sync + 'static` function or
/// closure; it is sealed and cannot be implemented directly.
pub trait MigrationFn: private::Sealed + Send + Sync + 'static {
    /// Run the function, converting its error into a [`BoxError`]
    fn call(&self, conn: ConnConfig) -> std::result::Result<(), BoxError>;
}

impl<F, E> private::Sealed for F
where
    F: Fn(ConnConfig) -> std::result::Result<(), E> + Send + Sync + 'static,
    E: Into<BoxError>,
{
}

impl<F, E> MigrationFn for F
where
    F: Fn(ConnConfig) -> std::result::Result<(), E> + Send + Sync + 'static,
    E: Into<BoxError>,
{
    fn call(&self, conn: ConnConfig) -> std::result::Result<(), BoxError> {
        self(conn).map_err(Into::into)
    }
}

/// Define a programmable migration
///
/// `FnMigration`s are provided a [`ConnConfig`] and given free rein to do as they please.
///
/// Note, `up` and `down` are each optional, but a run fails with
/// [`Error::EmptyUp`] or [`Error::EmptyDown`] at a migration without the one it needs, unless
/// [`allow_empty_up`](crate::Migrator::allow_empty_up) or
/// [`allow_empty_down`](crate::Migrator::allow_empty_down) is set. Pass the noop function
/// (`migrant_lib::migration::noop`) for a direction that has nothing to do.
///
/// By default the migrator does not wrap a function migration in a transaction, since the
/// function may open its own connection. A function that only uses the [`ConnConfig`] it is
/// given (`execute`, `with_postgres_client`, ...) can opt in with
/// [`in_transaction`](FnMigration::in_transaction), so its work and its bookkeeping row
/// commit or roll back together.
///
/// # Example
///
/// ```rust,no_run
/// # use migrant_lib::{FnMigration, ConnConfig};
/// # fn main() { run().unwrap(); }
/// # fn run() -> Result<(), Box<dyn std::error::Error>> {
/// // Any error type that converts into `migrant_lib::BoxError` works, e.g.
/// // `std::io::Error`, a driver error, or `anyhow::Error`.
/// fn add_data(conn: ConnConfig) -> Result<(), migrant_lib::Error> {
///     conn.execute("insert into users (name) values ('me');")
/// }
///
/// FnMigration::with_tag("add-user-data")
///     .up(add_data)
///     .in_transaction();
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
#[must_use = "a migration does nothing until a `Config` uses it"]
pub struct FnMigration {
    pub(crate) tag: String,
    pub(crate) up: Option<Arc<dyn MigrationFn>>,
    pub(crate) down: Option<Arc<dyn MigrationFn>>,
    pub(crate) transaction: bool,
}

impl fmt::Debug for FnMigration {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("FnMigration")
            .field("tag", &self.tag)
            .field("up", &self.up.is_some())
            .field("down", &self.down.is_some())
            .field("transaction", &self.transaction)
            .finish()
    }
}

impl FnMigration {
    /// Create a new `FnMigration` with the given tag
    pub fn with_tag(tag: &str) -> Self {
        Self {
            tag: tag.to_owned(),
            up: None,
            down: None,
            transaction: false,
        }
    }

    /// Function to use for `up` migrations
    ///
    /// Any `Fn(ConnConfig) -> Result<(), E>` where `E: Into<BoxError>`; see
    /// [`MigrationFn`].
    pub fn up(mut self, f_up: impl MigrationFn) -> Self {
        self.up = Some(Arc::new(f_up));
        self
    }

    /// Function to use for `down` migrations
    ///
    /// Any `Fn(ConnConfig) -> Result<(), E>` where `E: Into<BoxError>`; see
    /// [`MigrationFn`].
    pub fn down(mut self, f_down: impl MigrationFn) -> Self {
        self.down = Some(Arc::new(f_down));
        self
    }

    /// Closure to use for `up` migrations, written without type annotations.
    ///
    /// [`up`](Self::up) accepts any error type, so a closure passed to it has to
    /// name its own. Here it is [`BoxError`], which `?` converts to.
    ///
    /// ```rust,no_run
    /// # use migrant_lib::FnMigration;
    /// FnMigration::with_tag("add-user-data").up_closure(|conn| {
    ///     conn.execute("insert into users (name) values ('me');")?;
    ///     Ok(())
    /// });
    /// ```
    pub fn up_closure(
        self,
        f_up: impl Fn(ConnConfig) -> std::result::Result<(), BoxError> + Send + Sync + 'static,
    ) -> Self {
        self.up(f_up)
    }

    /// Closure to use for `down` migrations, written without type annotations.
    /// See [`up_closure`](Self::up_closure).
    pub fn down_closure(
        self,
        f_down: impl Fn(ConnConfig) -> std::result::Result<(), BoxError> + Send + Sync + 'static,
    ) -> Self {
        self.down(f_down)
    }

    /// Wrap both directions, together with their bookkeeping row, in the
    /// migrator's transaction.
    ///
    /// Only work done through the [`ConnConfig`] passed to the function runs in
    /// that transaction; a connection the function opens itself does not.
    pub fn in_transaction(mut self) -> Self {
        self.transaction = true;
        self
    }

    /// Box this migration up so it can be stored with other migrations
    pub fn boxed(self) -> Box<dyn Migratable> {
        Box::new(self)
    }

    /// The migration's tag, without importing [`Migratable`]
    pub fn tag(&self) -> &str {
        &self.tag
    }
}

impl Migratable for FnMigration {
    fn apply_up(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        if let Some(ref up) = self.up {
            up.call(conn)?;
        }
        Ok(())
    }

    fn apply_down(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        if let Some(ref down) = self.down {
            down.call(conn)?;
        }
        Ok(())
    }

    fn tag(&self) -> &str {
        &self.tag
    }

    /// `false` unless built with [`in_transaction`](FnMigration::in_transaction):
    /// a function may open its own connection, which the migrator's transaction
    /// would not cover.
    fn use_transaction(&self, _direction: Direction) -> bool {
        self.transaction
    }

    fn defines_up(&self) -> bool {
        self.up.is_some()
    }

    fn defines_down(&self) -> bool {
        self.down.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_no_transaction_directive() {
        assert!(sql_opts_out_of_transaction(
            "-- migrant:no-transaction\ncreate table t (x integer);"
        ));
        // no space after the comment marker
        assert!(sql_opts_out_of_transaction("--migrant:no-transaction"));
        // case-insensitive
        assert!(sql_opts_out_of_transaction("-- MIGRANT:No-Transaction"));
        // a trailing explanation is allowed
        assert!(sql_opts_out_of_transaction(
            "-- migrant:no-transaction (builds an index)\ncreate index concurrently i on t (x);"
        ));
        // not required to be the first line
        assert!(sql_opts_out_of_transaction(
            "create table t (x integer);\n-- migrant:no-transaction"
        ));
    }

    #[test]
    fn ignores_absent_or_unrelated_directive() {
        assert!(!sql_opts_out_of_transaction("create table t (x integer);"));
        assert!(!sql_opts_out_of_transaction("-- just a normal comment"));
        // a longer token that merely starts with the directive must not match
        assert!(!sql_opts_out_of_transaction(
            "-- migrant:no-transaction-please"
        ));
        // the text appearing outside a comment must not match
        assert!(!sql_opts_out_of_transaction(
            "select 'migrant:no-transaction';"
        ));
        assert!(!sql_opts_out_of_transaction(""));
    }

    // MIGTYPE-18
    #[test]
    fn unknown_directives_are_errors() {
        for (sql, line) in [
            ("-- migrant:repeatble\nselect 1;", 1),
            ("select 1;\r\n--MIGRANT:no_transaction\r\n", 2),
            ("\u{feff}-- migrant:no-transaction-please", 1),
            ("-- migrant:repeatable, to seed roles", 1),
            ("-- migrant: Repeatable", 1),
        ] {
            let err = check_directives(sql, "up.sql").unwrap_err();
            assert!(err.is_migration(), "{err:?}");
            let msg = err.to_string();
            assert!(
                msg.contains(&format!("at line {line} of up.sql")),
                "{sql:?}: {msg}"
            );
        }
        for sql in [
            "",
            "-- migrant:no-transaction (enum add)\n-- Migrant:Repeatable\nselect 1;",
            "-- migrant: this one is slow",
            "-- see migrant:nope",
            "select '-- migrant:nope';",
            "-- migrants:nope",
        ] {
            check_directives(sql, "up.sql").unwrap();
        }
    }

    // MIGTYPE-18
    #[test]
    fn validate_checks_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, sql: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, sql).unwrap();
            path
        };
        let up = file("up.sql", "select 1;");
        let down = file("down.sql", "");
        let typo = file("typo.sql", "-- migrant:no-transactions\nselect 1;");
        let seed = file("seed.sql", "-- migrant:repeatable\nselect 1;");
        let migration = || FileMigration::with_tag("m");
        migration().up(&up).down(&down).validate().unwrap();
        migration().up(&seed).down(&down).validate().unwrap();

        for bad in [
            migration().up(&typo),
            migration().up(&up).down(&typo),
            migration().up(&seed).down(&up),
        ] {
            let err = bad.validate().unwrap_err();
            assert!(err.is_migration(), "{err:?}");
        }
        let missing = migration().up(dir.path().join("nope.sql"));
        let err = missing.validate().unwrap_err();
        assert!(err.is_io() && err.to_string().contains("nope.sql"), "{err}");
    }

    #[test]
    fn embedded_checksum_is_sha256_hex_of_up_sql() {
        let m = EmbeddedMigration::with_tag("m")
            .up("create table t (x integer);")
            .down("drop table t;");
        assert_eq!(
            Some(sql_checksum(b"create table t (x integer);")),
            m.checksum()
        );
        // The value is a 64-char lowercase hex string.
        let sum = m.checksum().unwrap();
        assert_eq!(64, sum.len());
        assert!(sum
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    #[test]
    fn embedded_checksum_none_without_up() {
        let m = EmbeddedMigration::with_tag("m").down("drop table t;");
        assert_eq!(None, m.checksum());
    }

    #[test]
    fn checksum_is_deterministic_and_distinguishes_up_sql() {
        // Same up-SQL -> identical checksum, regardless of tag or down-SQL: the
        // checksum fingerprints only the up direction and is stable.
        let a = EmbeddedMigration::with_tag("one")
            .up("create table t (x integer);")
            .down("drop table t;");
        let b = EmbeddedMigration::with_tag("two")
            .up("create table t (x integer);")
            .down("select 1;");
        assert_eq!(a.checksum(), b.checksum());

        // Different up-SQL -> different checksum.
        let c = EmbeddedMigration::with_tag("three").up("create table u (x integer);");
        assert_ne!(a.checksum(), c.checksum());

        // A whitespace-only difference is still a different fingerprint: only line
        // endings and a byte-order mark are normalized.
        let d = EmbeddedMigration::with_tag("four").up("create table t (x integer); ");
        assert_ne!(a.checksum(), d.checksum());

        // A `FileMigration` with the identical SQL yields the identical checksum
        // as the embedded one.
        let dir = tempfile::tempdir().unwrap();
        let up = dir.path().join("up.sql");
        std::fs::write(&up, b"create table t (x integer);").unwrap();
        let filed = FileMigration::with_tag("filed").up(&up);
        assert_eq!(a.checksum(), filed.checksum());
    }

    // MIGTYPE-6
    #[test]
    fn checksum_ignores_line_endings_and_a_byte_order_mark() {
        // The sha256 of `select 1;\nselect 2;\n`, computed outside this crate, so
        // the recorded format cannot change unnoticed.
        let expected = "061e995aebcb765888ac7580f67ee3815a03b9b9c3fd5ff2dbb40db98b53a737";
        let variants = [
            "select 1;\nselect 2;\n",
            "select 1;\r\nselect 2;\r\n",
            "select 1;\r\nselect 2;\n",
            "\u{feff}select 1;\nselect 2;\n",
            "\u{feff}select 1;\r\nselect 2;\r\n",
        ];
        let dir = tempfile::tempdir().unwrap();
        for (i, sql) in variants.into_iter().enumerate() {
            let embedded = EmbeddedMigration::with_tag("m").up(sql);
            assert_eq!(Some(expected), embedded.checksum().as_deref(), "{sql:?}");

            let up = dir.path().join(format!("{i}.sql"));
            std::fs::write(&up, sql).unwrap();
            let file = FileMigration::with_tag("m").up(&up);
            assert_eq!(Some(expected), file.checksum().as_deref(), "{sql:?}");
        }

        // A lone `\r`, a blank line, and a byte-order mark anywhere else count.
        for sql in [
            "select 1;\rselect 2;\n",
            "select 1;\r\r\nselect 2;\n",
            "select 1;\r\n\r\nselect 2;\r\n",
            "select 1;\n\u{feff}select 2;\n",
        ] {
            assert_ne!(expected, sql_checksum(sql.as_bytes()), "{sql:?}");
        }
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_a_directive() {
        assert!(sql_opts_out_of_transaction(
            "\u{feff}-- migrant:no-transaction\nselect 1;"
        ));
        assert!(sql_declares_repeatable(
            "\u{feff}-- migrant:repeatable\r\nselect 1;\r\n"
        ));
    }

    #[test]
    fn fn_migration_checksum_is_none() {
        let m = FnMigration::with_tag("f").up(noop).down(noop);
        assert_eq!(None, m.checksum());
    }

    #[test]
    fn file_checksum_hashes_up_file_bytes_and_none_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let up = dir.path().join("up.sql");
        let down = dir.path().join("down.sql");
        std::fs::write(&up, b"select 1;").unwrap();
        std::fs::write(&down, b"select 2;").unwrap();

        let m = FileMigration::with_tag("filed").up(&up).down(&down);
        assert_eq!(Some(sql_checksum(b"select 1;")), m.checksum());

        // A missing up file yields `None` (the apply path surfaces read errors).
        let missing = FileMigration::with_tag("gone")
            .up(dir.path().join("nope.sql"))
            .down(&down);
        assert_eq!(None, missing.checksum());

        // No up file at all is also `None`.
        let no_up = FileMigration::with_tag("noup").down(&down);
        assert_eq!(None, no_up.checksum());
    }

    // REPEAT-3
    #[test]
    fn detects_repeatable_directive() {
        assert!(sql_declares_repeatable(
            "-- migrant:repeatable\ninsert into roles values ('admin');"
        ));
        assert!(sql_declares_repeatable("--migrant:repeatable"));
        assert!(sql_declares_repeatable("-- MIGRANT:Repeatable"));
        assert!(sql_declares_repeatable(
            "-- migrant:repeatable (re-seed roles)\nselect 1;"
        ));
        // The two directives are matched independently of each other.
        assert!(!sql_declares_repeatable("-- migrant:no-transaction"));
        assert!(!sql_opts_out_of_transaction("-- migrant:repeatable"));
        // Same near-miss rules as the no-transaction directive.
        assert!(!sql_declares_repeatable("-- migrant:repeatable-please"));
        assert!(!sql_declares_repeatable("select 'migrant:repeatable';"));
        assert!(!sql_declares_repeatable("select 1;"));
        assert!(!sql_declares_repeatable(""));
    }

    // REPEAT-3
    #[test]
    fn embedded_declares_repeatable_by_builder_or_directive() {
        // Neither: a plain versioned migration.
        let versioned = EmbeddedMigration::with_tag("m").up("select 1;");
        assert!(!versioned.is_repeatable());

        // Builder flag.
        let built = EmbeddedMigration::with_tag("m")
            .up("select 1;")
            .repeatable();
        assert!(built.is_repeatable());

        // Directive in the up-SQL, no builder flag.
        let declared = EmbeddedMigration::with_tag("m").up("-- migrant:repeatable\nselect 1;");
        assert!(declared.is_repeatable());

        // The directive is only read from the up direction: a down-SQL
        // directive does not make the migration repeatable.
        let down_only = EmbeddedMigration::with_tag("m")
            .up("select 1;")
            .down("-- migrant:repeatable\nselect 1;");
        assert!(!down_only.is_repeatable());
    }

    // REPEAT-3
    #[test]
    fn file_declares_repeatable_by_builder_or_up_file_directive() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.sql");
        let declared = dir.path().join("declared.sql");
        std::fs::write(&plain, b"select 1;").unwrap();
        std::fs::write(&declared, b"-- migrant:repeatable\nselect 1;").unwrap();

        assert!(!FileMigration::with_tag("m").up(&plain).is_repeatable());
        assert!(FileMigration::with_tag("m")
            .up(&plain)
            .repeatable()
            .is_repeatable());
        // The directive in the up file is what the CLI reads off disk.
        assert!(FileMigration::with_tag("m").up(&declared).is_repeatable());
        // A directive in the down file is not consulted.
        assert!(!FileMigration::with_tag("m")
            .up(&plain)
            .down(&declared)
            .is_repeatable());
    }

    // REPEAT-4, REPEAT-7
    #[test]
    fn defines_down_reports_the_down_direction() {
        assert!(!EmbeddedMigration::with_tag("m")
            .up("select 1;")
            .defines_down());
        assert!(EmbeddedMigration::with_tag("m")
            .up("select 1;")
            .down("select -1;")
            .defines_down());

        let dir = tempfile::tempdir().unwrap();
        let up = dir.path().join("up.sql");
        let down = dir.path().join("down.sql");
        std::fs::write(&up, b"select 1;").unwrap();
        std::fs::write(&down, b"select -1;").unwrap();
        assert!(!FileMigration::with_tag("m").up(&up).defines_down());
        assert!(FileMigration::with_tag("m")
            .up(&up)
            .down(&down)
            .defines_down());

        // Blank down-SQL is nothing to run; a comment is a deliberate no-op.
        for (sql, defined) in [
            ("", false),
            (" \r\n\t\n", false),
            ("\u{feff}\n", false),
            ("-- nothing to undo\n", true),
        ] {
            let embedded = EmbeddedMigration::with_tag("m").up(sql).down(sql);
            assert_eq!(embedded.defines_up(), defined, "{sql:?}");
            assert_eq!(embedded.defines_down(), defined, "{sql:?}");
            std::fs::write(&down, sql).unwrap();
            let file = FileMigration::with_tag("m").up(&down).down(&down);
            assert_eq!(file.defines_up(), defined, "{sql:?}");
            assert_eq!(file.defines_down(), defined, "{sql:?}");
        }
        assert!(
            FileMigration::with_tag("m")
                .down(dir.path().join("nope.sql"))
                .defines_down(),
            "applying a file that can't be read reports the error"
        );

        // Programmatic migrations report their down function too, so the
        // predicate means the same thing for every migration type.
        assert!(FnMigration::with_tag("f")
            .up(noop)
            .down(noop)
            .defines_down());
        // An up-only function migration needs no type annotations.
        let no_down = FnMigration::with_tag("f").up(noop);
        assert!(no_down.defines_up() && !no_down.defines_down());
        assert!(!FnMigration::with_tag("f").defines_up());
    }

    #[test]
    fn fn_migration_is_transactional_only_when_asked() {
        let plain = FnMigration::with_tag("f").up(noop);
        assert!(!plain.use_transaction(Direction::Up));
        assert!(!plain.use_transaction(Direction::Down));
        let wrapped = FnMigration::with_tag("f")
            .up(|conn: ConnConfig| conn.execute("select 1;"))
            .in_transaction();
        assert!(wrapped.use_transaction(Direction::Up));
        assert!(wrapped.use_transaction(Direction::Down));
    }

    // REPEAT-3
    #[test]
    fn repeatable_directive_is_part_of_the_checksum() {
        // The directive travels with the SQL, so adding it changes the
        // migration's fingerprint like any other edit.
        let plain = EmbeddedMigration::with_tag("m").up("select 1;");
        let declared = EmbeddedMigration::with_tag("m").up("-- migrant:repeatable\nselect 1;");
        assert_ne!(plain.checksum(), declared.checksum());

        // The builder flag is not part of the SQL, so it does not.
        let built = EmbeddedMigration::with_tag("m")
            .up("select 1;")
            .repeatable();
        assert_eq!(plain.checksum(), built.checksum());
    }

    #[test]
    fn embedded_use_transaction_is_per_direction_and_directive_wins() {
        // `up` opts out via directive, `down` does not: transactionality differs
        // by direction, and the directive overrides the (unset) builder flag.
        let m = EmbeddedMigration::with_tag("m")
            .up("-- migrant:no-transaction\ncreate index concurrently i on t (x);")
            .down("drop type mood;");
        assert!(!m.use_transaction(Direction::Up));
        assert!(m.use_transaction(Direction::Down));

        // builder-level opt-out applies to any direction without a directive
        let m2 = EmbeddedMigration::with_tag("m2")
            .up("select 1;")
            .down("select 1;")
            .no_transaction();
        assert!(!m2.use_transaction(Direction::Up));
        assert!(!m2.use_transaction(Direction::Down));
    }
}
