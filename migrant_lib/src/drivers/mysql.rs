/*!
MySQL driver
*/
use std::borrow::Cow;
use std::path::Path;

use mysql::{prelude::Queryable, Conn};

use super::{
    lock_digest, poll, render, sql, AppliedRecord, SessionScope, TableSetup, TableState,
    DEFAULT_TABLE,
};
use crate::errors::*;
use crate::macros::bail;

/// Error for a `set transaction` within a transaction
const ER_CANT_CHANGE_TX_CHARACTERISTICS: u16 = 1568;

/// Name of the advisory lock that serializes runs recording into `table` of
/// `database`.
///
/// `GET_LOCK` names are shared by the whole server, so the name carries the
/// database. It is hashed to stay within the 64-character limit, and lowercased
/// first because a server can treat database names case-insensitively.
fn lock_name(database: &str, table: &str) -> String {
    format!("__migrant_migrations:{}", lock_id(database, table))
}

/// Name of the advisory lock that serializes creating `table`. It is not
/// [`lock_name`], so that `setup` doesn't wait for another process's run.
fn setup_lock_name(database: &str, table: &str) -> String {
    format!("__migrant_setup:{}", lock_id(database, table))
}

fn lock_id(database: &str, table: &str) -> String {
    let digest = lock_digest(&format!("{}\0{}", database.to_lowercase(), table));
    let id = u128::from_be_bytes(digest[..16].try_into().expect("16 of 32 bytes"));
    format!("{:032x}", id)
}

/// Whether the server rejects `get_lock` itself, as a cluster can: Percona's by
/// default, and Galera with some versions of MariaDB
fn prohibits_locks(err: &Error) -> bool {
    err.driver_error()
        .and_then(|e| e.downcast_ref::<mysql::Error>())
        .is_some_and(|e| match e {
            mysql::Error::MySqlError(e) => e.message.to_lowercase().contains("get_lock"),
            _ => false,
        })
}

/// A live mysql connection
pub(crate) struct MySqlConn {
    pub(crate) conn: Conn,
    /// The database connected to. Kept from the connection options so a
    /// migration's `use other_db` doesn't change the lock's name.
    database: String,
    table: String,
    /// Whether [`begin`](Self::begin) opened a transaction that hasn't ended
    in_transaction: bool,
}

impl MySqlConn {
    pub(crate) fn connect(conn_str: &str, root_cert: Option<&Path>) -> Result<Self> {
        let (conn, database) = super::mysql_tls::connect(conn_str, root_cert)?;
        Self::new(conn, database)
    }

    /// Use a connection that the application made
    pub(crate) fn from_conn(mut conn: Conn) -> Result<Self> {
        // Without `session`, it is an error in a transaction, and otherwise only
        // affects the next one. What the migrator does would commit an open one.
        match conn.query_drop("set transaction read write") {
            Err(mysql::Error::MySqlError(e)) if e.code == ER_CANT_CHANGE_TX_CHARACTERISTICS => {
                bail!(Config, "the mysql connection has a transaction open")
            }
            res => res.driver()?,
        }
        let database: Option<Option<String>> = conn.query_first("select database()").driver()?;
        let Some(database) = database.flatten() else {
            bail!(Config, "the mysql connection has no default database")
        };
        Self::new(conn, database)
    }

    fn new(conn: Conn, database: String) -> Result<Self> {
        let mut conn = Self {
            conn,
            database,
            table: DEFAULT_TABLE.to_owned(),
            in_transaction: false,
        };
        conn.enable_autocommit()?;
        Ok(conn)
    }

    /// Keep bookkeeping in `table` instead of the default
    pub(crate) fn with_table(mut self, table: String) -> Self {
        self.table = table;
        self
    }

