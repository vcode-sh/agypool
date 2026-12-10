pub mod accounts;
pub mod http;
pub mod ipc;
pub mod poller;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use agypool_core::account::{Account, AccountStatus};
use agypool_core::acp::{ObservedErrorSignal, classify_error_text};
use agypool_core::config::{AppConfig, RoutingStrategy};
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
use tokio::process::Command;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tracing::{info, warn};

use crate::accounts::{AccountPaths, discover_and_sync_accounts};
use crate::poller::poll_account_usage;

const MAX_CONCURRENT_POLLS: usize = 4;
const VERSION_CMD_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
struct CachedBinaryVersion {
    binary_path: PathBuf,
    modified: SystemTime,
    len: u64,
    version: String,
}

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
    pub config: RwLock<AppConfig>,
    pub store: Mutex<SqliteStore>,
    pub refresh_notify: Notify,
    version_cache: Mutex<Option<CachedBinaryVersion>>,
    config_path: Option<PathBuf>,
}

impl DaemonState {
    pub fn open(config: AppConfig) -> Result<Arc<Self>, DaemonError> {
        Self::open_inner(config, None)
    }

    pub fn open_with_config_path(
        config: AppConfig,
        config_path: PathBuf,
    ) -> Result<Arc<Self>, DaemonError> {
        Self::open_inner(config, Some(config_path))
    }

    fn open_inner(
        config: AppConfig,
        config_path: Option<PathBuf>,
    ) -> Result<Arc<Self>, DaemonError> {
        let store = SqliteStore::open(&config.state_db_path())?;
        discover_and_sync_accounts(&config, &store)?;
        Ok(Arc::new(Self {
            config: RwLock::new(config),
            store: Mutex::new(store),
            refresh_notify: Notify::new(),
            version_cache: Mutex::new(None),
            config_path,
        }))
    }

