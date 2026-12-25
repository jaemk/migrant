/*!
Error types
*/

/// Convenience alias for `Result` with [`Error`].
///
/// The error type defaults to [`Error`] but can be overridden, so a glob
/// import of this crate doesn't break `Result<T, E>` elsewhere in a module.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The error type returned by all fallible `migrant_lib` operations
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Invalid or incomplete configuration
    #[error("ConfigError: {0}")]
    Config(String),

    /// An unusable migration set or migration state, found before or between
    /// migrations (a migration's own failure is [`Error::MigrationFailed`])
    #[error("MigrationError: {0}")]
    Migration(String),

    /// A migration failed while being applied, aborting the run.
    ///
    /// `source` is the migration's own error: an [`Error`] (usually
    /// [`Error::Driver`]) for SQL migrations, or whatever a function migration
    /// or custom [`Migratable`](crate::Migratable) returned.
    /// [`Error::driver_error`] looks through it.
    #[error("MigrationFailed: `{tag}` ({direction}): {}", message(.source.as_ref()))]
    #[non_exhaustive]
    MigrationFailed {
        /// Tag of the failed migration
        tag: String,
        /// Direction it was being applied in
        direction: crate::Direction,
        /// The migration's error
        #[source]
        source: crate::BoxError,
    },

    /// A migration recorded as applied is not among the available migrations.
    ///
    /// An `Up` run raises it unless
    /// [`allow_unknown_tags`](crate::Migrator::allow_unknown_tags) is set; a
    /// `Down` run raises it when the migration to revert is unknown.
    #[error("MigrationNotFound: applied migration `{tag}` is not among the available migrations")]
    #[non_exhaustive]
    MigrationNotFound {
        /// Tag recorded as applied
        tag: String,
        /// Direction of the run that found it
        direction: crate::Direction,
    },

    /// A migration was applied while an earlier one in definition order was
    /// not (see [`allow_out_of_order`](crate::Migrator::allow_out_of_order))
    #[error(
        "MigrationOrdering: `{tag}` was applied out of order: it comes after `{pending}` \
         in definition order, which has not been applied"
    )]
    #[non_exhaustive]
    MigrationOrdering {
        /// Tag of the migration applied out of order
        tag: String,
        /// The earlier migration that has not been applied
        pending: String,
    },

    /// An applied migration's current checksum differs from the one recorded
    /// when it was applied (see
    /// [`allow_checksum_mismatch`](crate::Migrator::allow_checksum_mismatch))
    #[error(
        "ChecksumMismatch: `{tag}` has changed since it was applied: recorded checksum \
         `{recorded}` does not match its current checksum `{current}`"
    )]
    #[non_exhaustive]
    ChecksumMismatch {
        /// Tag of the changed migration
        tag: String,
        /// Checksum recorded when it was applied
        recorded: String,
        /// Checksum of its current up-SQL
        current: String,
    },

    /// A `Down` run reached a migration with nothing to run in the down
    /// direction: no down SQL, file, or function, or SQL that is only
    /// whitespace. Reverting it would remove its record and leave what it
    /// created in place.
    ///
    /// Raised unless [`allow_empty_down`](crate::Migrator::allow_empty_down) is
    /// set. SQL holding only a comment is not empty. A custom
    /// [`Migratable`](crate::Migratable) with an `apply_down` must return `true`
    /// from [`defines_down`](crate::Migratable::defines_down).
    #[error(
        "EmptyDown: `{tag}` has no down migration to run, so reverting it would only remove \
         its record"
    )]
    #[non_exhaustive]
    EmptyDown {
        /// Tag of the migration to revert
        tag: String,
    },

    /// An `Up` run reached a migration with nothing to run: no up SQL or
    /// function, or SQL that is only whitespace, such as the `up.sql` that
    /// `migrant new` creates. Applying it would record it, and the SQL written
    /// later would be a change to an applied migration.
    ///
    /// Raised unless [`allow_empty_up`](crate::Migrator::allow_empty_up) is set.
    /// SQL holding only a comment is not empty.
    #[error("EmptyUp: `{tag}` has no up migration to run, so applying it would only record it")]
    #[non_exhaustive]
    EmptyUp {
        /// Tag of the migration to apply
        tag: String,
    },

    /// Another migration run held the advisory lock, or on sqlite another
    /// connection had the database locked, for longer than
    /// [`lock_timeout`](crate::Migrator::lock_timeout)
    #[error("LockTimeout: the migration lock was not acquired within {timeout:?}")]
    #[non_exhaustive]
    LockTimeout {
        /// The timeout that passed
        timeout: std::time::Duration,
    },

    /// A path could not be interpreted or constructed
    #[error("PathError: {0}")]
    Path(String),

    /// A migration tag does not conform to naming requirements, is not unique, or
    /// can't be a run's [`target`](crate::Migrator::target)
    #[error("TagError: `{tag}`: {reason}")]
    #[non_exhaustive]
    Tag {
        /// The offending tag (or migration directory name)
        tag: String,
        /// What is wrong with it
        reason: String,
    },

    /// An unknown database type was specified
    #[error("InvalidDbKind: {0}")]
    InvalidDbKind(String),

    /// The operation requires a database feature that was not enabled at compile time
    #[error("FeatureRequired: this operation requires the `{0}` cargo feature")]
    FeatureRequired(&'static str),

    /// IO error
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// Database driver error.
    ///
    /// Holds the driver's own error (`rusqlite::Error`, `postgres::Error`, or
    /// `mysql::Error`), boxed so that driver upgrades don't change this crate's
    /// API. The message is the driver's own, with the detail, hint, and context
    /// that a postgres server sent. Downcast the error to inspect it:
    ///
    /// ```rust
    /// # fn check(err: &migrant_lib::Error) {
    /// if let Some(e) = err.driver_error().and_then(|e| e.downcast_ref::<rusqlite::Error>()) {
    ///     eprintln!("sqlite error code: {:?}", e.sqlite_error_code());
    /// }
    /// # }
    /// ```
    #[error("{}{}", driver_message(.error.as_ref(), *.line), at_statement(*.statement))]
    #[non_exhaustive]
    Driver {
        /// The driver's error
        error: crate::BoxError,
        /// Line of the executed SQL the error is at, counting from 1. Only
        /// postgres reports it separately; mysql and sqlite have the position in
        /// the message.
        line: Option<usize>,
        /// Which of the executed statements failed, counting from 1, on mysql if
        /// it isn't the first. It counts results, of which a `call` can have
        /// several.
        statement: Option<usize>,
    },

    /// An error of the application's own, from the function it gave to a method
    /// that lends the connection, such as `Config::with_sqlite_connection`.
    /// Downcast it to get it back. The driver's own error is [`Error::Driver`]
    /// there.
    #[error(transparent)]
    Callback(crate::BoxError),
}

