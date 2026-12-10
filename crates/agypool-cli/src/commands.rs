use std::fs;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use agypool_core::config::{AppConfig, expand_tilde};
use agypool_core::ipc::{IpcRequest, IpcResponse};
use agypool_core::runtime::resolve_antigravity_binary;
use agypool_daemon::accounts::{
    ANTIGRAVITY_APP_DATA_DIR, AccountPaths, STRIPPED_ENV_KEYS, build_acp_env,
    discover_and_sync_accounts, discover_t3_antigravity_tokens, is_valid_account_id,
};
use agypool_daemon::ipc::send_ipc_request;
use agypool_store::SqliteStore;
use chrono::Utc;
use tokio::process::Command;

const VERSION_IPC_TIMEOUT: Duration = Duration::from_millis(150);

/// `agypool --version` queries the running daemon's cached official binary version first
/// (150ms timeout, without auto-starting the daemon), then falls back to spawning the official
/// `antigravity --version` directly so T3 Code sees the real Antigravity version (e.g. `1.5.28`).
pub async fn handle_version() -> ExitCode {
    if let Ok(config) = AppConfig::load_default() {
        if let Ok(Ok(IpcResponse::BinaryVersion { version })) = tokio::time::timeout(
            VERSION_IPC_TIMEOUT,
            send_ipc_request(&config.ipc_socket_path(), &IpcRequest::GetBinaryVersion),
        )
        .await
        {
            let trimmed = version.trim();
            if !trimmed.is_empty() {
                println!("{trimmed}");
                return ExitCode::SUCCESS;
            }
        }

        if let Some(binary) = resolve_antigravity_binary(&config.runtime.binary_path)
            && let Ok(output) = Command::new(&binary).arg("--version").output().await
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            print!("{stdout}");
            return ExitCode::SUCCESS;
        }
    }
    println!("agypool {}", env!("CARGO_PKG_VERSION"));
    ExitCode::SUCCESS
}

/// `agypool usage [--json]` returns the daemon's aggregated Antigravity quota snapshot.
pub async fn handle_usage(args: &[String]) -> ExitCode {
    let config = match AppConfig::load_default() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("agypool usage: {err}");
            return ExitCode::FAILURE;
        }
    };

    if args.iter().any(|a| a == "-h" || a == "--help") {
        let mut full = vec!["usage".to_string()];
        full.extend_from_slice(args);
        return passthrough_official(&full).await;
    }

    if ensure_daemon_running(&config).await.is_ok()
        && let Ok(IpcResponse::AggregatedUsage { payload }) =
            send_ipc_request(&config.ipc_socket_path(), &IpcRequest::AggregatedUsage).await
    {
        if args.iter().any(|a| a == "--json") {
            println!("{payload}");
            return ExitCode::SUCCESS;
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
        );
        return ExitCode::SUCCESS;
    }

    // Fallback to official binary directly if daemon has no cached data yet.
    let mut full = vec!["usage".to_string()];
    full.extend_from_slice(args);
    passthrough_official(&full).await
}

pub async fn passthrough_official(args: &[String]) -> ExitCode {
    let config = AppConfig::load_default().unwrap_or_default();
    let Some(binary) = resolve_antigravity_binary(&config.runtime.binary_path) else {
        eprintln!("agypool: official `antigravity` binary not found");
        return ExitCode::FAILURE;
    };
    let status = Command::new(&binary)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .await;
    match status {
        Ok(s) => ExitCode::from(u8::try_from(s.code().unwrap_or(1)).unwrap_or(1)),
        Err(err) => {
            eprintln!("agypool: failed to execute `{}`: {err}", binary.display());
            ExitCode::FAILURE
        }
    }
}

/// Ensures `agypool daemon` is listening on its Unix socket, auto-spawning it detached if needed.
pub async fn ensure_daemon_running(config: &AppConfig) -> Result<(), String> {
    let socket = config.ipc_socket_path();
    if send_ipc_request(&socket, &IpcRequest::Ping).await.is_ok() {
        return Ok(());
    }

    let current_exe =
        std::env::current_exe().map_err(|e| format!("failed to locate agypool binary: {e}"))?;
    let mut cmd = std::process::Command::new(current_exe);
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map_err(|e| format!("failed to auto-start agypool daemon: {e}"))?;

    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if send_ipc_request(&socket, &IpcRequest::Ping).await.is_ok() {
            return Ok(());
        }
    }
    Err(format!(
        "timed out waiting for agypool daemon on {}",
        socket.display()
    ))
}

