/*!
Database drivers

Each enabled backend provides a connection type holding a live database
connection. All migration-table operations go through [`DbConnection`],
which is lazily established by [`Config`](crate::Config) and kept alive
for the life of the config (and all of its clones).
*/
use std::borrow::Cow;
use std::fmt;
use std::time::{Duration, Instant};

use log::info;

use crate::config::Config;
use crate::errors::*;
use crate::DbKind;

#[allow(dead_code)] // per-backend statements are unused when their feature is disabled
pub(crate) mod sql {
    // The bookkeeping table carries, besides the migration `tag`: a surrogate
    // `id` whose ascending order is the authoritative recorded application
    // order, an optional `checksum` (lowercase hex sha256 of the up-direction
    // SQL, NULL for programmatic migrations that have no SQL to hash), an
    // `applied_at` timestamp populated by the column default, and `is_repeatable`
    // marking rows that record a repeatable migration (re-run on every checksum
    // change). The column is named `is_repeatable` rather than `repeatable`
    // because the latter is a keyword on both postgres and mysql.
    pub static PG_CREATE_TABLE: &str = "create table __migrant_migrations(id serial primary key, tag text unique not null, checksum text, applied_at timestamptz not null default now(), is_repeatable boolean not null default false);";
    // Sqlite uses `0`/`1` rather than the `false`/`true` keywords, which its
    // parser only gained in 3.23.0. `migrant_lib` links whatever libsqlite3 the
    // consumer provides (its rusqlite dependency is not `bundled`), so the
    // portable spelling is the safe one.
    pub static SQLITE_CREATE_TABLE: &str = "create table __migrant_migrations(id integer primary key autoincrement, tag text unique not null, checksum text, applied_at timestamp not null default current_timestamp, is_repeatable boolean not null default 0);";
    pub static MYSQL_CREATE_TABLE: &str = "create table if not exists __migrant_migrations(id integer primary key auto_increment, tag varchar(512) unique not null, checksum text null, applied_at timestamp not null default current_timestamp, is_repeatable boolean not null default false);";

    // Recorded application order is authoritative, so order by the surrogate id.
    // Each row carries the tag, its recorded checksum (NULL for programmatic
    // migrations), and whether it records a repeatable migration. Checksum drift
    // of an already-applied versioned migration is detected by comparing the
    // recorded checksum against the migration's current one; for a repeatable
    // row the same difference is instead the signal to re-run.
    // `applied_at` is read as integer unix seconds so every backend decodes it
    // the same way. The pg column is `timestamptz`, and sqlite and mysql store
    // `current_timestamp` in UTC, which `strftime('%s')` and `unix_timestamp`
    // read as UTC.
    pub static GET_MIGRATIONS_PG: &str = "select tag, checksum, is_repeatable, extract(epoch from applied_at)::bigint from __migrant_migrations order by id;";
    pub static GET_MIGRATIONS_SQLITE: &str = "select tag, checksum, is_repeatable, cast(strftime('%s', applied_at) as integer) from __migrant_migrations order by id;";
    pub static GET_MIGRATIONS_MYSQL: &str = "select tag, checksum, is_repeatable, cast(unix_timestamp(applied_at) as signed) from __migrant_migrations order by id;";
    pub static INSERT_MIGRATION_PG_SQLITE: &str =
        "insert into __migrant_migrations (tag, checksum, is_repeatable) values ($1, $2, $3)";
    pub static REMOVE_MIGRATION_PG_SQLITE: &str = "delete from __migrant_migrations where tag = $1";
    pub static INSERT_MIGRATION_MYSQL: &str =
        "insert into __migrant_migrations (tag, checksum, is_repeatable) values (?, ?, ?)";
    pub static REMOVE_MIGRATION_MYSQL: &str = "delete from __migrant_migrations where tag = ?";

    // Rename a recorded tag in place (legacy truncated tag -> full tag), keeping
    // the row's id, checksum and application order.
    pub static RENAME_TAG_PG_SQLITE: &str =
        "update __migrant_migrations set tag = $1 where tag = $2";
    pub static RENAME_TAG_MYSQL: &str = "update __migrant_migrations set tag = ? where tag = ?";

