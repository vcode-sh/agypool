use std::fs;
use std::path::PathBuf;
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use agypool_core::config::AppConfig;
use agypool_core::ipc::{IpcRequest, IpcResponse};
use agypool_core::runtime::resolve_antigravity_binary;
use agypool_daemon::accounts::{
    AccountPaths, STRIPPED_ENV_KEYS, build_acp_env, discover_and_sync_accounts,
    discover_t3_antigravity_tokens, is_valid_account_id,
};
use agypool_daemon::ipc::send_ipc_request;
use agypool_store::SqliteStore;
use tokio::process::Command;

/// `agypool --version` delegates to the official `antigravity --version` so T3 Code
/// sees the real Antigravity version (e.g. `1.5.28`), falling back to `agypool` version.
pub async fn handle_version() -> ExitCode {
    if let Ok(config) = AppConfig::load_default()
        && let Some(binary) = resolve_antigravity_binary(&config.runtime.binary_path)
        && let Ok(output) = Command::new(&binary).arg("--version").output().await
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        print!("{stdout}");
        return ExitCode::SUCCESS;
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

    println!("Launching official `antigravity acp --login` inside isolated GEMINI_HOME...");
    let mut cmd = Command::new(&binary);
    cmd.arg("acp")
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
        agypool_core::config::expand_tilde(raw)
    } else {
        let discovered = discover_t3_antigravity_tokens();
        match discovered.as_slice() {
            [] => {
                eprintln!(
                    "agypool: no signed-in T3 Code Antigravity token found under ~/.t3/userdata/providers/antigravity"
                );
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
    let dirs: Vec<String> = accounts
        .iter()
        .map(|a| {
            AccountPaths::new(&config.accounts_dir_path(), &a.id)
                .antigravity_data_dir()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    println!("ANTIGRAVITY_DATA_DIR={}", dirs.join(","));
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
            if let IpcResponse::Status {
                binary_path,
                tos_pause_until_ms,
                accounts,
            } = resp
            {
                println!(
                    "Official binary : {}",
                    binary_path.as_deref().unwrap_or("<not found>")
                );
                println!("Routing strategy: {:?}", config.routing.strategy);
                println!(
                    "HTTP quota URL  : http://{}{}",
                    config.http_quota.bind, config.http_quota.path
                );
                if let Some(until) = tos_pause_until_ms {
                    println!("TOS pause until : {until}");
                }
                println!("\nAccounts ({}):", accounts.len());
                for snap in accounts {
                    println!(
                        "  - {} [{}] enabled={} token={}",
                        snap.account.id,
                        snap.account.status.as_str(),
                        snap.account.enabled,
                        snap.token_present
                    );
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
            }
            ExitCode::SUCCESS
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

pub async fn doctor(config: &AppConfig) -> ExitCode {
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

    let store = SqliteStore::open(&config.state_db_path());
    match store {
        Ok(s) => {
            let _ = discover_and_sync_accounts(config, &s);
            let accounts = s.list_accounts().unwrap_or_default();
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
        }
        Err(err) => {
            println!("[store]   FAIL: {err}");
            ok = false;
        }
    }

    println!(
        "[t3]      HTTP Quota Source URL: http://{}{}",
        config.http_quota.bind, config.http_quota.path
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
