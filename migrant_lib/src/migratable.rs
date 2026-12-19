/*!
The `Migratable` trait
*/
use std::fmt;

use crate::connection::ConnConfig;
use crate::errors::*;
use crate::macros::bail;
use crate::migrator::Direction;

mod private {
    /// Sealing marker: only types in this crate that satisfy the blanket impl
    /// below can implement [`MigratableClone`](super::MigratableClone).
    pub trait Sealed {}
}
impl<T: 'static + Migratable + Clone> private::Sealed for T {}

/// Helper trait so boxed `Migratable` trait objects can be cloned.
///
/// This trait is sealed: it is implemented automatically for every
/// `'static + Migratable + Clone` type and cannot be implemented directly.
pub trait MigratableClone: private::Sealed {
    /// Clone into a new boxed trait object
    fn clone_migratable_box(&self) -> Box<dyn Migratable>;
}
impl<T> MigratableClone for T
where
    T: 'static + Migratable + Clone,
{
    fn clone_migratable_box(&self) -> Box<dyn Migratable> {
        Box::new(self.clone())
    }
}

/// The error a [`Migratable`] or function migration returns: any error that can
/// cross threads, boxed. `?` converts most error types (driver errors,
/// `std::io::Error`, `anyhow::Error`, ...) into it.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// A type that can be used to define database migrations.
///
/// Migrations are `Send + Sync`, so a [`Config`](crate::Config) holding them can
/// move to or be shared with other threads.
///
/// ```rust,no_run
/// use migrant_lib::{BoxError, ConnConfig, Migratable};
///
/// /// A migration whose SQL is rendered from a template at run time
/// #[derive(Clone)]
/// struct Grant {
///     tag: String,
///     role: String,
/// }
///
/// impl Migratable for Grant {
///     fn apply_up(&self, conn: ConnConfig) -> Result<(), BoxError> {
///         conn.execute(&format!("grant select on users to {};", self.role))?;
///         Ok(())
///     }
///     fn tag(&self) -> &str {
///         &self.tag
///     }
/// }
/// ```
pub trait Migratable: MigratableClone + Send + Sync {
    /// Define functionality that runs for `up` migrations.
    ///
    /// `conn` runs on the migrator's connection, inside the migration's
    /// transaction when [`use_transaction`](Migratable::use_transaction) is `true`.
    fn apply_up(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        let _ = conn;
        Ok(())
    }

    /// Define functionality that runs for `down` migrations.
    ///
    /// `conn` runs on the migrator's connection, inside the migration's
    /// transaction when [`use_transaction`](Migratable::use_transaction) is `true`.
    fn apply_down(&self, conn: ConnConfig<'_>) -> std::result::Result<(), BoxError> {
        let _ = conn;
        Ok(())
    }

    /// A unique identifying tag
    fn tag(&self) -> &str;

    /// A fingerprint of this migration's up-direction SQL, recorded in the
    /// `checksum` column of `__migrant_migrations` when the migration is applied.
    ///
    /// [`FileMigration`](crate::FileMigration) and
    /// [`EmbeddedMigration`](crate::EmbeddedMigration) return the lowercase hex
    /// sha256 of the SQL with `\r\n` line endings hashed as `\n` and a leading
    /// byte-order mark dropped, so it does not depend on how git checked the file
    /// out.
    ///
    /// Defaults to `None`. Programmatic migrations (`FnMigration` and custom
    /// implementations) have no SQL to hash, so they store NULL by design.
    fn checksum(&self) -> Option<String> {
        None
    }

    /// Optional migration description. Defaults to `Migratable::tag`
    fn description(&self, _: Direction) -> String {
        self.tag().to_owned()
    }

