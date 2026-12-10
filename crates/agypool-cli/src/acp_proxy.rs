use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use agypool_core::acp::{
    AcpMethodKind, EnvelopePeek, ObservedErrorSignal, classify_error_text,
    is_fast_passthrough_notification,
};
use agypool_core::config::AppConfig;
use agypool_core::ipc::{IpcRequest, IpcResponse, ReportedErrorKind};
use agypool_core::quota::ModelFamily;
use agypool_core::runtime::resolve_antigravity_binary;
use agypool_daemon::accounts::{
    AccountPaths, STRIPPED_ENV_KEYS, build_acp_env, rewrite_acp_args_for_account,
};
use agypool_daemon::ipc::send_ipc_request;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::commands::ensure_daemon_running;

const REPLAY_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

struct WorkerHandle {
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

struct ProxyContext<'a> {
    config: &'a AppConfig,
    binary: &'a Path,
    forwarded_args: &'a [String],
    socket_path: &'a Path,
    state: &'a Arc<Mutex<ProxyState>>,
    stdout_tx: &'a mpsc::Sender<String>,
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
    let ctx = ProxyContext {
        config: &config,
        binary: &binary,
        forwarded_args: &forwarded_args,
        socket_path: &socket_path,
        state: &state,
        stdout_tx: &stdout_tx,
    };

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

        let Ok(peek) = EnvelopePeek::parse(trimmed) else {
            // Non-JSON line on stdin: forward to active worker if present.
            let mut guard = state.lock().await;
            if let Some(acc) = guard.active_account.clone()
                && let Some(worker) = guard.workers.get_mut(&acc)
            {
                let _ = write_line(&mut worker.stdin, trimmed).await;
            }
            continue;
        };

