#![cfg(unix)]

use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child as StdChild, Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agypool_core::account::AccountStatus;
use agypool_core::ipc::{IpcRequest, IpcResponse, ReportedErrorKind};
use agypool_core::quota::{T3HttpQuotaResponse, parse_antigravity_usage_json};
use agypool_daemon::accounts::AccountPaths;
use agypool_daemon::ipc::send_ipc_request;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{sleep, timeout};

const AGYPOOL_BIN: &str = env!("CARGO_BIN_EXE_agypool");

const MOCK_ANTIGRAVITY_SCRIPT: &str = r#"#!/bin/sh
set -eu

rbrace='}'

extract_id() {
  line=$1
  rest=${line#*\"id\":}
  rest=${rest# }
  case "$rest" in
    \"*)
      val=${rest#\"}
      val=${val%%\"*}
      printf '"%s"' "$val"
      ;;
    *)
      val=${rest%%,*}
      val=${val%%"$rbrace"*}
      val=${val%% *}
      printf '%s' "$val"
      ;;
  esac
}

extract_session_id() {
  line=$1
  rest=${line#*\"sessionId\":\"}
  printf '%s' "${rest%%\"*}"
}

case "${1:-}" in
  --version)
    printf '1.5.28\n'
    exit 0
    ;;
  usage)
    case "${HOME:-}" in
      */acc1/*|*/acc1)
        printf '{"conversation_id":"","status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.40,"reset_time":"2027-01-15T12:00:00Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.60,"reset_time":"2027-01-10T18:00:00Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-5h","window":"5h","remaining_fraction":0.50,"reset_time":"2027-01-10T18:00:00Z"}]}]}}}\n'
        ;;
      */acc2/*|*/acc2)
        printf '{"conversation_id":"","status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.90,"reset_time":"2027-01-16T12:00:00Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.95,"reset_time":"2027-01-10T19:00:00Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-5h","window":"5h","remaining_fraction":0.85,"reset_time":"2027-01-10T19:00:00Z"}]}]}}}\n'
        ;;
      *)
        printf 'mock antigravity usage: unexpected HOME=%s\n' "${HOME:-}" >&2
        exit 2
        ;;
    esac
    exit 0
    ;;
  acp)
    acct="unknown"
    case "${GEMINI_HOME:-}" in
      */acc1/*|*/acc1) acct="acc1" ;;
      */acc2/*|*/acc2) acct="acc2" ;;
    esac
    init_flag="${GEMINI_HOME:-/tmp}/mock-init-$$"
    rm -f "$init_flag"
    trap 'rm -f "$init_flag"' EXIT
    seq=0
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      prefix=$(printf '%.512s' "$line")
      id=$(extract_id "$prefix")
      case "$prefix" in
        *'"method":"initialize"'*)
          if [ "$acct" = "acc2" ]; then
            (
              sleep 0.15
              : > "$init_flag"
              printf '{"jsonrpc":"2.0","id":%s,"result":{"agentInfo":{"name":"mock-agy","version":"1.5.28"},"account":"%s"}}\n' "$id" "$acct"
            ) &
          else
            : > "$init_flag"
            printf '{"jsonrpc":"2.0","id":%s,"result":{"agentInfo":{"name":"mock-agy","version":"1.5.28"},"account":"%s"}}\n' "$id" "$acct"
          fi
          ;;
        *'"method":"session/new"'*)
          if [ ! -f "$init_flag" ]; then
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32002,"message":"initialize not completed yet"}}\n' "$id"
            continue
          fi
          seq=$((seq + 1))
          printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-%s-%d","account":"%s"}}\n' "$id" "$acct" "$seq" "$acct"
          ;;
        *'"method":"session/resume"'*)
          if [ ! -f "$init_flag" ]; then
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32002,"message":"initialize not completed yet"}}\n' "$id"
            continue
          fi
          sid=$(extract_session_id "$prefix")
          printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","resumed":true,"account":"%s"}}\n' "$id" "$sid" "$acct"
          ;;
        *'"method":"session/prompt"'*)
          sid=$(extract_session_id "$prefix")
          line_len=${#line}
          case "$prefix" in
            *'"prompt":"large-stream"'*)
              chunk='AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
              i=0
              while [ "$i" -lt 13 ]; do
                chunk="${chunk}${chunk}"
                i=$((i + 1))
              done
              chunk="${chunk}EXTRA_PAYLOAD_OVER_512KB"
              printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","delta":"%s"}}\n' "$sid" "$chunk"
              ;;
          esac
          printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","account":"%s","reply":"handled-by-%s","receivedBytes":%d}}\n' "$id" "$sid" "$acct" "$acct" "$line_len"
          ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"ok":true,"account":"%s"}}\n' "$id" "$acct"
          ;;
      esac
    done
    wait
    exit 0
    ;;
  *)
    printf 'mock antigravity: unsupported subcommand %s\n' "${1:-}" >&2
    exit 1
    ;;