    /// Whether the migrator should wrap this migration's application in the
    /// given `direction`, together with its bookkeeping row (the insert/delete
    /// in `__migrant_migrations`), in a single database transaction so the two
    /// commit or roll back together.
    ///
    /// Defaults to `true` for both directions, which covers work done through the
    /// [`ConnConfig`] passed to `apply_up`/`apply_down`. Override to return
    /// `false` for a direction the migrator cannot meaningfully wrap in one
    /// transaction on its own connection -- for example a migration that opens
    /// its own connection (an [`FnMigration`](crate::FnMigration) returns `false`
    /// unless built with `in_transaction()`), or statements a backend refuses to
    /// run inside a transaction block (e.g. Postgres `CREATE INDEX CONCURRENTLY`
    /// or `ALTER TYPE ... ADD VALUE`). See `no_transaction` and the
    /// `-- migrant:no-transaction` file directive on
    /// [`EmbeddedMigration`](crate::EmbeddedMigration) and
    /// [`FileMigration`](crate::FileMigration).
    ///
    /// Note: MySQL/MariaDB commit DDL implicitly, so transactional wrapping
    /// there only makes pure-DML migrations atomic; DDL cannot be rolled back
    /// regardless of this setting.
    fn use_transaction(&self, direction: Direction) -> bool {
        let _ = direction;
        true
    }

    /// Whether this migration re-runs its up-direction every time its
    /// [`checksum`](Migratable::checksum) changes, instead of applying exactly
    /// once.
    ///
    /// Defaults to `false` (a versioned migration). A repeatable migration is
    /// re-run whenever its current checksum differs from the one recorded in
    /// `__migrant_migrations`, which suits idempotent data work (seeding,
    /// backfills, refreshing views) rather than one-time schema versioning.
    /// [`EmbeddedMigration`](crate::EmbeddedMigration) and
    /// [`FileMigration`](crate::FileMigration) declare it with their
    /// `repeatable()` builder method or a `-- migrant:repeatable` directive in
    /// their up-SQL.
    ///
    /// A repeatable migration must report a `checksum` (there is otherwise no
    /// way to tell that it changed) and must not define a down direction; both
    /// are rejected when the migration set is registered.
    ///
    /// Named `is_repeatable` because `EmbeddedMigration`/`FileMigration` expose
    /// a `repeatable()` *builder* method, mirroring the
    /// `no_transaction()`/[`use_transaction`](Migratable::use_transaction)
    /// split.
    fn is_repeatable(&self) -> bool {
        false
    }

    /// Whether this migration has something to run in the up direction.
    ///
    /// Defaults to `true`. An `Up` run fails with
    /// [`Error::EmptyUp`](crate::Error::EmptyUp) at a migration that returns
    /// `false`, unless [`allow_empty_up`](crate::Migrator::allow_empty_up) is
    /// set. [`FileMigration`](crate::FileMigration),
    /// [`EmbeddedMigration`](crate::EmbeddedMigration), and
    /// [`FnMigration`](crate::FnMigration) decide it as they do
    /// [`defines_down`](Migratable::defines_down).
    fn defines_up(&self) -> bool {
        true
    }

    /// Whether this migration has something to run in the down direction.
    ///
    /// Defaults to `false`, so return `true` when implementing
    /// [`apply_down`](Migratable::apply_down). A `Down` run fails with
    /// [`Error::EmptyDown`](crate::Error::EmptyDown) at a migration that returns
    /// `false`, unless
    /// [`allow_empty_down`](crate::Migrator::allow_empty_down) is set.
    ///
    /// [`FileMigration`](crate::FileMigration) and
    /// [`EmbeddedMigration`](crate::EmbeddedMigration) return `true` when their
    /// down-SQL is more than whitespace, so a comment is enough to say there is
    /// nothing to undo. [`FnMigration`](crate::FnMigration) returns `true` when
    /// it has a down function, including `noop`.
    ///
    /// A [`repeatable`](Migratable::is_repeatable) migration must return
    /// `false`, since a `Down` run never selects one.
    fn defines_down(&self) -> bool {
        false
    }
}

