/*!
Postgres driver
*/
use std::path::Path;

use postgres::{Client, NoTls};

use super::{missing_columns, sql, AppliedRecord, TableSetup};
use crate::errors::*;
use crate::macros::err;

/// Session-level advisory lock key that serializes concurrent migration runs.
///
/// The value is arbitrary but must be identical across every process using
/// this library so they contend for the same lock. `pg_advisory_lock` takes a
/// single `bigint`; this constant is stable and namespaced to migrant.
const ADVISORY_LOCK_KEY: i64 = 30_796_665_483_397_364;

/// A live postgres connection
pub(crate) struct PgConn {
    client: Client,
}

fn tls_connector(cert: &Path) -> Result<postgres_native_tls::MakeTlsConnector> {
    let cert =
        std::fs::read(cert).map_err(|e| err!(Migration, "postgres cert file error {}", e))?;
    let cert = native_tls::Certificate::from_pem(&cert)
        .map_err(|e| err!(Migration, "postgres cert load error {}", e))?;
    let connector = native_tls::TlsConnector::builder()
        .add_root_certificate(cert)
        .build()
        .map_err(|e| err!(Migration, "postgres tls-connection error {}", e))?;
    Ok(postgres_native_tls::MakeTlsConnector::new(connector))
}

/// Build a TLS connector that trusts the system's root certificates.
fn system_tls_connector() -> Result<postgres_native_tls::MakeTlsConnector> {
    let connector = native_tls::TlsConnector::new()
        .map_err(|e| err!(Migration, "postgres tls-connection error {}", e))?;
    Ok(postgres_native_tls::MakeTlsConnector::new(connector))
}

/// Extract the `sslmode` param value (if any) from a postgres connection
/// string, handling both URL-style query params (`?sslmode=require`) and
/// libpq keyword/value strings (`sslmode=require`).
fn sslmode_value(conn_str: &str) -> Option<&str> {
    conn_str
        .split(|c: char| c.is_whitespace() || matches!(c, '?' | '&' | ';'))
        .find_map(|token| {
            let (key, value) = token.split_once('=')?;
            key.trim().eq_ignore_ascii_case("sslmode").then_some(value)
        })
        .map(str::trim)
}

/// Decide whether a connection string requests TLS.
///
/// Returns `false` when no `sslmode` param is present or it is `disable`
/// (the historical default), and `true` for any other value
/// (`prefer`/`require`/`verify-ca`/`verify-full`).
fn conn_str_wants_tls(conn_str: &str) -> bool {
    match sslmode_value(conn_str) {
        None => false,
        Some(mode) => !mode.eq_ignore_ascii_case("disable"),
    }
}

impl PgConn {
    /// Connect to postgres, selecting a TLS backend from the connection string.
    ///
    /// - When a custom `cert` file is given, the server is verified against
    ///   that root certificate.
    /// - Otherwise the connection string's `sslmode` param decides: absent or
    ///   `disable` connects without TLS (the default); any other value
    ///   (`prefer`/`require`/`verify-ca`/`verify-full`) connects with a
    ///   `native-tls` connector using the system trust roots.
    pub(crate) fn connect(conn_str: &str, cert: Option<&Path>) -> Result<Self> {
        let client = match cert {
            Some(cert) => Client::connect(conn_str, tls_connector(cert)?).driver()?,
            None if conn_str_wants_tls(conn_str) => {
                Client::connect(conn_str, system_tls_connector()?).driver()?
            }
            None => Client::connect(conn_str, NoTls).driver()?,
        };
        Ok(Self { client })
    }

    pub(crate) fn migration_table_exists(&mut self) -> Result<bool> {
        let row = self
            .client
            .query_one(sql::PG_MIGRATION_TABLE_EXISTS, &[])
            .driver()?;
        Ok(row.get(0))
    }