        if let Err(err) = handle_client_frame(&ctx, &peek, trimmed).await {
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

#[allow(clippy::too_many_lines)]
async fn handle_client_frame(
    ctx: &ProxyContext<'_>,
    peek: &EnvelopePeek<'_>,
    raw_line: &str,
) -> Result<(), String> {
    // Case 1: Client response to a server-initiated JSON-RPC request (no `method`, has `id`).
    let Some(kind) = peek.method_kind() else {
        let id_key = peek.id_key();
        let mut guard = ctx.state.lock().await;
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
    };

    match kind {
        AcpMethodKind::Initialize => {
            let saved_frame: Option<Value> = serde_json::from_str(raw_line).ok();
            let (account_id, gemini_home) =
                select_account_ipc(ctx.socket_path, ModelFamily::Unknown).await?;
            ensure_worker_spawned(ctx, &account_id, &gemini_home, false).await?;

            let mut guard = ctx.state.lock().await;
            guard.saved_initialize = saved_frame;
            guard.active_account = Some(account_id.clone());
            if let Some(worker) = guard.workers.get_mut(&account_id) {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
        AcpMethodKind::Authenticate => {
            let saved_frame: Option<Value> = serde_json::from_str(raw_line).ok();
            let mut guard = ctx.state.lock().await;
            guard.saved_authenticate = saved_frame;
            if let Some(acc) = guard.active_account.clone()
                && let Some(worker) = guard.workers.get_mut(&acc)
            {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
        AcpMethodKind::SessionNew => {
            let family = peek
                .param_model_slug()
                .map_or(ModelFamily::Unknown, ModelFamily::from_model_slug);
            let req_id = peek.id_key();

            // If this process has already served a previous session, ask daemon for a freshly routed account;
            // otherwise reuse the already-routed initial worker to avoid spawning a second process.
            let target = {
                let guard = ctx.state.lock().await;
                if guard.session_owners.is_empty() && guard.active_account.is_some() {
                    guard.active_account.clone().map(|id| {
                        let paths = AccountPaths::new(&ctx.config.accounts_dir_path(), &id);
                        (id, paths.gemini_home.to_string_lossy().into_owned())
                    })
                } else {
                    None
                }
            };

            let (account_id, gemini_home) = match target {
                Some(pair) => pair,
                None => select_account_ipc(ctx.socket_path, family).await?,
            };

            ensure_worker_spawned(ctx, &account_id, &gemini_home, true).await?;

            let mut guard = ctx.state.lock().await;
            if let Some(req_id) = req_id {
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
            let session_id = peek.param_session_id().map(str::to_string);
            let req_id = peek.id_key();
            let resolved = match &session_id {
                Some(sid) => resolve_session_ipc(ctx.socket_path, sid).await?,
                None => None,
            };

            let (account_id, gemini_home) = if let Some(pair) = resolved {
                pair
            } else {
                let existing = {
                    let guard = ctx.state.lock().await;
                    guard.active_account.clone()
                };
                if let Some(acc) = existing {
                    let paths = AccountPaths::new(&ctx.config.accounts_dir_path(), &acc);
                    (acc, paths.gemini_home.to_string_lossy().into_owned())
                } else {
                    select_account_ipc(ctx.socket_path, ModelFamily::Unknown).await?
                }
            };

            // Spawns the secondary worker and awaits its replayed `initialize` (and optional `authenticate`)
            // confirmation BEFORE forwarding `session/resume` / `session/load` / `session/fork`.
            ensure_worker_spawned(ctx, &account_id, &gemini_home, true).await?;

            let mut guard = ctx.state.lock().await;
            let prev_account = guard.active_account.clone();
            if let Some(sid) = session_id {
                guard.session_owners.insert(sid, account_id.clone());
            }
            if kind == AcpMethodKind::SessionFork
                && let Some(req_id) = req_id
            {
                guard
                    .pending_session_creates
                    .insert(req_id, (account_id.clone(), ModelFamily::Unknown));
            }
            guard.active_account = Some(account_id.clone());

            // Evict the initial worker immediately if it owns zero sessions and has no pending work.
            if let Some(prev) = prev_account
                && prev != account_id
            {
                evict_worker_if_idle(&mut guard, &prev);
            }

            if let Some(worker) = guard.workers.get_mut(&account_id) {
                write_line(&mut worker.stdin, raw_line).await?;
            }
        }
        AcpMethodKind::PassThrough => {
            let session_id = peek.param_session_id();
            let mut guard = ctx.state.lock().await;
            let target_acc = session_id
                .and_then(|sid| guard.session_owners.get(sid).cloned())
                .or_else(|| guard.active_account.clone());
            if let Some(acc) = target_acc.as_ref()
                && let Some(worker) = guard.workers.get_mut(acc)
            {
                write_line(&mut worker.stdin, raw_line).await?;
            }
            drop(guard);
            record_session_config(ctx.socket_path, peek, target_acc);
        }
    }

    Ok(())
}

/// Records the model and reasoning level once the client picks them for a session.
///
/// T3 Code never names the model in `session/new`; it follows up with
/// `session/set_config_option {configId: "model" | "thought_level"}` a few milliseconds later.
fn record_session_config(
    socket_path: &Path,
    peek: &EnvelopePeek<'_>,
    owner_account: Option<String>,
) {
    let Some((session_id, change)) = peek.session_config_change() else {
        return;
    };
    let Some(account_id) = owner_account else {
        return;
    };
    let model_family = change
        .model
        .as_deref()
        .map_or(ModelFamily::Unknown, ModelFamily::from_model_slug);
    let sock = socket_path.to_path_buf();
    let session_id = session_id.to_string();
    tokio::spawn(async move {
        let _ = send_ipc_request(
            &sock,
            &IpcRequest::BindSession {
                session_id,
                account_id,
                model_family,
                model: change.model,
                thought_level: change.thought_level,
            },
        )
        .await;
    });
}

#[allow(clippy::too_many_lines)]
async fn ensure_worker_spawned(
    ctx: &ProxyContext<'_>,
    account_id: &str,
    gemini_home: &str,
    replay_init: bool,
) -> Result<(), String> {
    let (saved_init, saved_auth) = {
        let guard = ctx.state.lock().await;
        if guard.workers.contains_key(account_id) {
            return Ok(());
        }
        if replay_init {
            (
                guard.saved_initialize.clone(),
                guard.saved_authenticate.clone(),
            )
        } else {
            (None, None)
        }
    };

    let paths = AccountPaths {
        root: PathBuf::from(gemini_home)
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf(),
        gemini_home: PathBuf::from(gemini_home),
        usage_home: PathBuf::from(gemini_home)
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("usage-home"),
    };

    let worker_args = rewrite_acp_args_for_account(ctx.forwarded_args, &paths);
    let mut cmd = Command::new(ctx.binary);
    cmd.arg("acp")
        .args(&worker_args)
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

    let mut replay_waiters: HashMap<String, oneshot::Sender<Result<(), String>>> = HashMap::new();
    let mut init_step: Option<(String, oneshot::Receiver<Result<(), String>>)> = None;
    let mut auth_step: Option<(String, oneshot::Receiver<Result<(), String>>)> = None;

    if replay_init {
        if let Some(mut init_frame) = saved_init {
            let synthetic_id = format!("__agypool_init_{account_id}");
            init_frame["id"] = json!(synthetic_id);
            let id_key = init_frame["id"].to_string();
            let encoded = serde_json::to_string(&init_frame).map_err(|e| e.to_string())?;
            let (tx, rx) = oneshot::channel();
            replay_waiters.insert(id_key, tx);
            init_step = Some((encoded, rx));
        }
        if let Some(mut auth_frame) = saved_auth {
            let synthetic_id = format!("__agypool_auth_{account_id}");
            auth_frame["id"] = json!(synthetic_id);
            let id_key = auth_frame["id"].to_string();
            let encoded = serde_json::to_string(&auth_frame).map_err(|e| e.to_string())?;
            let (tx, rx) = oneshot::channel();
            replay_waiters.insert(id_key, tx);
            auth_step = Some((encoded, rx));
        }
    }

    let acc_out = account_id.to_string();
    let st_out = Arc::clone(ctx.state);
    let tx_out = ctx.stdout_tx.clone();
    let sock_out = ctx.socket_path.to_path_buf();
    tokio::spawn(async move {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line).await {
            if n == 0 {
                break;
            }
            while line.ends_with('\r') || line.ends_with('\n') {
                line.pop();
            }
            if line.trim().is_empty() {
                line.clear();
                continue;
            }

            // Fast path: 99% of streaming `session/update` chunks carry no `"id"` or `"error"`
            // and bypass JSON parsing completely.
            if is_fast_passthrough_notification(&line) {
                let outgoing = std::mem::take(&mut line);
                if tx_out.send(outgoing).await.is_err() {
                    break;
                }
                continue;
            }

            let suppress = inspect_child_stdout_frame(
                line.trim(),
                &acc_out,
                &sock_out,
                &st_out,
                &mut replay_waiters,
            )
            .await;
            if suppress {
                line.clear();
                continue;
            }

            let outgoing = std::mem::take(&mut line);
            if tx_out.send(outgoing).await.is_err() {
                break;
            }
        }
    });

    // Forward child stderr transparently to our stderr while passively watching for quota/TOS banners.
    let acc_err = account_id.to_string();
    let sock_err = ctx.socket_path.to_path_buf();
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

    // Replay saved `initialize` (and optional `authenticate`) and await confirmation WITHOUT
    // holding `ProxyState`'s mutex, so the worker is guaranteed initialized before any session RPC.
    if let Some((encoded, rx)) = init_step {
        write_line(&mut child_stdin, &encoded).await?;
        await_replay_ack(account_id, "initialize", rx).await?;
    }
    if let Some((encoded, rx)) = auth_step {
        write_line(&mut child_stdin, &encoded).await?;
        await_replay_ack(account_id, "authenticate", rx).await?;
    }

    let mut guard = ctx.state.lock().await;
    guard.workers.insert(
        account_id.to_string(),
        WorkerHandle {
            stdin: child_stdin,
            _child: child,
        },
    );
    Ok(())
}

async fn inspect_child_stdout_frame(
    trimmed: &str,
    account_id: &str,
    socket_path: &Path,
    state: &Arc<Mutex<ProxyState>>,
    replay_waiters: &mut HashMap<String, oneshot::Sender<Result<(), String>>>,
) -> bool {
    let Ok(peek) = EnvelopePeek::parse(trimmed) else {
        return false;
    };

    // 1. Response frame (no `method`, has `id`).
    if peek.method.is_none()
        && let Some(id_key) = peek.id_key()
    {
        if let Some(tx) = replay_waiters.remove(&id_key) {
            if let Some(err_raw) = peek.error {
                let err_text = err_raw.get();
                report_observed_signal(socket_path, account_id, err_text);
                let _ = tx.send(Err(err_text.to_string()));
            } else {
                let _ = tx.send(Ok(()));
            }
            return true;
        }

        let maybe_create = {
            let mut guard = state.lock().await;
            guard.pending_session_creates.remove(&id_key)
        };
        if let Some((owner_acc, requested_family)) = maybe_create
            && let Some(sid) = peek.result_session_id()
        {
            // T3 Code omits the model in `session/new`; the defaults only show up here.
            let defaults = peek.result_session_config();
            let family = if requested_family == ModelFamily::Unknown {
                defaults
                    .model
                    .as_deref()
                    .map_or(ModelFamily::Unknown, ModelFamily::from_model_slug)
            } else {
                requested_family
            };
            let sid_owned = sid.to_string();
            {
                let mut guard = state.lock().await;
                guard
                    .session_owners
                    .insert(sid_owned.clone(), owner_acc.clone());
            }
            // Awaited (not spawned) so this bind lands before the client sees the response and
            // sends `session/set_config_option`; otherwise the inferred default model could
            // overwrite the model the user actually picked.
            let _ = send_ipc_request(
                socket_path,
                &IpcRequest::BindSession {
                    session_id: sid_owned,
                    account_id: owner_acc,
                    model_family: family,
                    model: defaults.model,
                    thought_level: defaults.thought_level,
                },
            )
            .await;
        }
    }

    // 2. Track server-initiated JSON-RPC requests (`method` + `id`) so client replies route back.
    if peek.method.is_some()
        && let Some(id_key) = peek.id_key()
    {
        let mut guard = state.lock().await;
        guard
            .pending_server_requests
            .insert(id_key, account_id.to_string());
    }

    // 3. Passive error observation on JSON-RPC error responses.
    if let Some(err_raw) = peek.error {
        report_observed_signal(socket_path, account_id, err_raw.get());
    }

    false
}

async fn await_replay_ack(
    account_id: &str,
    phase: &str,
    rx: oneshot::Receiver<Result<(), String>>,
) -> Result<(), String> {
    match tokio::time::timeout(REPLAY_HANDSHAKE_TIMEOUT, rx).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(err))) => Err(format!(
            "replayed `{phase}` for `{account_id}` failed: {err}"
        )),
        Ok(Err(_)) => Err(format!(
            "worker `{account_id}` exited before answering replayed `{phase}`"
        )),
        Err(_) => Err(format!(
            "timed out after {}s waiting for replayed `{phase}` from `{account_id}`",
            REPLAY_HANDSHAKE_TIMEOUT.as_secs()
        )),
    }
}

fn is_worker_idle(state: &ProxyState, account_id: &str) -> bool {
    !state
        .session_owners
        .values()
        .any(|owner| owner == account_id)
        && !state
            .pending_session_creates
            .values()
            .any(|(owner, _)| owner == account_id)
        && !state
            .pending_server_requests
            .values()
            .any(|owner| owner == account_id)
}

fn evict_worker_if_idle(state: &mut ProxyState, account_id: &str) -> bool {
    if is_worker_idle(state, account_id) {
        state.workers.remove(account_id).is_some()
    } else {
        false
    }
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

#[cfg(test)]
mod tests {
    use agypool_core::quota::ModelFamily;

    use super::{ProxyState, is_worker_idle};

    #[test]
    fn worker_idle_checks_sessions_and_pending_requests() {
        let mut state = ProxyState::default();
        assert!(is_worker_idle(&state, "acc1"));

        state
            .session_owners
            .insert("sess-1".to_string(), "acc2".to_string());
        assert!(is_worker_idle(&state, "acc1"));
        assert!(!is_worker_idle(&state, "acc2"));

        state
            .pending_session_creates
            .insert("1".to_string(), ("acc1".to_string(), ModelFamily::Gemini));
        assert!(!is_worker_idle(&state, "acc1"));
        state.pending_session_creates.clear();
        assert!(is_worker_idle(&state, "acc1"));

        state
            .pending_server_requests
            .insert("srv-1".to_string(), "acc1".to_string());
        assert!(!is_worker_idle(&state, "acc1"));
    }
}