    // Replace the recorded checksum alone, to accept a change to an applied
    // migration.
    pub static SET_CHECKSUM_PG_SQLITE: &str =
        "update __migrant_migrations set checksum = $1 where tag = $2";
    pub static SET_CHECKSUM_MYSQL: &str =
        "update __migrant_migrations set checksum = ? where tag = ?";

    // A repeatable migration keeps one row, updated in place on each re-run, so
    // its `id` (and therefore recorded application order) is preserved.
    // `applied_at` is refreshed explicitly because the column default only
    // applies on insert. `is_repeatable` is set rather than left alone so a row
    // first recorded for a versioned migration becomes correctly marked once
    // that migration is declared repeatable; only a repeatable re-run takes
    // this path.
    pub static UPDATE_MIGRATION_PG: &str = "update __migrant_migrations set checksum = $1, applied_at = now(), is_repeatable = true where tag = $2";
    pub static UPDATE_MIGRATION_SQLITE: &str = "update __migrant_migrations set checksum = $1, applied_at = current_timestamp, is_repeatable = 1 where tag = $2";
    pub static UPDATE_MIGRATION_MYSQL: &str = "update __migrant_migrations set checksum = ?, applied_at = current_timestamp, is_repeatable = true where tag = ?";

    // Column listings, empty for a missing table, used to detect that and a
    // table created by an older version (0.x through 1.0.0-rc.2 created a
    // single nullable `tag` column). `to_regclass` resolves the table through
    // the session's `search_path`, the same way every other statement names it,
    // so a table of the same name in another schema is not mistaken for this
    // one.
    pub static PG_TABLE_COLUMNS: &str = "select version(), array(select attname::text from pg_attribute where attrelid = to_regclass('__migrant_migrations') and attnum > 0 and not attisdropped);";
    pub static SQLITE_TABLE_COLUMNS: &str = "pragma table_info(__migrant_migrations);";
    pub static MYSQL_TABLE_COLUMNS: &str = "select column_name from information_schema.columns where table_name = '__migrant_migrations' and table_schema = database();";

    // Per-column additions for upgrading a table from an older version. Adding
    // the serial / auto_increment `id` numbers the existing rows in storage
    // order, which for the insert-and-delete-only legacy table is insertion
    // order.
    pub static PG_ADD_COLUMNS: [(&str, &str); 4] = [
        ("id", "alter table __migrant_migrations add column id serial primary key;"),
        ("checksum", "alter table __migrant_migrations add column checksum text;"),
        ("applied_at", "alter table __migrant_migrations add column applied_at timestamptz not null default now();"),
        ("is_repeatable", "alter table __migrant_migrations add column is_repeatable boolean not null default false;"),
    ];
    pub static PG_TIGHTEN_TAG: &str = "delete from __migrant_migrations where tag is null; alter table __migrant_migrations alter column tag set not null;";
    pub static MYSQL_ADD_COLUMNS: [(&str, &str); 4] = [
        ("id", "alter table __migrant_migrations add column id integer not null auto_increment primary key first;"),
        ("checksum", "alter table __migrant_migrations add column checksum text null;"),
        ("applied_at", "alter table __migrant_migrations add column applied_at timestamp not null default current_timestamp;"),
        ("is_repeatable", "alter table __migrant_migrations add column is_repeatable boolean not null default false;"),
    ];
    pub static MYSQL_TIGHTEN_TAG: [&str; 2] = [
        "delete from __migrant_migrations where tag is null;",
        "alter table __migrant_migrations modify column tag varchar(512) not null;",
    ];
}

/// Split the params `is_key` matches out of a URL connection string, returning
/// the last one's value
#[cfg(any(feature = "postgres", feature = "mysql"))]
fn split_param(conn_str: &str, is_key: impl Fn(&str) -> bool) -> Result<(String, Option<String>)> {
    let mut url = url::Url::parse(conn_str)
        .map_err(|e| crate::macros::err!(Config, "Invalid connection string: {}", e))?;
    let mut found = None;
    let rest = url
        .query_pairs()
        .filter_map(|(key, value)| {
            if is_key(&key) {
                found = Some(value.into_owned());
                None
            } else {
                Some((key.into_owned(), value.into_owned()))
            }
        })
        .collect::<Vec<_>>();
    crate::util::set_params(&mut url, rest);
    Ok((url.into(), found))
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn read_root_cert(path: &std::path::Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| {
        crate::macros::err!(
            Config,
            "Unable to read ssl_cert_file {}: {}",
            path.display(),
            e
        )
    })
}

