/*!
Lending the live driver connection to application and migration code
*/
use super::Config;
use crate::drivers::DbConnection;
use crate::errors::*;
use crate::migratable::BoxError;
use crate::DbKind;

/// What the function that uses the connection returns
type LendResult<T> = std::result::Result<T, BoxError>;

/// For application code. A server connection whose transaction failed is rolled
/// back, so the next use doesn't fail too.
///
/// An error of the driver's own is returned as [`Error::Driver`], an [`Error`] as
/// it is, and any other as [`Error::Callback`].
impl Config {
    /// Run `f` with the live sqlite connection, the one migrations are applied
    /// on, connecting first if necessary. `f` can't use the `Config` itself to
    /// reach the database: that returns [`Error::Config`].
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// let n: i64 = config.with_sqlite_connection(|conn| {
    ///     Ok(conn.query_row("select count(*) from users", [], |row| row.get(0))?)
    /// })?;
    /// # let _ = n;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "sqlite")]
    pub fn with_sqlite_connection<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> LendResult<T>,
    ) -> Result<T> {
        self.lend_sqlite(f)
    }

    /// Run `f` with the live postgres client, the one migrations are applied on,
    /// connecting first if necessary. `f` can't use the `Config` itself to reach
    /// the database: that returns [`Error::Config`].
    ///
    /// Like every method that touches the database, this blocks, and panics on a
    /// tokio runtime thread.
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// let n: i64 = config.with_postgres_client(|client| {
    ///     Ok(client.query_one("select count(*) from users", &[])?.get(0))
    /// })?;
    /// # let _ = n;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "postgres")]
    pub fn with_postgres_client<T>(
        &self,
        f: impl FnOnce(&mut postgres::Client) -> LendResult<T>,
    ) -> Result<T> {
        self.recover_after(self.lend_postgres(f))
    }

    /// Run `f` with the live mysql connection, the one migrations are applied
    /// on, connecting first if necessary. `f` can't use the `Config` itself to
    /// reach the database: that returns [`Error::Config`].
    ///
    /// ```rust,no_run
    /// # fn run(config: &migrant_lib::Config) -> migrant_lib::Result<()> {
    /// use migrant_lib::mysql::prelude::Queryable;
    /// let n: Option<i64> =
    ///     config.with_mysql_conn(|conn| Ok(conn.query_first("select count(*) from users")?))?;
    /// # let _ = n;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "mysql")]
    pub fn with_mysql_conn<T>(
        &self,
        f: impl FnOnce(&mut mysql::Conn) -> LendResult<T>,
    ) -> Result<T> {
        self.recover_after(self.lend_mysql(f))
    }

    /// Roll back after a failure, unless the migrator has a transaction open,
    /// which is its own to roll back
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    fn recover_after<T>(&self, res: Result<T>) -> Result<T> {
        if res.is_err() && !self.conn.in_transaction() {
            self.rollback_if_connected();
        }
        res
    }
}

/// For migrations, through [`ConnConfig`](crate::ConnConfig). The migrator rolls
/// back a failure itself.
impl Config {
    #[cfg(feature = "sqlite")]
    pub(crate) fn lend_sqlite<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> LendResult<T>,
    ) -> Result<T> {
        self.check_kind(DbKind::Sqlite)?;
        self.with_raw_conn(|conn| match conn {
            DbConnection::Sqlite(sqlite) => {
                let handle = sqlite.handle();
                let conn = handle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                f(&conn)
            }
            #[allow(unreachable_patterns)]
            _ => unreachable!("the database type was checked"),
        })
        .map_err(Error::from_callback)
    }

    #[cfg(feature = "postgres")]
    pub(crate) fn lend_postgres<T>(
        &self,
        f: impl FnOnce(&mut postgres::Client) -> LendResult<T>,
    ) -> Result<T> {
        self.check_kind(DbKind::Postgres)?;
        self.with_raw_conn(|conn| match conn {
            DbConnection::Postgres(pg) => f(&mut pg.client),
            #[allow(unreachable_patterns)]
            _ => unreachable!("the database type was checked"),
        })
        .map_err(Error::from_callback)
    }

    #[cfg(feature = "mysql")]
    pub(crate) fn lend_mysql<T>(
        &self,
        f: impl FnOnce(&mut mysql::Conn) -> LendResult<T>,
    ) -> Result<T> {
        self.check_kind(DbKind::MySql)?;
        self.with_raw_conn(|conn| match conn {
            DbConnection::MySql(my) => f(&mut my.conn),
            #[allow(unreachable_patterns)]
            _ => unreachable!("the database type was checked"),
        })
        .map_err(Error::from_callback)
    }

    pub(super) fn check_kind(&self, wanted: DbKind) -> Result<()> {
        if self.database_type() == wanted {
            return Ok(());
        }
        Err(Error::Config(format!(
            "Cannot get a {} connection for database-type: {}",
            wanted,
            self.database_type()
        )))
    }
}
