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
    #[error("MigrationFailed: `{tag}` ({direction}): {source}")]
    MigrationFailed {
        /// Tag of the failed migration
        tag: String,
        /// Direction it was being applied in
        direction: crate::Direction,
        /// The migration's error
        #[source]
        source: crate::BoxError,
    },

    /// A referenced migration could not be found
    #[error("MigrationNotFound: {0}")]
    MigrationNotFound(String),

    /// An applied migration was recorded out of order relative to the
    /// definition order of the available migrations
    #[error("MigrationOrdering: {0}")]
    MigrationOrdering(String),

    /// An already-applied migration's current checksum no longer matches the
    /// checksum recorded when it was applied
    #[error("ChecksumMismatch: {0}")]
    ChecksumMismatch(String),

    /// Failure while running an external command (editor, database shell)
    #[error("ShellCommandError: {0}")]
    ShellCommand(String),

    /// A path could not be interpreted or constructed
    #[error("PathError: {0}")]
    PathError(String),

    /// A migration tag does not conform to naming requirements
    #[error("TagError: {0}")]
    TagError(String),

    /// An unknown database type was specified
    #[error("InvalidDbKind: {0}")]
    InvalidDbKind(String),

    /// The operation requires a database feature that was not enabled at compile time
    #[error("FeatureRequired: this operation requires the `{0}` cargo feature")]
    FeatureRequired(&'static str),

    /// IO error
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// Connection string construction error
    #[error(transparent)]
    UrlParse(#[from] url::ParseError),

    /// Database driver error.
    ///
    /// Holds the driver's own error (`rusqlite::Error`, `postgres::Error`, or
    /// `mysql::Error`), boxed so that driver upgrades don't change this crate's
    /// API. Downcast it to inspect driver details:
    ///
    /// ```rust
    /// # fn check(err: &migrant_lib::Error) {
    /// if let Some(e) = err.driver_error().and_then(|e| e.downcast_ref::<rusqlite::Error>()) {
    ///     eprintln!("sqlite error code: {:?}", e.sqlite_error_code());
    /// }
    /// # }
    /// ```
    #[error(transparent)]
    Driver(Box<dyn std::error::Error + Send + Sync + 'static>),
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
        self.map_err(|e| Error::Driver(Box::new(e)))
    }
}

impl Error {
    /// `true` for [`Error::Driver`]
    pub fn is_driver(&self) -> bool {
        matches!(self, Error::Driver(_))
    }

    /// The underlying database driver error: the boxed error of an
    /// [`Error::Driver`], including one that caused an
    /// [`Error::MigrationFailed`]
    pub fn driver_error(&self) -> Option<&(dyn std::error::Error + Send + Sync + 'static)> {
        match self {
            Error::Driver(e) => Some(e.as_ref()),
            Error::MigrationFailed { source, .. } => {
                source.downcast_ref::<Error>().and_then(Error::driver_error)
            }
            _ => None,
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
        matches!(self, Error::MigrationNotFound(_))
    }

    /// `true` for [`Error::MigrationOrdering`]
    pub fn is_migration_ordering(&self) -> bool {
        matches!(self, Error::MigrationOrdering(_))
    }

    /// `true` for [`Error::ChecksumMismatch`]
    pub fn is_checksum_mismatch(&self) -> bool {
        matches!(self, Error::ChecksumMismatch(_))
    }

    /// `true` for [`Error::ShellCommand`]
    pub fn is_shell_command(&self) -> bool {
        matches!(self, Error::ShellCommand(_))
    }

    /// `true` for [`Error::TagError`]
    pub fn is_tag_error(&self) -> bool {
        matches!(self, Error::TagError(_))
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
        assert!(Error::TagError("dup".to_string()).is_tag_error());
        assert!(Error::MigrationNotFound("x".to_string()).is_migration_not_found());
        assert!(Error::MigrationOrdering("y".to_string()).is_migration_ordering());
        assert!(Error::ChecksumMismatch("z".to_string()).is_checksum_mismatch());
        assert!(Error::FeatureRequired("sqlite").is_feature_required());
        let failed = Error::MigrationFailed {
            tag: "t".to_string(),
            direction: crate::Direction::Down,
            source: "boom".into(),
        };
        assert!(failed.is_migration_failed());
        assert!(!failed.is_migration());
        assert_eq!(failed.to_string(), "MigrationFailed: `t` (Down): boom");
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
    fn predicates_reject_other_variants() {
        let err = Error::Migration("boom".to_string());
        assert!(err.is_migration());
        assert!(!err.is_config());
        assert!(!err.is_tag_error());
    }
}