/// The bookkeeping table's default name. The statements in [`sql`] are
/// written against it and [`render`]ed with the configured name.
pub(crate) const DEFAULT_TABLE: &str = "__migrant_migrations";

/// A [`sql`] statement with the bookkeeping table renamed to `table`, which
/// settings validation limits to `[a-z0-9_]` identifiers (optionally
/// `schema.table` on postgres), so it is safe to splice in.
#[cfg_attr(
    not(any(feature = "sqlite", feature = "postgres", feature = "mysql")),
    allow(dead_code)
)]
pub(crate) fn render<'a>(statement: &'a str, table: &str) -> Cow<'a, str> {
    if table == DEFAULT_TABLE {
        Cow::Borrowed(statement)
    } else {
        Cow::Owned(statement.replace(DEFAULT_TABLE, table))
    }
}

/// Digest that a server's migration advisory lock is named after. It must be the
/// same in every process migrating the same table, so it is a fixed hash rather
/// than `std`'s, which can change between Rust releases.
#[cfg(any(feature = "postgres", feature = "mysql"))]
pub(crate) fn lock_digest(identity: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(identity.as_bytes()).into()
}

/// Every column of the current `__migrant_migrations` schema
#[cfg_attr(
    not(any(feature = "sqlite", feature = "postgres", feature = "mysql")),
    allow(dead_code)
)]
pub(crate) const TABLE_COLUMNS: [&str; 5] =
    ["id", "tag", "checksum", "applied_at", "is_repeatable"];

/// Columns of [`TABLE_COLUMNS`] missing from an existing table's `columns`
#[cfg_attr(
    not(any(feature = "sqlite", feature = "postgres", feature = "mysql")),
    allow(dead_code)
)]
pub(crate) fn missing_columns(columns: &[String]) -> Vec<&'static str> {
    TABLE_COLUMNS
        .iter()
        .copied()
        .filter(|want| !columns.iter().any(|c| c.eq_ignore_ascii_case(want)))
        .collect()
}

/// What an existing (or missing) migrations table needs before it can be used
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TableState {
    /// There is no table
    Missing,
    /// The table was created by an older version and lacks these columns
    Outdated(Vec<&'static str>),
    /// The table has every column of the current schema. A newer version may
    /// have added more, which no statement here touches.
    Current,
}

impl TableState {
    /// The state of `table` given its `columns`. Fails on a table no version
    /// created, so a mistyped `migrations_table` can't get an application's
    /// table "upgraded".
    #[cfg_attr(
        not(any(feature = "sqlite", feature = "postgres", feature = "mysql")),
        allow(dead_code)
    )]
    fn of(table: &str, columns: &[String]) -> Result<Self> {
        if columns.is_empty() {
            return Ok(TableState::Missing);
        }
        let missing = missing_columns(columns);
        if missing.is_empty() {
            return Ok(TableState::Current);
        }
        let known = |c: &String| TABLE_COLUMNS.iter().any(|k| k.eq_ignore_ascii_case(c));
        if missing.contains(&"tag") || !columns.iter().all(known) {
            return Err(Error::Config(format!(
                "the table `{}` exists but is not a migrations table (its columns are {}). \
                 Set `migrations_table` to another name",
                table,
                columns.join(", ")
            )));
        }
        Ok(TableState::Outdated(missing))
    }
}

/// What `setup_migration_table` did
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(any(feature = "sqlite", feature = "postgres", feature = "mysql")),
    allow(dead_code)
)]
pub(crate) enum TableSetup {
    /// The table was missing and has been created
    Created,
    /// The table was created by an older version and has been upgraded in place
    Upgraded,
    /// The table already had the current schema
    Current,
}

/// What a migration can change for the rest of the session, and the migrator
/// restores for the bookkeeping row and the migrations after it
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionScope {
    /// Where unqualified table names are looked up: the `search_path` on
    /// postgres, and the default database on mysql
    pub(crate) schema: String,
    /// The role of a `set role` on postgres, or `none`. `None` on mysql.
    pub(crate) role: Option<String>,
}