pub async fn account_add(
    config: &AppConfig,
    id: &str,
    label: Option<&str>,
    priority: i32,
    no_login: bool,
) -> ExitCode {
    if !is_valid_account_id(id) {
        eprintln!(
            "agypool: invalid account id `{id}` (use 1..48 alphanumeric, '-', or '_' characters)"
        );
        return ExitCode::FAILURE;
    }

    // On macOS, `antigravity acp --login` ignores `AGY_ACP_FORCE_FILE_STORAGE` and saves the
    // login to the shared login Keychain, replacing the login of every other Antigravity user on
    // this Mac (T3 Code included) instead of creating a separate agypool account.
    if cfg!(target_os = "macos") && !no_login {
        eprintln!(
            "agypool: signing in accounts is not supported on macOS yet.\n\
             Antigravity would save this login to the macOS Keychain and replace the login\n\
             T3 Code and other Antigravity apps on this Mac use, instead of creating a\n\
             separate agypool account. See docs/troubleshooting.md."
        );
        return ExitCode::FAILURE;
    }

    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    let display_label = label.unwrap_or(id);
    if let Err(err) = store.ensure_account(id, display_label, true, priority, 1) {
        eprintln!("agypool: failed to register account: {err}");
        return ExitCode::FAILURE;
    }

    let paths = AccountPaths::new(&config.accounts_dir_path(), id);
    if let Err(err) = paths.prepare_dirs(config.runtime.link_user_gemini_config) {
        eprintln!("agypool: failed to prepare isolated account directory: {err}");
        return ExitCode::FAILURE;
    }

    println!(
        "Prepared isolated account `{id}` at {}",
        paths.root.display()
    );

    if no_login {
        return ExitCode::SUCCESS;
    }

    let Some(binary) = resolve_antigravity_binary(&config.runtime.binary_path) else {
        eprintln!("agypool: official `antigravity` binary not found");
        return ExitCode::FAILURE;
    };

    println!("Launching official `antigravity acp --login` inside isolated account directory...");
    let mut cmd = Command::new(&binary);
    cmd.arg("acp")
        .arg("--gemini-dir")
        .arg(&paths.gemini_home)
        .arg("--app-data-dir")
        .arg(ANTIGRAVITY_APP_DATA_DIR)
        .arg("--login")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    for key in STRIPPED_ENV_KEYS {
        cmd.env_remove(key);
    }
    for (k, v) in build_acp_env(&paths) {
        cmd.env(k, v);
    }

    match cmd.status().await {
        Ok(status) if status.success() => {
            let _ = paths.sync_usage_token_link();
            if paths.token_file().is_file() {
                println!("Account `{id}` signed in successfully (isolated file token verified).");
                let _ = send_ipc_request(
                    &config.ipc_socket_path(),
                    &IpcRequest::RefreshQuotas {
                        account_id: Some(id.to_string()),
                    },
                )
                .await;
            } else {
                println!(
                    "Login finished, but `{}` was not found yet. Run `agypool doctor` to check storage.",
                    paths.token_file().display()
                );
            }
            ExitCode::SUCCESS
        }
        Ok(status) => {
            eprintln!("agypool: login exited with status {status}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("agypool: failed to spawn login: {err}");
            ExitCode::FAILURE
        }
    }
}

pub fn account_import_t3(
    config: &AppConfig,
    id: &str,
    label: Option<&str>,
    explicit_token_path: Option<&str>,
) -> ExitCode {
    if !is_valid_account_id(id) {
        eprintln!("agypool: invalid account id `{id}`");
        return ExitCode::FAILURE;
    }

    let source_token: PathBuf = if let Some(raw) = explicit_token_path {
        expand_tilde(raw)
    } else {
        let discovered = discover_t3_antigravity_tokens();
        match discovered.as_slice() {
            [] => {
                eprintln!(
                    "agypool: no signed-in T3 Code Antigravity token found under ~/.t3/userdata/providers/antigravity"
                );
                if cfg!(target_os = "macos") {
                    eprintln!(
                        "         On macOS, Antigravity keeps T3 Code's login in the Keychain, so there is no file to import."
                    );
                }
                eprintln!("         Sign the account in instead: agypool account add {id}");
                return ExitCode::FAILURE;
            }
            [single] => single.clone(),
            many => {
                eprintln!(
                    "agypool: found {} T3 Code Antigravity tokens; pass --token-path explicitly:",
                    many.len()
                );
                for p in many {
                    eprintln!("  {}", p.display());
                }
                return ExitCode::FAILURE;
            }
        }
    };

    if !source_token.is_file() {
        eprintln!("agypool: token file not found: {}", source_token.display());
        return ExitCode::FAILURE;
    }

    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = store.ensure_account(id, label.unwrap_or(id), true, 10, 1) {
        eprintln!("agypool: failed to register account: {err}");
        return ExitCode::FAILURE;
    }

    let paths = AccountPaths::new(&config.accounts_dir_path(), id);
    if let Err(err) = paths.prepare_dirs(config.runtime.link_user_gemini_config) {
        eprintln!("agypool: failed to prepare directories: {err}");
        return ExitCode::FAILURE;
    }

    let dest = paths.token_file();
    if let Err(err) = fs::copy(&source_token, &dest) {
        eprintln!("agypool: failed to copy token: {err}");
        return ExitCode::FAILURE;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o600));
    }
    let _ = paths.sync_usage_token_link();

    println!(
        "Imported T3 Code Antigravity token into account `{id}` ({}).",
        paths.root.display()
    );
    ExitCode::SUCCESS
}

