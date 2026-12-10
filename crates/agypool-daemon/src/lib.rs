pub mod accounts;
pub mod http;
pub mod ipc;
pub mod poller;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agypool_core::account::AccountStatus;
use agypool_core::config::AppConfig;
use agypool_core::ipc::{AccountStatusSnapshot, IpcRequest, IpcResponse, ReportedErrorKind};
use agypool_core::quota::{
    ModelFamily, QuotaBucket, T3HttpQuotaAccount, T3HttpQuotaResponse, buckets_to_t3_windows,
    build_aggregated_usage_json,
};
use agypool_core::router::{Candidate, select_account};
use agypool_core::runtime::resolve_antigravity_binary;
use agypool_store::SqliteStore;
use chrono::Utc;
use thiserror::Error;
use tokio::sync::Notify;
use tracing::{info, warn};

use crate::accounts::{AccountPaths, discover_and_sync_accounts};
use crate::poller::poll_account_usage;

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("store error: {0}")]
    Store(#[from] agypool_store::StoreError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

pub struct DaemonState {
    pub config: AppConfig,
    pub store: Mutex<SqliteStore>,
    pub refresh_notify: Notify,
}

impl DaemonState {
    pub fn open(config: AppConfig) -> Result<Arc<Self>, DaemonError> {
        let store = SqliteStore::open(&config.state_db_path())?;
        discover_and_sync_accounts(&config, &store)?;
        Ok(Arc::new(Self {
            config,
            store: Mutex::new(store),
            refresh_notify: Notify::new(),
        }))
    }

    pub fn account_paths(&self, account_id: &str) -> AccountPaths {
        AccountPaths::new(&self.config.accounts_dir_path(), account_id)
    }

    pub fn handle_ipc(self: &Arc<Self>, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::Ping => IpcResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            IpcRequest::SelectAccount { model_family } => self.handle_select_account(model_family),
            IpcRequest::ResolveSession { session_id } => self.handle_resolve_session(&session_id),
            IpcRequest::BindSession {
                session_id,
                account_id,
                model_family,
            } => self.handle_bind_session(&session_id, &account_id, model_family),
            IpcRequest::ReportError {
                account_id,
                kind,
                message,
            } => self.handle_report_error(&account_id, kind, &message),
            IpcRequest::AggregatedUsage => self.handle_aggregated_usage(),
            IpcRequest::Status => self.handle_status(),
            IpcRequest::RefreshQuotas { account_id } => {
                let state = Arc::clone(self);
                tokio::spawn(async move {
                    poll_accounts_once(&state, account_id.as_deref()).await;
                });
                IpcResponse::Ok
            }
        }
    }

    fn handle_select_account(&self, family: ModelFamily) -> IpcResponse {
        let now_ms = Utc::now().timestamp_millis();
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };

        if let Ok(Some(pause_until)) = store.get_tos_pause_until_ms()
            && pause_until > now_ms
        {
            return IpcResponse::Error {
                message: format!(
                    "pool is paused due to a recent TOS_VIOLATION until epoch_ms={pause_until}"
                ),
            };
        }

        let accounts = match store.list_accounts() {
            Ok(v) => v,
            Err(e) => {
                return IpcResponse::Error {
                    message: format!("failed to list accounts: {e}"),
                };
            }
        };
        let quotas = store.load_all_quotas().unwrap_or_default();
        let rr_cursor = store.get_rr_cursor().unwrap_or(0);

        // Only consider accounts whose token file exists on disk (if any have tokens)
        let accounts_with_tokens: Vec<_> = accounts
            .iter()
            .filter(|a| self.account_paths(&a.id).token_file().is_file())
            .cloned()
            .collect();
        let pool_accounts = if accounts_with_tokens.is_empty() {
            accounts
        } else {
            accounts_with_tokens
        };

        let empty: [QuotaBucket; 0] = [];
        let candidates: Vec<Candidate<'_>> = pool_accounts
            .iter()
            .map(|acc| Candidate {
                account: acc,
                buckets: quotas.get(&acc.id).map_or(&empty[..], Vec::as_slice),
            })
            .collect();

        let Some(selection) = select_account(
            &candidates,
            self.config.routing.strategy,
            family,
            self.config.routing.model_family_aware,
            rr_cursor,
            now_ms,
        ) else {
            return IpcResponse::Error {
                message:
                    "no eligible Antigravity accounts available (check `agypool account status`)"
                        .to_string(),
            };
        };

        let _ = store.set_rr_cursor(selection.next_rr_cursor);
        let paths = self.account_paths(&selection.account_id);
        let _ = paths.prepare_dirs(self.config.runtime.link_user_gemini_config);

        IpcResponse::Selected {
            account_id: selection.account_id,
            gemini_home: paths.gemini_home.to_string_lossy().into_owned(),
            usage_home: paths.usage_home.to_string_lossy().into_owned(),
        }
    }

    fn handle_resolve_session(&self, session_id: &str) -> IpcResponse {
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        match store.resolve_session(session_id) {
            Ok(Some(account_id)) => {
                let paths = self.account_paths(&account_id);
                let _ = paths.prepare_dirs(self.config.runtime.link_user_gemini_config);
                IpcResponse::SessionResolved {
                    account_id: Some(account_id),
                    gemini_home: Some(paths.gemini_home.to_string_lossy().into_owned()),
                    usage_home: Some(paths.usage_home.to_string_lossy().into_owned()),
                }
            }
            Ok(None) => IpcResponse::SessionResolved {
                account_id: None,
                gemini_home: None,
                usage_home: None,
            },
            Err(e) => IpcResponse::Error {
                message: format!("failed to resolve session: {e}"),
            },
        }
    }

    fn handle_bind_session(
        &self,
        session_id: &str,
        account_id: &str,
        family: ModelFamily,
    ) -> IpcResponse {
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        match store.bind_session(session_id, account_id, family) {
            Ok(()) => IpcResponse::Ok,
            Err(e) => IpcResponse::Error {
                message: format!("failed to bind session: {e}"),
            },
        }
    }

    fn handle_report_error(
        self: &Arc<Self>,
        account_id: &str,
        kind: ReportedErrorKind,
        message: &str,
    ) -> IpcResponse {
        let now_ms = Utc::now().timestamp_millis();
        {
            let Ok(store) = self.store.lock() else {
                return IpcResponse::Error {
                    message: "daemon store lock poisoned".to_string(),
                };
            };
            match kind {
                ReportedErrorKind::TosViolation => {
                    let _ = store.update_account_health(
                        account_id,
                        AccountStatus::TosDisabled,
                        None,
                        Some(message),
                    );
                    if self.config.routing.tos_pause_window_secs > 0 {
                        let pause_ms = now_ms
                            + i64::try_from(self.config.routing.tos_pause_window_secs).unwrap_or(0)
                                * 1000;
                        let _ = store.set_tos_pause_until_ms(pause_ms);
                    }
                    warn!(account_id, "disabled account after observed TOS_VIOLATION");
                }
                ReportedErrorKind::AuthRequired => {
                    let _ = store.update_account_health(
                        account_id,
                        AccountStatus::NeedsReauth,
                        None,
                        Some(message),
                    );
                    warn!(account_id, "marked account needs_reauth");
                }
                ReportedErrorKind::QuotaExhausted => {
                    let transient_ms = now_ms
                        + i64::try_from(self.config.polling.transient_cooldown_secs).unwrap_or(30)
                            * 1000;
                    let _ = store.update_account_health(
                        account_id,
                        AccountStatus::Active,
                        Some(transient_ms),
                        Some(message),
                    );
                }
            }
        }

        if kind == ReportedErrorKind::QuotaExhausted {
            let state = Arc::clone(self);
            let acc_id = account_id.to_string();
            tokio::spawn(async move {
                poll_accounts_once(&state, Some(&acc_id)).await;
            });
        }
        IpcResponse::Ok
    }

    fn handle_aggregated_usage(&self) -> IpcResponse {
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        let accounts = store.list_accounts().unwrap_or_default();
        let quotas = store.load_all_quotas().unwrap_or_default();
        let now_ms = Utc::now().timestamp_millis();

        let active_buckets: Vec<&[QuotaBucket]> = accounts
            .iter()
            .filter(|a| a.is_available(now_ms))
            .filter_map(|a| quotas.get(&a.id).map(Vec::as_slice))
            .collect();

        let payload = build_aggregated_usage_json(&active_buckets);
        IpcResponse::AggregatedUsage { payload }
    }

    fn handle_status(&self) -> IpcResponse {
        let binary_path = resolve_antigravity_binary(&self.config.runtime.binary_path)
            .map(|p| p.to_string_lossy().into_owned());
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        let accounts = store.list_accounts().unwrap_or_default();
        let quotas: HashMap<String, Vec<QuotaBucket>> = store.load_all_quotas().unwrap_or_default();
        let tos_pause_until_ms = store.get_tos_pause_until_ms().ok().flatten();

        let snapshots = accounts
            .into_iter()
            .map(|account| {
                let paths = self.account_paths(&account.id);
                let token_present = paths.token_file().is_file();
                let buckets = quotas.get(&account.id).cloned().unwrap_or_default();
                AccountStatusSnapshot {
                    account,
                    gemini_home: paths.gemini_home.to_string_lossy().into_owned(),
                    usage_home: paths.usage_home.to_string_lossy().into_owned(),
                    token_present,
                    buckets,
                }
            })
            .collect();

        IpcResponse::Status {
            binary_path,
            tos_pause_until_ms,
            accounts: snapshots,
        }
    }

    /// Builds T3 Code's native `HTTP Quota Source` (`version: 1`) payload for `/t3/usage-limits`.
    #[must_use]
    pub fn build_t3_http_quota(&self) -> T3HttpQuotaResponse {
        let Ok(store) = self.store.lock() else {
            return T3HttpQuotaResponse {
                version: 1,
                accounts: Vec::new(),
            };
        };
        let accounts = store.list_accounts().unwrap_or_default();
        let quotas = store.load_all_quotas().unwrap_or_default();

        let items = accounts
            .into_iter()
            .filter(|a| a.enabled)
            .map(|account| {
                let buckets = quotas.get(&account.id).map_or(&[][..], Vec::as_slice);
                T3HttpQuotaAccount {
                    id: account.id.clone(),
                    label: format!("Antigravity · {}", account.label),
                    provider_instance_id: self.config.http_quota.provider_instance_id.clone(),
                    windows: buckets_to_t3_windows(buckets),
                }
            })
            .collect();

        T3HttpQuotaResponse {
            version: 1,
            accounts: items,
        }
    }
}