/// One row of the `__migrant_migrations` bookkeeping table, in recorded
/// application order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppliedRecord {
    /// The recorded migration tag
    pub(crate) tag: String,
    /// The checksum recorded when the migration was applied, `None` where the
    /// column is NULL (programmatic migrations, or legacy rows)
    pub(crate) checksum: Option<String>,
    /// Whether the row records a repeatable migration
    pub(crate) repeatable: bool,
    /// When the row was inserted (or a repeatable migration last re-ran), in
    /// unix seconds
    pub(crate) applied_at: Option<i64>,
}

/// Assert every record carries an `applied_at` within a minute of now, then
/// drop it so tests can compare records by value.
#[cfg(all(test, any(feature = "sqlite", feature = "postgres", feature = "mysql")))]
pub(crate) fn untimed(records: Vec<AppliedRecord>) -> Vec<AppliedRecord> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    records
        .into_iter()
        .map(|r| {
            let at = r.applied_at.expect("applied_at is populated");
            assert!(
                (at - now).abs() < 60,
                "applied_at {at} should be close to now {now} for `{}`",
                r.tag
            );
            AppliedRecord {
                applied_at: None,
                ..r
            }
        })
        .collect()
}

#[cfg(feature = "mysql")]
pub(crate) mod mysql;
#[cfg(feature = "mysql")]
mod mysql_tls;
#[cfg(feature = "postgres")]
pub(crate) mod pg;
#[cfg(feature = "postgres")]
pub(crate) mod pg_tls;
#[cfg(feature = "sqlite")]
pub(crate) mod sqlite;

/// Repeat `attempt` until it returns a value, at growing intervals. Fails with
/// [`Error::LockTimeout`] once `timeout` passes, if there is one.
pub(crate) fn poll<T>(
    timeout: Option<Duration>,
    mut attempt: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    let deadline = timeout.and_then(|t| Some((t, Instant::now().checked_add(t)?)));
    let mut interval = Duration::from_millis(50);
    loop {
        if let Some(value) = attempt()? {
            return Ok(value);
        }
        let mut pause = interval;
        if let Some((timeout, deadline)) = deadline {
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::LockTimeout { timeout });
            }
            pause = pause.min(deadline - now);
        }
        std::thread::sleep(pause);
        interval = (interval * 2).min(Duration::from_secs(1));
    }
}

/// Whether a sqlite statement failed because another connection has the
/// database locked
#[allow(unused_variables)]
pub(crate) fn is_sqlite_locked(err: &Error) -> bool {
    #[cfg(feature = "sqlite")]
    {
        sqlite::is_locked(err)
    }
    #[cfg(not(feature = "sqlite"))]
    false
}

/// A live connection to one of the supported databases
///
/// Server connections are boxed to keep the enum small
pub(crate) enum DbConnection {
    #[cfg(feature = "sqlite")]
    Sqlite(sqlite::SqliteConn),
    #[cfg(feature = "postgres")]
    Postgres(Box<pg::PgConn>),
    #[cfg(feature = "mysql")]
    MySql(Box<mysql::MySqlConn>),
}

impl fmt::Debug for DbConnection {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let kind = match self {
            #[cfg(feature = "sqlite")]
            DbConnection::Sqlite(_) => "sqlite",
            #[cfg(feature = "postgres")]
            DbConnection::Postgres(_) => "postgres",
            #[cfg(feature = "mysql")]
            DbConnection::MySql(_) => "mysql",
            #[allow(unreachable_patterns)]
            _ => "unknown",
        };
        write!(f, "DbConnection({})", kind)
    }
}

/// Dispatch a method call to the active backend connection
macro_rules! dispatch {
    ($self:expr, $conn:ident => $body:expr) => {
        match $self {
            #[cfg(feature = "sqlite")]
            DbConnection::Sqlite($conn) => $body,
            #[cfg(feature = "postgres")]
            DbConnection::Postgres($conn) => $body,
            #[cfg(feature = "mysql")]
            DbConnection::MySql($conn) => $body,
            #[allow(unreachable_patterns)]
            _ => Err(Error::FeatureRequired("sqlite / postgres / mysql")),
        }
    };
}

