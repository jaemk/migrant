/*!
Postgres driver
*/
use std::borrow::Cow;
use std::path::Path;
use std::time::{Duration, Instant};

use log::warn;
use postgres::error::ErrorPosition;
use postgres::Client;

use super::{
    lock_digest, render, sql, AppliedRecord, SessionScope, TableSetup, TableState, DEFAULT_TABLE,
};
use crate::errors::*;
use crate::macros::bail;

/// Session-level advisory lock key for the default migrations table.
///
/// The value is arbitrary but must be identical across every process using
/// this library so they contend for the same lock. `pg_try_advisory_lock` takes a
/// single `bigint`; this constant is stable and namespaced to migrant.
const ADVISORY_LOCK_KEY: i64 = 30_796_665_483_397_364;

/// How long to try to reach the session that holds the lock, to release it
const RELEASE_TIMEOUT: Duration = Duration::from_secs(1);

/// Key of the advisory lock that serializes runs recording into `table`.
/// Postgres scopes advisory locks to the database, so the key only has to tell
/// its tables apart.
fn lock_key(table: &str) -> i64 {
    if table == DEFAULT_TABLE {
        return ADVISORY_LOCK_KEY;
    }
    let digest = lock_digest(&format!("migrant\0{}", table));
    i64::from_be_bytes(digest[..8].try_into().expect("8 of 32 bytes"))
}

/// Key of the advisory lock that serializes creating or upgrading `table`. It
/// is not [`lock_key`], so that `setup` doesn't wait for another process's run.
fn setup_lock_key(table: &str) -> i64 {
    let digest = lock_digest(&format!("migrant-setup\0{}", table));
    i64::from_be_bytes(digest[..8].try_into().expect("8 of 32 bytes"))
}

/// The message of a driver error, which displays as only "db error" or "error
/// connecting to server" itself: the server's message with the parts `psql`
/// prints, or the underlying causes of a client-side error
pub(crate) fn error_message(error: &postgres::Error, line: Option<usize>) -> String {
    let Some(db) = error.as_db_error() else {
        let mut message = error.to_string();
        let mut cause = std::error::Error::source(error);
        while let Some(error) = cause {
            let text = error.to_string();
            if !message.contains(&text) {
                message.push_str(": ");
                message.push_str(&text);
            }
            cause = error.source();
        }
        return message;
    };
    let mut message = format!("{}: {}", db.severity(), db.message());
    if let Some(line) = line {
        message.push_str(&format!(" (line {})", line));
    }
    for (label, text) in [
        ("DETAIL", db.detail()),
        ("HINT", db.hint()),
        ("CONTEXT", db.where_()),
    ] {
        if let Some(text) = text {
            message.push_str(&format!("\n{}: {}", label, text));
        }
    }
    message
}

/// The line of `sql` that a server error points at
fn error_line(error: &postgres::Error, sql: &str) -> Option<usize> {
    match error.as_db_error()?.position()? {
        ErrorPosition::Original(position) => Some(line_at(sql, *position)),
        // in a query that a function ran, which `CONTEXT` describes
        ErrorPosition::Internal { .. } => None,
    }
}

/// The line of the character at `position`, both counting from 1
fn line_at(sql: &str, position: u32) -> usize {
    let before = usize::try_from(position).map_or(usize::MAX, |p| p.saturating_sub(1));
    1 + sql.chars().take(before).filter(|&c| c == '\n').count()
}

/// A live postgres connection
pub(crate) struct PgConn {
    pub(crate) client: Client,
    table: String,
    /// Process id of the server session that took the advisory lock. Through a
    /// pooler that assigns a server connection per transaction, later statements
    /// can run on another one.
    locked_by: Option<i64>,
}

impl PgConn {
    /// Connect to postgres. The connection string's `sslmode` and the
    /// optional root `cert` file pick TLS and verification; see
    /// [`pg_tls`](super::pg_tls).
    pub(crate) fn connect(conn_str: &str, cert: Option<&Path>) -> Result<Self> {
        Ok(Self {
            client: super::pg_tls::connect(conn_str, cert)?,
            table: DEFAULT_TABLE.to_owned(),
            locked_by: None,
        })
    }

    /// Use a client that the application connected
    pub(crate) fn from_client(client: Client) -> Result<Self> {
        let mut conn = Self {
            client,
            table: DEFAULT_TABLE.to_owned(),
            locked_by: None,
        };
        // The migrator would commit what it did.
        if conn.in_transaction()? {
            bail!(Config, "the postgres client has a transaction open")
        }
        Ok(conn)
    }

