use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use rusqlite::{
    Connection,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
    types::Value as Sql,
};
use serde_json::{Map, Value as Json, json};

pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
const PAGE: u64 = 4096;

pub const MAX_SQL_LENGTH: i32 = 64 * 1024;
pub const MAX_EXPR_DEPTH: i32 = 64;
pub const MAX_VALUE_LENGTH: i32 = 4 * 1024 * 1024;
pub const MAX_QUERY_ROWS: usize = 10_000;
pub const MAX_QUERY_BYTES: usize = 8 * 1024 * 1024;

const PROGRESS_OP_INTERVAL: i32 = 10_000;
const MAX_QUERY_STEPS: u64 = 500;
const MAX_QUERY_DURATION: Duration = Duration::from_secs(2);

pub fn path_in(dir: &Path, id: &str) -> Option<PathBuf> {
    let safe = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    safe.then(|| dir.join(format!("{id}.sqlite3")))
}

pub fn path(id: &str) -> Option<PathBuf> {
    path_in(&crate::engine::data_dir()?.join("plugins").join(".storage"), id)
}

fn open_pool() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<Connection>>>> {
    static OPEN: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<Connection>>>>> = OnceLock::new();
    OPEN.get_or_init(Default::default)
}

/// Evicts and closes the cached SQLite connection at `path` if currently open.
/// Returns `true` if a connection was evicted.
pub fn close(path: &Path) -> bool {
    let Ok(mut pool) = open_pool().lock() else {
        return false;
    };
    let removed = pool.remove(path);
    drop(pool);
    removed.is_some()
}

/// Evicts and closes the cached SQLite connection for plugin `id` (e.g. on unload or disable).
/// Returns `true` if a connection was evicted.
#[allow(dead_code)]
pub fn evict_plugin(id: &str) -> bool {
    path(id).is_some_and(|p| close(&p))
}

fn open(path: &Path) -> Result<Arc<Mutex<Connection>>, String> {
    let mut open = open_pool().lock().map_err(|_| "the database is stuck")?;
    if let Some(conn) = open.get(path) {
        return Ok(conn.clone());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
    conn.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, MAX_SQL_LENGTH);
    conn.set_limit(Limit::SQLITE_LIMIT_EXPR_DEPTH, MAX_EXPR_DEPTH);
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_LENGTH);
    conn.execute_batch(&format!(
        "PRAGMA page_size = {PAGE}; PRAGMA journal_mode = WAL; PRAGMA max_page_count = {};",
        MAX_BYTES / PAGE
    ))
    .map_err(|e| e.to_string())?;
    conn.authorizer(Some(authorize));
    let conn = Arc::new(Mutex::new(conn));
    open.insert(path.to_path_buf(), conn.clone());
    Ok(conn)
}

const SETTABLE_PRAGMAS: &[&str] = &[
    "user_version",
    "application_id",
    "foreign_keys",
    "defer_foreign_keys",
    "recursive_triggers",
    "case_sensitive_like",
    "busy_timeout",
];

fn authorize(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Pragma { pragma_name, pragma_value: Some(_) }
            if !SETTABLE_PRAGMAS.contains(&pragma_name.to_ascii_lowercase().as_str()) =>
        {
            Authorization::Deny
        }
        AuthAction::Pragma { pragma_name, pragma_value: None }
            if matches!(
                pragma_name.to_ascii_lowercase().as_str(),
                "shrink_memory" | "wal_checkpoint" | "incremental_vacuum"
            ) =>
        {
            Authorization::Allow
        }
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }
}

struct ProgressGuard<'a>(&'a Connection);

impl<'a> ProgressGuard<'a> {
    fn install(conn: &'a Connection) -> Self {
        let started = Instant::now();
        let mut steps = 0u64;
        conn.progress_handler(
            PROGRESS_OP_INTERVAL,
            Some(move || {
                steps = steps.saturating_add(1);
                steps >= MAX_QUERY_STEPS || started.elapsed() >= MAX_QUERY_DURATION
            }),
        );
        Self(conn)
    }
}

impl Drop for ProgressGuard<'_> {
    fn drop(&mut self) {
        self.0.progress_handler(0, None::<fn() -> bool>);
    }
}

fn bind(params: &Json) -> Result<Vec<Sql>, String> {
    params
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| match p {
            Json::Null => Ok(Sql::Null),
            Json::Bool(b) => Ok(Sql::Integer(*b as i64)),
            Json::Number(n) => Ok(n
                .as_i64()
                .map(Sql::Integer)
                .unwrap_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.)))),
            Json::String(s) => Ok(Sql::Text(s.clone())),
            _ => Err("A parameter is text, a number, a boolean or nil (keep a table as JSON text)".to_string()),
        })
        .collect()
}

