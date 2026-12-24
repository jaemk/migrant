/*!
Connecting with a function of the application, instead of by the settings
*/
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use super::Config;
#[cfg(feature = "mysql")]
use crate::drivers::mysql::MySqlConn;
#[cfg(feature = "postgres")]
use crate::drivers::pg::PgConn;
#[cfg(feature = "sqlite")]
use crate::drivers::sqlite::SqliteConn;
use crate::drivers::DbConnection;
use crate::errors::*;
use crate::migratable::BoxError;
use crate::DbKind;

type ConnectResult<T> = std::result::Result<T, BoxError>;
type Connect<T> = Arc<Mutex<dyn FnMut() -> ConnectResult<T> + Send>>;

/// The application's function, by the kind of connection that it returns
#[derive(Clone)]
pub(crate) enum Connector {
    #[cfg(feature = "sqlite")]
    Sqlite(Connect<rusqlite::Connection>),
    #[cfg(feature = "postgres")]
    Postgres(Connect<postgres::Client>),
    #[cfg(feature = "mysql")]
    MySql(Connect<mysql::Conn>),
}

impl fmt::Debug for Connector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Connector({})", self.kind())
    }
}

impl Connector {
    fn kind(&self) -> DbKind {
        match self {
            #[cfg(feature = "sqlite")]
            Connector::Sqlite(_) => DbKind::Sqlite,
            #[cfg(feature = "postgres")]
            Connector::Postgres(_) => DbKind::Postgres,
            #[cfg(feature = "mysql")]
            Connector::MySql(_) => DbKind::MySql,
        }
    }

    /// Connect, with the bookkeeping in `table`
    pub(crate) fn connect(&self, table: String) -> Result<DbConnection> {
        Ok(match self {
            #[cfg(feature = "sqlite")]
            Connector::Sqlite(connect) => {
                DbConnection::Sqlite(SqliteConn::from_connection(call(connect)?)?.with_table(table))
            }
            #[cfg(feature = "postgres")]
            Connector::Postgres(connect) => DbConnection::Postgres(Box::new(
                PgConn::from_client(call(connect)?)?.with_table(table),
            )),
            #[cfg(feature = "mysql")]
            Connector::MySql(connect) => DbConnection::MySql(Box::new(
                MySqlConn::from_conn(call(connect)?)?.with_table(table),
            )),
        })
    }
}

fn call<T>(connect: &Connect<T>) -> Result<T> {
    let mut connect = connect.lock().unwrap_or_else(PoisonError::into_inner);
    connect().map_err(|error| match error.downcast::<Error>() {
        Ok(error) => *error,
        Err(error) => Error::Driver {
            error,
            line: None,
            statement: None,
        },
    })
}

/// For a connection that the settings can't describe, or that the application
/// already has.
///
/// The function is called each time the `Config` has to connect: on first use,
/// again after the connection was lost, and on a server database after each
/// `*_async` method, which closes it. The settings must be for the same kind of
/// database, and say where the migrations are and which table records them. Their
/// connection details are not used, except by a migration that reads them from its
/// [`ConnConfig`](crate::ConnConfig).
///
/// The connection must not have a transaction open, which is an
/// [`Error::Config`]. An error from the function is returned as
/// [`Error::Driver`]. These methods return an [`Error::Config`] if the settings
/// are for another kind of database.
impl Config {
    /// Connect to sqlite with `connect`, e.g. to set a key or load an extension
    /// first. The connection is kept for the life of the `Config` and its clones,
    /// and [`sqlite_connection`](Config::sqlite_connection) shares it.
    ///
    /// ```rust,no_run
    /// # fn run(settings: migrant_lib::Settings) -> Result<(), migrant_lib::BoxError> {
    /// let config = migrant_lib::Config::with_settings(settings).connect_sqlite_with(|| {
    ///     let conn = rusqlite::Connection::open("app.db")?;
    ///     conn.execute_batch("pragma foreign_keys = on;")?;
    ///     Ok(conn)
    /// })?;
    /// # let _ = config;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "sqlite")]
    pub fn connect_sqlite_with<F>(self, connect: F) -> Result<Config>
    where
        F: FnMut() -> ConnectResult<rusqlite::Connection> + Send + 'static,
    {
        self.with_connector(Connector::Sqlite(Arc::new(Mutex::new(connect))))
    }

