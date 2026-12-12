/*!
Sqlite driver

The connection handle is kept alive (and shared between `Config` clones)
so that in-memory (`:memory:`) databases survive across operations.
*/
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;

use super::{missing_columns, sql, AppliedRecord, TableSetup};
use crate::errors::*;
use crate::macros::err;

/// Path value indicating an in-memory sqlite database
pub(crate) const MEMORY_PATH: &str = ":memory:";

/// A live sqlite connection
///
/// The handle is reference counted so it can be shared with
/// function-migrations via [`ConnConfig`](crate::ConnConfig).
pub(crate) struct SqliteConn {
    handle: Arc<Mutex<Connection>>,
}

impl SqliteConn {
    /// Open a connection to a database file, or an in-memory database
    /// if the path is `:memory:`
    pub(crate) fn open(path: &str) -> Result<Self> {
        let conn = if path == MEMORY_PATH {
            Connection::open_in_memory().driver()?
        } else {
            Connection::open(path).driver()?
        };
        Ok(Self {
            handle: Arc::new(Mutex::new(conn)),
        })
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

    pub(crate) fn migration_table_exists(&self) -> Result<bool> {
        let conn = self.lock();
        let exists: bool = conn
            .query_row(sql::SQLITE_MIGRATION_TABLE_EXISTS, [], |row| row.get(0))
            .driver()?;
        Ok(exists)
    }

    pub(crate) fn setup_migration_table(&self) -> Result<TableSetup> {
        if !self.migration_table_exists()? {
            self.lock().execute(sql::SQLITE_CREATE_TABLE, []).driver()?;
            return Ok(TableSetup::Created);
        }
        let conn = self.lock();
        if missing_columns(&table_columns(&conn)?).is_empty() {
            return Ok(TableSetup::Current);
        }
        // `begin immediate` takes the write lock up front, so a concurrent
        // setup waits here and then sees the upgraded table.
        conn.execute_batch("begin immediate").driver()?;
        match upgrade_table(&conn) {
            Ok(outcome) => {
                conn.execute_batch("commit").driver()?;
                Ok(outcome)
            }
            Err(e) => {
                let _ = conn.execute_batch("rollback");
                Err(e)
            }
        }
    }

    pub(crate) fn applied_records(&self) -> Result<Vec<AppliedRecord>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(sql::GET_MIGRATIONS).driver()?;
        let records = stmt
            .query_map([], |row| {
                Ok(AppliedRecord {
                    tag: row.get(0)?,
                    checksum: row.get(1)?,
                    repeatable: row.get(2)?,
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
                sql::INSERT_MIGRATION_PG_SQLITE,
                rusqlite::params![tag, checksum, repeatable],
            )
            .driver()?;
        Ok(())
    }

    pub(crate) fn update_tag(&self, tag: &str, checksum: Option<&str>) -> Result<()> {
        self.lock()
            .execute(
                sql::UPDATE_MIGRATION_SQLITE,
                rusqlite::params![checksum, tag],
            )
            .driver()?;
        Ok(())
    }

    pub(crate) fn rename_tag(&self, from: &str, to: &str) -> Result<()> {
        self.lock()
            .execute(sql::RENAME_TAG_PG_SQLITE, rusqlite::params![to, from])
            .driver()?;
        Ok(())
    }

    pub(crate) fn remove_tag(&self, tag: &str) -> Result<()> {
        self.lock()
            .execute(sql::REMOVE_MIGRATION_PG_SQLITE, [tag])
            .driver()?;
        Ok(())
    }

    pub(crate) fn execute_batch(&self, stmt: &str) -> Result<()> {
        if stmt.is_empty() {
            return Ok(());
        }
        let conn = self.lock();
        let res = conn.execute_batch(stmt);
        if res.is_err() && !conn.is_autocommit() {
            // A failed batch may leave an open transaction on the shared
            // connection; roll it back so later operations aren't poisoned.
            let _ = conn.execute_batch("rollback");
        }
        res.map_err(|e| err!(Migration, "{}", e))
    }

    pub(crate) fn begin(&self) -> Result<()> {
        self.lock()
            .execute_batch("begin")
            .map_err(|e| err!(Migration, "{}", e))
    }

    pub(crate) fn commit(&self) -> Result<()> {
        self.lock()
            .execute_batch("commit")
            .map_err(|e| err!(Migration, "{}", e))
    }

    pub(crate) fn rollback(&self) -> Result<()> {
        self.lock()
            .execute_batch("rollback")
            .map_err(|e| err!(Migration, "{}", e))
    }

    /// Sqlite has no cross-process advisory lock (a single connection already
    /// serializes writers, and there is no server to coordinate through), so
    /// migration-run locking is a no-op.
    pub(crate) fn acquire_lock(&self) -> Result<()> {
        Ok(())
    }

    pub(crate) fn release_lock(&self) -> Result<()> {
        Ok(())
    }
}

fn table_columns(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(sql::SQLITE_TABLE_COLUMNS).driver()?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .driver()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .driver()?;
    Ok(columns)
}

/// Rebuild a table created by an older version with the current schema.
/// Sqlite cannot add a primary key column with `alter table`, so the rows are
/// copied into a fresh table, in `rowid` (insertion) order so the new `id`s
/// follow the order the tags were recorded in. Columns the old table already
/// has are carried over; rows without a tag are dropped.
fn upgrade_table(conn: &Connection) -> Result<TableSetup> {
    let columns = table_columns(conn)?;
    if missing_columns(&columns).is_empty() {
        return Ok(TableSetup::Current);
    }
    let carried = ["tag", "checksum", "applied_at", "is_repeatable"]
        .into_iter()
        .filter(|want| columns.iter().any(|c| c.eq_ignore_ascii_case(want)))
        .collect::<Vec<_>>()
        .join(", ");
    conn.execute_batch(&format!(
        "alter table __migrant_migrations rename to __migrant_migrations_old;
         {create}
         insert into __migrant_migrations ({carried})
             select {carried} from __migrant_migrations_old where tag is not null order by rowid;
         drop table __migrant_migrations_old;",
        create = sql::SQLITE_CREATE_TABLE,
    ))
    .driver()?;
    Ok(TableSetup::Upgraded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(tag: &str, checksum: Option<&str>, repeatable: bool) -> AppliedRecord {
        AppliedRecord {
            tag: tag.to_string(),
            checksum: checksum.map(str::to_string),
            repeatable,
        }
    }

    #[test]
    fn migration_table_lifecycle() {
        let conn = SqliteConn::open(MEMORY_PATH).unwrap();

        assert!(
            !conn.migration_table_exists().unwrap(),
            "no table before setup"
        );
        assert_eq!(TableSetup::Created, conn.setup_migration_table().unwrap());
        assert_eq!(
            TableSetup::Current,
            conn.setup_migration_table().unwrap(),
            "setup idempotent"
        );
        assert!(conn.migration_table_exists().unwrap(), "table exists");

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
            conn.applied_records().unwrap()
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
        assert_eq!(2, conn.applied_records().unwrap().len());

        conn.remove_tag("alter1").unwrap();
        conn.remove_tag("initial").unwrap();
        assert_eq!(0, conn.applied_records().unwrap().len());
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
            conn.applied_records().unwrap()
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
            conn.applied_records().unwrap()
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
            conn.applied_records().unwrap()[2],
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
        assert!(missing_columns(&table_columns(&conn.lock()).unwrap()).is_empty());
        assert_eq!(
            vec![
                record("20170101000000_b", None, false),
                record("20160101000000_a", None, false),
                record("20180101000000_c", None, false),
            ],
            conn.applied_records().unwrap(),
            "insertion order is kept and untagged rows are dropped"
        );

        // The upgraded table takes new rows like a freshly created one.
        conn.insert_tag("20190101000000_d", Some("abc"), true)
            .unwrap();
        assert_eq!(
            record("20190101000000_d", Some("abc"), true),
            conn.applied_records().unwrap()[3]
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
            conn.applied_records().unwrap()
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
            conn.applied_records().unwrap()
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
