/*!
Sqlite driver

The connection handle is kept alive (and shared between `Config` clones)
so that in-memory (`:memory:`) databases survive across operations.
*/
use std::borrow::Cow;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::Connection;

use super::{render, sql, AppliedRecord, SessionScope, TableSetup, TableState, DEFAULT_TABLE};
use crate::errors::*;
use crate::macros::{bail, err};

/// Path value indicating an in-memory sqlite database
pub(crate) const MEMORY_PATH: &str = ":memory:";

/// A live sqlite connection
///
/// The handle is reference counted so it can be shared with
/// function-migrations via [`ConnConfig`](crate::ConnConfig).
pub(crate) struct SqliteConn {
    handle: Arc<Mutex<Connection>>,
    table: String,
}

impl SqliteConn {
    /// Open a connection to a database file, or an in-memory database
    /// if the path is `:memory:`. Creates a missing file and its directory.
    pub(crate) fn open(path: &str) -> Result<Self> {
        let conn = if path == MEMORY_PATH {
            Connection::open_in_memory().driver()?
        } else {
            if let Some(dir) = Path::new(path).parent() {
                fs::create_dir_all(dir).map_err(|e| {
                    err!(
                        Config,
                        "Failed creating database directory {:?}: {}",
                        dir,
                        e
                    )
                })?;
            }
            Connection::open(path).driver()?
        };
        Ok(Self {
            handle: Arc::new(Mutex::new(conn)),
            table: DEFAULT_TABLE.to_owned(),
        })
    }

    /// Use a connection that the application opened
    pub(crate) fn from_connection(conn: Connection) -> Result<Self> {
        if !conn.is_autocommit() {
            bail!(Config, "the sqlite connection has a transaction open")
        }
        Ok(Self {
            handle: Arc::new(Mutex::new(conn)),
            table: DEFAULT_TABLE.to_owned(),
        })
    }

    /// Keep bookkeeping in `table` instead of the default
    pub(crate) fn with_table(mut self, table: String) -> Self {
        self.table = table;
        self
    }