fn value_with_weight(v: Sql) -> (Json, usize) {
    match v {
        Sql::Null => (Json::Null, 4),
        Sql::Integer(i) => (json!(i), 8),
        Sql::Real(f) => (json!(f), 8),
        Sql::Text(s) => {
            let weight = s.len().saturating_add(2);
            (json!(s), weight)
        }
        Sql::Blob(b) => {
            let lossy = String::from_utf8_lossy(&b).into_owned();
            let weight = lossy.len().saturating_add(2);
            (json!(lossy), weight)
        }
    }
}

pub fn call(path: &Path, asked: &Json) -> Result<Json, String> {
    let sql = asked["sql"].as_str().ok_or("Which SQL: `sql`")?;
    if sql.len() > MAX_SQL_LENGTH as usize {
        return Err(format!("SQL statement exceeds maximum length ({MAX_SQL_LENGTH} bytes)"));
    }
    let params = bind(&asked["params"])?;
    let conn = open(path)?;
    let conn = conn.lock().map_err(|_| "the database is stuck")?;
    let _progress = ProgressGuard::install(&conn);
    match asked["op"].as_str() {
        Some("exec") if params.is_empty() => {
            conn.execute_batch(sql).map_err(|e| e.to_string())?;
            Ok(json!({ "changes": conn.changes(), "last_id": conn.last_insert_rowid() }))
        }
        Some("exec") => {
            let changes = conn
                .execute(sql, rusqlite::params_from_iter(params))
                .map_err(|e| e.to_string())?;
            Ok(json!({ "changes": changes, "last_id": conn.last_insert_rowid() }))
        }
        Some("query") => {
            let mut statement = conn.prepare(sql).map_err(|e| e.to_string())?;
            let names: Vec<String> = statement.column_names().iter().map(|s| s.to_string()).collect();
            let mut rows = statement
                .query(rusqlite::params_from_iter(params))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            let mut total_bytes = 2usize;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                if out.len() >= MAX_QUERY_ROWS {
                    return Err(format!("query returned too many rows (limit {MAX_QUERY_ROWS})"));
                }
                let mut record = Map::new();
                let mut row_bytes = 2usize;
                for (i, name) in names.iter().enumerate() {
                    let (val, val_bytes) = value_with_weight(row.get::<_, Sql>(i).map_err(|e| e.to_string())?);
                    row_bytes = row_bytes
                        .saturating_add(name.len())
                        .saturating_add(val_bytes)
                        .saturating_add(4);
                    record.insert(name.clone(), val);
                }
                total_bytes = total_bytes.saturating_add(row_bytes);
                if total_bytes > MAX_QUERY_BYTES {
                    return Err(format!("query result exceeded byte limit ({MAX_QUERY_BYTES} bytes)"));
                }
                out.push(Json::Object(record));
            }
            Ok(Json::Array(out))
        }
        _ => Err("`op` is \"exec\" or \"query\"".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zgx-plugin-db-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = path_in(&dir, "p").unwrap();
        close(&p);
        p
    }

    #[test]
    fn a_plugin_keeps_and_reads_rows_with_bound_parameters() {
        let db = temp("rows");
        call(
            &db,
            &json!({ "op": "exec", "sql": "CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT, n INTEGER); CREATE INDEX kv_n ON kv(n);" }),
        )
        .unwrap();
        let put = |k: &str, v: &str, n: i64| {
            call(
                &db,
                &json!({ "op": "exec", "sql": "INSERT OR REPLACE INTO kv VALUES (?, ?, ?)", "params": [k, v, n] }),
            )
            .unwrap()
        };
        put("a", "one", 1);
        assert_eq!(put("b", "'); DROP TABLE kv; --", 2)["changes"], 1);
        let rows = call(
            &db,
            &json!({ "op": "query", "sql": "SELECT k, v, n FROM kv WHERE n >= ? ORDER BY n", "params": [1] }),
        )
        .unwrap();
        assert_eq!(
            rows,
            json!([{ "k": "a", "v": "one", "n": 1 }, { "k": "b", "v": "'); DROP TABLE kv; --", "n": 2 }])
        );
        assert!(call(&db, &json!({ "op": "query", "sql": "SELECT * FROM nope" })).is_err());
    }

    #[test]
    fn a_plugin_reaches_no_other_file_and_no_other_plugin() {
        let db = temp("attach");
        let other = db.with_file_name("other.sqlite3");
        let attach = call(&db, &json!({ "op": "exec", "sql": format!("ATTACH DATABASE '{}' AS o", other.display()) }));
        assert!(attach.is_err(), "{attach:?}");
        assert!(path_in(Path::new("/x"), "../evil").is_none() && path_in(Path::new("/x"), "").is_none());
        assert_eq!(path_in(Path::new("/x"), "github").unwrap(), Path::new("/x/github.sqlite3"));
    }

    #[test]
    fn a_plugin_cant_lift_its_limits() {
        let db = temp("limits");
        call(&db, &json!({ "op": "exec", "sql": "CREATE TABLE t (x)" })).unwrap();
        for sql in [
            "PRAGMA max_page_count = 2147483646",
            "PRAGMA main.max_page_count = 2147483646",
            "PRAGMA MAX_PAGE_COUNT=2147483646; INSERT INTO t VALUES (1)",
            "PRAGMA journal_mode = OFF",
            "PRAGMA writable_schema = 1",
            "PRAGMA page_size = 65536",
            "PRAGMA cache_size = -1000000",
            "PRAGMA cache_size = 1000000",
            "PRAGMA main.CACHE_SIZE = -500000",
        ] {
            assert!(call(&db, &json!({ "op": "exec", "sql": sql })).is_err(), "{sql}");
        }
        let limit = call(&db, &json!({ "op": "query", "sql": "PRAGMA max_page_count" })).unwrap();
        assert_eq!(limit[0]["max_page_count"], json!(MAX_BYTES / PAGE), "{limit}");
        call(&db, &json!({ "op": "exec", "sql": "PRAGMA user_version = 3; PRAGMA foreign_keys = ON" })).unwrap();
        let out = db.with_file_name("copied.sqlite3");
        assert!(call(&db, &json!({ "op": "exec", "sql": format!("VACUUM INTO '{}'", out.display()) })).is_err());
        assert!(!out.exists());
    }

    #[test]
    fn recursive_cte_dos_is_interrupted_promptly() {
        let db = temp("cte-dos");
        let started = Instant::now();
        let res = call(
            &db,
            &json!({
                "op": "query",
                "sql": "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt) SELECT count(*) FROM cnt"
            }),
        );
        assert!(res.is_err(), "infinite recursive CTE must be interrupted: {res:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "recursive CTE took too long to interrupt: {:?}",
            started.elapsed()
        );
        // Subsequent normal queries still succeed cleanly after progress handler clears.
        let ok = call(&db, &json!({ "op": "query", "sql": "SELECT 42 AS answer" })).unwrap();
        assert_eq!(ok, json!([{ "answer": 42 }]));
    }

    #[test]
    fn oversized_sql_expressions_values_and_query_results_are_rejected() {
        let db = temp("oversized");

        // Oversized SQL statement (> MAX_SQL_LENGTH)
        let huge_sql = format!("SELECT '{}'", "a".repeat(MAX_SQL_LENGTH as usize + 64));
        assert!(call(&db, &json!({ "op": "query", "sql": huge_sql })).is_err());

        // Deeply nested expression (> MAX_EXPR_DEPTH)
        let depth = (MAX_EXPR_DEPTH as usize) + 20;
        let deep_expr = format!("SELECT {}1{}", "abs(".repeat(depth), ")".repeat(depth));
        assert!(call(&db, &json!({ "op": "query", "sql": deep_expr })).is_err());

        // Oversized single value (> MAX_VALUE_LENGTH)
        let huge_blob = format!("SELECT zeroblob({})", MAX_VALUE_LENGTH + 1024);
        assert!(call(&db, &json!({ "op": "query", "sql": huge_blob })).is_err());

        // Row count cap (> MAX_QUERY_ROWS)
        let many_rows = format!(
            "WITH RECURSIVE r(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM r WHERE x <= {}) SELECT x FROM r",
            MAX_QUERY_ROWS + 5
        );
        let row_err = call(&db, &json!({ "op": "query", "sql": many_rows })).unwrap_err();
        assert!(row_err.contains("too many rows"), "unexpected err: {row_err}");

        // Result byte cap (> MAX_QUERY_BYTES) with moderate row count and large strings
        let chunk_len = 512 * 1024;
        let num_rows = (MAX_QUERY_BYTES / chunk_len) + 4;
        let many_bytes = format!(
            "WITH RECURSIVE r(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM r WHERE x < {num_rows}) SELECT printf('%.*c', {chunk_len}, 'a') AS s FROM r"
        );
        let byte_err = call(&db, &json!({ "op": "query", "sql": many_bytes })).unwrap_err();
        assert!(byte_err.contains("byte limit"), "unexpected err: {byte_err}");
    }

    #[test]
    fn close_evicts_cached_connection_and_reopens_cleanly() {
        let db = temp("evict");
        assert!(!close(&db), "not yet open");
        call(&db, &json!({ "op": "exec", "sql": "CREATE TABLE items (v TEXT); INSERT INTO items VALUES ('ok')" })).unwrap();
        assert!(close(&db), "evicting an open connection returns true");
        assert!(!close(&db), "second eviction returns false");
        let rows = call(&db, &json!({ "op": "query", "sql": "SELECT v FROM items" })).unwrap();
        assert_eq!(rows, json!([{ "v": "ok" }]));
        assert!(close(&db));
    }
}