pub fn account_list(config: &AppConfig) -> ExitCode {
    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    let _ = discover_and_sync_accounts(config, &store);
    let accounts = store.list_accounts().unwrap_or_default();
    if accounts.is_empty() {
        println!(
            "No accounts configured. Run `agypool account add <name>` or `agypool account import-t3 <name>`."
        );
        return ExitCode::SUCCESS;
    }
    println!(
        "{:<18} {:<10} {:<14} {:<8} {:<8}",
        "ID", "ENABLED", "STATUS", "PRIO", "TOKEN"
    );
    for acc in accounts {
        let paths = AccountPaths::new(&config.accounts_dir_path(), &acc.id);
        let token = if paths.token_file().is_file() {
            "yes"
        } else {
            "missing"
        };
        println!(
            "{:<18} {:<10} {:<14} {:<8} {:<8}",
            acc.id,
            if acc.enabled { "yes" } else { "no" },
            acc.status.as_str(),
            acc.priority,
            token,
        );
    }
    ExitCode::SUCCESS
}

pub fn account_set_enabled(config: &AppConfig, id: &str, enabled: bool) -> ExitCode {
    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    match store.set_account_enabled(id, enabled) {
        Ok(true) => {
            println!(
                "Account `{id}` {}.",
                if enabled { "enabled" } else { "disabled" }
            );
            ExitCode::SUCCESS
        }
        Ok(false) => {
            eprintln!("agypool: account `{id}` not found");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("agypool: {err}");
            ExitCode::FAILURE
        }
    }
}

pub async fn account_clear_cooldown(config: &AppConfig, id: &str) -> ExitCode {
    match send_ipc_request(
        &config.ipc_socket_path(),
        &IpcRequest::ClearCooldown {
            account_id: id.to_string(),
        },
    )
    .await
    {
        Ok(IpcResponse::Ok) => {
            println!("Cleared cooldown for account `{id}`.");
            return ExitCode::SUCCESS;
        }
        Ok(IpcResponse::Error { message }) => {
            eprintln!("agypool account clear-cooldown: {message}");
            return ExitCode::FAILURE;
        }
        Ok(other) => {
            eprintln!("agypool account clear-cooldown: unexpected response: {other:?}");
            return ExitCode::FAILURE;
        }
        Err(_) => {
            // Daemon is not running; fall back to direct SQLite store update.
        }
    }

    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool account clear-cooldown: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    match store.clear_account_cooldown(id) {
        Ok(true) => {
            println!("Cleared cooldown for account `{id}` (offline store).");
            ExitCode::SUCCESS
        }
        Ok(false) => {
            eprintln!("agypool: account `{id}` not found");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("agypool account clear-cooldown: {err}");
            ExitCode::FAILURE
        }
    }
}