esac
"#;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestHarness {
    root: PathBuf,
    home: PathBuf,
    config_path: PathBuf,
    socket_path: PathBuf,
    http_port: u16,
    daemon: StdChild,
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl TestHarness {
    async fn start() -> Self {
        let root = create_short_temp_dir();
        let home = root.join("home");
        let accounts_dir = root.join("accounts");
        let state_db = root.join("state.sqlite");
        let socket_path = root.join("d.sock");
        let mock_bin = root.join("mock-antigravity");
        let config_path = root.join("config.toml");

        fs::create_dir_all(&home).expect("create isolated home");
        write_mock_antigravity(&mock_bin);

        for acc_id in ["acc1", "acc2"] {
            let paths = AccountPaths::new(&accounts_dir, acc_id);
            paths.prepare_dirs(false).expect("prepare account dirs");
            fs::write(paths.token_file(), format!("mock-token-{acc_id}"))
                .expect("write dummy oauth token");
            paths
                .sync_usage_token_link()
                .expect("sync usage token symlink");
        }

        let http_port = pick_free_port();
        let config_toml = format!(
            r#"[runtime]
binary_path = "{bin}"
accounts_dir = "{accounts}"
state_db = "{state_db}"
ipc_socket = "{socket}"
link_user_gemini_config = false

[routing]
strategy = "round-robin"
model_family_aware = true
tos_pause_window_secs = 21600

[polling]
usage_refresh_interval_secs = 60
transient_cooldown_secs = 30

[http_quota]
enabled = true
bind = "127.0.0.1:{http_port}"
path = "/t3/usage-limits"
bearer_token = ""
provider_instance_id = "antigravity"

[[accounts]]
id = "acc1"
label = "Account One"
enabled = true
priority = 10
weight = 1

[[accounts]]
id = "acc2"
label = "Account Two"
enabled = true
priority = 20
weight = 1
"#,
            bin = mock_bin.display(),
            accounts = accounts_dir.display(),
            state_db = state_db.display(),
            socket = socket_path.display(),
        );
        fs::write(&config_path, config_toml).expect("write temp config.toml");

        let daemon = StdCommand::new(AGYPOOL_BIN)
            .arg("daemon")
            .env("AGYPOOL_CONFIG", &config_path)
            .env("AGYPOOL_HOME", &home)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local").join("share"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn agypool daemon");

        let harness = Self {
            root,
            home,
            config_path,
            socket_path,
            http_port,
            daemon,
        };

        harness.wait_until_ready().await;
        harness
    }

    async fn wait_until_ready(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);

        // 1. Wait for Unix socket IPC readiness.
        loop {
            if matches!(
                send_ipc_request(&self.socket_path, &IpcRequest::Ping).await,
                Ok(IpcResponse::Pong { .. })
            ) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for agypool daemon IPC socket {}",
                self.socket_path.display()
            );
            sleep(Duration::from_millis(25)).await;
        }

        // 2. Wait for HTTP quota server + initial background usage poll of both accounts.
        loop {
            if let Ok(resp) = http_get_json(self.http_port, "/t3/usage-limits").await
                && let Ok(parsed) = serde_json::from_value::<T3HttpQuotaResponse>(resp)
                && parsed.accounts.len() == 2
                && parsed.accounts.iter().all(|a| !a.windows.is_empty())
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for daemon HTTP quota server & initial poll on port {}",
                self.http_port
            );
            sleep(Duration::from_millis(25)).await;
        }
    }

    async fn wait_for_session_family(&self, session_id: &str, expected: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let family = agypool_store::SqliteStore::open(&self.root.join("state.sqlite"))
                .ok()
                .and_then(|store| store.session_model_family(session_id).ok().flatten());
            if family.as_deref() == Some(expected) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for session `{session_id}` model family `{expected}` (got {family:?})"
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_for_session_binding(&self, session_id: &str, expected_account: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(IpcResponse::SessionResolved {
                account_id: Some(owner),
                ..
            }) = send_ipc_request(
                &self.socket_path,
                &IpcRequest::ResolveSession {
                    session_id: session_id.to_string(),
                },
            )
            .await
                && owner == expected_account
            {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for daemon SQLite to bind session `{session_id}` -> `{expected_account}`"
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    fn agypool_command(&self) -> Command {
        let mut cmd = Command::new(AGYPOOL_BIN);
        cmd.env("AGYPOOL_CONFIG", &self.config_path)
            .env("AGYPOOL_HOME", &self.home)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_DATA_HOME", self.home.join(".local").join("share"))
            .kill_on_drop(true);
        cmd
    }
}

struct AcpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl AcpClient {
    fn spawn(harness: &TestHarness) -> Self {
        let mut child = harness
            .agypool_command()
            .arg("acp")
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn agypool acp");

        let stdin = child.stdin.take().expect("acp child stdin");
        let stdout = BufReader::new(child.stdout.take().expect("acp child stdout"));
        Self {
            child,
            stdin,
            stdout,
        }
    }

    async fn rpc(&mut self, request: &Value) -> Value {
        let (updates, response) = self.rpc_with_updates(request).await;
        assert!(
            updates.is_empty(),
            "unexpected notifications before response: {updates:?}"
        );
        response
    }

    async fn rpc_with_updates(&mut self, request: &Value) -> (Vec<Value>, Value) {
        let encoded = serde_json::to_string(request).expect("serialize JSON-RPC request");
        self.stdin
            .write_all(encoded.as_bytes())
            .await
            .expect("write JSON-RPC request");
        self.stdin
            .write_all(b"\n")
            .await
            .expect("write trailing newline");
        self.stdin.flush().await.expect("flush acp stdin");

        let mut notifications = Vec::new();
        loop {
            let mut line = String::new();
            let bytes = timeout(Duration::from_secs(10), self.stdout.read_line(&mut line))
                .await
                .expect("timed out waiting for JSON-RPC response")
                .expect("read JSON-RPC response line");
            assert!(bytes > 0, "agypool acp closed stdout unexpectedly");
            let frame: Value = serde_json::from_str(line.trim()).unwrap_or_else(|err| {
                panic!("invalid JSON-RPC frame from agypool acp: {err}; raw={line:?}")
            });
            if frame.get("method").is_some() && frame.get("id").is_none() {
                notifications.push(frame);
            } else {
                return (notifications, frame);
            }
        }
    }

    async fn close(mut self) {
        drop(self.stdin);
        let status = timeout(Duration::from_secs(5), self.child.wait())
            .await
            .expect("timed out waiting for agypool acp exit")
            .expect("wait for agypool acp");
        assert!(status.success(), "agypool acp exited with {status}");
    }
}

fn create_short_temp_dir() -> PathBuf {
    // Keep path short so Unix domain socket paths remain well below macOS's 104-byte sun_path limit.
    let pid = std::process::id();
    let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis()
        % 100_000;
    let dir = std::env::temp_dir().join(format!("agyp-{pid}-{seq}-{stamp}"));
    fs::create_dir_all(&dir).expect("create short temp dir");
    dir
}

fn write_mock_antigravity(path: &Path) {
    fs::write(path, MOCK_ANTIGRAVITY_SCRIPT).expect("write mock antigravity script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .expect("chmod +x mock antigravity script");
}

fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

async fn http_get_json(port: u16, path: &str) -> Result<Value, String> {
    let mut stream = timeout(
        Duration::from_secs(3),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| "HTTP connect timed out".to_string())?
    .map_err(|e| format!("HTTP connect failed: {e}"))?;

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("HTTP write failed: {e}"))?;

    let mut buf = Vec::new();
    timeout(Duration::from_secs(3), stream.read_to_end(&mut buf))
        .await
        .map_err(|_| "HTTP read timed out".to_string())?
        .map_err(|e| format!("HTTP read failed: {e}"))?;

    let raw = String::from_utf8(buf).map_err(|e| format!("invalid UTF-8 HTTP response: {e}"))?;
    let (headers, body) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("malformed HTTP response: {raw:?}"))?;
    if !headers.starts_with("HTTP/1.1 200") && !headers.starts_with("HTTP/1.0 200") {
        return Err(format!("non-200 HTTP response: {headers}"));
    }

    let trimmed = body.trim();
    serde_json::from_str(trimmed).map_err(|e| format!("invalid JSON body ({e}): {trimmed:?}"))
}

async fn assert_version(harness: &TestHarness) {
    let version_out = harness
        .agypool_command()
        .arg("--version")
        .output()
        .await
        .expect("run agypool --version");
    assert!(
        version_out.status.success(),
        "agypool --version failed: {}",
        String::from_utf8_lossy(&version_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&version_out.stdout).trim(),
        "1.5.28"
    );
}

async fn assert_round_robin_sessions(harness: &TestHarness) -> (String, String) {
    let mut client = AcpClient::spawn(harness);

    let init = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": 1 }
        }))
        .await;
    assert_eq!(init["result"]["agentInfo"]["name"], "mock-agy");
    assert_eq!(init["result"]["agentInfo"]["version"], "1.5.28");
    assert_eq!(init["result"]["account"], "acc1");

    let new1 = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": { "model": "gemini-2.5-pro" }
        }))
        .await;
    let sess1 = new1["result"]["sessionId"]
        .as_str()
        .expect("sessionId from first session/new")
        .to_string();
    assert_eq!(new1["result"]["account"], "acc1");
    assert!(
        sess1.starts_with("sess-acc1-"),
        "expected acc1 session, got {sess1}"
    );

    let new2 = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/new",
            "params": { "model": "gemini-2.5-pro" }
        }))
        .await;
    assert!(
        new2.get("error").is_none(),
        "session/new on acc2 failed (replay_init race?): {new2}"
    );
    let sess2 = new2["result"]["sessionId"]
        .as_str()
        .expect("sessionId from second session/new")
        .to_string();
    assert_eq!(new2["result"]["account"], "acc2");
    assert!(
        sess2.starts_with("sess-acc2-"),
        "expected acc2 session, got {sess2}"
    );

    // T3 Code picks the model only after `session/new`, via `session/set_config_option`.
    let set_model = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 30,
            "method": "session/set_config_option",
            "params": { "sessionId": sess2, "configId": "model", "value": "claude-opus-5-5" }
        }))
        .await;
    assert_eq!(set_model["result"]["account"], "acc2");
    harness.wait_for_session_family(&sess2, "third_party").await;
    let recorded = agypool_store::SqliteStore::open(&harness.root.join("state.sqlite"))
        .expect("open state db")
        .list_sessions(10)
        .expect("list sessions")
        .into_iter()
        .find(|r| r.session_id == sess2)
        .expect("session row");
    assert_eq!(recorded.model.as_deref(), Some("claude-opus-5-5"));

    let prompt1 = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": { "sessionId": sess1, "prompt": "ping-1" }
        }))
        .await;
    assert_eq!(prompt1["result"]["account"], "acc1");
    assert_eq!(prompt1["result"]["reply"], "handled-by-acc1");

    let prompt2 = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "session/prompt",
            "params": { "sessionId": sess2, "prompt": "ping-2" }
        }))
        .await;
    assert_eq!(prompt2["result"]["account"], "acc2");
    assert_eq!(prompt2["result"]["reply"], "handled-by-acc2");

    harness.wait_for_session_binding(&sess1, "acc1").await;
    harness.wait_for_session_binding(&sess2, "acc2").await;
    client.close().await;

    (sess1, sess2)
}