/// Reject migration sets that declare a combination the migrator cannot honor.
///
/// A repeatable migration must have a checksum to compare against the recorded
/// one, and must not define a down direction it would never run. Checked when
/// an explicit set is registered with
/// [`Config::use_migrations`](crate::Config::use_migrations) and again when the
/// migrator loads the available set, so file-discovered migrations declaring
/// `-- migrant:repeatable` are covered too.
pub(crate) fn validate_migrations(migrations: &[Box<dyn Migratable>]) -> Result<()> {
    for migration in migrations {
        if !migration.is_repeatable() {
            continue;
        }
        let tag = migration.tag();
        if migration.checksum().is_none() {
            bail!(
                Migration,
                "Repeatable migration `{}` has no checksum, so a change to it \
                 could never be detected. Check that its up-SQL is set and, for \
                 a file migration, that the up file exists and is readable. \
                 Programmatic migrations have no SQL to hash and cannot be \
                 repeatable.",
                tag
            )
        }
        if migration.defines_down() {
            bail!(
                Migration,
                "Repeatable migration `{}` defines a down direction, which would \
                 never run: repeatable migrations are forward-only. Remove the \
                 down direction (for a file migration, delete its `down.sql`), or \
                 drop the repeatable declaration.",
                tag
            )
        }
    }
    Ok(())
}

impl Clone for Box<dyn Migratable> {
    fn clone(&self) -> Box<dyn Migratable> {
        self.clone_migratable_box()
    }
}

impl fmt::Debug for Box<dyn Migratable> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Migration: {}", self.tag())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::{noop, EmbeddedMigration, FnMigration};

    // REPEAT-7
    #[test]
    fn a_repeatable_migration_without_a_checksum_is_rejected() {
        // A repeatable migration with no up-SQL has nothing to hash, so a
        // change to it could never be detected.
        let migrations = vec![EmbeddedMigration::with_tag("seed").repeatable().boxed()];
        match validate_migrations(&migrations) {
            Err(Error::Migration(msg)) => {
                assert!(msg.contains("seed"), "message should name the tag: {msg}");
                assert!(
                    msg.contains("checksum"),
                    "message should explain the missing checksum: {msg}"
                );
            }
            other => panic!("expected Error::Migration, got: {other:?}"),
        }
    }

    // REPEAT-7
    #[test]
    fn a_programmatic_migration_cannot_be_repeatable() {
        // `FnMigration` has no SQL to hash. It reports `is_repeatable() ==
        // false` by default, so the set is valid; a custom `Migratable` that
        // returns `true` without a checksum is what the check catches.
        #[derive(Clone)]
        struct AlwaysRepeatable;
        impl Migratable for AlwaysRepeatable {
            fn tag(&self) -> &str {
                "custom"
            }
            fn is_repeatable(&self) -> bool {
                true
            }
        }

        let programmatic = vec![FnMigration::with_tag("f").up(noop).boxed()];
        validate_migrations(&programmatic).expect("a non-repeatable FnMigration is fine");

        let custom: Vec<Box<dyn Migratable>> = vec![Box::new(AlwaysRepeatable)];
        assert!(
            validate_migrations(&custom).is_err(),
            "a checksum-less custom migration cannot be repeatable"
        );
    }

    // REPEAT-4
    #[test]
    fn a_repeatable_migration_with_a_down_is_rejected() {
        let migrations = vec![EmbeddedMigration::with_tag("seed")
            .repeatable()
            .up("select 1;")
            .down("select -1;")
            .boxed()];
        match validate_migrations(&migrations) {
            Err(Error::Migration(msg)) => {
                assert!(msg.contains("seed"), "message should name the tag: {msg}");
                assert!(
                    msg.contains("down"),
                    "message should explain the down direction: {msg}"
                );
            }
            other => panic!("expected Error::Migration, got: {other:?}"),
        }
    }

    #[test]
    fn valid_sets_pass() {
        let migrations = vec![
            EmbeddedMigration::with_tag("a")
                .up("select 1;")
                .down("select -1;")
                .boxed(),
            // Repeatable: up-SQL to hash, and no down direction.
            EmbeddedMigration::with_tag("seed")
                .repeatable()
                .up("select 2;")
                .boxed(),
        ];
        validate_migrations(&migrations).expect("a well-formed set must pass");
    }
}