/// Polls `antigravity usage --json` for one or all enabled accounts and updates SQLite.
pub async fn poll_accounts_once(state: &Arc<DaemonState>, target_account: Option<&str>) {
    let Some(binary) = resolve_antigravity_binary(&state.config.runtime.binary_path) else {
        warn!("skipping quota poll: official antigravity binary not found");
        return;
    };

    let accounts = {
        let Ok(store) = state.store.lock() else {
            return;
        };
        let _ = discover_and_sync_accounts(&state.config, &store);
        store.list_accounts().unwrap_or_default()
    };

    for account in accounts {
        if !account.enabled || account.status == AccountStatus::TosDisabled {
            continue;
        }
        if let Some(target) = target_account
            && account.id != target
        {
            continue;
        }
        let paths = state.account_paths(&account.id);
        if !paths.token_file().is_file() {
            continue;
        }
        let _ = paths.sync_usage_token_link();

        match poll_account_usage(&binary, &paths).await {
            Ok(buckets) => {
                if let Ok(mut store) = state.store.lock() {
                    let _ = store.replace_account_quotas(&account.id, &buckets);
                    if account.status == AccountStatus::NeedsReauth {
                        let _ = store.update_account_health(
                            &account.id,
                            AccountStatus::Active,
                            None,
                            None,
                        );
                    }
                }
            }
            Err(err) => {
                warn!(account_id = %account.id, error = %err, "usage poll failed");
            }
        }
    }
}

/// Starts the full `agypoold` daemon (Unix socket IPC + background quota poller + HTTP Quota Source).
pub async fn run_daemon(config: AppConfig) -> Result<(), DaemonError> {
    let state = DaemonState::open(config)?;
    let poll_interval =
        Duration::from_secs(state.config.polling.usage_refresh_interval_secs.max(15));

    // Kick off initial quota poll in background so startup is instantaneous.
    let poll_state = Arc::clone(&state);
    tokio::spawn(async move {
        poll_accounts_once(&poll_state, None).await;
        let mut ticker = tokio::time::interval(poll_interval);
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = ticker.tick() => {},
                () = poll_state.refresh_notify.notified() => {},
            }
            poll_accounts_once(&poll_state, None).await;
        }
    });

    if state.config.http_quota.enabled {
        let http_state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(err) = http::serve_http_quota(http_state).await {
                warn!(error = %err, "HTTP quota server exited with error");
            }
        });
    }

    info!(
        socket = %state.config.ipc_socket_path().display(),
        strategy = ?state.config.routing.strategy,
        "agypoold started"
    );

    ipc::serve_unix_socket(state).await
}