async fn assert_cross_process_resume_and_large_stream(
    harness: &TestHarness,
    acc2_session_id: &str,
) {
    let mut client = AcpClient::spawn(harness);

    let init = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": 1 }
        }))
        .await;
    assert_eq!(
        init["result"]["account"], "acc1",
        "round-robin cursor should land initialize on acc1 before session/resume reroutes to acc2"
    );

    // acc2 sleeps 0.15s before answering `initialize` and rejects `session/resume` with JSON-RPC
    // error `-32002` if `initialize` has not completed yet — proving the oneshot handshake works.
    let resumed = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/resume",
            "params": { "sessionId": acc2_session_id }
        }))
        .await;
    assert!(
        resumed.get("error").is_none(),
        "session/resume on acc2 failed (replay_init race?): {resumed}"
    );
    assert_eq!(resumed["result"]["sessionId"], acc2_session_id);
    assert_eq!(resumed["result"]["resumed"], true);
    assert_eq!(resumed["result"]["account"], "acc2");

    let resumed_prompt = client
        .rpc(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": { "sessionId": acc2_session_id, "prompt": "after-resume" }
        }))
        .await;
    assert_eq!(resumed_prompt["result"]["account"], "acc2");
    assert_eq!(resumed_prompt["result"]["reply"], "handled-by-acc2");

    // Large payload (>512 KB) `session/prompt` + `session/update` streaming round-trip
    // exercising the zero-copy fast path on both stdin and child stdout.
    let large_attachment = "B".repeat(540 * 1024);
    let (updates, large_resp) = client
        .rpc_with_updates(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "prompt": "large-stream",
                "sessionId": acc2_session_id,
                "zAttachment": large_attachment,
            }
        }))
        .await;
    assert_eq!(
        updates.len(),
        1,
        "expected 1 large session/update notification"
    );
    assert_eq!(updates[0]["method"], "session/update");
    assert_eq!(updates[0]["params"]["sessionId"], acc2_session_id);
    let streamed_delta = updates[0]["params"]["delta"]
        .as_str()
        .expect("delta string in session/update");
    assert!(
        streamed_delta.len() > 512 * 1024,
        "expected >512 KB streamed session/update delta, got {} bytes",
        streamed_delta.len()
    );
    assert_eq!(large_resp["result"]["account"], "acc2");
    let received_bytes = large_resp["result"]["receivedBytes"]
        .as_u64()
        .expect("receivedBytes in large session/prompt response");
    assert!(
        received_bytes > 512 * 1024,
        "expected >512 KB request delivered to worker, got {received_bytes} bytes"
    );

    client.close().await;
}