    #[must_use]
    pub fn config_snapshot(&self) -> AppConfig {
        self.config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn account_paths(&self, account_id: &str) -> AccountPaths {
        let accounts_dir = self.config_snapshot().accounts_dir_path();
        AccountPaths::new(&accounts_dir, account_id)
    }

    pub async fn handle_ipc(self: &Arc<Self>, req: IpcRequest) -> IpcResponse {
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
                model,
                thought_level,
            } => self.handle_bind_session(
                &session_id,
                &account_id,
                model_family,
                model.as_deref(),
                thought_level.as_deref(),
            ),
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
            IpcRequest::ReloadConfig => self.handle_reload_config(),
            IpcRequest::ClearCooldown { account_id } => self.handle_clear_cooldown(&account_id),
            IpcRequest::ClearTosPause => self.handle_clear_tos_pause(),
            IpcRequest::GetBinaryVersion => self.handle_get_binary_version().await,
        }
    }

    fn handle_select_account(&self, family: ModelFamily) -> IpcResponse {
        let config = self.config_snapshot();
        let accounts_dir = config.accounts_dir_path();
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
            .filter(|a| {
                AccountPaths::new(&accounts_dir, &a.id)
                    .token_file()
                    .is_file()
            })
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
            config.routing.strategy,
            family,
            config.routing.model_family_aware,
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
        let paths = AccountPaths::new(&accounts_dir, &selection.account_id);
        let _ = paths.prepare_dirs(config.runtime.link_user_gemini_config);

        IpcResponse::Selected {
            account_id: selection.account_id,
            gemini_home: paths.gemini_home.to_string_lossy().into_owned(),
            usage_home: paths.usage_home.to_string_lossy().into_owned(),
        }
    }

    fn handle_resolve_session(&self, session_id: &str) -> IpcResponse {
        let config = self.config_snapshot();
        let accounts_dir = config.accounts_dir_path();
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        match store.resolve_session(session_id) {
            Ok(Some(account_id)) => {
                let paths = AccountPaths::new(&accounts_dir, &account_id);
                let _ = paths.prepare_dirs(config.runtime.link_user_gemini_config);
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
        model: Option<&str>,
        thought_level: Option<&str>,
    ) -> IpcResponse {
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        match store.bind_session(session_id, account_id, family, model, thought_level) {
            Ok(()) => {
                if family != ModelFamily::Unknown || model.is_some() || thought_level.is_some() {
                    info!(
                        session_id,
                        account_id,
                        model_family = ?family,
                        model = model.unwrap_or("-"),
                        thought_level = thought_level.unwrap_or("-"),
                        "session model recorded"
                    );
                }
                IpcResponse::Ok
            }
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
        let config = self.config_snapshot();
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
                    if config.routing.tos_pause_window_secs > 0 {
                        let pause_ms = now_ms
                            + i64::try_from(config.routing.tos_pause_window_secs).unwrap_or(0)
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
                        + i64::try_from(config.polling.transient_cooldown_secs).unwrap_or(30)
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

    fn handle_reload_config(&self) -> IpcResponse {
        let loaded = match &self.config_path {
            Some(path) => AppConfig::load_from_path(path),
            None => AppConfig::load_default(),
        };
        let new_config = match loaded {
            Ok(cfg) => cfg,
            Err(err) => {
                return IpcResponse::Error {
                    message: format!("failed to reload config: {err}"),
                };
            }
        };

        {
            let Ok(store) = self.store.lock() else {
                return IpcResponse::Error {
                    message: "daemon store lock poisoned".to_string(),
                };
            };
            if let Err(err) = discover_and_sync_accounts(&new_config, &store) {
                return IpcResponse::Error {
                    message: format!("failed to sync accounts after config reload: {err}"),
                };
            }
        }

        match self.config.write() {
            Ok(mut guard) => *guard = new_config,
            Err(poisoned) => *poisoned.into_inner() = new_config,
        }
        self.refresh_notify.notify_one();
        info!("reloaded agypool configuration live");
        IpcResponse::Ok
    }

    fn handle_clear_cooldown(&self, account_id: &str) -> IpcResponse {
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        match store.clear_account_cooldown(account_id) {
            Ok(true) => IpcResponse::Ok,
            Ok(false) => IpcResponse::Error {
                message: format!("account '{account_id}' not found"),
            },
            Err(err) => IpcResponse::Error {
                message: format!("failed to clear cooldown for '{account_id}': {err}"),
            },
        }
    }

    fn handle_clear_tos_pause(&self) -> IpcResponse {
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        match store.clear_tos_pause() {
            Ok(()) => IpcResponse::Ok,
            Err(err) => IpcResponse::Error {
                message: format!("failed to clear TOS pause: {err}"),
            },
        }
    }

    async fn handle_get_binary_version(&self) -> IpcResponse {
        let config = self.config_snapshot();
        let Some(binary) = resolve_antigravity_binary(&config.runtime.binary_path) else {
            return IpcResponse::Error {
                message: "official antigravity binary not found".to_string(),
            };
        };

        let cache_key = fs::metadata(&binary)
            .ok()
            .and_then(|meta| Some((meta.modified().ok()?, meta.len())));

        if let Some((modified, len)) = cache_key
            && let Ok(guard) = self.version_cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.binary_path == binary
            && cached.modified == modified
            && cached.len == len
        {
            return IpcResponse::BinaryVersion {
                version: cached.version.clone(),
            };
        }

        let mut cmd = Command::new(&binary);
        cmd.arg("--version")
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .kill_on_drop(true);

        let output = match tokio::time::timeout(VERSION_CMD_TIMEOUT, cmd.output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(err)) => {
                return IpcResponse::Error {
                    message: format!("failed to spawn antigravity --version: {err}"),
                };
            }
            Err(_) => {
                return IpcResponse::Error {
                    message: "antigravity --version timed out".to_string(),
                };
            }
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return IpcResponse::Error {
                message: format!(
                    "antigravity --version exited with {}: {}",
                    output.status,
                    stderr.trim()
                ),
            };
        }

        let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if version.is_empty() {
            return IpcResponse::Error {
                message: "antigravity --version returned empty output".to_string(),
            };
        }

        if let Some((modified, len)) = cache_key
            && let Ok(mut guard) = self.version_cache.lock()
        {
            *guard = Some(CachedBinaryVersion {
                binary_path: binary,
                modified,
                len,
                version: version.clone(),
            });
        }

        IpcResponse::BinaryVersion { version }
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
        let config = self.config_snapshot();
        let accounts_dir = config.accounts_dir_path();
        let binary_path = resolve_antigravity_binary(&config.runtime.binary_path)
            .map(|p| p.to_string_lossy().into_owned());
        let strategy = routing_strategy_name(config.routing.strategy).to_string();
        let Ok(store) = self.store.lock() else {
            return IpcResponse::Error {
                message: "daemon store lock poisoned".to_string(),
            };
        };
        let accounts = store.list_accounts().unwrap_or_default();
        let quotas: HashMap<String, Vec<QuotaBucket>> = store.load_all_quotas().unwrap_or_default();
        let checked_at: HashMap<String, i64> = store.load_quota_checked_at().unwrap_or_default();
        let tos_pause_until_ms = store.get_tos_pause_until_ms().ok().flatten();

        let snapshots = accounts
            .into_iter()
            .map(|account| {
                let paths = AccountPaths::new(&accounts_dir, &account.id);
                let token_present = paths.token_file().is_file();
                let quota_checked_at_ms = checked_at.get(&account.id).copied();
                let buckets = quotas.get(&account.id).cloned().unwrap_or_default();
                AccountStatusSnapshot {
                    account,
                    gemini_home: paths.gemini_home.to_string_lossy().into_owned(),
                    usage_home: paths.usage_home.to_string_lossy().into_owned(),
                    token_present,
                    quota_checked_at_ms,
                    buckets,
                }
            })
            .collect();

        IpcResponse::Status {
            binary_path,
            strategy,
            tos_pause_until_ms,
            accounts: snapshots,
        }
    }

    /// Builds T3 Code's native `HTTP Quota Source` (`version: 1`) payload for `/t3/usage-limits`.
    #[must_use]
    pub fn build_t3_http_quota(&self) -> T3HttpQuotaResponse {
        let config = self.config_snapshot();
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
                    provider_instance_id: config.http_quota.provider_instance_id.clone(),
                    windows: buckets_to_t3_windows(&account.label, buckets),
                }
            })
            .collect();

        T3HttpQuotaResponse {
            version: 1,
            accounts: items,
        }
    }
}