    fn sql<'a>(&self, statement: &'a str) -> Cow<'a, str> {
        render(statement, &self.table)
    }

    pub(crate) fn table_state(&mut self) -> Result<TableState> {
        let columns = self.table_columns()?;
        TableState::of(&self.table, &columns)
    }

    pub(crate) fn setup_migration_table(&mut self) -> Result<TableSetup> {
        let (name, set_up): (String, fn(&mut Self) -> Result<TableSetup>) =
            match self.table_state()? {
                TableState::Current => return Ok(TableSetup::Current),
                TableState::Missing => (
                    setup_lock_name(&self.database, &self.table),
                    Self::create_table,
                ),
                // MySQL DDL commits implicitly, so a transaction can't guard the
                // upgrade. The migration advisory lock serializes concurrent
                // setups instead; the columns are re-read once it is held.
                TableState::Outdated(_) => {
                    (lock_name(&self.database, &self.table), Self::upgrade_table)
                }
            };
        let locked = self.wait_for_lock(&name)?;
        let res = set_up(self);
        if locked {
            let _ = self.release(&name);
        }
        res
    }

    fn table_columns(&mut self) -> Result<Vec<String>> {
        let stmt = self.sql(sql::MYSQL_TABLE_COLUMNS);
        self.conn.query(&*stmt).driver()
    }

    /// Create the table, unless another process did meanwhile. Without the setup
    /// lock, sessions that create it at the same time can deadlock, even with
    /// `if not exists`.
    fn create_table(&mut self) -> Result<TableSetup> {
        if self.table_state()? != TableState::Missing {
            return Ok(TableSetup::Current);
        }
        let stmt = self.sql(sql::MYSQL_CREATE_TABLE);
        self.conn.query_drop(&*stmt).driver()?;
        Ok(TableSetup::Created)
    }

    /// Add the columns missing from a table created by an older version
    fn upgrade_table(&mut self) -> Result<TableSetup> {
        let TableState::Outdated(missing) = self.table_state()? else {
            return Ok(TableSetup::Current);
        };
        for (column, stmt) in sql::MYSQL_ADD_COLUMNS {
            if missing.contains(&column) {
                let stmt = self.sql(stmt);
                self.conn.query_drop(&*stmt).driver()?;
            }
        }
        for stmt in sql::MYSQL_TIGHTEN_TAG {
            let stmt = self.sql(stmt);
            self.conn.query_drop(&*stmt).driver()?;
        }
        Ok(TableSetup::Upgraded)
    }

    pub(crate) fn applied_records(&mut self) -> Result<Vec<AppliedRecord>> {
        // `is_repeatable` is a mysql `boolean`, i.e. `tinyint(1)`, which the
        // driver decodes into `bool`.
        let stmt = self.sql(sql::GET_MIGRATIONS_MYSQL);
        // `query` panics on a value of another type, which an altered table can have.
        let rows = self
            .conn
            .query_opt::<(String, Option<String>, bool, Option<i64>), _>(&*stmt)
            .driver()?;
        rows.into_iter()
            .map(|row| {
                let (tag, checksum, repeatable, applied_at) =
                    row.map_err(mysql::Error::from).driver()?;
                Ok(AppliedRecord {
                    tag,
                    checksum,
                    repeatable,
                    applied_at,
                })
            })
            .collect()
    }

    pub(crate) fn insert_tag(
        &mut self,
        tag: &str,
        checksum: Option<&str>,
        repeatable: bool,
    ) -> Result<()> {
        let stmt = self.sql(sql::INSERT_MIGRATION_MYSQL);
        self.conn
            .exec_drop(&*stmt, (tag, checksum, repeatable))
            .driver()?;
        Ok(())
    }

    pub(crate) fn update_tag(&mut self, tag: &str, checksum: Option<&str>) -> Result<()> {
        let stmt = self.sql(sql::UPDATE_MIGRATION_MYSQL);
        self.conn.exec_drop(&*stmt, (checksum, tag)).driver()?;
        Ok(())
    }

    pub(crate) fn set_checksum(&mut self, tag: &str, checksum: &str) -> Result<()> {
        let stmt = self.sql(sql::SET_CHECKSUM_MYSQL);
        self.conn.exec_drop(&*stmt, (checksum, tag)).driver()?;
        Ok(())
    }

    pub(crate) fn rename_tag(&mut self, from: &str, to: &str) -> Result<()> {
        let stmt = self.sql(sql::RENAME_TAG_MYSQL);
        self.conn.exec_drop(&*stmt, (to, from)).driver()?;
        Ok(())
    }

    pub(crate) fn remove_tag(&mut self, tag: &str) -> Result<()> {
        let stmt = self.sql(sql::REMOVE_MIGRATION_MYSQL);
        self.conn.exec_drop(&*stmt, (tag,)).driver()?;
        Ok(())
    }

    pub(crate) fn execute_batch(&mut self, stmt: &str) -> Result<()> {
        // The server rejects whitespace alone: `Query was empty`.
        if stmt.trim().is_empty() {
            return Ok(());
        }
        // Every result is read: the driver drops an error of a later statement
        // along with its unread result, as `query_drop` does.
        let mut results = self.conn.query_iter(stmt).driver()?;
        let mut statement = 0;
        while let Some(rows) = results.iter() {
            statement += 1;
            for row in rows {
                row.map_err(|error| Error::Driver {
                    error: Box::new(error),
                    line: None,
                    statement: Some(statement).filter(|&n| n > 1),
                })?;
            }
        }
        Ok(())
    }

    /// The default database, which a migration can change with `use`
    pub(crate) fn session_scope(&mut self) -> Result<Option<SessionScope>> {
        let database: Option<Option<String>> =
            self.conn.query_first("select database()").driver()?;
        Ok(database
            .flatten()
            .map(|schema| SessionScope { schema, role: None }))
    }

    /// Restore the default database, and autocommit unless a transaction is open,
    /// which that would commit
    pub(crate) fn restore_session_scope(&mut self, scope: &SessionScope) -> Result<()> {
        if self.session_scope()?.as_ref() != Some(scope) {
            let database = scope.schema.replace('`', "``");
            self.conn.query_drop(format!("use `{database}`")).driver()?;
        }
        if self.in_transaction {
            return Ok(());
        }
        self.enable_autocommit()
    }

    /// What runs outside a transaction is lost at the end of the session without
    /// it. The server's configuration, or a migration, can turn it off.
    fn enable_autocommit(&mut self) -> Result<()> {
        self.conn.query_drop("set autocommit = 1").driver()
    }

    /// `begin` starts a block instead in MariaDB's `ORACLE` mode
    pub(crate) fn begin(&mut self) -> Result<()> {
        self.conn.query_drop("start transaction").driver()?;
        self.in_transaction = true;
        Ok(())
    }

    fn end_transaction(&mut self, statement: &str) -> Result<()> {
        self.conn.query_drop(statement).driver()?;
        self.in_transaction = false;
        self.enable_autocommit()
    }

    /// MySQL DDL ends the transaction by design, so this never reports a change
    pub(crate) fn transaction_id(&mut self) -> Result<Option<i64>> {
        Ok(None)
    }

    /// Commits a transaction that a migration which ran without one left open,
    /// since the session can't tell whether there is one
    pub(crate) fn left_transaction_open(&mut self) -> Result<bool> {
        self.end_transaction("commit")?;
        Ok(false)
    }

    pub(crate) fn commit(&mut self) -> Result<()> {
        self.end_transaction("commit")
    }

    pub(crate) fn rollback(&mut self) -> Result<()> {
        self.end_transaction("rollback")
    }

    /// Take the advisory lock if it is free, returning whether it was taken. The
    /// server releases it automatically if this connection (session) drops.
    pub(crate) fn try_lock(&mut self) -> Result<bool> {
        self.get_lock(&lock_name(&self.database, &self.table))
    }

    /// Wait for the advisory lock `name`, returning whether it was taken. A setup
    /// goes on without it on a server that prohibits them, since it only guards
    /// against another setup at the same time.
    fn wait_for_lock(&mut self, name: &str) -> Result<bool> {
        match poll(None, || Ok(self.get_lock(name)?.then_some(()))) {
            Err(e) if prohibits_locks(&e) => Ok(false),
            res => res.map(|()| true),
        }
    }

    /// Take the advisory lock `name` if it is free. It doesn't wait on the
    /// server, where `max_execution_time` would cancel it.
    fn get_lock(&mut self, name: &str) -> Result<bool> {
        let got: Option<Option<i64>> = self
            .conn
            .exec_first("select get_lock(?, 0)", (name,))
            .driver()?;
        match got.flatten() {
            Some(1) => Ok(true),
            Some(0) => Ok(false),
            // NULL: the server could not take the lock
            _ => bail!(
                Migration,
                "could not acquire mysql advisory lock `{}`",
                name
            ),
        }
    }

    pub(crate) fn release_lock(&mut self) -> Result<()> {
        let name = lock_name(&self.database, &self.table);
        self.release(&name)
    }

    fn release(&mut self, name: &str) -> Result<()> {
        self.conn
            .exec_drop("select release_lock(?)", (name,))
            .driver()
    }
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

    /// Requires a running mysql instance; set `MYSQL_TEST_CONN_STR`
    /// (e.g. `mysql://user:pass@localhost/db`) to run
    #[test]
    fn migration_table_lifecycle() {
        let conn_str = match std::env::var("MYSQL_TEST_CONN_STR") {
            Ok(s) => s,
            Err(_) => {
                eprintln!("MYSQL_TEST_CONN_STR not set, skipping");
                return;
            }
        };
        let mut conn = MySqlConn::connect(&conn_str, None).unwrap();

        // drop any leftover table from an earlier interrupted run
        conn.execute_batch("drop table if exists __migrant_migrations;")
            .unwrap();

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
        conn.insert_tag("alter2", Some("def456"), true).unwrap();
        // Recorded order is authoritative: records come back in insertion (id)
        // order, each carrying its tag, checksum (NULL where None), and kind.
        assert_eq!(
            vec![
                record("initial", Some("abc123"), false),
                record("alter1", None, false),
                record("alter2", Some("def456"), true),
            ],
            untimed(conn.applied_records().unwrap())
        );

        // `applied_at` is populated by the column default.
        let stamped: Option<i64> = conn
            .conn
            .query_first("select count(*) from __migrant_migrations where applied_at is not null")
            .unwrap();
        assert_eq!(Some(3), stamped);

        // REPEAT-6: a repeatable row is updated in place, keeping its id.
        let id_before: Option<i64> = conn
            .conn
            .query_first("select id from __migrant_migrations where tag = 'alter2'")
            .unwrap();
        conn.update_tag("alter2", Some("ghi789")).unwrap();
        let records = untimed(conn.applied_records().unwrap());
        assert_eq!(3, records.len(), "an update must not insert another row");
        assert_eq!(record("alter2", Some("ghi789"), true), records[2]);
        let id_after: Option<i64> = conn
            .conn
            .query_first("select id from __migrant_migrations where tag = 'alter2'")
            .unwrap();
        assert_eq!(id_before, id_after, "the row keeps its recorded order");

        // A rename changes the tag in place, keeping the row's position.
        conn.rename_tag("alter1", "alter1-renamed").unwrap();
        assert_eq!(
            record("alter1-renamed", None, false),
            untimed(conn.applied_records().unwrap())[1]
        );
        conn.rename_tag("alter1-renamed", "alter1").unwrap();

        conn.remove_tag("alter2").unwrap();
        assert_eq!(2, untimed(conn.applied_records().unwrap()).len());

        conn.remove_tag("alter1").unwrap();
        conn.remove_tag("initial").unwrap();
        assert_eq!(0, untimed(conn.applied_records().unwrap()).len());

        conn.execute_batch("drop table __migrant_migrations;")
            .unwrap();

        setup_upgrades_legacy_table(&mut conn);
    }

    /// A table created by 0.x through 1.0.0-rc.2 is upgraded in place, keeping
    /// its tags in the order they were recorded. Runs inside
    /// `migration_table_lifecycle` since both use the one table name.
    fn setup_upgrades_legacy_table(conn: &mut MySqlConn) {
        conn.execute_batch(
            "create table __migrant_migrations(tag varchar(512) unique);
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
        assert_eq!(
            vec![
                record("20170101000000_b", None, false),
                record("20160101000000_a", None, false),
                record("20180101000000_c", None, false),
            ],
            untimed(conn.applied_records().unwrap()),
            "insertion order is kept and untagged rows are dropped"
        );
        conn.insert_tag("20190101000000_d", Some("abc"), true)
            .unwrap();
        assert_eq!(
            record("20190101000000_d", Some("abc"), true),
            untimed(conn.applied_records().unwrap())[3]
        );
        let stamped: Option<i64> = conn
            .conn
            .query_first("select count(*) from __migrant_migrations where applied_at is not null")
            .unwrap();
        assert_eq!(Some(4), stamped);
        assert!(
            conn.insert_tag("20190101000000_d", None, false).is_err(),
            "tag stays unique"
        );

        conn.execute_batch(
            "alter table __migrant_migrations modify column is_repeatable boolean null;
             update __migrant_migrations set is_repeatable = null;",
        )
        .unwrap();
        let err = conn.applied_records().unwrap_err();
        assert!(err.driver_error().is_some(), "{err:?}");

        conn.execute_batch("drop table __migrant_migrations;")
            .unwrap();
    }

    // LOCK-9
    #[test]
    fn lock_name_identifies_the_database_and_table() {
        let name = lock_name("app", DEFAULT_TABLE);
        assert_eq!(name, lock_name("app", DEFAULT_TABLE));
        assert_eq!(name, lock_name("APP", DEFAULT_TABLE));
        assert_ne!(name, lock_name("other", DEFAULT_TABLE));
        assert_ne!(name, lock_name("app", "schema_history"));
        // `GET_LOCK` rejects a name over 64 characters.
        assert!(lock_name(&"d".repeat(64), &"t".repeat(64)).len() <= 64);
        assert_ne!(name, setup_lock_name("app", DEFAULT_TABLE));
    }

    // LOCK-12
    #[test]
    fn a_cluster_can_prohibit_locks() {
        let error = |code: u16, message: &str| -> Error {
            let error = mysql::Error::MySqlError(mysql::error::MySqlError {
                state: "HY000".into(),
                message: message.into(),
                code,
            });
            Err::<(), _>(error).driver().unwrap_err()
        };
        assert!(prohibits_locks(&error(
            1105,
            "Percona-XtraDB-Cluster prohibits use of GET_LOCK with pxc_strict_mode = ENFORCING"
        )));
        assert!(prohibits_locks(&error(
            1235,
            "This version of MariaDB doesn't yet support 'GET_LOCK in cluster (WSREP_ON=ON)'"
        )));
        assert!(!prohibits_locks(&error(
            1317,
            "Query execution was interrupted"
        )));
        assert!(!prohibits_locks(&Error::Config("get_lock".into())));
    }

    /// Advisory-lock behavior. The scenarios share a lock name, so they run
    /// sequentially inside a single `#[test]` rather than racing each other
    /// under cargo's parallel runner.
    /// Requires a running mysql instance (`MYSQL_TEST_CONN_STR`).
    #[test]
    fn advisory_lock() {
        let conn_str = match std::env::var("MYSQL_TEST_CONN_STR") {
            Ok(s) => s,
            Err(_) => {
                eprintln!("MYSQL_TEST_CONN_STR not set, skipping");
                return;
            }
        };
        lock_is_exclusive(&conn_str);
        lock_is_per_database_and_table(&conn_str);
        lock_survives_in_transaction_error(&conn_str);
    }

    /// A connection whose lock no other test contends for:
    /// `migration_table_lifecycle` takes the default table's when it upgrades.
    fn lock_conn(conn_str: &str) -> MySqlConn {
        MySqlConn::connect(conn_str, None)
            .unwrap()
            .with_table("lock_test".into())
    }

    /// Holding one database's lock leaves another database, and another table
    /// in the same one, free to migrate.
    fn lock_is_per_database_and_table(conn_str: &str) {
        let mut holder = lock_conn(conn_str);
        assert!(holder.try_lock().unwrap());

        let mut other_database = lock_conn(conn_str);
        other_database.database = "another_database".into();
        assert!(other_database.try_lock().unwrap());

        let mut other_table = MySqlConn::connect(conn_str, None)
            .unwrap()
            .with_table("schema_history".into());
        assert!(other_table.try_lock().unwrap());
    }

    /// While one session holds the lock, another cannot, and it becomes
    /// available again once released.
    fn lock_is_exclusive(conn_str: &str) {
        let mut holder = lock_conn(conn_str);
        let mut other = lock_conn(conn_str);

        assert!(holder.try_lock().unwrap());
        assert!(
            !other.try_lock().unwrap(),
            "second session must not acquire a held lock"
        );
        holder.release_lock().unwrap();
        assert!(
            other.try_lock().unwrap(),
            "lock must be available once released"
        );
        other.release_lock().unwrap();
    }

    /// The session-scoped lock survives a failed statement inside an explicit
    /// transaction followed by the in-place rollback recovery `with_conn`
    /// performs on server errors.
    fn lock_survives_in_transaction_error(conn_str: &str) {
        let mut holder = lock_conn(conn_str);
        let mut other = lock_conn(conn_str);

        assert!(holder.try_lock().unwrap());
        // Provoke an error inside an explicit transaction.
        holder.begin().unwrap();
        assert!(holder
            .execute_batch("select * from does_not_exist")
            .is_err());
        // Recover in place, exactly as `with_conn` does on a server error.
        holder.rollback().unwrap();

        // The session survived, so it still holds the lock.
        assert!(
            !other.try_lock().unwrap(),
            "advisory lock must survive an in-transaction error"
        );
        // The recovered connection is usable again.
        let one: Option<i64> = holder.conn.query_first("select 1").unwrap();
        assert_eq!(Some(1), one);

        holder.release_lock().unwrap();
        other.release_lock().unwrap();
    }
}