/// T3 Code runs `<binary> usage --json` with `HOME` (and no `AGYPOOL_CONFIG`) pointing at its own
/// private `usage-home`. `agypool` must still find its real config and daemon instead of starting a
/// second daemon there or falling back to `antigravity` with the client's `HOME`.
async fn assert_usage_ignores_client_home_override(harness: &TestHarness) {
    let real_config = harness.home.join(".config/agypool/config.toml");
    fs::create_dir_all(real_config.parent().unwrap()).expect("create config dir");
    fs::copy(&harness.config_path, &real_config).expect("copy config to AGYPOOL_HOME");

    let decoy = harness.root.join("client-usage-home");
    fs::create_dir_all(&decoy).expect("create decoy HOME");
    let out = Command::new(AGYPOOL_BIN)
        .args(["usage", "--json"])
        .env_remove("AGYPOOL_CONFIG")
        .env("AGYPOOL_HOME", &harness.home)
        .env("HOME", &decoy)
        .env("XDG_CONFIG_HOME", decoy.join(".config"))
        .env("XDG_DATA_HOME", decoy.join(".local/share"))
        .kill_on_drop(true)
        .output()
        .await
        .expect("run agypool usage --json with overridden HOME");
    assert!(
        out.status.success(),
        "agypool usage --json with client HOME failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    parse_antigravity_usage_json(&String::from_utf8_lossy(&out.stdout))
        .expect("usage --json under client HOME must come from the real daemon");
    assert!(
        !decoy.join(".local/share/agypool").exists(),
        "agypool must not create state inside the client's HOME"
    );
}

async fn assert_aggregated_usage(harness: &TestHarness) {
    let usage_out = harness
        .agypool_command()
        .args(["usage", "--json"])
        .output()
        .await
        .expect("run agypool usage --json");
    assert!(
        usage_out.status.success(),
        "agypool usage --json failed: {}",
        String::from_utf8_lossy(&usage_out.stderr)
    );
    let usage_stdout = String::from_utf8_lossy(&usage_out.stdout);
    let buckets =
        parse_antigravity_usage_json(&usage_stdout).expect("parse aggregated usage --json output");

    let find_bucket = |id: &str| {
        buckets
            .iter()
            .find(|b| b.id == id)
            .unwrap_or_else(|| panic!("missing aggregated bucket `{id}` in {buckets:?}"))
    };
    assert!((find_bucket("gemini-weekly").remaining_fraction - 0.90).abs() < 1e-6);
    assert!((find_bucket("gemini-5h").remaining_fraction - 0.95).abs() < 1e-6);
    assert!((find_bucket("3p-5h").remaining_fraction - 0.85).abs() < 1e-6);
}

async fn assert_http_quota(harness: &TestHarness) {
    let http_json = http_get_json(harness.http_port, "/t3/usage-limits")
        .await
        .expect("GET /t3/usage-limits");
    let quota: T3HttpQuotaResponse =
        serde_json::from_value(http_json).expect("deserialize T3HttpQuotaResponse");

    assert_eq!(quota.version, 1);
    assert_eq!(quota.accounts.len(), 2);

    let acc1 = quota
        .accounts
        .iter()
        .find(|a| a.id == "acc1")
        .expect("acc1 in HTTP quota");
    let acc2 = quota
        .accounts
        .iter()
        .find(|a| a.id == "acc2")
        .expect("acc2 in HTTP quota");

    assert_eq!(acc1.provider_instance_id, "antigravity");
    assert_eq!(acc2.provider_instance_id, "antigravity");

    let acc1_5h = acc1
        .windows
        .iter()
        .find(|w| w.id == "gemini-5h")
        .expect("acc1 gemini-5h window");
    let acc2_5h = acc2
        .windows
        .iter()
        .find(|w| w.id == "gemini-5h")
        .expect("acc2 gemini-5h window");
    assert!((acc1_5h.used_percent - 40.0).abs() < 0.1);
    assert!((acc2_5h.used_percent - 5.0).abs() < 0.1);
}

async fn assert_status_and_reload(harness: &TestHarness) {
    // 1. `agypool status` prints routing strategy and human-friendly quota freshness.
    let status_out = harness
        .agypool_command()
        .arg("status")
        .output()
        .await
        .expect("run agypool status");
    assert!(
        status_out.status.success(),
        "agypool status failed: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(
        status_stdout.contains("round-robin"),
        "expected routing strategy in status output: {status_stdout}"
    );
    assert!(
        status_stdout.contains("updated ") && status_stdout.contains("ago"),
        "expected human-friendly quota freshness in status output: {status_stdout}"
    );

    // 2. `agypool reload` live-reloads config in the running daemon.
    let reload_out = harness
        .agypool_command()
        .arg("reload")
        .output()
        .await
        .expect("run agypool reload");
    assert!(
        reload_out.status.success(),
        "agypool reload failed: {}",
        String::from_utf8_lossy(&reload_out.stderr)
    );
}

async fn assert_clear_cooldown_and_tos_pause(harness: &TestHarness) {
    // 3. `agypool account clear-cooldown acc1` restores an account from cooldown to active.
    let report_quota = send_ipc_request(
        &harness.socket_path,
        &IpcRequest::ReportError {
            account_id: "acc1".to_string(),
            kind: ReportedErrorKind::QuotaExhausted,
            message: "429 RESOURCE_EXHAUSTED".to_string(),
        },
    )
    .await
    .expect("report quota error on acc1");
    assert!(matches!(report_quota, IpcResponse::Ok));

    let clear_cd_out = harness
        .agypool_command()
        .args(["account", "clear-cooldown", "acc1"])
        .output()
        .await
        .expect("run agypool account clear-cooldown acc1");
    assert!(
        clear_cd_out.status.success(),
        "agypool account clear-cooldown failed: {}",
        String::from_utf8_lossy(&clear_cd_out.stderr)
    );
    if let Ok(IpcResponse::Status { accounts, .. }) =
        send_ipc_request(&harness.socket_path, &IpcRequest::Status).await
    {
        let acc1 = accounts
            .iter()
            .find(|a| a.account.id == "acc1")
            .expect("acc1 in status");
        assert_eq!(acc1.account.status, AccountStatus::Active);
        assert!(acc1.account.cooldown_until_ms.is_none());
    } else {
        panic!("expected IpcResponse::Status after clear-cooldown");
    }

    // 4. `agypool clear-tos-pause` clears the pool-wide TOS pause circuit breaker.
    let report_tos = send_ipc_request(
        &harness.socket_path,
        &IpcRequest::ReportError {
            account_id: "acc2".to_string(),
            kind: ReportedErrorKind::TosViolation,
            message: "403 PERMISSION_DENIED: TOS_VIOLATION".to_string(),
        },
    )
    .await
    .expect("report TOS error on acc2");
    assert!(matches!(report_tos, IpcResponse::Ok));

    if let Ok(IpcResponse::Status {
        tos_pause_until_ms, ..
    }) = send_ipc_request(&harness.socket_path, &IpcRequest::Status).await
    {
        assert!(
            tos_pause_until_ms.is_some(),
            "expected tos_pause_until_ms to be set after TOS violation"
        );
    } else {
        panic!("expected IpcResponse::Status after TOS violation");
    }

    let clear_tos_out = harness
        .agypool_command()
        .arg("clear-tos-pause")
        .output()
        .await
        .expect("run agypool clear-tos-pause");
    assert!(
        clear_tos_out.status.success(),
        "agypool clear-tos-pause failed: {}",
        String::from_utf8_lossy(&clear_tos_out.stderr)
    );

    if let Ok(IpcResponse::Status {
        tos_pause_until_ms, ..
    }) = send_ipc_request(&harness.socket_path, &IpcRequest::Status).await
    {
        assert!(
            tos_pause_until_ms.is_none(),
            "expected tos_pause_until_ms to be cleared"
        );
    } else {
        panic!("expected IpcResponse::Status after clear-tos-pause");
    }
}

async fn assert_service_install_and_doctor(harness: &TestHarness) {
    // 5. `agypool service install --dry-run` renders a clean user systemd unit without writing.
    let svc_out = harness
        .agypool_command()
        .args(["service", "install", "--dry-run"])
        .output()
        .await
        .expect("run agypool service install --dry-run");
    assert!(
        svc_out.status.success(),
        "agypool service install --dry-run failed: {}",
        String::from_utf8_lossy(&svc_out.stderr)
    );
    let svc_stdout = String::from_utf8_lossy(&svc_out.stdout);
    assert!(svc_stdout.contains("[Unit]"));
    assert!(svc_stdout.contains("[Service]"));
    assert!(svc_stdout.contains("ExecStart="));
    assert!(svc_stdout.contains("daemon"));
    assert!(svc_stdout.contains("Restart=on-failure"));
    assert!(svc_stdout.contains("WantedBy=default.target"));
    assert!(
        !harness
            .home
            .join(".config/systemd/user/agypoold.service")
            .exists(),
        "--dry-run must not write unit file to disk"
    );

    // 6. `agypool doctor --fix` repairs dirs/symlinks and prints T3 Code configuration summary.
    let doctor_out = harness
        .agypool_command()
        .args(["doctor", "--fix"])
        .output()
        .await
        .expect("run agypool doctor --fix");
    assert!(
        doctor_out.status.success(),
        "agypool doctor --fix failed: {}",
        String::from_utf8_lossy(&doctor_out.stderr)
    );
    let doctor_stdout = String::from_utf8_lossy(&doctor_out.stdout);
    assert!(doctor_stdout.contains("Binary path"));
    assert!(doctor_stdout.contains("[t3-shim] OK"));
    assert!(
        harness
            .home
            .join(".local/share/agypool/bin/antigravity")
            .is_symlink()
    );
    assert!(doctor_stdout.contains("ANTIGRAVITY_DATA_DIR"));
    assert!(doctor_stdout.contains("HTTP Quota Source URL"));
}

#[tokio::test]
async fn end_to_end_acp_multiplexing_resume_usage_and_http_quota() {
    let harness = TestHarness::start().await;

    // 1. `agypool --version` delegates to daemon cached version / configured official binary.
    assert_version(&harness).await;

    // 2. `agypool acp` routes 2 separate `session/new` calls across acc1 and acc2 via round-robin.
    let (_sess1, sess2) = assert_round_robin_sessions(&harness).await;

    // 3. A brand-new `agypool acp` process whose `initialize` lands on `acc1` transparently
    //    routes `session/resume` + `session/prompt` (including >512 KB streaming) to `acc2`,
    //    awaiting acc2's delayed `initialize` confirmation before forwarding `session/resume`.
    assert_cross_process_resume_and_large_stream(&harness, &sess2).await;

    // 4. `agypool usage --json` returns aggregated best remaining quota across acc1 and acc2.
    assert_aggregated_usage(&harness).await;
    assert_usage_ignores_client_home_override(&harness).await;

    // 5. HTTP `GET /t3/usage-limits` returns T3 Code native schema (`version: 1`) with both accounts.
    assert_http_quota(&harness).await;

    // 6. Management CLI commands: status, reload, clear-cooldown, clear-tos-pause, service install --dry-run, doctor --fix.
    assert_status_and_reload(&harness).await;
    assert_clear_cooldown_and_tos_pause(&harness).await;
    assert_service_install_and_doctor(&harness).await;
}
