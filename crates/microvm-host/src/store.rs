use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{HostError, HostResult};
use crate::model::{MAX_NETWORK_SLOTS, MachineSize, RunInterval, SandboxRecord, SandboxState};

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> HostResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                HostError::internal("db_dir", format!("Failed creating DB dir: {e}"), false)
            })?;
        }
        let conn = Connection::open(path).map_err(|e| {
            HostError::internal("db_open", format!("Failed opening SQLite DB: {e}"), false)
        })?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS sandboxes (
                id TEXT PRIMARY KEY,
                idempotency_key TEXT NOT NULL UNIQUE,
                machine TEXT NOT NULL,
                state TEXT NOT NULL,
                slot INTEGER NOT NULL UNIQUE,
                tap_name TEXT NOT NULL,
                host_ip TEXT NOT NULL,
                guest_ip TEXT NOT NULL,
                guest_mac TEXT NOT NULL,
                rootfs_path TEXT NOT NULL,
                snapshot_dir TEXT NOT NULL,
                has_snapshot INTEGER NOT NULL DEFAULT 0,
                pid INTEGER,
                env_file_b64 TEXT,
                created_at_ms INTEGER NOT NULL,
                stopped_at_ms INTEGER,
                updated_at_ms INTEGER NOT NULL,
                error TEXT
            );

            CREATE TABLE IF NOT EXISTS run_intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                sandbox_id TEXT NOT NULL,
                machine TEXT NOT NULL,
                started_at_ms INTEGER NOT NULL,
                stopped_at_ms INTEGER,
                FOREIGN KEY (sandbox_id) REFERENCES sandboxes(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_run_intervals_sandbox
                ON run_intervals(sandbox_id, started_at_ms);
            "#,
        )
        .map_err(|e| {
            HostError::internal("db_schema", format!("Failed initializing schema: {e}"), false)
        })?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("SQLite mutex poisoned")
    }

    pub fn allocate_free_slot(&self) -> HostResult<u32> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT slot FROM sandboxes ORDER BY slot ASC")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, u32>(0))
            .map_err(db_err)?;
        let mut expected = 0u32;
        for slot in rows {
            let s = slot.map_err(db_err)?;
            if s > expected {
                return Ok(expected);
            }
            expected = s.saturating_add(1);
        }
        if expected >= MAX_NETWORK_SLOTS {
            return Err(HostError::capacity("No free microVM network slots"));
        }
        Ok(expected)
    }

    pub fn get_by_id(&self, id: &str) -> HostResult<Option<SandboxRecord>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, idempotency_key, machine, state, slot, tap_name, host_ip, guest_ip,
                    guest_mac, rootfs_path, snapshot_dir, has_snapshot, pid, env_file_b64,
                    created_at_ms, stopped_at_ms, updated_at_ms, error
             FROM sandboxes WHERE id = ?1",
            params![id],
            row_to_record,
        )
        .optional()
        .map_err(db_err)
    }

    pub fn get_by_idempotency_key(&self, key: &str) -> HostResult<Option<SandboxRecord>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, idempotency_key, machine, state, slot, tap_name, host_ip, guest_ip,
                    guest_mac, rootfs_path, snapshot_dir, has_snapshot, pid, env_file_b64,
                    created_at_ms, stopped_at_ms, updated_at_ms, error
             FROM sandboxes WHERE idempotency_key = ?1",
            params![key],
            row_to_record,
        )
        .optional()
        .map_err(db_err)
    }

    pub fn list(&self) -> HostResult<Vec<SandboxRecord>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, idempotency_key, machine, state, slot, tap_name, host_ip, guest_ip,
                        guest_mac, rootfs_path, snapshot_dir, has_snapshot, pid, env_file_b64,
                        created_at_ms, stopped_at_ms, updated_at_ms, error
                 FROM sandboxes
                 WHERE state != 'deleted'
                 ORDER BY created_at_ms ASC",
            )
            .map_err(db_err)?;
        let rows = stmt.query_map([], row_to_record).map_err(db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(db_err)?);
        }
        Ok(out)
    }

    pub fn insert(&self, record: &SandboxRecord) -> HostResult<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO sandboxes (
                id, idempotency_key, machine, state, slot, tap_name, host_ip, guest_ip,
                guest_mac, rootfs_path, snapshot_dir, has_snapshot, pid, env_file_b64,
                created_at_ms, stopped_at_ms, updated_at_ms, error
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                record.id,
                record.idempotency_key,
                record.machine.as_str(),
                record.state.as_str(),
                record.slot,
                record.tap_name,
                record.host_ip,
                record.guest_ip,
                record.guest_mac,
                record.rootfs_path,
                record.snapshot_dir,
                i32::from(record.has_snapshot),
                record.pid.map(i64::from),
                record.env_file_b64,
                record.created_at_ms,
                record.stopped_at_ms,
                record.updated_at_ms,
                record.error,
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_running(
        &self,
        id: &str,
        machine: MachineSize,
        pid: u32,
        now_ms: i64,
    ) -> HostResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(db_err)?;
        tx.execute(
            "UPDATE sandboxes
             SET machine = ?2, state = 'ready', pid = ?3, stopped_at_ms = NULL,
                 updated_at_ms = ?4, error = NULL
             WHERE id = ?1",
            params![id, machine.as_str(), i64::from(pid), now_ms],
        )
        .map_err(db_err)?;
        // Close any stale open interval before opening a new one.
        tx.execute(
            "UPDATE run_intervals SET stopped_at_ms = ?2
             WHERE sandbox_id = ?1 AND stopped_at_ms IS NULL",
            params![id, now_ms],
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO run_intervals (sandbox_id, machine, started_at_ms, stopped_at_ms)
             VALUES (?1, ?2, ?3, NULL)",
            params![id, machine.as_str(), now_ms],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    pub fn update_stopped(
        &self,
        id: &str,
        has_snapshot: bool,
        now_ms: i64,
    ) -> HostResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(db_err)?;
        tx.execute(
            "UPDATE sandboxes
             SET state = 'stopped', has_snapshot = ?2, pid = NULL,
                 stopped_at_ms = ?3, updated_at_ms = ?3, error = NULL
             WHERE id = ?1",
            params![id, i32::from(has_snapshot), now_ms],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE run_intervals SET stopped_at_ms = ?2
             WHERE sandbox_id = ?1 AND stopped_at_ms IS NULL",
            params![id, now_ms],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    pub fn update_error(&self, id: &str, message: &str, now_ms: i64) -> HostResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(db_err)?;
        tx.execute(
            "UPDATE sandboxes
             SET state = 'error', pid = NULL, updated_at_ms = ?2, error = ?3
             WHERE id = ?1",
            params![id, now_ms, message],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE run_intervals SET stopped_at_ms = ?2
             WHERE sandbox_id = ?1 AND stopped_at_ms IS NULL",
            params![id, now_ms],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    pub fn clear_bootstrap(&self, id: &str, now_ms: i64) -> HostResult<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE sandboxes SET env_file_b64 = NULL, updated_at_ms = ?2 WHERE id = ?1",
            params![id, now_ms],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn delete(&self, id: &str) -> HostResult<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM sandboxes WHERE id = ?1", params![id])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn run_intervals(&self, id: &str) -> HostResult<Vec<RunInterval>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT machine, started_at_ms, stopped_at_ms
                 FROM run_intervals
                 WHERE sandbox_id = ?1
                 ORDER BY started_at_ms ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![id], |row| {
                let raw_machine: String = row.get(0)?;
                Ok(RunInterval {
                    machine: MachineSize::parse(&raw_machine).unwrap_or(MachineSize::Default),
                    started_at_ms: row.get(1)?,
                    stopped_at_ms: row.get(2)?,
                })
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(db_err)?);
        }
        Ok(out)
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<SandboxRecord> {
    let raw_machine: String = row.get(2)?;
    let raw_state: String = row.get(3)?;
    let has_snap: i32 = row.get(11)?;
    let pid: Option<i64> = row.get(12)?;
    Ok(SandboxRecord {
        id: row.get(0)?,
        idempotency_key: row.get(1)?,
        machine: MachineSize::parse(&raw_machine).unwrap_or(MachineSize::Default),
        state: SandboxState::parse(&raw_state),
        slot: row.get(4)?,
        tap_name: row.get(5)?,
        host_ip: row.get(6)?,
        guest_ip: row.get(7)?,
        guest_mac: row.get(8)?,
        rootfs_path: row.get(9)?,
        snapshot_dir: row.get(10)?,
        has_snapshot: has_snap != 0,
        pid: pid.and_then(|p| u32::try_from(p).ok()),
        env_file_b64: row.get(13)?,
        created_at_ms: row.get(14)?,
        stopped_at_ms: row.get(15)?,
        updated_at_ms: row.get(16)?,
        error: row.get(17)?,
    })
}

fn db_err(e: rusqlite::Error) -> HostError {
    HostError::internal("db_error", format!("SQLite error: {e}"), true)
}
