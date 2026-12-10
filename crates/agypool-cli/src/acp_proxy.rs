use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use agypool_core::acp::{
    AcpMethodKind, ObservedErrorSignal, classify_error_text, extract_param_model_slug,
    extract_param_session_id, extract_result_session_id,
};
use agypool_core::config::AppConfig;
use agypool_core::ipc::{IpcRequest, IpcResponse, ReportedErrorKind};
use agypool_core::quota::ModelFamily;
use agypool_core::runtime::resolve_antigravity_binary;
use agypool_daemon::accounts::{AccountPaths, STRIPPED_ENV_KEYS, build_acp_env};
use agypool_daemon::ipc::send_ipc_request;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc};

use crate::commands::ensure_daemon_running;

struct WorkerHandle {
    account_id: String,
    stdin: ChildStdin,
    _child: Child,
}

#[derive(Default)]
struct ProxyState {
    /// Saved client `initialize` request frame (replayed internally if a second account worker is needed).
    saved_initialize: Option<Value>,
    /// Saved client `authenticate` request frame (replayed if client authenticated explicitly).
    saved_authenticate: Option<Value>,
    /// Default / primary account currently active in this proxy process.
    active_account: Option<String>,
    /// Maps ACP `sessionId` -> owning `account_id`.
    session_owners: HashMap<String, String>,
    /// Tracks in-flight client `session/new` / `session/fork` request IDs -> (`account_id`, `model_family`).
    pending_session_creates: HashMap<String, (String, ModelFamily)>,
    /// Tracks server-initiated JSON-RPC request IDs -> owning `account_id` so client responses route back.
    pending_server_requests: HashMap<String, String>,
    /// Active `antigravity acp` child workers keyed by `account_id`.
    workers: HashMap<String, WorkerHandle>,
}