    fn sql<'a>(&self, statement: &'a str) -> Cow<'a, str> {
        render(statement, &self.table)
    }

    /// Return a shared reference to the underlying connection
    pub(crate) fn handle(&self) -> Arc<Mutex<Connection>> {
        self.handle.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn table_state(&self) -> Result<TableState> {
        TableState::of(&self.table, &table_columns(&self.lock(), &self.table)?)
    }

    pub(crate) fn setup_migration_table(&self) -> Result<TableSetup> {
        if self.table_state()? == TableState::Current {
            return Ok(TableSetup::Current);
        }
        let conn = self.lock();
        // `begin immediate` takes the write lock up front, so a concurrent
        // setup waits here and then sees the finished table.
        conn.execute_batch("begin immediate").driver()?;
        let res = create_or_upgrade_table(&conn, &self.table).and_then(|outcome| {
            conn.execute_batch("commit").driver()?;
            Ok(outcome)
        });
        if res.is_err() {
            let _ = conn.execute_batch("rollback");
        }
        res
    }

    pub(crate) fn applied_records(&self) -> Result<Vec<AppliedRecord>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(&self.sql(sql::GET_MIGRATIONS_SQLITE))
            .driver()?;
        let records = stmt
            .query_map([], |row| {
                Ok(AppliedRecord {
                    tag: row.get(0)?,
                    checksum: row.get(1)?,
                    repeatable: row.get(2)?,
                    applied_at: row.get(3)?,
                })
            })
            .driver()?
            .collect::<std::result::Result<Vec<AppliedRecord>, _>>()
            .driver()?;
        Ok(records)
    }

    pub(crate) fn insert_tag(
        &self,
        tag: &str,
        checksum: Option<&str>,
        repeatable: bool,
    ) -> Result<()> {
        self.lock()
            .execute(
                &self.sql(sql::INSERT_MIGRATION_PG_SQLITE),
                rusqlite::params![tag, checksum, repeatable],
            )
            .driver()?;
        Ok(())
    }

    pub(crate) fn update_tag(&self, tag: &str, checksum: Option<&str>) -> Result<()> {
        self.lock()
            .execute(
                &self.sql(sql::UPDATE_MIGRATION_SQLITE),
                rusqlite::params![checksum, tag],
            )
            .driver()?;
        Ok(())
    }

    pub(crate) fn set_checksum(&self, tag: &str, checksum: &str) -> Result<()> {
        self.lock()
            .execute(
                &self.sql(sql::SET_CHECKSUM_PG_SQLITE),
                rusqlite::params![checksum, tag],
            )
            .driver()?;
        Ok(())
    }

    pub(crate) fn rename_tag(&self, from: &str, to: &str) -> Result<()> {
        self.lock()
            .execute(
                &self.sql(sql::RENAME_TAG_PG_SQLITE),
                rusqlite::params![to, from],
            )
            .driver()?;
        Ok(())
    }

    pub(crate) fn remove_tag(&self, tag: &str) -> Result<()> {
        self.lock()
            .execute(&self.sql(sql::REMOVE_MIGRATION_PG_SQLITE), [tag])
            .driver()?;
        Ok(())
    }

    pub(crate) fn execute_batch(&self, stmt: &str) -> Result<()> {
        if stmt.is_empty() {
            return Ok(());
        }
        let conn = self.lock();
        let was_autocommit = conn.is_autocommit();
        let res = conn.execute_batch(stmt);
        if res.is_err() && was_autocommit && !conn.is_autocommit() {
            // A failed batch may leave the transaction it began open on the
            // shared connection; roll it back so later operations aren't
            // poisoned. One that was already open belongs to the caller.
            let _ = conn.execute_batch("rollback");
        }
        res.driver()
    }

    /// Sqlite has no setting that decides where an unqualified table name is
    /// looked up, and no roles
    pub(crate) fn session_scope(&self) -> Result<Option<SessionScope>> {
        Ok(None)
    }

    pub(crate) fn restore_session_scope(&self, _scope: &SessionScope) -> Result<()> {
        Ok(())
    }

    /// Begin a transaction holding the write lock from the start, so that what
    /// it reads stays true until it commits
    pub(crate) fn begin(&self) -> Result<()> {
        self.lock().execute_batch("begin immediate").driver()
    }

    /// Set how long a statement waits for another connection's lock, returning
    /// the previous value
    pub(crate) fn set_busy_timeout(&self, timeout: Duration) -> Result<Duration> {
        let conn = self.lock();
        let previous: u32 = conn
            .query_row("pragma busy_timeout", [], |row| row.get(0))
            .driver()?;
        conn.busy_timeout(timeout).driver()?;
        Ok(Duration::from_millis(previous.into()))
    }

    /// `Some` while a transaction is open. Sqlite doesn't number them, so one
    /// that ended and was replaced by another is not told apart.
    pub(crate) fn transaction_id(&self) -> Result<Option<i64>> {
        Ok((!self.lock().is_autocommit()).then_some(0))
    }

    /// Whether a migration that ran without a transaction left one of its own open
    pub(crate) fn left_transaction_open(&self) -> Result<bool> {
        Ok(!self.lock().is_autocommit())
    }

    pub(crate) fn commit(&self) -> Result<()> {
        self.lock().execute_batch("commit").driver()
    }

    pub(crate) fn rollback(&self) -> Result<()> {
        let res = self.lock().execute_batch("rollback").driver();
        // A migration that panicked holding the connection poisoned the handle
        // applications lock through `sqlite_connection`. With its transaction
        // gone the connection is sound.
        self.handle.clear_poison();
        res
    }

    /// Sqlite has no advisory lock to hold for a whole run. The migrator takes
    /// the write lock per migration instead (see [`begin`](Self::begin)).
    pub(crate) fn try_lock(&self) -> Result<bool> {
        Ok(true)
    }

    pub(crate) fn release_lock(&self) -> Result<()> {
        Ok(())
    }
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare(&render(sql::SQLITE_TABLE_COLUMNS, table))
        .driver()?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .driver()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .driver()?;
    Ok(columns)
}

/// Whether a statement failed because another connection has the database locked
pub(crate) fn is_locked(err: &Error) -> bool {
    err.driver_error()
        .and_then(|e| e.downcast_ref::<rusqlite::Error>())
        .and_then(rusqlite::Error::sqlite_error_code)
        == Some(rusqlite::ErrorCode::DatabaseBusy)
}