// method arguments are unused in the fallback arm when no db features are enabled
#[allow(unused_variables)]
impl DbConnection {
    /// Open a new connection for the given config
    pub(crate) fn connect(config: &Config) -> Result<Self> {
        let table = config.migrations_table().to_owned();
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        if let Some(connector) = &config.connector {
            return connector.connect(table);
        }
        match config.database_type() {
            DbKind::Sqlite => {
                #[cfg(feature = "sqlite")]
                {
                    let path = config.database_path_string()?;
                    Ok(DbConnection::Sqlite(
                        sqlite::SqliteConn::open(&path)?.with_table(table),
                    ))
                }
                #[cfg(not(feature = "sqlite"))]
                Err(Error::FeatureRequired("sqlite"))
            }
            DbKind::Postgres => {
                #[cfg(feature = "postgres")]
                {
                    let conn_str = config.connect_string()?;
                    let cert = config.ssl_cert_file();
                    Ok(DbConnection::Postgres(Box::new(
                        pg::PgConn::connect(&conn_str, cert.as_deref())?.with_table(table),
                    )))
                }
                #[cfg(not(feature = "postgres"))]
                Err(Error::FeatureRequired("postgres"))
            }
            DbKind::MySql => {
                #[cfg(feature = "mysql")]
                {
                    let conn_str = config.connect_string()?;
                    let cert = config.ssl_cert_file();
                    Ok(DbConnection::MySql(Box::new(
                        mysql::MySqlConn::connect(&conn_str, cert.as_deref())?.with_table(table),
                    )))
                }
                #[cfg(not(feature = "mysql"))]
                Err(Error::FeatureRequired("mysql"))
            }
        }
    }

    /// Whether the `__migrant_migrations` table exists and has every column
    pub(crate) fn table_state(&mut self) -> Result<TableState> {
        dispatch!(self, c => c.table_state())
    }

    /// Create the `__migrant_migrations` table if missing, or upgrade a table
    /// created by an older version to the current schema
    pub(crate) fn setup_migration_table(&mut self) -> Result<TableSetup> {
        dispatch!(self, c => c.setup_migration_table())
    }

    /// Select all applied migrations as [`AppliedRecord`]s, in recorded
    /// application order.
    pub(crate) fn applied_records(&mut self) -> Result<Vec<AppliedRecord>> {
        dispatch!(self, c => c.applied_records())
    }

    /// Record a migration tag as applied, along with its optional checksum and
    /// whether it is repeatable (`applied_at` is populated by the column
    /// default)
    pub(crate) fn insert_tag(
        &mut self,
        tag: &str,
        checksum: Option<&str>,
        repeatable: bool,
    ) -> Result<()> {
        dispatch!(self, c => c.insert_tag(tag, checksum, repeatable))
    }

    /// Update an already-recorded tag's checksum and `applied_at` in place, and
    /// mark it repeatable. Used when a repeatable migration re-runs, so the row
    /// keeps its `id` and recorded application order is unchanged.
    pub(crate) fn update_tag(&mut self, tag: &str, checksum: Option<&str>) -> Result<()> {
        dispatch!(self, c => c.update_tag(tag, checksum))
    }

    /// Replace a recorded tag's checksum, leaving the rest of the row as it is
    pub(crate) fn set_checksum(&mut self, tag: &str, checksum: &str) -> Result<()> {
        dispatch!(self, c => c.set_checksum(tag, checksum))
    }

    /// Rename a recorded tag in place, keeping the row's id and checksum
    pub(crate) fn rename_tag(&mut self, from: &str, to: &str) -> Result<()> {
        dispatch!(self, c => c.rename_tag(from, to))
    }

    /// Remove a migration tag from the applied set
    pub(crate) fn remove_tag(&mut self, tag: &str) -> Result<()> {
        dispatch!(self, c => c.remove_tag(tag))
    }

    /// Execute a batch of sql statements
    pub(crate) fn execute_batch(&mut self, sql: &str) -> Result<()> {
        dispatch!(self, c => c.execute_batch(sql))
    }

    /// The parts of the session that decide which table a name means and who
    /// uses it. `None` on sqlite, which has neither.
    pub(crate) fn session_scope(&mut self) -> Result<Option<SessionScope>> {
        dispatch!(self, c => c.session_scope())
    }

    /// Set them back to what [`session_scope`](Self::session_scope) returned
    pub(crate) fn restore_session_scope(&mut self, scope: &SessionScope) -> Result<()> {
        dispatch!(self, c => c.restore_session_scope(scope))
    }

    /// Begin a transaction on this connection, on sqlite holding the write lock
    pub(crate) fn begin(&mut self) -> Result<()> {
        dispatch!(self, c => c.begin())
    }