/// The message of a migration's error, which can be a driver's error that a
/// function migration returned
pub(crate) fn message(error: &(dyn std::error::Error + 'static)) -> String {
    driver_message(error, None)
}

fn at_statement(statement: Option<usize>) -> String {
    statement.map_or_else(String::new, |n| format!(" (statement {n})"))
}

/// The message of a driver's error. `postgres::Error` displays as e.g. "db
/// error" and leaves the reason to its source, so that is added here.
fn driver_message(error: &(dyn std::error::Error + 'static), line: Option<usize>) -> String {
    #[cfg(feature = "postgres")]
    if let Some(error) = error.downcast_ref::<postgres::Error>() {
        return crate::drivers::pg::error_message(error, line);
    }
    let _ = line;
    error.to_string()
}

/// Whether it is the error type of an enabled driver
fn is_driver_error(error: &crate::BoxError) -> bool {
    let _ = error;
    #[cfg(feature = "sqlite")]
    if error.is::<rusqlite::Error>() {
        return true;
    }
    #[cfg(feature = "postgres")]
    if error.is::<postgres::Error>() {
        return true;
    }
    #[cfg(feature = "mysql")]
    if error.is::<mysql::Error>() {
        return true;
    }
    false
}

/// Converts a driver result into this crate's [`Result`], boxing the driver's
/// error into [`Error::Driver`].
///
/// Crate-private instead of `From` impls on [`Error`], since a public
/// `From<rusqlite::Error>` (etc.) would tie this crate's API to the driver
/// versions.
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql", test))]
pub(crate) trait DriverResultExt<T> {
    fn driver(self) -> Result<T>;
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql", test))]
impl<T, E> DriverResultExt<T> for std::result::Result<T, E>
where
    E: std::error::Error + Send + Sync + 'static,
{
    fn driver(self) -> Result<T> {
        self.map_err(|e| Error::Driver {
            error: Box::new(e),
            line: None,
            statement: None,
        })
    }
}

impl Error {
    /// `true` for [`Error::Driver`]
    pub fn is_driver(&self) -> bool {
        matches!(self, Error::Driver { .. })
    }

    /// The underlying database driver error: the boxed error of an
    /// [`Error::Driver`], including one that caused an
    /// [`Error::MigrationFailed`], or that a function migration returned
    pub fn driver_error(&self) -> Option<&(dyn std::error::Error + Send + Sync + 'static)> {
        match self {
            Error::Driver { error, .. } => Some(error.as_ref()),
            Error::MigrationFailed { source, .. } => match source.downcast_ref::<Error>() {
                Some(error) => error.driver_error(),
                None => is_driver_error(source).then_some(source.as_ref()),
            },
            _ => None,
        }
    }

    /// `true` for [`Error::Callback`]
    pub fn is_callback(&self) -> bool {
        matches!(self, Error::Callback(_))
    }

    /// The error of a function that was lent the connection
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    pub(crate) fn from_callback(error: crate::BoxError) -> Self {
        match error.downcast::<Error>() {
            Ok(error) => *error,
            Err(error) if is_driver_error(&error) => Error::Driver {
                error,
                line: None,
                statement: None,
            },
            Err(error) => Error::Callback(error),
        }
    }

    /// `true` for [`Error::MigrationFailed`]
    pub fn is_migration_failed(&self) -> bool {
        matches!(self, Error::MigrationFailed { .. })
    }

    /// `true` for [`Error::Config`]
    pub fn is_config(&self) -> bool {
        matches!(self, Error::Config(_))
    }

    /// `true` for [`Error::Migration`]
    pub fn is_migration(&self) -> bool {
        matches!(self, Error::Migration(_))
    }

    /// `true` for [`Error::MigrationNotFound`]
    pub fn is_migration_not_found(&self) -> bool {
        matches!(self, Error::MigrationNotFound { .. })
    }

    /// `true` for [`Error::MigrationOrdering`]
    pub fn is_migration_ordering(&self) -> bool {
        matches!(self, Error::MigrationOrdering { .. })
    }

    /// `true` for [`Error::ChecksumMismatch`]
    pub fn is_checksum_mismatch(&self) -> bool {
        matches!(self, Error::ChecksumMismatch { .. })
    }

    /// `true` for [`Error::EmptyDown`]
    pub fn is_empty_down(&self) -> bool {
        matches!(self, Error::EmptyDown { .. })
    }

    /// `true` for [`Error::EmptyUp`]
    pub fn is_empty_up(&self) -> bool {
        matches!(self, Error::EmptyUp { .. })
    }

    /// `true` for [`Error::LockTimeout`]
    pub fn is_lock_timeout(&self) -> bool {
        matches!(self, Error::LockTimeout { .. })
    }

    /// `true` for [`Error::Path`]
    pub fn is_path(&self) -> bool {
        matches!(self, Error::Path(_))
    }

    /// `true` for [`Error::Tag`]
    pub fn is_tag(&self) -> bool {
        matches!(self, Error::Tag { .. })
    }

    /// `true` for [`Error::Io`]
    pub fn is_io(&self) -> bool {
        matches!(self, Error::Io(_))
    }

    /// The tag of the migration this error is about, for
    /// [`Error::MigrationFailed`], [`Error::MigrationNotFound`],
    /// [`Error::MigrationOrdering`], [`Error::ChecksumMismatch`],
    /// [`Error::EmptyDown`], [`Error::EmptyUp`], and [`Error::Tag`]
    pub fn tag(&self) -> Option<&str> {
        match self {
            Error::MigrationFailed { tag, .. }
            | Error::MigrationNotFound { tag, .. }
            | Error::MigrationOrdering { tag, .. }
            | Error::ChecksumMismatch { tag, .. }
            | Error::EmptyDown { tag }
            | Error::EmptyUp { tag }
            | Error::Tag { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub(crate) fn tag_error(tag: impl Into<String>, reason: impl Into<String>) -> Self {
        Error::Tag {
            tag: tag.into(),
            reason: reason.into(),
        }
    }

    /// `true` for [`Error::InvalidDbKind`]
    pub fn is_invalid_db_kind(&self) -> bool {
        matches!(self, Error::InvalidDbKind(_))
    }

    /// `true` for [`Error::FeatureRequired`]
    pub fn is_feature_required(&self) -> bool {
        matches!(self, Error::FeatureRequired(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicates_match_their_variant() {
        let tag = Error::tag_error("dup", "duplicate");
        assert!(tag.is_tag());
        assert_eq!(tag.tag(), Some("dup"));
        assert_eq!(tag.to_string(), "TagError: `dup`: duplicate");
        let not_found = Error::MigrationNotFound {
            tag: "x".to_string(),
            direction: crate::Direction::Up,
        };
        assert!(not_found.is_migration_not_found());
        assert_eq!(not_found.tag(), Some("x"));
        let ordering = Error::MigrationOrdering {
            tag: "b".to_string(),
            pending: "a".to_string(),
        };
        assert!(ordering.is_migration_ordering());
        assert_eq!(
            ordering.to_string(),
            "MigrationOrdering: `b` was applied out of order: it comes after `a` in \
             definition order, which has not been applied"
        );
        let mismatch = Error::ChecksumMismatch {
            tag: "z".to_string(),
            recorded: "r".to_string(),
            current: "c".to_string(),
        };
        assert!(mismatch.is_checksum_mismatch());
        assert_eq!(mismatch.tag(), Some("z"));
        let empty = Error::EmptyDown {
            tag: "e".to_string(),
        };
        assert!(empty.is_empty_down());
        assert_eq!(empty.tag(), Some("e"));
        let empty = Error::EmptyUp {
            tag: "u".to_string(),
        };
        assert!(empty.is_empty_up() && !empty.is_empty_down());
        assert_eq!(empty.tag(), Some("u"));
        assert!(Error::Path("p".to_string()).is_path());
        assert!(Error::FeatureRequired("sqlite").is_feature_required());
        assert_eq!(Error::Config("c".to_string()).tag(), None);
        let failed = Error::MigrationFailed {
            tag: "t".to_string(),
            direction: crate::Direction::Down,
            source: "boom".into(),
        };
        assert!(failed.is_migration_failed());
        assert!(!failed.is_migration());
        assert_eq!(failed.to_string(), "MigrationFailed: `t` (Down): boom");
        let timeout = Error::LockTimeout {
            timeout: std::time::Duration::from_secs(5),
        };
        assert!(timeout.is_lock_timeout());
        assert_eq!(
            timeout.to_string(),
            "LockTimeout: the migration lock was not acquired within 5s"
        );
    }

    #[test]
    fn driver_errors_are_boxed_and_downcastable() {
        let res: std::result::Result<(), rusqlite::Error> = Err(rusqlite::Error::InvalidQuery);
        let err = res.driver().unwrap_err();
        assert!(err.is_driver());
        assert_eq!(err.to_string(), rusqlite::Error::InvalidQuery.to_string());
        let inner = err.driver_error().expect("driver error");
        assert!(matches!(
            inner.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::InvalidQuery)
        ));
        assert!(Error::Migration("x".to_string()).driver_error().is_none());
    }

    #[test]
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    fn a_callback_error_keeps_its_kind() {
        let own = Error::from_callback(Box::new(Error::Config("c".to_string())));
        assert!(own.is_config(), "{own:?}");
        let other = Error::from_callback("boom".into());
        assert!(other.is_callback() && other.driver_error().is_none());
        assert_eq!(other.to_string(), "boom");
        #[cfg(feature = "sqlite")]
        {
            let driver = Error::from_callback(Box::new(rusqlite::Error::InvalidQuery));
            assert!(driver.is_driver() && driver.driver_error().is_some());
        }
    }

    #[test]
    fn predicates_reject_other_variants() {
        let err = Error::Migration("boom".to_string());
        assert!(err.is_migration());
        assert!(!err.is_config());
        assert!(!err.is_tag());
    }
}