    /// Connect to postgres with `connect`, e.g. for a TLS setup that the settings
    /// can't describe, or to change the session first.
    ///
    /// ```rust,no_run
    /// # fn run(settings: migrant_lib::Settings, url: String) -> migrant_lib::Result<()> {
    /// use migrant_lib::postgres::{Client, NoTls};
    ///
    /// let config = migrant_lib::Config::with_settings(settings).connect_postgres_with(move || {
    ///     let mut client = Client::connect(&url, NoTls)?;
    ///     client.batch_execute("set role app_owner")?;
    ///     Ok(client)
    /// })?;
    /// # let _ = config;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// To run on a client that you have, return it the first time, and get it back
    /// with [`take_postgres_client`](Config::take_postgres_client):
    ///
    /// ```rust,no_run
    /// # fn run(
    /// #     settings: migrant_lib::Settings,
    /// #     client: migrant_lib::postgres::Client,
    /// # ) -> migrant_lib::Result<()> {
    /// let mut client = Some(client);
    /// let config = migrant_lib::Config::with_settings(settings)
    ///     .connect_postgres_with(move || client.take().ok_or("the connection was lost".into()))?;
    /// migrant_lib::Migrator::with_config(&config).apply()?;
    /// let client = config.take_postgres_client()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "postgres")]
    pub fn connect_postgres_with<F>(self, connect: F) -> Result<Config>
    where
        F: FnMut() -> ConnectResult<postgres::Client> + Send + 'static,
    {
        self.with_connector(Connector::Postgres(Arc::new(Mutex::new(connect))))
    }

    /// Connect to mysql with `connect`, as
    /// [`connect_postgres_with`](Config::connect_postgres_with) does to postgres.
    /// The connection needs a default database, and has `autocommit` turned on.
    ///
    /// ```rust,no_run
    /// # fn run(settings: migrant_lib::Settings) -> migrant_lib::Result<()> {
    /// use migrant_lib::mysql::{prelude::Queryable, Conn, Opts};
    ///
    /// let config = migrant_lib::Config::with_settings(settings).connect_mysql_with(|| {
    ///     let mut conn = Conn::new(Opts::from_url("mysql://user@localhost/app")?)?;
    ///     conn.query_drop("set time_zone = '+00:00'")?;
    ///     Ok(conn)
    /// })?;
    /// # let _ = config;
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "mysql")]
    pub fn connect_mysql_with<F>(self, connect: F) -> Result<Config>
    where
        F: FnMut() -> ConnectResult<mysql::Conn> + Send + 'static,
    {
        self.with_connector(Connector::MySql(Arc::new(Mutex::new(connect))))
    }

    /// This config with `connector`, and without the connection that it shares
    /// with its clones
    pub(super) fn with_connector(mut self, connector: Connector) -> Result<Config> {
        if self.database_type() != connector.kind() {
            return Err(Error::Config(format!(
                "Cannot use a {} connection for database-type: {}",
                connector.kind(),
                self.database_type()
            )));
        }
        self.connector = Some(connector);
        self.conn = Arc::default();
        Ok(self)
    }
}

/// To go on with a server connection without the `Config`
#[cfg(any(feature = "postgres", feature = "mysql"))]
impl Config {
    /// Take the live postgres client out of this `Config` and its clones, or
    /// `None` if they are not connected. Their next use connects again.
    ///
    /// Waits for a run on another thread to end. Within a run, or a
    /// [`with_postgres_client`](Config::with_postgres_client) closure, it is an
    /// [`Error::Config`].
    #[cfg(feature = "postgres")]
    pub fn take_postgres_client(&self) -> Result<Option<postgres::Client>> {
        self.check_kind(DbKind::Postgres)?;
        Ok(match self.take_connection()? {
            Some(DbConnection::Postgres(pg)) => Some(pg.client),
            _ => None,
        })
    }

    /// Take the live mysql connection out of this `Config` and its clones, as
    /// [`take_postgres_client`](Config::take_postgres_client) does for postgres
    #[cfg(feature = "mysql")]
    pub fn take_mysql_conn(&self) -> Result<Option<mysql::Conn>> {
        self.check_kind(DbKind::MySql)?;
        Ok(match self.take_connection()? {
            Some(DbConnection::MySql(my)) => Some(my.conn),
            _ => None,
        })
    }

    fn take_connection(&self) -> Result<Option<DbConnection>> {
        let _running = self.start_run(None)?;
        let conn = self.conn.hold()?.take();
        if conn.is_some() {
            self.conn.bump_generation();
        }
        Ok(conn)
    }
}