/// Create a missing table, or rebuild one created by an older version with the
/// current schema.
///
/// Sqlite cannot add a primary key column with `alter table`, so the rows are
/// copied into a fresh table, in `rowid` (insertion) order so the new `id`s
/// follow the order the tags were recorded in. Columns the old table already
/// has are carried over; rows without a tag are dropped.
fn create_or_upgrade_table(conn: &Connection, table: &str) -> Result<TableSetup> {
    let columns = table_columns(conn, table)?;
    match TableState::of(table, &columns)? {
        TableState::Missing => {
            conn.execute_batch(&render(sql::SQLITE_CREATE_TABLE, table))
                .driver()?;
            return Ok(TableSetup::Created);
        }
        TableState::Current => return Ok(TableSetup::Current),
        TableState::Outdated(_) => {}
    }
    let carried = ["tag", "checksum", "applied_at", "is_repeatable"]
        .into_iter()
        .filter(|want| columns.iter().any(|c| c.eq_ignore_ascii_case(want)))
        .collect::<Vec<_>>()
        .join(", ");
    let rebuild = format!(
        "alter table __migrant_migrations rename to __migrant_migrations_old;
         {create}
         insert into __migrant_migrations ({carried})
             select {carried} from __migrant_migrations_old where tag is not null order by rowid;
         drop table __migrant_migrations_old;",
        create = sql::SQLITE_CREATE_TABLE,
    );
    conn.execute_batch(&render(&rebuild, table)).driver()?;
    Ok(TableSetup::Upgraded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::untimed;

    fn record(tag: &str, checksum: Option<&str>, repeatable: bool) -> AppliedRecord {
        AppliedRecord {
            tag: tag.to_string(),
            checksum: checksum.map(str::to_string),
            repeatable,
            applied_at: None,
        }
    }

    #[test]
    fn migration_table_lifecycle() {
        let conn = SqliteConn::open(MEMORY_PATH).unwrap();

        assert_eq!(TableState::Missing, conn.table_state().unwrap());
        assert_eq!(TableSetup::Created, conn.setup_migration_table().unwrap());
        assert_eq!(
            TableSetup::Current,
            conn.setup_migration_table().unwrap(),
            "setup idempotent"
        );
        assert_eq!(TableState::Current, conn.table_state().unwrap());

        conn.insert_tag("initial", Some("abc123"), false).unwrap();
        conn.insert_tag("alter1", None, false).unwrap();
        conn.insert_tag("alter2", Some("def456"), false).unwrap();
        // Recorded order is authoritative: records come back in insertion (id)
        // order, each carrying its tag and checksum (NULL where None).
        assert_eq!(
            vec![
                record("initial", Some("abc123"), false),
                record("alter1", None, false),
                record("alter2", Some("def456"), false),
            ],
            untimed(conn.applied_records().unwrap())
        );

        // `applied_at` is populated by the column default.
        let stamped: i64 = conn
            .lock()
            .query_row(
                "select count(*) from __migrant_migrations where applied_at is not null",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(3, stamped);

        conn.remove_tag("alter2").unwrap();
        assert_eq!(2, untimed(conn.applied_records().unwrap()).len());

        conn.remove_tag("alter1").unwrap();
        conn.remove_tag("initial").unwrap();
        assert_eq!(0, untimed(conn.applied_records().unwrap()).len());
    }

    // REPEAT-6
    #[test]
    fn repeatable_rows_update_in_place_keeping_their_id() {
        let conn = SqliteConn::open(MEMORY_PATH).unwrap();
        conn.setup_migration_table().unwrap();

        conn.insert_tag("initial", Some("abc123"), false).unwrap();
        conn.insert_tag("seed-roles", Some("sum-v1"), true).unwrap();
        conn.insert_tag("later", Some("def456"), false).unwrap();

        // The repeatable row records its kind.
        assert_eq!(
            vec![
                record("initial", Some("abc123"), false),
                record("seed-roles", Some("sum-v1"), true),
                record("later", Some("def456"), false),
            ],
            untimed(conn.applied_records().unwrap())
        );

        let id_before: i64 = conn
            .lock()
            .query_row(
                "select id from __migrant_migrations where tag = 'seed-roles'",
                [],
                |row| row.get(0),
            )
            .unwrap();

        conn.update_tag("seed-roles", Some("sum-v2")).unwrap();

        // One row still, with the new checksum, still marked repeatable, and
        // still in the same position in recorded order.
        assert_eq!(
            vec![
                record("initial", Some("abc123"), false),
                record("seed-roles", Some("sum-v2"), true),
                record("later", Some("def456"), false),
            ],
            untimed(conn.applied_records().unwrap())
        );
        let id_after: i64 = conn
            .lock()
            .query_row(
                "select id from __migrant_migrations where tag = 'seed-roles'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            id_before, id_after,
            "an in-place re-run must not change the row's id"
        );

        // A row first recorded for a versioned migration is marked repeatable
        // by the update, so a migration converted from versioned to repeatable
        // ends up with a truthful row rather than a stale `false`.
        conn.update_tag("later", Some("ghi789")).unwrap();
        assert_eq!(
            record("later", Some("ghi789"), true),
            untimed(conn.applied_records().unwrap())[2],
            "an in-place update marks the row repeatable"
        );
    }

    /// A table created by 0.x through 1.0.0-rc.2 is upgraded in place, keeping
    /// its tags in the order they were recorded.
    #[test]
    fn setup_upgrades_legacy_table() {
        let conn = SqliteConn::open(MEMORY_PATH).unwrap();
        conn.execute_batch(
            "create table __migrant_migrations(tag text unique);
             insert into __migrant_migrations (tag) values ('20170101000000_b');
             insert into __migrant_migrations (tag) values ('20160101000000_a');
             insert into __migrant_migrations (tag) values (null);
             insert into __migrant_migrations (tag) values ('20180101000000_c');",
        )
        .unwrap();

        assert_eq!(TableSetup::Upgraded, conn.setup_migration_table().unwrap());
        assert_eq!(
            TableSetup::Current,
            conn.setup_migration_table().unwrap(),
            "an upgraded table is current"
        );
        assert_eq!(TableState::Current, conn.table_state().unwrap());
        assert_eq!(
            vec![
                record("20170101000000_b", None, false),
                record("20160101000000_a", None, false),
                record("20180101000000_c", None, false),
            ],
            untimed(conn.applied_records().unwrap()),
            "insertion order is kept and untagged rows are dropped"
        );

        // The upgraded table takes new rows like a freshly created one.
        conn.insert_tag("20190101000000_d", Some("abc"), true)
            .unwrap();
        assert_eq!(
            record("20190101000000_d", Some("abc"), true),
            untimed(conn.applied_records().unwrap())[3]
        );
        let stamped: i64 = conn
            .lock()
            .query_row(
                "select count(*) from __migrant_migrations where applied_at is not null",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(4, stamped);
        let leftover: bool = conn
            .lock()
            .query_row(
                "select exists(select 1 from sqlite_master where name = '__migrant_migrations_old')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!leftover, "the old table is dropped");
    }

    /// A rename changes one row's tag in place, keeping its id and checksum.
    #[test]
    fn rename_tag_keeps_the_row_in_place() {
        let conn = SqliteConn::open(MEMORY_PATH).unwrap();
        conn.setup_migration_table().unwrap();
        conn.insert_tag("20260505000000_s3", Some("sum"), false)
            .unwrap();
        conn.insert_tag("20260506000000_other", None, false)
            .unwrap();

        conn.rename_tag("20260505000000_s3", "20260505000000_s3_storage")
            .unwrap();
        assert_eq!(
            vec![
                record("20260505000000_s3_storage", Some("sum"), false),
                record("20260506000000_other", None, false),
            ],
            untimed(conn.applied_records().unwrap())
        );
    }

    /// Columns an existing table already has are carried over by the rebuild.
    #[test]
    fn setup_upgrade_keeps_existing_columns() {
        let conn = SqliteConn::open(MEMORY_PATH).unwrap();
        conn.execute_batch(
            "create table __migrant_migrations(tag text unique, checksum text);
             insert into __migrant_migrations (tag, checksum) values ('a', 'sum-a');
             insert into __migrant_migrations (tag, checksum) values ('b', null);",
        )
        .unwrap();
        assert_eq!(TableSetup::Upgraded, conn.setup_migration_table().unwrap());
        assert_eq!(
            vec![record("a", Some("sum-a"), false), record("b", None, false)],
            untimed(conn.applied_records().unwrap())
        );
    }

    #[test]
    fn execute_batch_rolls_back_failed_transactions() {
        let conn = SqliteConn::open(MEMORY_PATH).unwrap();
        conn.execute_batch("create table t(x integer);").unwrap();
        let res = conn.execute_batch("begin; insert into t values (1); nonsense;");
        assert!(res.is_err());
        // connection must still be usable and outside a transaction
        conn.execute_batch("insert into t values (2);").unwrap();
        let count: i64 = conn
            .lock()
            .query_row("select count(*) from t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(1, count, "failed batch was rolled back");
    }
}