    /// Set how long a sqlite statement waits for another connection's lock,
    /// returning the previous value. Does nothing on a server database.
    pub(crate) fn set_busy_timeout(&mut self, timeout: Duration) -> Result<Duration> {
        match self {
            #[cfg(feature = "sqlite")]
            DbConnection::Sqlite(c) => c.set_busy_timeout(timeout),
            #[allow(unreachable_patterns)]
            _ => Ok(timeout),
        }
    }

    /// A value that changes once the transaction open on this connection ends.
    /// Constant on mysql, where it can't be told.
    pub(crate) fn transaction_id(&mut self) -> Result<Option<i64>> {
        dispatch!(self, c => c.transaction_id())
    }

    /// Whether a migration that ran without a transaction left one of its own
    /// open. Mysql can't tell, so there it is committed instead.
    pub(crate) fn left_transaction_open(&mut self) -> Result<bool> {
        dispatch!(self, c => c.left_transaction_open())
    }

    /// Commit the current transaction on this connection
    pub(crate) fn commit(&mut self) -> Result<()> {
        dispatch!(self, c => c.commit())
    }

    /// Roll back the current transaction on this connection
    pub(crate) fn rollback(&mut self) -> Result<()> {
        dispatch!(self, c => c.rollback())
    }

    /// Acquire the session-level advisory lock that serializes migration runs.
    ///
    /// Polls until the lock is available, or returns [`Error::LockTimeout`] once
    /// `timeout` passes. A statement that waits for it on the server would be
    /// canceled by e.g. a role's `statement_timeout`. No-op for sqlite, which
    /// has no advisory lock.
    pub(crate) fn acquire_lock(&mut self, timeout: Option<Duration>) -> Result<()> {
        let taken: bool = dispatch!(self, c => c.try_lock())?;
        if taken {
            return Ok(());
        }
        info!("Waiting for another migration run to finish");
        poll(timeout, || {
            let taken: bool = dispatch!(self, c => c.try_lock())?;
            Ok(taken.then_some(()))
        })
    }

    /// Release the session-level advisory lock. No-op for sqlite.
    pub(crate) fn release_lock(&mut self) -> Result<()> {
        dispatch!(self, c => c.release_lock())
    }
}

#[cfg(test)]
mod tests {
    use super::{render, sql, TableState, DEFAULT_TABLE};

    #[test]
    fn render_renames_the_bookkeeping_table() {
        assert!(matches!(
            render(sql::GET_MIGRATIONS_PG, DEFAULT_TABLE),
            std::borrow::Cow::Borrowed(_)
        ));
        let pg = render(sql::PG_TABLE_COLUMNS, "ops.schema_history");
        assert!(pg.contains("to_regclass('ops.schema_history')"), "{pg}");
        let rebuilt = render(
            "alter table __migrant_migrations rename to __migrant_migrations_old;",
            "schema_history",
        );
        assert_eq!(
            rebuilt,
            "alter table schema_history rename to schema_history_old;"
        );
    }

    /// The mysql column listing must be scoped to the current database via
    /// `table_schema = database()`, otherwise a `__migrant_migrations` table in
    /// any other schema on the server is a false positive and setup skips
    /// creating the table in the right schema.
    #[test]
    fn mysql_table_columns_are_scoped_to_current_schema() {
        assert!(
            sql::MYSQL_TABLE_COLUMNS.contains("table_schema = database()"),
            "MYSQL_TABLE_COLUMNS must filter on table_schema = database(): {}",
            sql::MYSQL_TABLE_COLUMNS
        );
    }

    // BACKEND-7, BACKEND-10
    #[test]
    fn table_state_tells_older_newer_and_unrelated_tables_apart() {
        let state = |columns: &[&str]| {
            let columns: Vec<String> = columns.iter().map(|c| c.to_string()).collect();
            TableState::of("history", &columns)
        };
        assert_eq!(state(&[]).unwrap(), TableState::Missing);
        assert_eq!(
            state(&["tag"]).unwrap(),
            TableState::Outdated(vec!["id", "checksum", "applied_at", "is_repeatable"])
        );
        assert_eq!(
            state(&["id", "tag", "checksum", "applied_at"]).unwrap(),
            TableState::Outdated(vec!["is_repeatable"])
        );
        assert_eq!(state(&super::TABLE_COLUMNS).unwrap(), TableState::Current);
        let newer = [&super::TABLE_COLUMNS[..], &["added_in_1_x"]].concat();
        assert_eq!(state(&newer).unwrap(), TableState::Current);
        // An application's tables, with and without a `tag` column.
        for unrelated in [&["id", "name"][..], &["id", "tag", "post_id"]] {
            let err = state(unrelated).unwrap_err();
            assert!(err.is_config(), "{err:?}");
            assert!(err.to_string().contains("`history`"), "{err}");
        }
    }

