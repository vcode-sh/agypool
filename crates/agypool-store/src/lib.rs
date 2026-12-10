//! SQLite WAL persistence layer for `agypool`.
//!
//! Stores accounts, ACP `session_id -> account_id` affinity bindings,
//! latest `antigravity usage --json` quota snapshots, and router state.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use agypool_core::account::{Account, AccountStatus};
use agypool_core::quota::{ModelFamily, QuotaBucket};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("failed to prepare store directory: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// One row of the `sessions` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub session_id: String,
    pub account_id: String,
    pub model_family: String,
    pub model: Option<String>,
    pub thought_level: Option<String>,
    pub created_at_ms: i64,
    pub last_used_at_ms: i64,
}

/// Adds columns introduced after the first release to databases created by older builds.
fn migrate(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('sessions')")?;
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for column in ["model", "thought_level"] {
        if !columns.iter().any(|c| c == column) {
            conn.execute_batch(&format!("ALTER TABLE sessions ADD COLUMN {column} TEXT"))?;
        }
    }
    Ok(())
}

const SCHEMA_SQL: &str = r"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS accounts (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'active',
    priority INTEGER NOT NULL DEFAULT 10,
    weight INTEGER NOT NULL DEFAULT 1,
    cooldown_until_ms INTEGER,
    last_error TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    session_id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    model_family TEXT NOT NULL DEFAULT 'unknown',
    model TEXT,
    thought_level TEXT,
    created_at_ms INTEGER NOT NULL,
    last_used_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS quota_snapshots (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    bucket_id TEXT NOT NULL,
    group_name TEXT NOT NULL,
    window_kind TEXT NOT NULL,
    remaining_fraction REAL NOT NULL,
    resets_at_ms INTEGER,
    checked_at_ms INTEGER NOT NULL,
    PRIMARY KEY (account_id, bucket_id)
);

CREATE TABLE IF NOT EXISTS router_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// SQLite WAL-backed store for `agypoold`.
pub struct SqliteStore {
    conn: Connection,
}

impl SqliteStore {
    /// Opens (or creates) a SQLite WAL database at `path` with owner-only directory permissions.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA_SQL)?;
        migrate(&conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(Self { conn })
    }