const fn routing_strategy_name(strategy: RoutingStrategy) -> &'static str {
    match strategy {
        RoutingStrategy::RoundRobin => "round-robin",
        RoutingStrategy::WeightedRoundRobin => "weighted-round-robin",
        RoutingStrategy::SoonestResetFirst => "soonest-reset-first",
        RoutingStrategy::MostRemaining => "most-remaining",
        RoutingStrategy::FillFirst => "fill-first",
    }
}

/// Polls `antigravity usage --json` concurrently (bounded by `MAX_CONCURRENT_POLLS`) for one or all enabled accounts and updates SQLite.
pub async fn poll_accounts_once(state: &Arc<DaemonState>, target_account: Option<&str>) {
    let config = state.config_snapshot();
    let Some(binary) = resolve_antigravity_binary(&config.runtime.binary_path) else {
        warn!("skipping quota poll: official antigravity binary not found");
        return;
    };

    let accounts = {
        let Ok(store) = state.store.lock() else {
            return;
        };
        let _ = discover_and_sync_accounts(&config, &store);
        store.list_accounts().unwrap_or_default()
    };

    let accounts_dir = config.accounts_dir_path();
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_POLLS));
    let mut join_set = JoinSet::new();

    for account in accounts {
        if !account.enabled || account.status == AccountStatus::TosDisabled {
            continue;
        }
        if let Some(target) = target_account
            && account.id != target
        {
            continue;
        }
        let paths = AccountPaths::new(&accounts_dir, &account.id);
        if !paths.token_file().is_file() {
            continue;
        }
        let _ = paths.sync_usage_token_link();

        let sem = Arc::clone(&semaphore);
        let bin = binary.clone();
        let state_clone = Arc::clone(state);
        join_set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            match poll_account_usage(&bin, &paths).await {
                Ok(buckets) => {
                    if let Ok(mut store) = state_clone.store.lock() {
                        let _ = store.replace_account_quotas(&account.id, &buckets);
                        if account.status == AccountStatus::NeedsReauth
                            || account.last_error.is_some()
                        {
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
                    record_poll_failure(&state_clone, &account, &err);
                }
            }
        });
    }

    while let Some(res) = join_set.join_next().await {
        if let Err(err) = res {
            warn!(error = %err, "usage poll task failed");
        }
    }
}

fn record_poll_failure(state: &Arc<DaemonState>, account: &Account, err: &str) {
    let cfg = state.config_snapshot();
    let now_ms = Utc::now().timestamp_millis();
    let Ok(store) = state.store.lock() else {
        return;
    };
    match classify_error_text(err) {
        Some(ObservedErrorSignal::AuthRequired { .. }) => {
            let _ = store.update_account_health(
                &account.id,
                AccountStatus::NeedsReauth,
                None,
                Some(err),
            );
        }
        Some(ObservedErrorSignal::TosViolation { .. }) => {
            let _ = store.update_account_health(
                &account.id,
                AccountStatus::TosDisabled,
                None,
                Some(err),
            );
            if cfg.routing.tos_pause_window_secs > 0 {
                let pause_ms =
                    now_ms + i64::try_from(cfg.routing.tos_pause_window_secs).unwrap_or(0) * 1000;
                let _ = store.set_tos_pause_until_ms(pause_ms);
            }
        }
        _ => {
            let _ = store.update_account_health(
                &account.id,
                account.status,
                account.cooldown_until_ms,
                Some(err),
            );
        }
    }
}

/// Starts the full `agypoold` daemon (Unix socket IPC + background quota poller + HTTP Quota Source).
pub async fn run_daemon(config: AppConfig) -> Result<(), DaemonError> {
    let state = DaemonState::open(config)?;
    let initial_config = state.config_snapshot();

    // Kick off initial quota poll in background so startup is instantaneous.
    let poll_state = Arc::clone(&state);
    tokio::spawn(async move {
        poll_accounts_once(&poll_state, None).await;
        loop {
            let poll_interval = Duration::from_secs(
                poll_state
                    .config_snapshot()
                    .polling
                    .usage_refresh_interval_secs
                    .max(15),
            );
            tokio::select! {
                () = tokio::time::sleep(poll_interval) => {},
                () = poll_state.refresh_notify.notified() => {},
            }
            poll_accounts_once(&poll_state, None).await;
        }
    });

    if initial_config.http_quota.enabled {
        let http_state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(err) = http::serve_http_quota(http_state).await {
                warn!(error = %err, "HTTP quota server exited with error");
            }
        });
    }

    info!(
        socket = %initial_config.ipc_socket_path().display(),
        strategy = routing_strategy_name(initial_config.routing.strategy),
        "agypoold started"
    );

    ipc::serve_unix_socket(state).await
}