pub fn account_remove(config: &AppConfig, id: &str, purge: bool) -> ExitCode {
    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    let _ = store.remove_account(id);
    if purge {
        let paths = AccountPaths::new(&config.accounts_dir_path(), id);
        if paths.root.exists()
            && let Err(err) = fs::remove_dir_all(&paths.root)
        {
            eprintln!("agypool: failed to purge {}: {err}", paths.root.display());
            return ExitCode::FAILURE;
        }
        println!("Removed and purged account `{id}`.");
    } else {
        println!("Removed account `{id}` from store (files kept on disk; use --purge to delete).");
    }
    ExitCode::SUCCESS
}

/// `agypool sessions`: newest sessions with their account, model and reasoning level.
pub fn sessions(config: &AppConfig, limit: usize) -> ExitCode {
    let rows = match SqliteStore::open(&config.state_db_path()).and_then(|s| s.list_sessions(limit))
    {
        Ok(rows) => rows,
        Err(err) => {
            eprintln!("agypool sessions: {err}");
            return ExitCode::FAILURE;
        }
    };
    if rows.is_empty() {
        println!("No sessions recorded yet.");
        return ExitCode::SUCCESS;
    }
    println!(
        "{:<19}  {:<12}  {:<11}  {:<28}  {:<9}  SESSION",
        "CREATED", "ACCOUNT", "FAMILY", "MODEL", "REASONING"
    );
    for row in rows {
        let created = chrono::DateTime::from_timestamp_millis(row.created_at_ms).map_or_else(
            || "-".to_string(),
            |t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            },
        );
        println!(
            "{created:<19}  {:<12}  {:<11}  {:<28}  {:<9}  {}",
            row.account_id,
            row.model_family,
            row.model.as_deref().unwrap_or("-"),
            row.thought_level.as_deref().unwrap_or("-"),
            row.session_id
        );
    }
    ExitCode::SUCCESS
}

pub fn print_t3_env(config: &AppConfig) -> ExitCode {
    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    let _ = discover_and_sync_accounts(config, &store);
    let accounts = store.list_accounts().unwrap_or_default();
    let data_dir_csv = format_antigravity_data_dir(config, &accounts);
    println!("ANTIGRAVITY_DATA_DIR={data_dir_csv}");
    ExitCode::SUCCESS
}

