/*!
The database context passed to migrations
*/
use crate::errors::*;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::migratable::BoxError;
use crate::{Config, DbKind};

/// The database a migration is applied to.
///
/// Passed to [`Migratable::apply_up`](crate::Migratable::apply_up) /
/// [`apply_down`](crate::Migratable::apply_down) and to [`FnMigration`](crate::FnMigration)
/// functions. Its methods run on the migrator's own connection, so when the
/// migrator wraps the migration in a transaction (see
/// [`Migratable::use_transaction`](crate::Migratable::use_transaction)) that work
/// commits or rolls back together with the migration's bookkeeping row:
///
/// - [`execute`](ConnConfig::execute) runs a batch of SQL statements on any backend.
/// - [`with_sqlite_connection`](ConnConfig::with_sqlite_connection),
///   [`with_postgres_client`](ConnConfig::with_postgres_client), and
///   [`with_mysql_conn`](ConnConfig::with_mysql_conn) hand out the driver's own
///   connection for queries.
///
/// [`connect_string`](ConnConfig::connect_string) and
/// [`database_path`](ConnConfig::database_path) are still available for opening a
/// separate connection, which runs outside the migrator's transaction.
///
/// *Note:* the `with_*` methods hold the connection for the duration of the
/// closure. Use the connection the closure is given: calling `execute` or another
/// `with_*` method from inside it returns [`Error::Config`].
#[derive(Debug, Clone, Copy)]
pub struct ConnConfig<'a> {
    config: &'a Config,
}

impl<'a> ConnConfig<'a> {
    pub(crate) fn new(config: &'a Config) -> Self {
        Self { config }
    }

    /// The `Config` being migrated
    pub fn config(&self) -> &'a Config {
        self.config
    }

    /// Return the database type
    pub fn database_type(&self) -> DbKind {
        self.config.database_type()
    }

    /// Return a connection string for postgres or mysql
    pub fn connect_string(&self) -> Result<String> {
        self.config.connect_string()
    }

    /// Return a sqlite database path.
    /// In-memory databases return `:memory:`; use
    /// [`with_sqlite_connection`](ConnConfig::with_sqlite_connection) to operate on them.
    pub fn database_path(&self) -> Result<std::path::PathBuf> {
        self.config.database_path()
    }

    /// Execute a batch of SQL statements on the migrator's connection. A leading
    /// UTF-8 byte-order mark is dropped.
    ///
    /// ```rust,no_run
    /// fn add_index(conn: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    ///     conn.execute("create index users_name on users (name);")?;
    ///     Ok(())
    /// }
    /// ```
    pub fn execute(&self, sql: &str) -> Result<()> {
        self.config.execute_sql(sql)
    }

    /// Return a shared handle to the live sqlite connection.
    ///
    /// This is the same connection used to apply migrations, so it works for
    /// in-memory (`:memory:`) databases as well as file-backed ones.
    ///
    /// Unlock it before calling another `ConnConfig` method, which waits for it.
    /// [`with_sqlite_connection`](ConnConfig::with_sqlite_connection) returns an
    /// error there instead.
    #[cfg(feature = "sqlite")]
    pub fn sqlite_connection(
        &self,
    ) -> Result<std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>> {
        self.config.sqlite_connection()
    }

    /// Run `f` with the migrator's sqlite connection.
    ///
    /// ```rust,no_run
    /// fn add_data(conn: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    ///     conn.with_sqlite_connection(|conn| {
    ///         conn.execute("insert into users (name) values (?1)", ["me"])?;
    ///         Ok(())
    ///     })
    /// }
    /// ```
    #[cfg(feature = "sqlite")]
    pub fn with_sqlite_connection<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> std::result::Result<T, BoxError>,
    ) -> std::result::Result<T, BoxError> {
        self.config.with_raw_conn(|conn| match conn {
            crate::drivers::DbConnection::Sqlite(sqlite) => {
                let handle = sqlite.handle();
                let conn = handle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                f(&conn)
            }
            #[allow(unreachable_patterns)]
            _ => Err(self.wrong_backend("sqlite").into()),
        })
    }

    /// Run `f` with the migrator's postgres client.
    ///
    /// ```rust,no_run
    /// fn backfill(conn: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    ///     conn.with_postgres_client(|client| {
    ///         for row in client.query("select id from users where slug is null", &[])? {
    ///             let id: i32 = row.get(0);
    ///             client.execute("update users set slug = $1 where id = $2", &[&id.to_string(), &id])?;
    ///         }
    ///         Ok(())
    ///     })
    /// }
    /// ```
    #[cfg(feature = "postgres")]
    pub fn with_postgres_client<T>(
        &self,
        f: impl FnOnce(&mut postgres::Client) -> std::result::Result<T, BoxError>,
    ) -> std::result::Result<T, BoxError> {
        self.config.with_raw_conn(|conn| match conn {
            crate::drivers::DbConnection::Postgres(pg) => f(&mut pg.client),
            #[allow(unreachable_patterns)]
            _ => Err(self.wrong_backend("postgres").into()),
        })
    }

    /// Run `f` with the migrator's mysql connection.
    ///
    /// ```rust,no_run
    /// fn backfill(conn: migrant_lib::ConnConfig) -> Result<(), migrant_lib::BoxError> {
    ///     use migrant_lib::mysql::prelude::Queryable;
    ///     conn.with_mysql_conn(|conn| {
    ///         conn.exec_drop("update users set active = ? where active is null", (1,))?;
    ///         Ok(())
    ///     })
    /// }
    /// ```
    #[cfg(feature = "mysql")]
    pub fn with_mysql_conn<T>(
        &self,
        f: impl FnOnce(&mut mysql::Conn) -> std::result::Result<T, BoxError>,
    ) -> std::result::Result<T, BoxError> {
        self.config.with_raw_conn(|conn| match conn {
            crate::drivers::DbConnection::MySql(my) => f(&mut my.conn),
            #[allow(unreachable_patterns)]
            _ => Err(self.wrong_backend("mysql").into()),
        })
    }

    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    fn wrong_backend(&self, wanted: &str) -> Error {
        Error::Config(format!(
            "Cannot get a {} connection for database-type: {}",
            wanted,
            self.database_type()
        ))
    }
}