    /// Whether statements share a transaction. A standby has no transaction ids to
    /// tell that by, and runs no migrations.
    fn in_transaction(&mut self) -> Result<bool> {
        let mut id = || -> Result<Option<i64>> {
            let current = "select case when not pg_is_in_recovery() then txid_current() end";
            self.client
                .query_one(current, &[])
                .driver()?
                .try_get(0)
                .driver()
        };
        let first = id()?;
        Ok(first.is_some() && id()? == first)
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
        if self.table_state()? == TableState::Current {
            return Ok(TableSetup::Current);
        }
        self.begin()?;
        match self.create_or_upgrade_table() {
            Ok(outcome) => {
                self.commit()?;
                Ok(outcome)
            }
            Err(e) => {
                let _ = self.rollback();
                Err(e)
            }
        }
    }

    /// Every operation on the table starts here, so this also rejects a server that
    /// would only fail once a migration has run
    fn table_columns(&mut self) -> Result<Vec<String>> {
        let stmt = self.sql(sql::PG_TABLE_COLUMNS);
        let row = self.client.query_one(&*stmt, &[]).driver()?;
        let version: String = row.try_get(0).driver()?;
        if version.starts_with("CockroachDB") {
            bail!(
                Config,
                "CockroachDB is not supported. Its advisory locks do nothing, and it commits a \
                 migration's transaction at each schema change"
            )
        }
        row.try_get(1).driver()
    }

    /// Create a missing table, or add the columns missing from one created by an
    /// older version, inside the caller's transaction. The setup lock makes a
    /// concurrent setup wait and then find nothing left to do; `create table if
    /// not exists` alone fails when two sessions create at the same time.
    fn create_or_upgrade_table(&mut self) -> Result<TableSetup> {
        let key = setup_lock_key(&self.table);
        self.client
            .execute("select pg_advisory_xact_lock($1)", &[&key])
            .driver()?;
        let missing = match self.table_state()? {
            TableState::Missing => {
                let stmt = self.sql(sql::PG_CREATE_TABLE);
                self.client.batch_execute(&stmt).driver()?;
                return Ok(TableSetup::Created);
            }
            TableState::Current => return Ok(TableSetup::Current),
            TableState::Outdated(missing) => missing,
        };
        let lock = self.sql("lock table __migrant_migrations in access exclusive mode");
        self.client.batch_execute(&lock).driver()?;
        for (column, stmt) in sql::PG_ADD_COLUMNS {
            if missing.contains(&column) {
                let stmt = self.sql(stmt);
                self.client.batch_execute(&stmt).driver()?;
            }
        }
        let tighten = self.sql(sql::PG_TIGHTEN_TAG);
        self.client.batch_execute(&tighten).driver()?;
        Ok(TableSetup::Upgraded)
    }