pub async fn status(config: &AppConfig, raw_json: bool) -> ExitCode {
    if let Err(err) = ensure_daemon_running(config).await {
        eprintln!("agypool status: {err}");
        return ExitCode::FAILURE;
    }
    match send_ipc_request(&config.ipc_socket_path(), &IpcRequest::Status).await {
        Ok(resp) => {
            if raw_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&resp).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            match resp {
                IpcResponse::Status {
                    binary_path,
                    strategy,
                    tos_pause_until_ms,
                    accounts,
                } => {
                    let now_ms = Utc::now().timestamp_millis();
                    println!(
                        "Official binary : {}",
                        binary_path.as_deref().unwrap_or("<not found>")
                    );
                    println!("Routing strategy: {strategy}");
                    println!(
                        "HTTP quota URL  : http://{}{}",
                        config.http_quota.bind, config.http_quota.path
                    );
                    if let Some(until) = tos_pause_until_ms {
                        println!("TOS pause until : {until}");
                    }
                    println!("\nAccounts ({}):", accounts.len());
                    for snap in accounts {
                        let freshness = format_quota_freshness(snap.quota_checked_at_ms, now_ms);
                        println!(
                            "  - {} [{}] enabled={} token={} ({freshness})",
                            snap.account.id,
                            snap.account.status.as_str(),
                            snap.account.enabled,
                            snap.token_present,
                        );
                        if let Some(last_err) = &snap.account.last_error {
                            for line in last_err.lines() {
                                let trimmed = line.trim();
                                if !trimmed.is_empty() {
                                    println!("      error: {trimmed}");
                                }
                            }
                        }
                        for b in snap.buckets {
                            let reset = b.resets_at_iso().unwrap_or_else(|| "-".to_string());
                            println!(
                                "      {:14} ({:6}): {:5.1}% used  resets={}",
                                b.id,
                                b.window_kind,
                                b.used_percent(),
                                reset
                            );
                        }
                    }
                    ExitCode::SUCCESS
                }
                IpcResponse::Error { message } => {
                    eprintln!("agypool status: {message}");
                    ExitCode::FAILURE
                }
                other => {
                    eprintln!("agypool status: unexpected response: {other:?}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(err) => {
            eprintln!("agypool status: {err}");
            ExitCode::FAILURE
        }
    }
}

pub async fn refresh(config: &AppConfig, account_id: Option<String>) -> ExitCode {
    if let Err(err) = ensure_daemon_running(config).await {
        eprintln!("agypool refresh: {err}");
        return ExitCode::FAILURE;
    }
    match send_ipc_request(
        &config.ipc_socket_path(),
        &IpcRequest::RefreshQuotas { account_id },
    )
    .await
    {
        Ok(IpcResponse::Ok) => {
            println!("Triggered background quota refresh.");
            ExitCode::SUCCESS
        }
        Ok(IpcResponse::Error { message }) => {
            eprintln!("agypool refresh: {message}");
            ExitCode::FAILURE
        }
        Ok(other) => {
            eprintln!("agypool refresh: unexpected response: {other:?}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("agypool refresh: {err}");
            ExitCode::FAILURE
        }
    }
}

pub async fn reload(config: &AppConfig) -> ExitCode {
    match send_ipc_request(&config.ipc_socket_path(), &IpcRequest::ReloadConfig).await {
        Ok(IpcResponse::Ok) => {
            println!("Reloaded daemon configuration.");
            ExitCode::SUCCESS
        }
        Ok(IpcResponse::Error { message }) => {
            eprintln!("agypool reload: {message}");
            ExitCode::FAILURE
        }
        Ok(other) => {
            eprintln!("agypool reload: unexpected response: {other:?}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("agypool reload: {err}");
            ExitCode::FAILURE
        }
    }
}

pub async fn clear_tos_pause(config: &AppConfig) -> ExitCode {
    match send_ipc_request(&config.ipc_socket_path(), &IpcRequest::ClearTosPause).await {
        Ok(IpcResponse::Ok) => {
            println!("Cleared pool-wide TOS pause.");
            return ExitCode::SUCCESS;
        }
        Ok(IpcResponse::Error { message }) => {
            eprintln!("agypool clear-tos-pause: {message}");
            return ExitCode::FAILURE;
        }
        Ok(other) => {
            eprintln!("agypool clear-tos-pause: unexpected response: {other:?}");
            return ExitCode::FAILURE;
        }
        Err(_) => {
            // Daemon is not running; fall back to direct SQLite store update.
        }
    }

    let store = match SqliteStore::open(&config.state_db_path()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agypool clear-tos-pause: failed to open store: {err}");
            return ExitCode::FAILURE;
        }
    };
    match store.clear_tos_pause() {
        Ok(()) => {
            println!("Cleared pool-wide TOS pause (offline store).");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("agypool clear-tos-pause: {err}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::too_many_lines)]
pub async fn doctor(config: &AppConfig, fix: bool) -> ExitCode {
    let mut ok = true;
    println!("agypool {} diagnostics\n", env!("CARGO_PKG_VERSION"));

    let config_path = AppConfig::default_config_path();
    println!(
        "[config]  {} ({})",
        config_path.display(),
        if config_path.exists() {
            "loaded"
        } else {
            "using defaults"
        }
    );

    if let Some(bin) = resolve_antigravity_binary(&config.runtime.binary_path) {
        let ver = Command::new(&bin)
            .arg("--version")
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .map_or_else(
                || "<unknown>".to_string(),
                |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
            );
        println!("[binary]  OK: {} (version {})", bin.display(), ver);
    } else {
        println!("[binary]  FAIL: official `antigravity` / `agy` binary not found");
        ok = false;
    }

    match send_ipc_request(&config.ipc_socket_path(), &IpcRequest::Ping).await {
        Ok(IpcResponse::Pong { version }) => {
            println!(
                "[daemon]  OK: listening on {} (v{version})",
                config.ipc_socket_path().display()
            );
        }
        _ => {
            println!(
                "[daemon]  INFO: not running yet (will auto-start on first `agypool acp` or run `agypool daemon`)"
            );
        }
    }

    let mut data_dir_csv = String::new();
    let store = SqliteStore::open(&config.state_db_path());
    match store {
        Ok(s) => {
            let _ = discover_and_sync_accounts(config, &s);
            let accounts = s.list_accounts().unwrap_or_default();
            if fix {
                let mut repaired = 0usize;
                for acc in &accounts {
                    let paths = AccountPaths::new(&config.accounts_dir_path(), &acc.id);
                    if let Err(err) = paths.prepare_dirs(config.runtime.link_user_gemini_config) {
                        println!(
                            "[fix]     FAIL: account `{}` prepare_dirs failed: {err}",
                            acc.id
                        );
                        ok = false;
                        continue;
                    }
                    if let Err(err) = paths.sync_usage_token_link() {
                        println!(
                            "[fix]     FAIL: account `{}` usage-home token symlink failed: {err}",
                            acc.id
                        );
                        ok = false;
                        continue;
                    }
                    repaired += 1;
                }
                println!(
                    "[fix]     OK: repaired account dirs & usage-home token symlinks for {repaired}/{} account(s)",
                    accounts.len()
                );
            }

            let signed_in = accounts
                .iter()
                .filter(|a| {
                    AccountPaths::new(&config.accounts_dir_path(), &a.id)
                        .token_file()
                        .is_file()
                })
                .count();
            println!(
                "[pool]    {} accounts registered ({} with isolated file tokens)",
                accounts.len(),
                signed_in
            );
            if signed_in == 0 {
                println!(
                    "          Hint: run `agypool account import-t3 primary` or `agypool account add <name>`"
                );
            }
            data_dir_csv = format_antigravity_data_dir(config, &accounts);
        }
        Err(err) => {
            println!("[store]   FAIL: {err}");
            ok = false;
        }
    }

    let shim = t3_shim_path();
    let shim_state = if fix {
        ensure_t3_shim_for_current_exe(&shim)
    } else {
        inspect_t3_shim(&shim)
    };
    let binary_path_hint = match shim_state {
        Ok(state) => {
            println!("[t3-shim] OK: {} ({state})", shim.display());
            shim.to_string_lossy().into_owned()
        }
        Err(err) => {
            println!("[t3-shim] FAIL: {err}");
            println!(
                "          T3 Code only accepts a binary named `agy` or `antigravity`; run `agypool doctor --fix` to create it."
            );
            ok = false;
            "<run `agypool doctor --fix` first>".to_string()
        }
    };
    let quota_url = format!(
        "http://{}{}",
        config.http_quota.bind, config.http_quota.path
    );
    if !report_t3_settings(&shim, &data_dir_csv, &quota_url) {
        ok = false;
    }

    println!("\nT3 Code configuration summary:");
    println!("  Binary path          : {binary_path_hint}");
    println!("  ANTIGRAVITY_DATA_DIR : {data_dir_csv}");
    println!(
        "  HTTP Quota Source URL: http://{}{}",
        config.http_quota.bind, config.http_quota.path
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Prints `[t3]` lines for T3 Code's settings. Returns `false` when a check fails.
fn report_t3_settings(shim: &Path, data_dir_csv: &str, quota_url: &str) -> bool {
    use crate::t3_settings::{Expected, Level, check, settings_path};

    let Some(path) = settings_path().filter(|p| p.is_file()) else {
        println!("[t3]      INFO: T3 Code settings not found (skipped)");
        return true;
    };
    let settings = match fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
    {
        Ok(v) => v,
        Err(err) => {
            println!("[t3]      INFO: could not read {}: {err}", path.display());
            return true;
        }
    };
    let Ok(agypool_exe) = current_exe_canonical() else {
        return true;
    };
    let expected = Expected {
        agypool_exe: &agypool_exe,
        shim,
        data_dir_csv,
        quota_url,
    };
    let mut ok = true;
    for finding in check(&settings, &expected, |p| {
        fs::canonicalize(expand_tilde(p)).ok()
    }) {
        let tag = match finding.level {
            Level::Ok => "OK",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Fail => {
                ok = false;
                "FAIL"
            }
        };
        println!("[t3]      {tag}: {}", finding.message);
    }
    ok
}

pub fn service_install(dry_run: bool) -> ExitCode {
    let exe_path = match std::env::current_exe() {
        Ok(p) => fs::canonicalize(&p).unwrap_or(p),
        Err(err) => {
            eprintln!("agypool service install: failed to locate current binary: {err}");
            return ExitCode::FAILURE;
        }
    };
    let unit_contents = render_systemd_user_unit(&exe_path);

    if dry_run {
        print!("{unit_contents}");
        return ExitCode::SUCCESS;
    }

    let shim = t3_shim_path();
    match ensure_t3_shim(&exe_path, &shim) {
        Ok(state) => println!(
            "T3 Code binary path: {} ({state}; set this in Settings → Providers → Antigravity)",
            shim.display()
        ),
        Err(err) => eprintln!("agypool service install: warning: {err}"),
    }

    let unit_path = systemd_user_unit_path();
    if let Some(parent) = unit_path.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        eprintln!(
            "agypool service install: failed to create {}: {err}",
            parent.display()
        );
        return ExitCode::FAILURE;
    }
    if let Err(err) = fs::write(&unit_path, &unit_contents) {
        eprintln!(
            "agypool service install: failed to write {}: {err}",
            unit_path.display()
        );
        return ExitCode::FAILURE;
    }

    println!("Installed systemd user unit at {}", unit_path.display());
    println!("Enable and start the daemon (no sudo required):");
    println!("  systemctl --user daemon-reload && systemctl --user enable --now agypoold.service");
    ExitCode::SUCCESS
}

fn format_antigravity_data_dir(
    config: &AppConfig,
    accounts: &[agypool_core::account::Account],
) -> String {
    accounts
        .iter()
        .map(|a| {
            AccountPaths::new(&config.accounts_dir_path(), &a.id)
                .antigravity_data_dir()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[must_use]
fn format_quota_freshness(checked_at_ms: Option<i64>, now_ms: i64) -> String {
    let Some(ts) = checked_at_ms else {
        return "not polled yet".to_string();
    };
    let elapsed_secs = (now_ms - ts).max(0) / 1000;
    if elapsed_secs < 60 {
        format!("updated {elapsed_secs}s ago")
    } else if elapsed_secs < 3600 {
        let mins = elapsed_secs / 60;
        let secs = elapsed_secs % 60;
        if secs == 0 {
            format!("updated {mins}m ago")
        } else {
            format!("updated {mins}m {secs}s ago")
        }
    } else {
        let hours = elapsed_secs / 3600;
        let mins = (elapsed_secs % 3600) / 60;
        if mins == 0 {
            format!("updated {hours}h ago")
        } else {
            format!("updated {hours}h {mins}m ago")
        }
    }
}

/// T3 Code rejects a custom Antigravity executable unless its file name (or its realpath's file
/// name) is `agy` or `antigravity`. `agypool` therefore exposes itself to T3 Code through a
/// symlink named `antigravity` in a directory that is deliberately *not* on `PATH`, so it never
/// shadows the official binary.
#[must_use]
fn t3_shim_path() -> PathBuf {
    let name = if cfg!(windows) {
        "antigravity.exe"
    } else {
        "antigravity"
    };
    agypool_core::paths::data_dir().join("bin").join(name)
}

fn current_exe_canonical() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("failed to locate agypool: {e}"))?;
    Ok(fs::canonicalize(&exe).unwrap_or(exe))
}

fn ensure_t3_shim_for_current_exe(shim: &Path) -> Result<&'static str, String> {
    ensure_t3_shim(&current_exe_canonical()?, shim)
}

/// Read-only check used by `agypool doctor` without `--fix`.
fn inspect_t3_shim(shim: &Path) -> Result<&'static str, String> {
    let target = current_exe_canonical()?;
    match fs::read_link(shim) {
        Ok(existing) if existing == target => Ok("up to date"),
        Ok(existing) => Err(format!(
            "{} points to {} instead of {}",
            shim.display(),
            existing.display(),
            target.display()
        )),
        Err(_) => Err(format!("{} is missing", shim.display())),
    }
}

/// Creates or repairs the `antigravity`-named symlink to `target`. Never overwrites a regular file.
#[cfg(unix)]
fn ensure_t3_shim(target: &Path, shim: &Path) -> Result<&'static str, String> {
    match fs::symlink_metadata(shim) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if fs::read_link(shim).is_ok_and(|existing| existing == target) {
                return Ok("up to date");
            }
            fs::remove_file(shim)
                .map_err(|e| format!("failed to replace {}: {e}", shim.display()))?;
            std::os::unix::fs::symlink(target, shim)
                .map_err(|e| format!("failed to create {}: {e}", shim.display()))?;
            Ok("updated")
        }
        Ok(_) => Err(format!(
            "{} exists and is not a symlink; refusing to overwrite it",
            shim.display()
        )),
        Err(_) => {
            if let Some(parent) = shim.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
            }
            std::os::unix::fs::symlink(target, shim)
                .map_err(|e| format!("failed to create {}: {e}", shim.display()))?;
            Ok("created")
        }
    }
}

#[cfg(not(unix))]
fn ensure_t3_shim(_target: &Path, shim: &Path) -> Result<&'static str, String> {
    Err(format!(
        "creating {} is not supported on this platform yet; copy agypool there manually",
        shim.display()
    ))
}

#[must_use]
fn systemd_user_unit_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| expand_tilde("~/.config"))
        .join("systemd")
        .join("user")
        .join("agypoold.service")
}

