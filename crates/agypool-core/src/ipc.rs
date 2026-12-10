use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::quota::{ModelFamily, QuotaBucket};

/// Request sent from the `agypool` CLI shim to `agypoold` over Unix domain socket (newline-delimited JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    /// Select an eligible account for a new ACP session (`session/new` or initial `initialize`).
    SelectAccount {
        #[serde(default)]
        model_family: ModelFamily,
    },
    /// Resolve which account owns an existing ACP `session_id` (`session/resume` / `session/load`).
    ResolveSession {
        session_id: String,
    },
    /// Persist `session_id -> account_id` affinity after `session/new` succeeds.
    BindSession {
        session_id: String,
        account_id: String,
        #[serde(default)]
        model_family: ModelFamily,
        /// Exact model id (e.g. `gemini-4-carbon`), when observed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Reasoning level (`low`, `medium`, `high`, `xhigh`), when observed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thought_level: Option<String>,
    },
    /// Report a passively observed upstream error (quota exhausted, TOS violation, auth required).
    ReportError {
        account_id: String,
        kind: ReportedErrorKind,
        message: String,
    },
    /// Fetch aggregated `antigravity usage --json` payload across all active accounts.
    AggregatedUsage,
    /// Fetch full daemon status (accounts + latest quota snapshots).
    Status,
    /// Trigger an immediate quota refresh for one or all accounts.
    RefreshQuotas {
        #[serde(default)]
        account_id: Option<String>,
    },
    /// Reload `config.toml` live without restarting the daemon or dropping active sessions.
    ReloadConfig,
    /// Clear a transient cooldown and restore `active` status for a specific account.
    ClearCooldown {
        account_id: String,
    },
    /// Clear the pool-wide `tos_pause_until` breaker.
    ClearTosPause,
    /// Return cached official `antigravity --version` string (invalidated by binary path/mtime/size).
    GetBinaryVersion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportedErrorKind {
    QuotaExhausted,
    TosViolation,
    AuthRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountStatusSnapshot {
    pub account: Account,
    pub gemini_home: String,
    pub usage_home: String,
    pub token_present: bool,
    #[serde(default)]
    pub quota_checked_at_ms: Option<i64>,
    pub buckets: Vec<QuotaBucket>,
}

/// Response returned from `agypoold` to the `agypool` CLI shim.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong {
        version: String,
    },
    BinaryVersion {
        version: String,
    },
    Selected {
        account_id: String,
        gemini_home: String,
        usage_home: String,
    },
    SessionResolved {
        account_id: Option<String>,
        gemini_home: Option<String>,
        usage_home: Option<String>,
    },
    Ok,
    AggregatedUsage {
        payload: serde_json::Value,
    },
    Status {
        binary_path: Option<String>,
        strategy: String,
        tos_pause_until_ms: Option<i64>,
        accounts: Vec<AccountStatusSnapshot>,
    },
    Error {
        message: String,
    },
}