    /// Opens an in-memory SQLite store for unit tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self { conn })
    }

    pub fn upsert_account(&self, account: &Account) -> Result<(), StoreError> {
        let now = Utc::now().timestamp_millis();
        self.conn.execute(
            "INSERT INTO accounts (id, label, enabled, status, priority, weight, cooldown_until_ms, last_error, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
             ON CONFLICT(id) DO UPDATE SET
               label = excluded.label,
               enabled = excluded.enabled,
               status = excluded.status,
               priority = excluded.priority,
               weight = excluded.weight,
               cooldown_until_ms = excluded.cooldown_until_ms,
               last_error = excluded.last_error,
               updated_at_ms = excluded.updated_at_ms",
            params![
                account.id,
                account.label,
                i32::from(account.enabled),
                account.status.as_str(),
                account.priority,
                account.weight,
                account.cooldown_until_ms,
                account.last_error,
                now,
            ],
        )?;
        Ok(())
    }

    /// Ensures an account exists without overwriting runtime status/cooldown fields if already present.
    pub fn ensure_account(
        &self,
        id: &str,
        label: &str,
        enabled: bool,
        priority: i32,
        weight: u32,
    ) -> Result<(), StoreError> {
        let now = Utc::now().timestamp_millis();
        self.conn.execute(
            "INSERT INTO accounts (id, label, enabled, status, priority, weight, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, 'active', ?4, ?5, ?6, ?6)
             ON CONFLICT(id) DO NOTHING",
            params![id, label, i32::from(enabled), priority, weight, now],
        )?;
        Ok(())
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, enabled, status, priority, weight, cooldown_until_ms, last_error
             FROM accounts
             ORDER BY priority ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let status_str: String = row.get(3)?;
            Ok(Account {
                id: row.get(0)?,
                label: row.get(1)?,
                enabled: row.get::<_, i32>(2)? != 0,
                status: AccountStatus::from_db(&status_str),
                priority: row.get(4)?,
                weight: row.get(5)?,
                cooldown_until_ms: row.get(6)?,
                last_error: row.get(7)?,
            })
        })?;
        let mut accounts = Vec::new();
        for row in rows {
            accounts.push(row?);
        }
        Ok(accounts)
    }

    pub fn get_account(&self, id: &str) -> Result<Option<Account>, StoreError> {
        self.conn
            .query_row(
                "SELECT id, label, enabled, status, priority, weight, cooldown_until_ms, last_error
                 FROM accounts WHERE id = ?1",
                params![id],
                |row| {
                    let status_str: String = row.get(3)?;
                    Ok(Account {
                        id: row.get(0)?,
                        label: row.get(1)?,
                        enabled: row.get::<_, i32>(2)? != 0,
                        status: AccountStatus::from_db(&status_str),
                        priority: row.get(4)?,
                        weight: row.get(5)?,
                        cooldown_until_ms: row.get(6)?,
                        last_error: row.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(StoreError::from)
    }

    pub fn set_account_enabled(&self, id: &str, enabled: bool) -> Result<bool, StoreError> {
        let now = Utc::now().timestamp_millis();
        let changed = self.conn.execute(
            "UPDATE accounts SET enabled = ?2, status = CASE WHEN ?2 = 1 AND status = 'tos_disabled' THEN 'active' ELSE status END, updated_at_ms = ?3 WHERE id = ?1",
            params![id, i32::from(enabled), now],
        )?;
        Ok(changed > 0)
    }

    pub fn update_account_health(
        &self,
        id: &str,
        status: AccountStatus,
        cooldown_until_ms: Option<i64>,
        last_error: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().timestamp_millis();
        let enabled_override = if status == AccountStatus::TosDisabled {
            Some(0_i32)
        } else {
            None
        };
        if let Some(enabled) = enabled_override {
            self.conn.execute(
                "UPDATE accounts SET enabled = ?2, status = ?3, cooldown_until_ms = ?4, last_error = ?5, updated_at_ms = ?6 WHERE id = ?1",
                params![id, enabled, status.as_str(), cooldown_until_ms, last_error, now],
            )?;
        } else {
            self.conn.execute(
                "UPDATE accounts SET status = ?2, cooldown_until_ms = ?3, last_error = ?4, updated_at_ms = ?5 WHERE id = ?1",
                params![id, status.as_str(), cooldown_until_ms, last_error, now],
            )?;
        }
        Ok(())
    }

    pub fn remove_account(&self, id: &str) -> Result<bool, StoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM accounts WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Binds `session_id` to `account_id`, or refreshes an existing binding.
    ///
    /// Model details only ever get more specific: an `unknown` family or a missing
    /// model / thought level never overwrites a value recorded earlier.
    pub fn bind_session(
        &self,
        session_id: &str,
        account_id: &str,
        family: ModelFamily,
        model: Option<&str>,
        thought_level: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().timestamp_millis();
        let family_str = match family {
            ModelFamily::Gemini => "gemini",
            ModelFamily::ThirdParty => "third_party",
            ModelFamily::Unknown => "unknown",
        };
        self.conn.execute(
            "INSERT INTO sessions (session_id, account_id, model_family, model, thought_level,
                                   created_at_ms, last_used_at_ms)
             VALUES (?1, ?2, ?3, ?5, ?6, ?4, ?4)
             ON CONFLICT(session_id) DO UPDATE SET
               last_used_at_ms = excluded.last_used_at_ms,
               model_family = CASE WHEN excluded.model_family = 'unknown'
                                   THEN sessions.model_family
                                   ELSE excluded.model_family END,
               model = COALESCE(excluded.model, sessions.model),
               thought_level = COALESCE(excluded.thought_level, sessions.thought_level)",
            params![
                session_id,
                account_id,
                family_str,
                now,
                model,
                thought_level
            ],
        )?;
        Ok(())
    }

    /// Most recent sessions, newest first.
    pub fn list_sessions(&self, limit: usize) -> Result<Vec<SessionRecord>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT session_id, account_id, model_family, model, thought_level,
                    created_at_ms, last_used_at_ms
             FROM sessions ORDER BY created_at_ms DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![i64::try_from(limit).unwrap_or(i64::MAX)], |row| {
            Ok(SessionRecord {
                session_id: row.get(0)?,
                account_id: row.get(1)?,
                model_family: row.get(2)?,
                model: row.get(3)?,
                thought_level: row.get(4)?,
                created_at_ms: row.get(5)?,
                last_used_at_ms: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Recorded model family of a session (`gemini`, `third_party` or `unknown`).
    pub fn session_model_family(&self, session_id: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT model_family FROM sessions WHERE session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn resolve_session(&self, session_id: &str) -> Result<Option<String>, StoreError> {
        let found: Option<String> = self
            .conn
            .query_row(
                "SELECT account_id FROM sessions WHERE session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?;
        if found.is_some() {
            let now = Utc::now().timestamp_millis();
            let _ = self.conn.execute(
                "UPDATE sessions SET last_used_at_ms = ?2 WHERE session_id = ?1",
                params![session_id, now],
            );
        }
        Ok(found)
    }

    pub fn replace_account_quotas(
        &mut self,
        account_id: &str,
        buckets: &[QuotaBucket],
    ) -> Result<(), StoreError> {
        let now = Utc::now().timestamp_millis();
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM quota_snapshots WHERE account_id = ?1",
            params![account_id],
        )?;
        for bucket in buckets {
            tx.execute(
                "INSERT INTO quota_snapshots (account_id, bucket_id, group_name, window_kind, remaining_fraction, resets_at_ms, checked_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    account_id,
                    bucket.id,
                    bucket.group_name,
                    bucket.window_kind,
                    bucket.remaining_fraction,
                    bucket.resets_at_ms,
                    now,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_all_quotas(&self) -> Result<HashMap<String, Vec<QuotaBucket>>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, bucket_id, group_name, window_kind, remaining_fraction, resets_at_ms
             FROM quota_snapshots
             ORDER BY account_id ASC, bucket_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                QuotaBucket {
                    id: row.get(1)?,
                    group_name: row.get(2)?,
                    window_kind: row.get(3)?,
                    remaining_fraction: row.get(4)?,
                    resets_at_ms: row.get(5)?,
                },
            ))
        })?;
        let mut map: HashMap<String, Vec<QuotaBucket>> = HashMap::new();
        for row in rows {
            let (account_id, bucket) = row?;
            map.entry(account_id).or_default().push(bucket);
        }
        Ok(map)
    }

    pub fn get_state(&self, key: &str) -> Result<Option<String>, StoreError> {
        self.conn
            .query_row(
                "SELECT value FROM router_state WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(StoreError::from)
    }

    pub fn set_state(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO router_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_rr_cursor(&self) -> Result<usize, StoreError> {
        Ok(self
            .get_state("rr_cursor")?
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0))
    }

    pub fn set_rr_cursor(&self, cursor: usize) -> Result<(), StoreError> {
        self.set_state("rr_cursor", &cursor.to_string())
    }

    pub fn get_tos_pause_until_ms(&self) -> Result<Option<i64>, StoreError> {
        Ok(self
            .get_state("tos_pause_until_ms")?
            .and_then(|v| v.parse::<i64>().ok()))
    }

    pub fn clear_account_cooldown(&self, id: &str) -> Result<bool, StoreError> {
        let now = Utc::now().timestamp_millis();
        let changed = self.conn.execute(
            "UPDATE accounts SET enabled = 1, status = 'active', cooldown_until_ms = NULL, last_error = NULL, updated_at_ms = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(changed > 0)
    }

    pub fn load_quota_checked_at(&self) -> Result<HashMap<String, i64>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, MAX(checked_at_ms) FROM quota_snapshots GROUP BY account_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (id, ts) = row?;
            map.insert(id, ts);
        }
        Ok(map)
    }

    pub fn clear_tos_pause(&self) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM router_state WHERE key = 'tos_pause_until_ms'",
            [],
        )?;
        Ok(())
    }

    pub fn set_tos_pause_until_ms(&self, until_ms: i64) -> Result<(), StoreError> {
        self.set_state("tos_pause_until_ms", &until_ms.to_string())
    }
}

#[cfg(test)]
mod tests {
    use agypool_core::account::AccountStatus;
    use agypool_core::quota::{ModelFamily, QuotaBucket};

    use super::SqliteStore;

    #[test]
    fn persists_accounts_sessions_and_quotas() {
        let mut store = SqliteStore::open_in_memory().expect("open memory store");
        store
            .ensure_account("primary", "Primary", true, 10, 1)
            .expect("ensure primary");
        store
            .ensure_account("secondary", "Secondary", true, 20, 1)
            .expect("ensure secondary");

        store
            .bind_session("sess-abc", "secondary", ModelFamily::Gemini, None, None)
            .expect("bind");
        assert_eq!(
            store
                .resolve_session("sess-abc")
                .expect("resolve")
                .as_deref(),
            Some("secondary")
        );

        // T3 Code binds `unknown` on `session/new`, then reveals the model via
        // `session/set_config_option`; the two binds can arrive in either order.
        store
            .bind_session("sess-t3", "primary", ModelFamily::Unknown, None, None)
            .expect("bind unknown");
        store
            .bind_session("sess-t3", "primary", ModelFamily::ThirdParty, None, None)
            .expect("upgrade family");
        store
            .bind_session("sess-t3", "primary", ModelFamily::Unknown, None, None)
            .expect("late unknown bind");
        assert_eq!(
            store
                .session_model_family("sess-t3")
                .expect("family")
                .as_deref(),
            Some("third_party")
        );

        // Model and reasoning level: defaults first, then the user's explicit picks.
        store
            .bind_session(
                "sess-cfg",
                "primary",
                ModelFamily::Gemini,
                Some("gemini-4-neon"),
                Some("high"),
            )
            .expect("defaults");
        store
            .bind_session(
                "sess-cfg",
                "primary",
                ModelFamily::Unknown,
                None,
                Some("low"),
            )
            .expect("thought level only");
        store
            .bind_session(
                "sess-cfg",
                "primary",
                ModelFamily::Gemini,
                Some("gemini-4-carbon"),
                None,
            )
            .expect("model only");
        let row = store
            .list_sessions(10)
            .expect("list")
            .into_iter()
            .find(|r| r.session_id == "sess-cfg")
            .expect("row");
        assert_eq!(row.model_family, "gemini");
        assert_eq!(row.model.as_deref(), Some("gemini-4-carbon"));
        assert_eq!(row.thought_level.as_deref(), Some("low"));

        let buckets = vec![QuotaBucket {
            id: "gemini-5h".to_string(),
            group_name: "Gemini Models".to_string(),
            window_kind: "5h".to_string(),
            remaining_fraction: 0.75,
            resets_at_ms: Some(1_800_000_000_000),
        }];
        store
            .replace_account_quotas("primary", &buckets)
            .expect("save quotas");
        let loaded = store.load_all_quotas().expect("load quotas");
        assert_eq!(loaded.get("primary").map(Vec::len), Some(1));

        store
            .update_account_health("secondary", AccountStatus::TosDisabled, None, Some("tos"))
            .expect("mark tos");
        let sec = store.get_account("secondary").expect("get").expect("some");
        assert!(!sec.enabled);
        assert_eq!(sec.status, AccountStatus::TosDisabled);
    }

    #[test]
    fn migrates_sessions_table_from_older_builds() {
        let dir =
            std::env::temp_dir().join(format!("agypool-store-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE accounts (id TEXT PRIMARY KEY, label TEXT NOT NULL);
                 CREATE TABLE sessions (
                    session_id TEXT PRIMARY KEY,
                    account_id TEXT NOT NULL,
                    model_family TEXT NOT NULL DEFAULT 'unknown',
                    created_at_ms INTEGER NOT NULL,
                    last_used_at_ms INTEGER NOT NULL);
                 INSERT INTO sessions VALUES ('old', 'primary', 'gemini', 1, 1);",
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).expect("open migrates");
        let rows = store.list_sessions(5).expect("list after migration");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