#[must_use]
fn render_systemd_user_unit(binary_path: &Path) -> String {
    let raw = binary_path.to_string_lossy();
    let exec_bin = if raw.chars().any(char::is_whitespace) {
        format!("\"{}\"", raw.replace('"', "\\\""))
    } else {
        raw.into_owned()
    };
    format!(
        "[Unit]\n\
         Description=agypool Antigravity ACP multi-account pool daemon\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec_bin} daemon\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{format_quota_freshness, render_systemd_user_unit};

    #[test]
    fn formats_quota_freshness_human_friendly() {
        assert_eq!(format_quota_freshness(None, 100_000), "not polled yet");
        assert_eq!(
            format_quota_freshness(Some(88_000), 100_000),
            "updated 12s ago"
        );
        assert_eq!(
            format_quota_freshness(Some(0), 125_000),
            "updated 2m 5s ago"
        );
        assert_eq!(format_quota_freshness(Some(0), 120_000), "updated 2m ago");
        assert_eq!(
            format_quota_freshness(Some(0), 3_720_000),
            "updated 1h 2m ago"
        );
    }

    #[test]
    fn renders_clean_systemd_user_unit() {
        let unit = render_systemd_user_unit(Path::new("/usr/local/bin/agypool"));
        assert!(unit.contains("[Unit]"));
        assert!(unit.contains("ExecStart=/usr/local/bin/agypool daemon"));
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("WantedBy=default.target"));
        assert!(!unit.contains("sudo"));
    }

    #[cfg(unix)]
    #[test]
    fn t3_shim_is_named_antigravity_and_never_overwrites_regular_files() {
        use super::{ensure_t3_shim, t3_shim_path};

        assert_eq!(
            t3_shim_path().file_name().and_then(|n| n.to_str()),
            Some("antigravity")
        );

        let dir = std::env::temp_dir().join(format!("agypool-shim-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target_a = dir.join("agypool-a");
        let target_b = dir.join("agypool-b");
        let shim = dir.join("bin").join("antigravity");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&target_a, b"a").unwrap();
        std::fs::write(&target_b, b"b").unwrap();

        assert_eq!(ensure_t3_shim(&target_a, &shim), Ok("created"));
        assert_eq!(ensure_t3_shim(&target_a, &shim), Ok("up to date"));
        assert_eq!(ensure_t3_shim(&target_b, &shim), Ok("updated"));
        assert_eq!(std::fs::read_link(&shim).unwrap(), target_b);

        std::fs::remove_file(&shim).unwrap();
        std::fs::write(&shim, b"official").unwrap();
        assert!(ensure_t3_shim(&target_a, &shim).is_err());
        assert_eq!(std::fs::read(&shim).unwrap(), b"official");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
