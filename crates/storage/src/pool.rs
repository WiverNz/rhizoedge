//! SQLite connection ownership and operational pragmas.

use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::StorageError;

/// Hub SQLite database handle.
#[derive(Clone)]
pub struct HubDb {
    pool: SqlitePool,
    path: Option<std::path::PathBuf>,
}

/// A write transaction on a pool, as every Hub writer begins one: it takes
/// SQLite's one database-wide write lock at once (`BEGIN IMMEDIATE`, waiting
/// out the busy timeout), so a read inside it never goes stale before its
/// write (`SQLITE_BUSY_SNAPSHOT`). The one place the statement is written.
pub trait BeginWrite {
    /// Begins it.
    fn begin_write(
        &self,
    ) -> impl std::future::Future<Output = Result<Transaction<'static, Sqlite>, sqlx::Error>> + Send;
}

impl BeginWrite for SqlitePool {
    fn begin_write(
        &self,
    ) -> impl std::future::Future<Output = Result<Transaction<'static, Sqlite>, sqlx::Error>> + Send
    {
        self.begin_with("BEGIN IMMEDIATE")
    }
}

impl HubDb {
    /// Opens or creates a file database with ADR-004's pragmas.
    pub async fn connect(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| StorageError::Database(e.to_string()))?;
        }
        let url = format!("sqlite://{}", path.to_string_lossy().replace('\\', "/"));
        let options = SqliteConnectOptions::from_str(&url)
            .map_err(|e| StorageError::Database(e.to_string()))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(std::time::Duration::from_secs(5))
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .map_err(StorageError::from_sqlx)?;
        Ok(Self {
            pool,
            path: Some(path.to_path_buf()),
        })
    }

    /// Creates a shared-cache in-memory database for tests.
    pub async fn in_memory() -> Result<Self, StorageError> {
        let name = format!("rhizo-{}", uuid::Uuid::new_v4());
        let options =
            SqliteConnectOptions::from_str(&format!("sqlite:file:{name}?mode=memory&cache=shared"))
                .map_err(|e| StorageError::Database(e.to_string()))?
                .journal_mode(SqliteJournalMode::Memory)
                .synchronous(SqliteSynchronous::Normal)
                .busy_timeout(std::time::Duration::from_secs(5))
                .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .map_err(StorageError::from_sqlx)?;
        Ok(Self { pool, path: None })
    }

    /// Applies embedded forward-only migrations.
    pub async fn migrate(&self) -> Result<(), StorageError> {
        crate::migrate::run(self).await
    }
    /// Begins the single logical writer transaction. It takes SQLite's one
    /// database-wide write lock at once (`BEGIN IMMEDIATE`, waiting out the
    /// busy timeout): a deferred transaction that reads first and writes
    /// later fails with `SQLITE_BUSY_SNAPSHOT` once another connection has
    /// committed in between, which no busy timeout can wait out. Every Hub
    /// write transaction starts this way, also those begun on `pool()`.
    pub async fn begin(&self) -> Result<Transaction<'_, Sqlite>, StorageError> {
        self.pool
            .begin_write()
            .await
            .map_err(StorageError::from_sqlx)
    }
    /// Read-only consumers use the pool.
    #[must_use]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
    /// The database file, or `None` in memory.
    #[must_use]
    pub fn file(&self) -> Option<&Path> {
        self.path()
    }
    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
    /// Closes all pooled connections.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Row;
    #[tokio::test]
    async fn pragmas_apply_to_pooled_connections_and_transactions_work() {
        let db = HubDb::in_memory().await.unwrap();
        for _ in 0..2 {
            let mut c = db.pool.acquire().await.unwrap();
            assert_eq!(
                sqlx::query("PRAGMA foreign_keys")
                    .fetch_one(&mut *c)
                    .await
                    .unwrap()
                    .get::<i64, _>(0),
                1
            );
            assert_eq!(
                sqlx::query("PRAGMA busy_timeout")
                    .fetch_one(&mut *c)
                    .await
                    .unwrap()
                    .get::<i64, _>(0),
                5000
            );
        }
        let mut tx = db.begin().await.unwrap();
        sqlx::query("CREATE TABLE t(v INTEGER)")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut tx = db.begin().await.unwrap();
        sqlx::query("INSERT INTO t VALUES(1)")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM t")
                .fetch_one(db.pool())
                .await
                .unwrap(),
            0
        );
    }

    /// Two connections to one WAL file. A transaction that reads, then
    /// writes after another connection committed, fails when deferred and
    /// goes through as `begin()` opens it: the other writer waits instead.
    #[tokio::test]
    async fn a_read_then_write_survives_a_commit_from_another_connection() {
        let dir = tempfile::tempdir().unwrap();
        let db = HubDb::connect(&dir.path().join("hub.sqlite"))
            .await
            .unwrap();
        sqlx::query("CREATE TABLE t(v INTEGER)")
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO t VALUES(0)")
            .execute(db.pool())
            .await
            .unwrap();
        let other_write = |v: i64| {
            let pool = db.pool().clone();
            tokio::spawn(async move {
                sqlx::query("INSERT INTO t VALUES(?)")
                    .bind(v)
                    .execute(&pool)
                    .await
                    .map(|_| ())
            })
        };

        // The hazard, deferred: the snapshot taken by the read is stale.
        let mut tx = db.pool().begin().await.unwrap();
        let _: i64 = sqlx::query_scalar("SELECT max(v) FROM t")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        other_write(1).await.unwrap().unwrap();
        assert!(
            sqlx::query("UPDATE t SET v = v + 10")
                .execute(&mut *tx)
                .await
                .is_err(),
            "a deferred read-then-write cannot upgrade past a newer commit"
        );
        drop(tx);

        // As every Hub writer opens it: the other writer waits its turn.
        let mut tx = db.begin().await.unwrap();
        let _: i64 = sqlx::query_scalar("SELECT max(v) FROM t")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let waiting = other_write(2);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !waiting.is_finished(),
            "the other writer waits for the lock"
        );
        sqlx::query("UPDATE t SET v = v + 10")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        waiting.await.unwrap().unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM t WHERE v = 2")
                .fetch_one(db.pool())
                .await
                .unwrap(),
            1
        );
    }
}