    pub(crate) fn setup_migration_table(&mut self) -> Result<TableSetup> {
        if !self.migration_table_exists()? {
            self.client.execute(sql::PG_CREATE_TABLE, &[]).driver()?;
            return Ok(TableSetup::Created);
        }
        if missing_columns(&self.table_columns()?).is_empty() {
            return Ok(TableSetup::Current);
        }
        self.begin()?;
        match self.upgrade_table() {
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

    fn table_columns(&mut self) -> Result<Vec<String>> {
        let rows = self.client.query(sql::PG_TABLE_COLUMNS, &[]).driver()?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    }

    /// Add the columns missing from a table created by an older version, inside
    /// the caller's transaction. The table lock makes a concurrent setup wait
    /// and then find nothing left to do.
    fn upgrade_table(&mut self) -> Result<TableSetup> {
        self.client
            .batch_execute("lock table __migrant_migrations in access exclusive mode")
            .driver()?;
        let missing = missing_columns(&self.table_columns()?);
        if missing.is_empty() {
            return Ok(TableSetup::Current);
        }
        for (column, stmt) in sql::PG_ADD_COLUMNS {
            if missing.contains(&column) {
                self.client.batch_execute(stmt).driver()?;
            }
        }
        self.client.batch_execute(sql::PG_TIGHTEN_TAG).driver()?;
        Ok(TableSetup::Upgraded)
    }

    pub(crate) fn applied_records(&mut self) -> Result<Vec<AppliedRecord>> {
        let rows = self.client.query(sql::GET_MIGRATIONS, &[]).driver()?;
        Ok(rows
            .iter()
            .map(|row| AppliedRecord {
                tag: row.get(0),
                checksum: row.get(1),
                repeatable: row.get(2),
            })
            .collect())
    }

    pub(crate) fn insert_tag(
        &mut self,
        tag: &str,
        checksum: Option<&str>,
        repeatable: bool,
    ) -> Result<()> {
        self.client
            .execute(
                sql::INSERT_MIGRATION_PG_SQLITE,
                &[&tag, &checksum, &repeatable],
            )
            .driver()?;
        Ok(())
    }

    pub(crate) fn update_tag(&mut self, tag: &str, checksum: Option<&str>) -> Result<()> {
        self.client
            .execute(sql::UPDATE_MIGRATION_PG, &[&checksum, &tag])
            .driver()?;
        Ok(())
    }

    pub(crate) fn rename_tag(&mut self, from: &str, to: &str) -> Result<()> {
        self.client
            .execute(sql::RENAME_TAG_PG_SQLITE, &[&to, &from])
            .driver()?;
        Ok(())
    }

    pub(crate) fn remove_tag(&mut self, tag: &str) -> Result<()> {
        self.client
            .execute(sql::REMOVE_MIGRATION_PG_SQLITE, &[&tag])
            .driver()?;
        Ok(())
    }

    pub(crate) fn execute_batch(&mut self, stmt: &str) -> Result<()> {
        if stmt.is_empty() {
            return Ok(());
        }
        self.client
            .batch_execute(stmt)
            .map_err(|e| err!(Migration, "{}", e))
    }

    pub(crate) fn begin(&mut self) -> Result<()> {
        self.client
            .batch_execute("begin")
            .map_err(|e| err!(Migration, "{}", e))
    }

    pub(crate) fn commit(&mut self) -> Result<()> {
        self.client
            .batch_execute("commit")
            .map_err(|e| err!(Migration, "{}", e))
    }

    pub(crate) fn rollback(&mut self) -> Result<()> {
        self.client
            .batch_execute("rollback")
            .map_err(|e| err!(Migration, "{}", e))
    }

    /// Take the session-level advisory lock, blocking until it is available.
    /// Postgres releases it automatically if this connection (session) drops.
    pub(crate) fn acquire_lock(&mut self) -> Result<()> {
        self.client
            .execute("select pg_advisory_lock($1)", &[&ADVISORY_LOCK_KEY])
            .map_err(|e| err!(Migration, "{}", e))?;
        Ok(())
    }

    pub(crate) fn release_lock(&mut self) -> Result<()> {
        self.client
            .execute("select pg_advisory_unlock($1)", &[&ADVISORY_LOCK_KEY])
            .map_err(|e| err!(Migration, "{}", e))?;
        Ok(())
    }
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
    fn sslmode_value_parsing() {
        assert_eq!(sslmode_value("postgres://user:pass@localhost/db"), None);
        assert_eq!(
            sslmode_value("postgres://user:pass@localhost/db?sslmode=require"),
            Some("require")
        );
        assert_eq!(
            sslmode_value("postgres://u:p@h/db?connect_timeout=10&sslmode=verify-full"),
            Some("verify-full")
        );
        assert_eq!(
            sslmode_value("host=localhost user=u sslmode=disable dbname=db"),
            Some("disable")
        );
        assert_eq!(sslmode_value("host=localhost user=u dbname=db"), None);
    }

    #[test]
    fn conn_str_wants_tls_decision() {
        // no sslmode param -> unchanged default, no TLS
        assert!(!conn_str_wants_tls("postgres://user:pass@localhost/db"));
        assert!(!conn_str_wants_tls("host=localhost user=u dbname=db"));
        // sslmode=disable -> no TLS
        assert!(!conn_str_wants_tls(
            "postgres://user:pass@localhost/db?sslmode=disable"
        ));
        assert!(!conn_str_wants_tls("host=localhost sslmode=disable"));
        // any other sslmode -> TLS
        assert!(conn_str_wants_tls(
            "postgres://user:pass@localhost/db?sslmode=require"
        ));
        assert!(conn_str_wants_tls("host=localhost sslmode=prefer"));
        // sslmode mixed with other params -> TLS
        assert!(conn_str_wants_tls(
            "postgres://u:p@h/db?connect_timeout=10&sslmode=verify-full"
        ));
        // case-insensitive
        assert!(!conn_str_wants_tls("postgres://u:p@h/db?sslmode=DISABLE"));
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
        conn.insert_tag("alter2", Some("def456"), true).unwrap();
        // Recorded order is authoritative: records come back in insertion (id)
        // order, each carrying its tag, checksum (NULL where None), and kind.
        assert_eq!(
            vec![
                record("initial", Some("abc123"), false),
                record("alter1", None, false),
                record("alter2", Some("def456"), true),
            ],
            conn.applied_records().unwrap()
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
        let records = conn.applied_records().unwrap();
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
            conn.applied_records().unwrap()[1]
        );
        conn.rename_tag("alter1-renamed", "alter1").unwrap();

        conn.remove_tag("alter2").unwrap();
        assert_eq!(2, conn.applied_records().unwrap().len());

        conn.remove_tag("alter1").unwrap();
        conn.remove_tag("initial").unwrap();
        assert_eq!(0, conn.applied_records().unwrap().len());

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
            conn.applied_records().unwrap(),
            "insertion order is kept and untagged rows are dropped"
        );
        conn.insert_tag("20190101000000_d", Some("abc"), true)
            .unwrap();
        assert_eq!(
            record("20190101000000_d", Some("abc"), true),
            conn.applied_records().unwrap()[3]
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

        conn.execute_batch("drop table __migrant_migrations;")
            .unwrap();
    }

    /// Advisory-lock behavior. Both scenarios share the one fixed lock key, so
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
        lock_survives_in_transaction_error(&conn_str);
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

        holder.acquire_lock().unwrap();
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

        holder.acquire_lock().unwrap();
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
