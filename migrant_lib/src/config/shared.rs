/*!
The live connection shared by a `Config` and its clones
*/
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};

use crate::drivers::DbConnection;
use crate::errors::*;

/// A lazily established connection, used by one thread at a time
#[derive(Debug, Default)]
pub(super) struct SharedConn {
    conn: Mutex<Option<DbConnection>>,
    /// The thread holding `conn`, so that using it again from inside a
    /// `ConnConfig::with_*` closure is an error instead of a deadlock
    holder: Mutex<Option<ThreadId>>,
    /// Bumped whenever an established connection is dropped (and will be
    /// re-established on next use). Session-scoped state -- notably the
    /// migration advisory lock -- does not survive such a drop, so the
    /// migrator uses this to detect a lost lock mid-run.
    generation: AtomicU64,
    /// Whether the migrator has a transaction open, which it rolls back itself
    in_transaction: AtomicBool,
}

impl SharedConn {
    /// Wait for the connection and hold it until the guard drops
    pub(super) fn hold(&self) -> Result<Held<'_>> {
        let me = thread::current().id();
        // Only the thread holding `conn` stores its own id, so seeing ours means
        // an outer call on this thread holds it and waiting would never end.
        if *lock(&self.holder) == Some(me) {
            return Err(Error::Config(
                "the migrator's connection is already in use by an enclosing \
                 `with_sqlite_connection`, `with_postgres_client`, or `with_mysql_conn` \
                 closure; use the connection passed to the closure"
                    .into(),
            ));
        }
        let conn = lock(&self.conn);
        *lock(&self.holder) = Some(me);
        Ok(Held {
            conn,
            holder: &self.holder,
        })
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Note that an established connection was dropped
    pub(super) fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn in_transaction(&self) -> bool {
        self.in_transaction.load(Ordering::SeqCst)
    }

    pub(super) fn set_in_transaction(&self, open: bool) {
        self.in_transaction.store(open, Ordering::SeqCst);
    }
}

/// Exclusive use of a [`SharedConn`]
pub(super) struct Held<'a> {
    conn: MutexGuard<'a, Option<DbConnection>>,
    holder: &'a Mutex<Option<ThreadId>>,
}

impl Deref for Held<'_> {
    type Target = Option<DbConnection>;
    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.conn
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // Runs before `conn` unlocks, so it can't clear the next holder's id.
        *lock(self.holder) = None;
    }
}

/// Lock a mutex, ignoring poisoning: a panic in a migration leaves the
/// connection usable once its transaction is rolled back
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