    pub(crate) fn applied_records(&mut self) -> Result<Vec<AppliedRecord>> {
        let stmt = self.sql(sql::GET_MIGRATIONS_PG);
        let rows = self.client.query(&*stmt, &[]).driver()?;
        // `get` panics on a value of another type, which an altered table can have.
        rows.iter()
            .map(|row| {
                Ok(AppliedRecord {
                    tag: row.try_get(0).driver()?,
                    checksum: row.try_get(1).driver()?,
                    repeatable: row.try_get(2).driver()?,
                    applied_at: row.try_get(3).driver()?,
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
        let stmt = self.sql(sql::INSERT_MIGRATION_PG_SQLITE);
        self.client
            .execute(&*stmt, &[&tag, &checksum, &repeatable])
            .driver()?;
        Ok(())
    }

    pub(crate) fn update_tag(&mut self, tag: &str, checksum: Option<&str>) -> Result<()> {
        let stmt = self.sql(sql::UPDATE_MIGRATION_PG);
        self.client.execute(&*stmt, &[&checksum, &tag]).driver()?;
        Ok(())
    }

    pub(crate) fn set_checksum(&mut self, tag: &str, checksum: &str) -> Result<()> {
        let stmt = self.sql(sql::SET_CHECKSUM_PG_SQLITE);
        self.client.execute(&*stmt, &[&checksum, &tag]).driver()?;
        Ok(())
    }

    pub(crate) fn rename_tag(&mut self, from: &str, to: &str) -> Result<()> {
        let stmt = self.sql(sql::RENAME_TAG_PG_SQLITE);
        self.client.execute(&*stmt, &[&to, &from]).driver()?;
        Ok(())
    }

    pub(crate) fn remove_tag(&mut self, tag: &str) -> Result<()> {
        let stmt = self.sql(sql::REMOVE_MIGRATION_PG_SQLITE);
        self.client.execute(&*stmt, &[&tag]).driver()?;
        Ok(())
    }

    pub(crate) fn execute_batch(&mut self, stmt: &str) -> Result<()> {
        if stmt.is_empty() {
            return Ok(());
        }
        self.client
            .batch_execute(stmt)
            .map_err(|error| Error::Driver {
                line: error_line(&error, stmt),
                statement: None,
                error: Box::new(error),
            })
    }

    /// The session's `search_path` and role, which a migration can change
    pub(crate) fn session_scope(&mut self) -> Result<Option<SessionScope>> {
        let row = self
            .client
            .query_one(
                "select current_setting('search_path'), current_setting('role')",
                &[],
            )
            .driver()?;
        Ok(Some(SessionScope {
            schema: row.try_get(0).driver()?,
            role: row.try_get(1).driver()?,
        }))
    }

    pub(crate) fn restore_session_scope(&mut self, scope: &SessionScope) -> Result<()> {
        self.client
            .execute(
                "select set_config(name, value, false) \
                 from (values ('role', $1::text), ('search_path', $2::text)) as scope (name, value) \
                 where current_setting(name) <> value",
                &[&scope.role, &scope.schema],
            )
            .driver()?;
        Ok(())
    }

    /// Begin a transaction, which must be on the session that holds the advisory
    /// lock if this connection took it. On an error the caller rolls back.
    pub(crate) fn begin(&mut self) -> Result<()> {
        self.client.batch_execute("begin").driver()?;
        let Some(holder) = self.locked_by else {
            return Ok(());
        };
        let session: i64 = self
            .client
            .query_one("select pg_backend_pid()::int8", &[])
            .driver()?
            .try_get(0)
            .driver()?;
        if session != holder {
            bail!(
                Config,
                "the migration lock is held by another server connection than this transaction's. \
                 Connect to postgres directly, not through a pooler that assigns a connection \
                 per transaction"
            )
        }
        Ok(())
    }

    /// The current transaction's id. Outside a transaction block each statement
    /// is its own transaction, so it never matches an earlier one's.
    pub(crate) fn transaction_id(&mut self) -> Result<Option<i64>> {
        self.client
            .query_one("select txid_current()", &[])
            .driver()?
            .try_get(0)
            .driver()
    }

    /// Whether a migration that ran without a transaction left one of its own open
    pub(crate) fn left_transaction_open(&mut self) -> Result<bool> {
        let id = self.transaction_id()?;
        Ok(self.transaction_id()? == id)
    }

    pub(crate) fn commit(&mut self) -> Result<()> {
        self.client.batch_execute("commit").driver()
    }

    pub(crate) fn rollback(&mut self) -> Result<()> {
        self.client.batch_execute("rollback").driver()
    }

    /// Take the session-level advisory lock if it is free, returning whether it
    /// was taken. Postgres releases it automatically if this connection
    /// (session) drops.
    pub(crate) fn try_lock(&mut self) -> Result<bool> {
        let key = lock_key(&self.table);
        let row = self
            .client
            .query_one(
                "select pg_try_advisory_lock($1), pg_backend_pid()::int8",
                &[&key],
            )
            .driver()?;
        let taken = row.try_get(0).driver()?;
        self.locked_by = if taken {
            Some(row.try_get(1).driver()?)
        } else {
            None
        };
        Ok(taken)
    }

    /// Release the advisory lock, if this connection took it. Another session can't,
    /// so through a pooler this tries for a while to get the one that can.
    pub(crate) fn release_lock(&mut self) -> Result<()> {
        let Some(holder) = self.locked_by.take() else {
            return Ok(());
        };
        let key = lock_key(&self.table);
        let started = Instant::now();
        while started.elapsed() < RELEASE_TIMEOUT {
            let released: Option<bool> = self
                .client
                .query_one(
                    "select case when pg_backend_pid()::int8 = $2 \
                     then pg_advisory_unlock($1) end",
                    &[&key, &holder],
                )
                .driver()?
                .try_get(0)
                .driver()?;
            if released.is_some() {
                return Ok(());
            }
        }
        warn!(
            "The migration lock is still held by server process {}, on a connection of the \
             pooler. Other runs wait for it until that connection closes. `select \
             pg_terminate_backend({})` closes it",
            holder, holder
        );
        Ok(())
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

    /// Requires a running postgres instance; set `POSTGRES_TEST_CONN_STR`
    /// (e.g. `postgres://user:pass@localhost/db`) to run
    #[test]
    fn migration_table_lifecycle() {
        let conn_str = match std::env::var("POSTGRES_TEST_CONN_STR") {
            Ok(s) => s,
            Err(_) => {
                eprintln!("POSTGRES_TEST_CONN_STR not set, skipping");
                return;
            }
        };
        let mut conn = PgConn::connect(&conn_str, None).unwrap();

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
        let stamped: i64 = conn
            .client
            .query_one(
                "select count(*) from __migrant_migrations where applied_at is not null",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(3, stamped);

        // REPEAT-6: a repeatable row is updated in place, keeping its id.
        let id_before: i32 = conn
            .client
            .query_one(
                "select id from __migrant_migrations where tag = 'alter2'",
                &[],
            )
            .unwrap()
            .get(0);
        conn.update_tag("alter2", Some("ghi789")).unwrap();
        let records = untimed(conn.applied_records().unwrap());
        assert_eq!(3, records.len(), "an update must not insert another row");
        assert_eq!(record("alter2", Some("ghi789"), true), records[2]);
        let id_after: i32 = conn
            .client
            .query_one(
                "select id from __migrant_migrations where tag = 'alter2'",
                &[],
            )
            .unwrap()
            .get(0);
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
    fn setup_upgrades_legacy_table(conn: &mut PgConn) {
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
        let stamped: i64 = conn
            .client
            .query_one(
                "select count(*) from __migrant_migrations where applied_at is not null",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(4, stamped);
        assert!(
            conn.insert_tag("20190101000000_d", None, false).is_err(),
            "tag stays unique"
        );

        conn.execute_batch(
            "alter table __migrant_migrations alter column is_repeatable drop not null;
             update __migrant_migrations set is_repeatable = null;",
        )
        .unwrap();
        let err = conn.applied_records().unwrap_err();
        assert!(err.driver_error().is_some(), "{err:?}");

        conn.execute_batch("drop table __migrant_migrations;")
            .unwrap();
    }

    // BACKEND-15
    /// CockroachDB is told by its `version()`, which another schema's stands in for here
    #[test]
    fn cockroachdb_is_a_config_error() {
        let Ok(conn_str) = std::env::var("POSTGRES_TEST_CONN_STR") else {
            eprintln!("POSTGRES_TEST_CONN_STR not set, skipping");
            return;
        };
        let mut conn = PgConn::connect(&conn_str, None).unwrap();
        conn.execute_batch(
            "drop schema if exists migrant_cockroach cascade;
             create schema migrant_cockroach;
             create function migrant_cockroach.version() returns text language sql
                 as $$ select 'CockroachDB CCL v26.4.3 (x86_64-pc-linux-gnu)'::text $$;
             set search_path = migrant_cockroach, pg_catalog;",
        )
        .unwrap();
        for err in [
            conn.table_state().unwrap_err(),
            conn.setup_migration_table().unwrap_err(),
        ] {
            assert!(err.is_config(), "{err:?}");
            assert!(err.to_string().contains("CockroachDB"), "{err}");
        }
        conn.execute_batch("drop schema migrant_cockroach cascade")
            .unwrap();
    }

    // ERRORH-6
    #[test]
    fn line_at_counts_characters() {
        let sql = "select 1;\n-- \u{e9}\u{e9}\u{e9}\r\nselect nope;";
        assert_eq!(1, line_at(sql, 1));
        assert_eq!(1, line_at(sql, 10), "the newline ends its line");
        assert_eq!(2, line_at(sql, 11));
        assert_eq!(2, line_at(sql, 18));
        assert_eq!(3, line_at(sql, 19));
        assert_eq!(3, line_at(sql, 1000), "past the end, e.g. at end of input");
    }

    // LOCK-9
    #[test]
    fn lock_key_identifies_the_table() {
        // Release candidates lock the default table under this key.
        assert_eq!(30_796_665_483_397_364, lock_key(DEFAULT_TABLE));
        let custom = lock_key("ops.schema_history");
        assert_eq!(custom, lock_key("ops.schema_history"));
        assert_ne!(custom, lock_key("schema_history"));
        assert_ne!(custom, lock_key(DEFAULT_TABLE));
    }

    /// Holding one table's lock leaves another table in the same database free
    /// to migrate.
    fn lock_is_per_table(conn_str: &str) {
        let mut holder = PgConn::connect(conn_str, None).unwrap();
        assert!(holder.try_lock().unwrap());
        let mut other_table = PgConn::connect(conn_str, None)
            .unwrap()
            .with_table("schema_history".into());
        assert!(other_table.try_lock().unwrap());
        other_table.release_lock().unwrap();
        holder.release_lock().unwrap();
    }

    /// Advisory-lock behavior. The scenarios share the one fixed lock key, so
    /// they run as a single test rather than racing each other for it under
    /// cargo's parallel runner. Requires a running postgres instance
    /// (`POSTGRES_TEST_CONN_STR`).
    #[test]
    fn advisory_lock() {
        let conn_str = match std::env::var("POSTGRES_TEST_CONN_STR") {
            Ok(s) => s,
            Err(_) => {
                eprintln!("POSTGRES_TEST_CONN_STR not set, skipping");
                return;
            }
        };
        lock_is_exclusive(&conn_str);
        lock_is_per_table(&conn_str);
        lock_survives_in_transaction_error(&conn_str);
        transactions_need_the_session_of_the_lock(&conn_str);
    }

    // LOCK-11
    /// A pooler that assigns a server connection per transaction can switch to another
    /// one after the lock, as swapping the clients does here.
    fn transactions_need_the_session_of_the_lock(conn_str: &str) {
        let mut conn = PgConn::connect(conn_str, None).unwrap();
        let mut other = PgConn::connect(conn_str, None).unwrap();
        assert!(conn.try_lock().unwrap());
        conn.begin().unwrap();
        conn.rollback().unwrap();

        std::mem::swap(&mut conn.client, &mut other.client);
        let err = conn.begin().unwrap_err();
        assert!(err.is_config(), "{err:?}");
        // The CLI looks for this to add its hint.
        assert!(err.to_string().contains("not through a pooler"), "{err}");
        conn.rollback().unwrap();

        // Only the session that has it can release the lock.
        let holder = conn.locked_by;
        conn.release_lock().unwrap();
        let mut third = PgConn::connect(conn_str, None).unwrap();
        assert!(!third.try_lock().unwrap());
        conn.locked_by = holder;
        std::mem::swap(&mut conn.client, &mut other.client);
        conn.release_lock().unwrap();
        assert!(third.try_lock().unwrap());
        third.release_lock().unwrap();
    }

    /// While one session holds the lock, another cannot, and it becomes
    /// available again once released.
    fn lock_is_exclusive(conn_str: &str) {
        let mut holder = PgConn::connect(conn_str, None).unwrap();
        let mut other = PgConn::connect(conn_str, None).unwrap();

        // `pg_try_advisory_lock` returns immediately with whether it got the lock.
        let try_lock = |c: &mut PgConn| -> bool {
            c.client
                .query_one("select pg_try_advisory_lock($1)", &[&ADVISORY_LOCK_KEY])
                .unwrap()
                .get(0)
        };

        assert!(holder.try_lock().unwrap());
        assert!(
            !try_lock(&mut other),
            "second session must not acquire a held lock"
        );
        holder.release_lock().unwrap();
        assert!(try_lock(&mut other), "lock must be available once released");
        // release the try-lock we just took so we don't leak it on the session
        other
            .client
            .execute("select pg_advisory_unlock($1)", &[&ADVISORY_LOCK_KEY])
            .unwrap();
    }

    /// After an error inside a transaction, recovering the connection in place
    /// with `rollback` (as `Config::with_conn` does) keeps the session alive, so
    /// the advisory lock it holds survives the error and the connection stays
    /// usable. This is what lets a `force`d migration run keep holding the lock
    /// past a failed migration.
    fn lock_survives_in_transaction_error(conn_str: &str) {
        let mut holder = PgConn::connect(conn_str, None).unwrap();
        let mut other = PgConn::connect(conn_str, None).unwrap();

        assert!(holder.try_lock().unwrap());
        // Provoke an error inside an explicit transaction: postgres leaves the
        // connection in an aborted-transaction state.
        holder.begin().unwrap();
        assert!(holder
            .execute_batch("select * from does_not_exist")
            .is_err());
        // Recover in place, exactly as `with_conn` does on a server error.
        holder.rollback().unwrap();

        // The session survived, so it still holds the lock and another session
        // cannot take it (`not pg_try_advisory_lock` is true when it is held).
        let still_held: bool = other
            .client
            .query_one("select not pg_try_advisory_lock($1)", &[&ADVISORY_LOCK_KEY])
            .unwrap()
            .get(0);
        assert!(
            still_held,
            "advisory lock must survive an in-transaction error"
        );
        // The recovered connection is usable again.
        let one: i32 = holder.client.query_one("select 1", &[]).unwrap().get(0);
        assert_eq!(1, one);

        holder.release_lock().unwrap();
        // Drop any advisory locks `other` may have taken so none leak on its session.
        other
            .client
            .execute("select pg_advisory_unlock_all()", &[])
            .unwrap();
    }
}