/// Entrypoint for `agypool acp [args...]`.
///
/// - `acp --help` or `acp --login`: delegates directly to official `antigravity acp`.
/// - Normal ACP stdio session: transparently multiplexes JSON-RPC frames across isolated
///   unmodified `antigravity acp` workers based on daemon routing and SQLite session affinity.
pub async fn run_acp(args: &[String]) -> ExitCode {
    let config = match AppConfig::load_default() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("agypool acp: failed to load config: {err}");
            return ExitCode::FAILURE;
        }
    };
    let Some(binary) = resolve_antigravity_binary(&config.runtime.binary_path) else {
        eprintln!(
            "agypool acp: official `antigravity` binary not found (run `agypool doctor` for details)"
        );
        return ExitCode::FAILURE;
    };

    // Direct passthrough for help or interactive login invocations.
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "--login"))
    {
        return passthrough_acp(&binary, args).await;
    }

    if let Err(err) = ensure_daemon_running(&config).await {
        eprintln!(
            "agypool acp: daemon unavailable ({err}); falling back to direct `antigravity acp`"
        );
        return passthrough_acp(&binary, args).await;
    }

    let socket_path = config.ipc_socket_path();
    let forwarded_args: Vec<String> = args.to_vec();

    let (stdout_tx, mut stdout_rx) = mpsc::channel::<String>(256);
    let stdout_task = tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        while let Some(mut line) = stdout_rx.recv().await {
            if !line.ends_with('\n') {
                line.push('\n');
            }
            if out.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = out.flush().await;
        }
    });

    let state = Arc::new(Mutex::new(ProxyState::default()));
    let mut stdin_reader = BufReader::new(tokio::io::stdin());
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = match stdin_reader.read_line(&mut line).await {
            Ok(n) => n,
            Err(err) => {
                eprintln!("agypool acp: stdin read error: {err}");
                break;
            }
        };
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let frame: Value = if let Ok(v) = serde_json::from_str(trimmed) {
            v
        } else {
            // Non-JSON line on stdin: forward to active worker if present.
            let mut guard = state.lock().await;
            if let Some(acc) = guard.active_account.clone()
                && let Some(worker) = guard.workers.get_mut(&acc)
            {
                let _ = write_line(&mut worker.stdin, trimmed).await;
            }
            continue;
        };

        if let Err(err) = handle_client_frame(
            &config,
            &binary,
            &forwarded_args,
            &socket_path,
            &state,
            &stdout_tx,
            frame,
            trimmed,
        )
        .await
        {
            eprintln!("agypool acp: {err}");
        }
    }

    // Drop all child workers cleanly on stdin EOF.
    {
        let mut guard = state.lock().await;
        guard.workers.clear();
    }
    drop(stdout_tx);
    let _ = stdout_task.await;
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn handle_client_frame(
    config: &AppConfig,
    binary: &Path,
    forwarded_args: &[String],
    socket_path: &Path,
    state: &Arc<Mutex<ProxyState>>,
    stdout_tx: &mpsc::Sender<String>,
    frame: Value,
    raw_line: &str,
) -> Result<(), String> {
    let method = frame.get("method").and_then(Value::as_str);

    // Case 1: Client response to a server-initiated JSON-RPC request (no `method`, has `id`).
    if method.is_none() {
        let id_key = frame.get("id").map(json_id_key);
        let mut guard = state.lock().await;
        let target_acc = id_key
            .as_deref()
            .and_then(|k| guard.pending_server_requests.remove(k))
            .or_else(|| guard.active_account.clone());
        if let Some(acc) = target_acc
            && let Some(worker) = guard.workers.get_mut(&acc)
        {
            write_line(&mut worker.stdin, raw_line).await?;
        }
        return Ok(());
    }

    let method_name = method.unwrap_or_default();
    let kind = AcpMethodKind::classify(method_name);

    match kind {
        AcpMethodKind::Initialize => {
            let (account_id, gemini_home) =
                select_account_ipc(socket_path, ModelFamily::Unknown).await?;
            let mut guard = state.lock().await;
            guard.saved_initialize = Some(frame);
            guard.active_account = Some(account_id.clone());
            ensure_worker_spawned(
                &mut guard,
                &account_id,
                &gemini_home,
                binary,
                forwarded_args,
                socket_path,
                state,
                stdout_tx,
                false,
            )
            .await?;
            if let Some(worker) = guard.workers.get_mut(&account_id) {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
        AcpMethodKind::Authenticate => {
            let mut guard = state.lock().await;
            guard.saved_authenticate = Some(frame);
            if let Some(acc) = guard.active_account.clone()
                && let Some(worker) = guard.workers.get_mut(&acc)
            {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
        AcpMethodKind::SessionNew => {
            let family = extract_param_model_slug(&frame)
                .map_or(ModelFamily::Unknown, ModelFamily::from_model_slug);

            // If this process has already served a previous session, ask daemon for a freshly routed account;
            // otherwise reuse the already-routed initial worker to avoid spawning a second process.
            let target = {
                let guard = state.lock().await;
                if guard.session_owners.is_empty() && guard.active_account.is_some() {
                    guard.active_account.clone().map(|id| {
                        let paths = AccountPaths::new(&config.accounts_dir_path(), &id);
                        (id, paths.gemini_home.to_string_lossy().into_owned())
                    })
                } else {
                    None
                }
            };

            let (account_id, gemini_home) = match target {
                Some(pair) => pair,
                None => select_account_ipc(socket_path, family).await?,
            };

            let mut guard = state.lock().await;
            let needs_replay = !guard.workers.contains_key(&account_id);
            ensure_worker_spawned(
                &mut guard,
                &account_id,
                &gemini_home,
                binary,
                forwarded_args,
                socket_path,
                state,
                stdout_tx,
                needs_replay,
            )
            .await?;
            if let Some(req_id) = frame.get("id").map(json_id_key) {
                guard
                    .pending_session_creates
                    .insert(req_id, (account_id.clone(), family));
            }
            guard.active_account = Some(account_id.clone());
            if let Some(worker) = guard.workers.get_mut(&account_id) {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
        AcpMethodKind::SessionResume | AcpMethodKind::SessionLoad | AcpMethodKind::SessionFork => {
            let session_id = extract_param_session_id(&frame).map(str::to_string);
            let resolved = match &session_id {
                Some(sid) => resolve_session_ipc(socket_path, sid).await?,
                None => None,
            };

            let (account_id, gemini_home) = if let Some(pair) = resolved {
                pair
            } else {
                let guard = state.lock().await;
                if let Some(acc) = guard.active_account.clone() {
                    let paths = AccountPaths::new(&config.accounts_dir_path(), &acc);
                    (acc, paths.gemini_home.to_string_lossy().into_owned())
                } else {
                    drop(guard);
                    select_account_ipc(socket_path, ModelFamily::Unknown).await?
                }
            };

            let mut guard = state.lock().await;
            let needs_replay = !guard.workers.contains_key(&account_id);
            ensure_worker_spawned(
                &mut guard,
                &account_id,
                &gemini_home,
                binary,
                forwarded_args,
                socket_path,
                state,
                stdout_tx,
                needs_replay,
            )
            .await?;
            if let Some(sid) = session_id {
                guard.session_owners.insert(sid, account_id.clone());
            }
            if kind == AcpMethodKind::SessionFork
                && let Some(req_id) = frame.get("id").map(json_id_key)
            {
                guard
                    .pending_session_creates
                    .insert(req_id, (account_id.clone(), ModelFamily::Unknown));
            }
            guard.active_account = Some(account_id.clone());
            if let Some(worker) = guard.workers.get_mut(&account_id) {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
        AcpMethodKind::PassThrough => {
            let session_id = extract_param_session_id(&frame);
            let mut guard = state.lock().await;
            let target_acc = session_id
                .and_then(|sid| guard.session_owners.get(sid).cloned())
                .or_else(|| guard.active_account.clone());
            if let Some(acc) = target_acc
                && let Some(worker) = guard.workers.get_mut(&acc)
            {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn ensure_worker_spawned(
    guard: &mut ProxyState,
    account_id: &str,
    gemini_home: &str,
    binary: &Path,
    forwarded_args: &[String],
    socket_path: &Path,
    shared_state: &Arc<Mutex<ProxyState>>,
    stdout_tx: &mpsc::Sender<String>,
    replay_init: bool,
) -> Result<(), String> {
    if guard.workers.contains_key(account_id) {
        return Ok(());
    }

    let paths = AccountPaths {
        root: PathBuf::from(gemini_home)
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf(),
        gemini_home: PathBuf::from(gemini_home),
        usage_home: PathBuf::from(gemini_home)
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("usage-home"),
    };

    let mut cmd = Command::new(binary);
    cmd.arg("acp")
        .args(forwarded_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in STRIPPED_ENV_KEYS {
        cmd.env_remove(key);
    }
    for (k, v) in build_acp_env(&paths) {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn official antigravity acp for `{account_id}`: {e}"))?;
    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| "child stdin unavailable".to_string())?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| "child stdout unavailable".to_string())?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| "child stderr unavailable".to_string())?;

    // If this is a secondary worker spawned lazily (e.g. for `session/resume` on another account),
    // replay the saved `initialize` (and optional `authenticate`) internally before forwarding the session request.
    let mut suppressed_ids: Vec<String> = Vec::new();
    if replay_init {
        if let Some(mut init_frame) = guard.saved_initialize.clone() {
            let synthetic_id = format!("__agypool_init_{account_id}");
            init_frame["id"] = json!(synthetic_id);
            suppressed_ids.push(json_id_key(&init_frame["id"]));
            let encoded = serde_json::to_string(&init_frame).map_err(|e| e.to_string())?;
            write_line(&mut child_stdin, &encoded).await?;
        }
        if let Some(mut auth_frame) = guard.saved_authenticate.clone() {
            let synthetic_id = format!("__agypool_auth_{account_id}");
            auth_frame["id"] = json!(synthetic_id);
            suppressed_ids.push(json_id_key(&auth_frame["id"]));
            let encoded = serde_json::to_string(&auth_frame).map_err(|e| e.to_string())?;
            write_line(&mut child_stdin, &encoded).await?;
        }
    }

    let acc_out = account_id.to_string();
    let st_out = Arc::clone(shared_state);
    let tx_out = stdout_tx.clone();
    let sock_out = socket_path.to_path_buf();
    tokio::spawn(async move {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line).await {
            if n == 0 {
                break;
            }
            let trimmed = line.trim().to_string();
            line.clear();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(frame) = serde_json::from_str::<Value>(&trimmed) {
                // Suppress responses to internally replayed initialize/authenticate frames.
                if frame.get("method").is_none()
                    && let Some(id_key) = frame.get("id").map(json_id_key)
                {
                    if suppressed_ids.iter().any(|s| s == &id_key) {
                        continue;
                    }
                    let maybe_create = {
                        let mut s = st_out.lock().await;
                        s.pending_session_creates.remove(&id_key)
                    };
                    if let Some((owner_acc, family)) = maybe_create
                        && let Some(sid) = extract_result_session_id(&frame)
                    {
                        {
                            let mut s = st_out.lock().await;
                            s.session_owners.insert(sid.to_string(), owner_acc.clone());
                        }
                        let sock = sock_out.clone();
                        let sid_owned = sid.to_string();
                        tokio::spawn(async move {
                            let _ = send_ipc_request(
                                &sock,
                                &IpcRequest::BindSession {
                                    session_id: sid_owned,
                                    account_id: owner_acc,
                                    model_family: family,
                                },
                            )
                            .await;
                        });
                    }
                }

                // Track server-initiated JSON-RPC requests (`method` + `id`) so client replies route back.
                if frame.get("method").is_some()
                    && let Some(id_key) = frame.get("id").map(json_id_key)
                {
                    let mut s = st_out.lock().await;
                    s.pending_server_requests.insert(id_key, acc_out.clone());
                }

                // Passive error observation on JSON-RPC error responses.
                if let Some(err_obj) = frame.get("error") {
                    let err_text = err_obj.to_string();
                    report_observed_signal(&sock_out, &acc_out, &err_text);
                }
            }
            if tx_out.send(trimmed).await.is_err() {
                break;
            }
        }
    });

    // Forward child stderr transparently to our stderr while passively watching for quota/TOS banners.
    let acc_err = account_id.to_string();
    let sock_err = socket_path.to_path_buf();
    tokio::spawn(async move {
        let mut reader = BufReader::new(child_stderr);
        let mut line = String::new();
        let mut stderr = tokio::io::stderr();
        while let Ok(n) = reader.read_line(&mut line).await {
            if n == 0 {
                break;
            }
            report_observed_signal(&sock_err, &acc_err, &line);
            let _ = stderr.write_all(line.as_bytes()).await;
            line.clear();
        }
    });

    guard.workers.insert(
        account_id.to_string(),
        WorkerHandle {
            account_id: account_id.to_string(),
            stdin: child_stdin,
            _child: child,
        },
    );
    let _ = &guard.workers[account_id].account_id;
    Ok(())
}

fn report_observed_signal(socket_path: &Path, account_id: &str, text: &str) {
    let Some(signal) = classify_error_text(text) else {
        return;
    };
    let (kind, message) = match signal {
        ObservedErrorSignal::QuotaExhausted { message } => {
            (ReportedErrorKind::QuotaExhausted, message)
        }
        ObservedErrorSignal::TosViolation { message } => (ReportedErrorKind::TosViolation, message),
        ObservedErrorSignal::AuthRequired { message } => (ReportedErrorKind::AuthRequired, message),
    };
    let sock = socket_path.to_path_buf();
    let acc = account_id.to_string();
    tokio::spawn(async move {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            send_ipc_request(
                &sock,
                &IpcRequest::ReportError {
                    account_id: acc,
                    kind,
                    message,
                },
            ),
        )
        .await;
    });
}

async fn select_account_ipc(
    socket_path: &Path,
    family: ModelFamily,
) -> Result<(String, String), String> {
    match send_ipc_request(
        socket_path,
        &IpcRequest::SelectAccount {
            model_family: family,
        },
    )
    .await?
    {
        IpcResponse::Selected {
            account_id,
            gemini_home,
            ..
        } => Ok((account_id, gemini_home)),
        IpcResponse::Error { message } => Err(message),
        other => Err(format!("unexpected daemon response: {other:?}")),
    }
}

async fn resolve_session_ipc(
    socket_path: &Path,
    session_id: &str,
) -> Result<Option<(String, String)>, String> {
    match send_ipc_request(
        socket_path,
        &IpcRequest::ResolveSession {
            session_id: session_id.to_string(),
        },
    )
    .await?
    {
        IpcResponse::SessionResolved {
            account_id: Some(id),
            gemini_home: Some(home),
            ..
        } => Ok(Some((id, home))),
        IpcResponse::SessionResolved { .. } => Ok(None),
        IpcResponse::Error { message } => Err(message),
        other => Err(format!("unexpected daemon response: {other:?}")),
    }
}

async fn write_line(stdin: &mut ChildStdin, line: &str) -> Result<(), String> {
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("failed to write to child stdin: {e}"))?;
    if !line.ends_with('\n') {
        stdin
            .write_all(b"\n")
            .await
            .map_err(|e| format!("failed to write newline to child stdin: {e}"))?;
    }
    stdin
        .flush()
        .await
        .map_err(|e| format!("failed to flush child stdin: {e}"))
}

fn json_id_key(id: &Value) -> String {
    id.to_string()
}

async fn passthrough_acp(binary: &Path, args: &[String]) -> ExitCode {
    let status = Command::new(binary)
        .arg("acp")
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .await;
    match status {
        Ok(s) => ExitCode::from(u8::try_from(s.code().unwrap_or(1)).unwrap_or(1)),
        Err(err) => {
            eprintln!(
                "agypool acp: failed to execute `{}`: {err}",
                binary.display()
            );
            ExitCode::FAILURE
        }
    }
}
