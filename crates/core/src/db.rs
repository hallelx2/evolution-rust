use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{ConnectOptions, SqlitePool};

use crate::error::{CoreError, Result};

const READER_CONNECTIONS: u32 = 4;
const WRITER_CONNECTIONS: u32 = 1;
/// How often the background connection copies the WAL into the database file.
const CHECKPOINT_EVERY: Duration = Duration::from_secs(1);

pub(crate) fn is_memory_url(database_url: &str) -> bool {
    database_url.contains(":memory:") || database_url.contains("mode=memory")
}

/// `DATABASE_SYNCHRONOUS=normal` (default) survives a process crash but can lose
/// the last moments in a power cut; `full` survives both.
fn synchronous() -> Result<SqliteSynchronous> {
    match std::env::var("DATABASE_SYNCHRONOUS").as_deref() {
        Err(_) | Ok("" | "normal") => Ok(SqliteSynchronous::Normal),
        Ok("full") => Ok(SqliteSynchronous::Full),
        Ok(other) => Err(CoreError::Invalid(format!(
            "DATABASE_SYNCHRONOUS must be normal or full, not `{other}`"
        ))),
    }
}

fn base_options(database_url: &str, memory: bool) -> Result<SqliteConnectOptions> {
    let mut options = SqliteConnectOptions::from_str(database_url)
        .map_err(CoreError::Database)?
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5))
        .synchronous(synchronous()?)
        .pragma("cache_size", "-8000")
        .pragma("temp_store", "MEMORY")
        // A checkpoint syncs the disk, about 100 ms, inside whichever commit
        // triggers it. `spawn_checkpointer` does it instead; this is the backstop.
        .pragma("wal_autocheckpoint", "16000")
        .disable_statement_logging();
    if !memory {
        options = options
            .journal_mode(SqliteJournalMode::Wal)
            .pragma("mmap_size", "33554432");
    }
    Ok(options)
}

pub(crate) async fn open_writer(database_url: &str) -> Result<SqlitePool> {
    let memory = is_memory_url(database_url);
    let options = base_options(database_url, memory)?;
    let pool = SqlitePoolOptions::new()
        .max_connections(WRITER_CONNECTIONS)
        .connect_with(options)
        .await?;
    Ok(pool)
}

pub(crate) async fn open_reader(database_url: &str, writer: &SqlitePool) -> Result<SqlitePool> {
    if is_memory_url(database_url) {
        // Private `:memory:` databases are per-connection. Tests share one pool.
        return Ok(writer.clone());
    }
    let options = base_options(database_url, false)?
        .read_only(true)
        .create_if_missing(false);
    let pool = SqlitePoolOptions::new()
        .max_connections(READER_CONNECTIONS)
        .connect_with(options)
        .await?;
    Ok(pool)
}

/// Checkpoint from a connection of its own, so that no write waits for the disk.
/// Passive: it never blocks a writer or a reader. Stops with the writer pool.
pub(crate) async fn spawn_checkpointer(database_url: &str, writer: &SqlitePool) -> Result<()> {
    if is_memory_url(database_url) {
        return Ok(());
    }
    let mut conn = base_options(database_url, false)?.connect().await?;
    let writer = writer.clone();
    tokio::spawn(async move {
        while !writer.is_closed() {
            tokio::time::sleep(CHECKPOINT_EVERY).await;
            if let Err(err) = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
                .execute(&mut conn)
                .await
            {
                tracing::warn!("background checkpoint failed: {err}");
            }
        }
    });
    Ok(())
}

pub(crate) async fn migrate_if_needed(pool: &SqlitePool) -> Result<()> {
    let migrator = sqlx::migrate!("./migrations");
    let expected = migrator.migrations.len() as i64;
    let applied: Option<i64> = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
    )
    .fetch_optional(pool)
    .await?;
    if applied.unwrap_or(0) > 0 {
        let done: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations WHERE success = 1")
                .fetch_one(pool)
                .await
                .unwrap_or(0);
        if done >= expected {
            return Ok(());
        }
    }
    migrator.run(pool).await?;
    Ok(())
}