    /// Every backend's create-table statement must carry the `tag`, `checksum`,
    /// `applied_at`, and `is_repeatable` columns, and applied tags must be
    /// selected in recorded order (`order by id`) so the recorded application
    /// order is authoritative.
    #[test]
    fn create_table_statements_carry_every_bookkeeping_column() {
        for (name, ddl) in [
            ("pg", sql::PG_CREATE_TABLE),
            ("sqlite", sql::SQLITE_CREATE_TABLE),
            ("mysql", sql::MYSQL_CREATE_TABLE),
        ] {
            for column in ["tag", "checksum", "applied_at", "is_repeatable"] {
                assert!(
                    ddl.contains(column),
                    "{name} ddl must have a {column} column: {ddl}"
                );
            }
        }
        let selects = [
            sql::GET_MIGRATIONS_PG,
            sql::GET_MIGRATIONS_SQLITE,
            sql::GET_MIGRATIONS_MYSQL,
        ];
        for select in selects {
            assert!(
                select.contains("order by id"),
                "the applied select must order by id: {select}"
            );
            for column in ["tag", "checksum", "is_repeatable", "applied_at"] {
                assert!(
                    select.contains(column),
                    "the applied select must read {column}: {select}"
                );
            }
        }
        for column in ["tag", "checksum", "is_repeatable"] {
            assert!(
                sql::INSERT_MIGRATION_PG_SQLITE.contains(column)
                    && sql::INSERT_MIGRATION_MYSQL.contains(column),
                "inserts must carry the {column} column"
            );
        }
    }

    /// A legacy single-`tag` table is missing every other column; a current
    /// table (in any case) is missing none.
    #[test]
    fn missing_columns_detects_legacy_tables() {
        assert_eq!(
            vec!["id", "checksum", "applied_at", "is_repeatable"],
            super::missing_columns(&["tag".to_string()])
        );
        let current = ["ID", "tag", "checksum", "applied_at", "is_repeatable"].map(String::from);
        assert!(super::missing_columns(&current).is_empty());
        // Every column the upgrades add matches the current schema.
        for adds in [sql::PG_ADD_COLUMNS, sql::MYSQL_ADD_COLUMNS] {
            let added = adds.map(|(column, _)| column.to_string());
            assert_eq!(vec!["tag"], super::missing_columns(&added));
        }
    }

    /// REPEAT-6: every backend's in-place update must refresh `checksum` and
    /// `applied_at`, mark the row repeatable, and be scoped to one tag. Without
    /// the `where tag` clause it would rewrite the whole table.
    #[test]
    fn update_statements_refresh_the_row_in_place_for_one_tag() {
        for (name, update) in [
            ("pg", sql::UPDATE_MIGRATION_PG),
            ("sqlite", sql::UPDATE_MIGRATION_SQLITE),
            ("mysql", sql::UPDATE_MIGRATION_MYSQL),
        ] {
            assert!(
                update.contains("checksum ="),
                "{name} update must set checksum: {update}"
            );
            assert!(
                update.contains("applied_at ="),
                "{name} update must refresh applied_at: {update}"
            );
            assert!(
                update.contains("is_repeatable ="),
                "{name} update must mark the row repeatable: {update}"
            );
            assert!(
                update.contains("where tag ="),
                "{name} update must be scoped to a single tag: {update}"
            );
        }
        // The sqlite parser only gained the `true`/`false` keywords in 3.23.0,
        // and `migrant_lib` links the consumer's libsqlite3.
        assert!(
            !sql::SQLITE_CREATE_TABLE.contains("false")
                && !sql::UPDATE_MIGRATION_SQLITE.contains("true"),
            "sqlite statements must use 0/1 rather than the boolean keywords"
        );
    }
}
