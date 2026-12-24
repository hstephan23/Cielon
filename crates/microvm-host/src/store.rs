use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::error::{HostError, HostResult};
use crate::model::{
    MAX_NETWORK_SLOTS, MachineSize, RunInterval, SandboxRecord, SandboxState, slot_network,
};

#[derive(Debug, Clone, Copy)]
pub struct HostCapacityLimits {
    pub max_running_vms: usize,
    pub max_vcpus: u32,
    pub max_memory_mib: u32,
}

#[derive(Debug, Clone)]
pub struct ReserveSandboxInput {
    pub id: String,
    pub idempotency_key: String,
    pub machine: MachineSize,
    pub rootfs_path: String,
    pub snapshot_dir: String,
    pub env_file_b64: String,
    pub now_ms: i64,
}

#[derive(Debug, Clone)]
pub enum ReservationOutcome {
    Existing(SandboxRecord),
    Reserved(SandboxRecord),
}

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
                pid_identity TEXT,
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
            HostError::internal(
                "db_schema",
                format!("Failed initializing schema: {e}"),
                false,
            )
        })?;

        ensure_pid_identity_column(&conn)?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("SQLite mutex poisoned")
    }

    pub fn allocate_free_slot(&self) -> HostResult<u32> {
        let conn = self.lock();
        find_free_slot_in_conn(&conn)
    }

    /// Atomically checks idempotency, validates host capacity, allocates the lowest
    /// unused network slot, and inserts a `Provisioning` row inside a single SQLite
    /// `IMMEDIATE` transaction so concurrent creates can never collide on a slot or
    /// exceed host capacity.
    pub fn reserve_provisioning(
        &self,
        input: ReserveSandboxInput,
        limits: HostCapacityLimits,
    ) -> HostResult<ReservationOutcome> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;

        if let Some(existing) = get_by_idempotency_key_in_conn(&tx, &input.idempotency_key)? {
            tx.commit().map_err(db_err)?;
            return Ok(ReservationOutcome::Existing(existing));
        }

        check_capacity_in_conn(&tx, limits, input.machine, None)?;
        let slot = find_free_slot_in_conn(&tx)?;
        let net = slot_network(slot)?;

        let record = SandboxRecord {
            id: input.id,
            idempotency_key: input.idempotency_key,
            machine: input.machine,
            state: SandboxState::Provisioning,
            slot,
            tap_name: net.tap_name,
            host_ip: net.host_ip,
            guest_ip: net.guest_ip,
            guest_mac: net.guest_mac,
            rootfs_path: input.rootfs_path,
            snapshot_dir: input.snapshot_dir,
            has_snapshot: false,
            pid: None,
            pid_identity: None,
            env_file_b64: Some(input.env_file_b64),
            created_at_ms: input.now_ms,
            stopped_at_ms: None,
            updated_at_ms: input.now_ms,
            error: None,
        };

        insert_in_conn(&tx, &record)?;
        tx.commit().map_err(db_err)?;
        Ok(ReservationOutcome::Reserved(record))
    }

    /// Atomically verifies host capacity for an existing sandbox (`resume` / `reset`)
    /// and transitions it to `Provisioning` so concurrent creates/resumes account for
    /// its target vCPU & memory footprint. Returns the pre-transition record so the
    /// caller can cleanly roll back on pre-boot errors (e.g., `disk_too_small`).
    pub fn reserve_existing_for_start(
        &self,
        id: &str,
        target_machine: MachineSize,
        limits: HostCapacityLimits,
        now_ms: i64,
    ) -> HostResult<SandboxRecord> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;

        let Some(rec) = get_by_id_in_conn(&tx, id)? else {
            return Err(HostError::not_found(id));
        };

        if rec.state == SandboxState::Provisioning {
            return Err(HostError::conflict(
                "provisioning_in_progress",
                "Sandbox is already provisioning",
                true,
            ));
        }
        // During a downsize the old VM can still be running. Keep its footprint
        // reserved until shutdown and the new Ready transition.
        let reservation = if rec.state == SandboxState::Ready
            && rec.machine.profile().vcpus > target_machine.profile().vcpus
        {
            rec.machine
        } else {
            target_machine
        };
        check_capacity_in_conn(&tx, limits, reservation, Some(&rec.id))?;
        tx.execute(
            "UPDATE sandboxes
             SET state = 'provisioning', machine = ?2, updated_at_ms = ?3
             WHERE id = ?1",
            params![id, reservation.as_str(), now_ms],
        )
        .map_err(db_err)?;

        tx.commit().map_err(db_err)?;
        Ok(rec)
    }

    /// Undo a failed reservation. A VM already stopped for resize must not
    /// retain its old PID or an open billing interval.
    pub fn restore_state(&self, rec: &SandboxRecord, stopped: bool, now_ms: i64) -> HostResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(db_err)?;
        let state = if stopped {
            SandboxState::Stopped
        } else {
            rec.state
        };
        tx.execute(
            "UPDATE sandboxes SET state = ?2, machine = ?3, has_snapshot = ?4,
                 stopped_at_ms = ?5, error = ?6, updated_at_ms = ?7,
                 pid = ?8, pid_identity = ?9 WHERE id = ?1",
            params![
                rec.id,
                state.as_str(),
                rec.machine.as_str(),
                rec.has_snapshot && !stopped,
                if stopped {
                    Some(now_ms)
                } else {
                    rec.stopped_at_ms
                },
                rec.error,
                now_ms,
                if stopped { None } else { rec.pid },
                if stopped {
                    None
                } else {
                    rec.pid_identity.as_deref()
                }
            ],
        )
        .map_err(db_err)?;
        if stopped {
            tx.execute("UPDATE run_intervals SET stopped_at_ms = ?2 WHERE sandbox_id = ?1 AND stopped_at_ms IS NULL",params![rec.id,now_ms]).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }

    pub fn record_provisioning_pid(
        &self,
        id: &str,
        pid: u32,
        identity: Option<&str>,
    ) -> HostResult<()> {
        let rows = self
            .lock()
            .execute(
                "UPDATE sandboxes SET pid=?2, pid_identity=?3 WHERE id=?1 AND state='provisioning'",
                params![id, pid, identity],
            )
            .map_err(db_err)?;
        if rows != 1 {
            return Err(HostError::conflict(
                "reservation_missing",
                "VM has no provisioning reservation",
                false,
            ));
        }
        Ok(())
    }

    pub fn get_by_id(&self, id: &str) -> HostResult<Option<SandboxRecord>> {
        let conn = self.lock();
        get_by_id_in_conn(&conn, id)
    }

    pub fn get_by_idempotency_key(&self, key: &str) -> HostResult<Option<SandboxRecord>> {
        let conn = self.lock();
        get_by_idempotency_key_in_conn(&conn, key)
    }

    pub fn ready_count(&self) -> HostResult<usize> {
        self.lock()
            .query_row(
                "SELECT COUNT(*) FROM sandboxes WHERE state = 'ready'",
                [],
                |row| row.get(0),
            )
            .map_err(db_err)
    }

    pub fn list(&self) -> HostResult<Vec<SandboxRecord>> {
        let conn = self.lock();
        list_in_conn(&conn)
    }

    pub fn insert(&self, record: &SandboxRecord) -> HostResult<()> {
        let conn = self.lock();
        insert_in_conn(&conn, record)
    }

    pub fn update_running(
        &self,
        id: &str,
        machine: MachineSize,
        pid: u32,
        pid_identity: Option<&str>,
        now_ms: i64,
    ) -> HostResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(db_err)?;
        tx.execute(
            "UPDATE sandboxes
             SET machine = ?2, state = 'ready', has_snapshot = 0, pid = ?3, pid_identity = ?4,
                 stopped_at_ms = NULL, updated_at_ms = ?5, error = NULL
             WHERE id = ?1",
            params![id, machine.as_str(), i64::from(pid), pid_identity, now_ms],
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

    pub fn update_stopped(&self, id: &str, has_snapshot: bool, now_ms: i64) -> HostResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(db_err)?;
        tx.execute(
            "UPDATE sandboxes
             SET state = 'stopped', has_snapshot = ?2, pid = NULL, pid_identity = NULL,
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
             SET state = 'error', pid = NULL, pid_identity = NULL,
                 stopped_at_ms = COALESCE(stopped_at_ms, ?2),
                 updated_at_ms = ?2, error = ?3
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

    /// Conditionally marks a `ready` sandbox as `stopped` (clean exit) or `error`
    /// (unexpected crash) when the child reaper observes `pid` exiting, closing open
    /// billing intervals immediately. Returns `true` if the row was updated.
    pub fn mark_exited_if_pid_matches(
        &self,
        id: &str,
        pid: u32,
        identity: Option<&str>,
        error: Option<&str>,
        now_ms: i64,
    ) -> HostResult<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(db_err)?;
        let next_state = if error.is_some() { "error" } else { "stopped" };
        let updated = tx
            .execute(
                "UPDATE sandboxes
                 SET state = ?3, pid = NULL, pid_identity = NULL,
                     stopped_at_ms = ?4, updated_at_ms = ?4, error = ?5
                 WHERE id = ?1 AND state = 'ready' AND pid = ?2 AND pid_identity IS ?6",
                params![id, i64::from(pid), next_state, now_ms, error, identity],
            )
            .map_err(db_err)?;
        if updated > 0 {
            tx.execute(
                "UPDATE run_intervals SET stopped_at_ms = ?2
                 WHERE sandbox_id = ?1 AND stopped_at_ms IS NULL",
                params![id, now_ms],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(updated > 0)
    }

    pub fn has_run_intervals(&self, id: &str) -> HostResult<bool> {
        let conn = self.lock();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(1) FROM run_intervals WHERE sandbox_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        Ok(count > 0)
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

fn ensure_pid_identity_column(conn: &Connection) -> HostResult<()> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(sandboxes)")
        .map_err(db_err)?;
    let cols = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(db_err)?;
    let mut has_col = false;
    for col in cols {
        if col.map_err(db_err)? == "pid_identity" {
            has_col = true;
            break;
        }
    }
    if !has_col {
        conn.execute("ALTER TABLE sandboxes ADD COLUMN pid_identity TEXT", [])
            .map_err(db_err)?;
    }
    Ok(())
}

fn find_free_slot_in_conn(conn: &Connection) -> HostResult<u32> {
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

fn check_capacity_in_conn(
    conn: &Connection,
    limits: HostCapacityLimits,
    additional: MachineSize,
    excluding_id: Option<&str>,
) -> HostResult<()> {
    let mut stmt = conn.prepare("SELECT machine FROM sandboxes WHERE state IN ('ready','provisioning','stopping') AND id IS NOT ?1").map_err(db_err)?;
    let machines = stmt
        .query_map([excluding_id], |row| row.get::<_, String>(0))
        .map_err(db_err)?;
    let mut running = 0usize;
    let mut vcpus = 0u32;
    let mut mem_mib = 0u32;
    for machine in machines {
        let profile = MachineSize::parse(&machine.map_err(db_err)?)?.profile();
        running += 1;
        vcpus += profile.vcpus;
        mem_mib += profile.memory_mib;
    }
    let add = additional.profile();
    if running + 1 > limits.max_running_vms {
        return Err(HostError::capacity(format!(
            "Host reached max running microVMs ({running}/{})",
            limits.max_running_vms
        )));
    }
    if vcpus + add.vcpus > limits.max_vcpus {
        return Err(HostError::capacity(format!(
            "Host vCPU capacity exhausted ({vcpus}+{} > {})",
            add.vcpus, limits.max_vcpus
        )));
    }
    if mem_mib + add.memory_mib > limits.max_memory_mib {
        return Err(HostError::capacity(format!(
            "Host memory capacity exhausted ({mem_mib}+{} MiB > {} MiB)",
            add.memory_mib, limits.max_memory_mib
        )));
    }
    Ok(())
}

const SELECT_SANDBOX_COLS: &str = "\
    SELECT id, idempotency_key, machine, state, slot, tap_name, host_ip, guest_ip, \
           guest_mac, rootfs_path, snapshot_dir, has_snapshot, pid, pid_identity, \
           env_file_b64, created_at_ms, stopped_at_ms, updated_at_ms, error \
    FROM sandboxes";

fn get_by_id_in_conn(conn: &Connection, id: &str) -> HostResult<Option<SandboxRecord>> {
    conn.query_row(
        &format!("{SELECT_SANDBOX_COLS} WHERE id = ?1"),
        params![id],
        row_to_record,
    )
    .optional()
    .map_err(db_err)
}

fn get_by_idempotency_key_in_conn(
    conn: &Connection,
    key: &str,
) -> HostResult<Option<SandboxRecord>> {
    conn.query_row(
        &format!("{SELECT_SANDBOX_COLS} WHERE idempotency_key = ?1"),
        params![key],
        row_to_record,
    )
    .optional()
    .map_err(db_err)
}

fn list_in_conn(conn: &Connection) -> HostResult<Vec<SandboxRecord>> {
    let mut stmt = conn
        .prepare(&format!(
            "{SELECT_SANDBOX_COLS} WHERE state != 'deleted' ORDER BY created_at_ms ASC"
        ))
        .map_err(db_err)?;
    let rows = stmt.query_map([], row_to_record).map_err(db_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(db_err)?);
    }
    Ok(out)
}

fn insert_in_conn(conn: &Connection, record: &SandboxRecord) -> HostResult<()> {
    conn.execute(
        "INSERT INTO sandboxes (
            id, idempotency_key, machine, state, slot, tap_name, host_ip, guest_ip,
            guest_mac, rootfs_path, snapshot_dir, has_snapshot, pid, pid_identity,
            env_file_b64, created_at_ms, stopped_at_ms, updated_at_ms, error
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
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
            record.pid_identity,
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
        pid_identity: row.get(13)?,
        env_file_b64: row.get(14)?,
        created_at_ms: row.get(15)?,
        stopped_at_ms: row.get(16)?,
        updated_at_ms: row.get(17)?,
        error: row.get(18)?,
    })
}

fn db_err(e: rusqlite::Error) -> HostError {
    HostError::internal("db_error", format!("SQLite error: {e}"), true)
}
