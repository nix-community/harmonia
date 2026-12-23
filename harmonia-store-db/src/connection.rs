// SPDX-FileCopyrightText: 2025 Jörg Thalheim
// SPDX-License-Identifier: MIT

//! Database connection management.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use tracing::debug;

use crate::error::{Error, Result};
use crate::schema::{CA_SCHEMA_SQL, SCHEMA_SQL};

/// Database open mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// Read-only access (for production use with system database)
    ReadOnly,
    /// Read-write access (for testing or local store management)
    ReadWrite,
    /// Create new database if it doesn't exist
    Create,
}

/// SQLite database connection for Nix store metadata.
pub struct StoreDb {
    pub(crate) conn: Connection,
}

impl StoreDb {
    /// Open the system Nix store database at `/nix/var/nix/db/db.sqlite`.
    ///
    /// Uses `immutable=1` like [`Self::open_immutable`], although Nix writes to this file.
    #[deprecated(since = "3.4.0", note = "use `open_readonly` instead")]
    pub fn open_system() -> Result<Self> {
        Self::open_immutable("/nix/var/nix/db/db.sqlite")
    }

    /// Same as [`Self::open_immutable`].
    #[deprecated(
        since = "3.4.0",
        note = "use `open_immutable`, or `open_readonly` for a live database"
    )]
    pub fn open_system_at<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_immutable(path)
    }

    /// Open a database that nobody writes to while it is open (read-only, `immutable=1`).
    ///
    /// SQLite takes no locks and does not see rows that are only in the `-wal` file. If another
    /// process writes to the database, reads can return wrong results or fail, even inside a
    /// transaction. Use [`Self::open_readonly`] in that case.
    ///
    /// This is meant for databases without `-wal` and `-shm` files, for example in container
    /// images. In WAL mode, [`Self::open_readonly`] needs write access to the directory to
    /// create them.
    pub fn open_immutable<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(Error::DatabaseNotFound(path.to_owned()));
        }

        // SQLite only accepts `immutable` in a URI, where these characters are special.
        let escaped = path
            .display()
            .to_string()
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        let uri = format!("file:{escaped}?immutable=1");
        let conn = Connection::open_with_flags(
            &uri,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(|e| Error::DatabaseOpen {
            path: path.to_owned(),
            source: e,
        })?;

        debug!("Opened immutable database at {}", path.display());
        Ok(Self { conn })
    }

    /// Open a database read-only *without* the immutable flag.
    ///
    /// Unlike [`Self::open_immutable`], this sees concurrent writes from another
    /// process (e.g. the nix-daemon) because the WAL is consulted. Use this
    /// for long-running readers that must observe newly registered paths.
    pub fn open_readonly<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(Error::DatabaseNotFound(path.to_owned()));
        }

        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| Error::DatabaseOpen {
            path: path.to_owned(),
            source: e,
        })?;

        // Match the busy/locking behaviour libnixstore uses so a writer
        // checkpointing the WAL does not make us fail with SQLITE_BUSY.
        conn.busy_timeout(std::time::Duration::from_secs(60 * 60))?;

        debug!("Opened database read-only at {}", path.display());
        Ok(Self { conn })
    }

    /// Open or create a database at a custom path.
    pub fn open<P: AsRef<Path>>(path: P, mode: OpenMode) -> Result<Self> {
        let path = path.as_ref();
        let flags = match mode {
            OpenMode::ReadOnly => {
                if !path.exists() {
                    return Err(Error::DatabaseNotFound(path.to_owned()));
                }
                OpenFlags::SQLITE_OPEN_READ_ONLY
            }
            OpenMode::ReadWrite => {
                if !path.exists() {
                    return Err(Error::DatabaseNotFound(path.to_owned()));
                }
                OpenFlags::SQLITE_OPEN_READ_WRITE
            }
            OpenMode::Create => OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        };

        let conn = Connection::open_with_flags(path, flags).map_err(|e| Error::DatabaseOpen {
            path: path.to_owned(),
            source: e,
        })?;
        let db = Self { conn };

        if mode == OpenMode::Create {
            db.configure_pragmas()?;
        }

        debug!("Opened database at {} ({:?})", path.display(), mode);
        Ok(db)
    }

    /// Create an in-memory database (for testing).
    ///
    /// The database is initialized with the full schema.
    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.configure_pragmas()?;
        db.create_schema()?;
        debug!("Created in-memory database");
        Ok(db)
    }

    /// Configure SQLite pragmas for optimal performance.
    fn configure_pragmas(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;
            "#,
        )?;
        Ok(())
    }

    /// Create the database schema (core + CA tables).
    pub fn create_schema(&self) -> Result<()> {
        self.conn.execute_batch(SCHEMA_SQL)?;
        self.conn.execute_batch(CA_SCHEMA_SQL)?;
        debug!("Created database schema");
        Ok(())
    }

    /// Get raw connection (for advanced usage).
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Get mutable raw connection (for transactions).
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Check if the database has the expected schema tables.
    pub fn has_schema(&self) -> Result<bool> {
        let count: i32 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='ValidPaths'",
            [],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Check if the database has CA-derivations tables.
    pub fn has_ca_schema(&self) -> Result<bool> {
        let count: i32 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='BuildTraceV3'",
            [],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }
}
