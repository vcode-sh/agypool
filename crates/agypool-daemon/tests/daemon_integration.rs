use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agypool_core::account::AccountStatus;
use agypool_core::config::{AppConfig, RoutingStrategy};
use agypool_core::ipc::{IpcRequest, IpcResponse, ReportedErrorKind};
use agypool_core::quota::{ModelFamily, QuotaBucket};
use agypool_daemon::DaemonState;
use agypool_daemon::accounts::AccountPaths;

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

fn temp_test_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let seq = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("agypool-test-{tag}-{nanos}-{seq}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn base_test_config(root: &std::path::Path, strategy: RoutingStrategy) -> AppConfig {
    let mut config = AppConfig::default();
    config.runtime.accounts_dir = root.join("accounts").to_string_lossy().into_owned();
    config.runtime.state_db = root.join("state.sqlite").to_string_lossy().into_owned();
    config.runtime.ipc_socket = root.join("agypoold.sock").to_string_lossy().into_owned();
    config.runtime.link_user_gemini_config = false;
    config.routing.strategy = strategy;
    config
}

fn seed_account_weighted(
    config: &AppConfig,
    state: &Arc<DaemonState>,
    id: &str,
    priority: i32,
    weight: u32,
    buckets: &[QuotaBucket],
) {
    let paths = AccountPaths::new(&config.accounts_dir_path(), id);
    paths.prepare_dirs(false).expect("prepare dirs");
    fs::write(paths.token_file(), b"dummy-token").expect("write dummy token");
    paths.sync_usage_token_link().expect("sync usage link");

    let mut store = state.store.lock().expect("lock store");
    store
        .ensure_account(id, id, true, priority, weight)
        .expect("ensure account");
    if !buckets.is_empty() {
        store
            .replace_account_quotas(id, buckets)
            .expect("replace quotas");
    }
}

fn seed_account(config: &AppConfig, state: &Arc<DaemonState>, id: &str, buckets: &[QuotaBucket]) {
    seed_account_weighted(config, state, id, 10, 1, buckets);
}

async fn select_id(state: &Arc<DaemonState>, model_family: ModelFamily) -> String {
    match state
        .handle_ipc(IpcRequest::SelectAccount { model_family })
        .await
    {
        IpcResponse::Selected { account_id, .. } => account_id,
        other => panic!("expected Selected, got {other:?}"),
    }
}

fn gemini_bucket(remaining_fraction: f64) -> QuotaBucket {
    QuotaBucket {
        id: "gemini-5h".to_string(),
        group_name: "Gemini Models".to_string(),
        window_kind: "5h".to_string(),
        remaining_fraction,
        resets_at_ms: Some(1_900_000_000_000),
    }
}

#[tokio::test]
async fn round_robin_session_affinity_and_t3_http_quota() {
    let root = temp_test_dir("rr");
    let config = base_test_config(&root, RoutingStrategy::RoundRobin);

    let state = DaemonState::open(config.clone()).expect("open daemon state");
    seed_account(&config, &state, "acc1", &[gemini_bucket(0.80)]);
    seed_account(&config, &state, "acc2", &[gemini_bucket(0.95)]);

    // 1. Round-robin selects acc1 then acc2.
    assert_eq!(select_id(&state, ModelFamily::Gemini).await, "acc1");
    assert_eq!(select_id(&state, ModelFamily::Gemini).await, "acc2");

    // 2. Bind session affinity and resolve back to exact owning account.
    assert!(matches!(
        state
            .handle_ipc(IpcRequest::BindSession {
                session_id: "sess-xyz".to_string(),
                account_id: "acc2".to_string(),
                model_family: ModelFamily::Gemini,
                model: Some("gemini-4-carbon".to_string()),
                thought_level: Some("low".to_string()),
            })
            .await,
        IpcResponse::Ok
    ));
    match state
        .handle_ipc(IpcRequest::ResolveSession {
            session_id: "sess-xyz".to_string(),
        })
        .await
    {
        IpcResponse::SessionResolved {
            account_id: Some(acc),
            ..
        } => assert_eq!(acc, "acc2"),
        other => panic!("expected SessionResolved(acc2), got {other:?}"),
    }

    // 3. T3 Code HTTP Quota Source returns both accounts with version 1.
    let http_quota = state.build_t3_http_quota();
    assert_eq!(http_quota.version, 1);
    assert_eq!(http_quota.accounts.len(), 2);
    assert_eq!(http_quota.accounts[0].provider_instance_id, "antigravity");

    // 4. Aggregated usage returns best remaining fraction (0.95 from acc2).
    match state.handle_ipc(IpcRequest::AggregatedUsage).await {
        IpcResponse::AggregatedUsage { payload } => {
            let parsed = agypool_core::quota::parse_antigravity_usage_json(&payload.to_string())
                .expect("valid aggregated usage JSON");
            assert!((parsed[0].remaining_fraction - 0.95).abs() < 1e-6);
        }
        other => panic!("expected AggregatedUsage, got {other:?}"),
    }

    // 5. Status reports strategy and quota_checked_at_ms timestamps.
    match state.handle_ipc(IpcRequest::Status).await {
        IpcResponse::Status {
            strategy, accounts, ..
        } => {
            assert_eq!(strategy, "round-robin");
            assert_eq!(accounts.len(), 2);
            for snap in accounts {
                assert!(snap.quota_checked_at_ms.is_some());
            }
        }
        other => panic!("expected Status, got {other:?}"),
    }

    // 6. Reporting TOS violation disables acc1 and arms pool-wide pause.
    assert!(matches!(
        state
            .handle_ipc(IpcRequest::ReportError {
                account_id: "acc1".to_string(),
                kind: ReportedErrorKind::TosViolation,
                message: "403 TOS_VIOLATION".to_string(),
            })
            .await,
        IpcResponse::Ok
    ));
    let acc1 = state
        .store
        .lock()
        .expect("lock")
        .get_account("acc1")
        .expect("get")
        .expect("some");
    assert_eq!(acc1.status, AccountStatus::TosDisabled);
    assert!(!acc1.enabled);
    assert!(matches!(
        state
            .handle_ipc(IpcRequest::SelectAccount {
                model_family: ModelFamily::Gemini,
            })
            .await,
        IpcResponse::Error { .. }
    ));

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn clear_cooldown_and_clear_tos_pause_restore_eligibility() {
    let root = temp_test_dir("clear");
    let config = base_test_config(&root, RoutingStrategy::RoundRobin);
    let state = DaemonState::open(config.clone()).expect("open daemon state");

    seed_account(&config, &state, "acc1", &[]);
    seed_account(&config, &state, "acc2", &[]);

    // Put acc1 into a transient cooldown via QuotaExhausted.
    assert!(matches!(
        state
            .handle_ipc(IpcRequest::ReportError {
                account_id: "acc1".to_string(),
                kind: ReportedErrorKind::QuotaExhausted,
                message: "429 rate limited".to_string(),
            })
            .await,
        IpcResponse::Ok
    ));
    let acc1_before = state
        .store
        .lock()
        .expect("lock")
        .get_account("acc1")
        .expect("get")
        .expect("some");
    assert!(acc1_before.cooldown_until_ms.is_some());

    // ClearCooldown restores acc1 and returns Error for an unknown account.
    assert!(matches!(
        state
            .handle_ipc(IpcRequest::ClearCooldown {
                account_id: "acc1".to_string(),
            })
            .await,
        IpcResponse::Ok
    ));
    let acc1_after = state
        .store
        .lock()
        .expect("lock")
        .get_account("acc1")
        .expect("get")
        .expect("some");
    assert_eq!(acc1_after.status, AccountStatus::Active);
    assert!(acc1_after.cooldown_until_ms.is_none());
    assert!(acc1_after.last_error.is_none());

    assert!(matches!(
        state
            .handle_ipc(IpcRequest::ClearCooldown {
                account_id: "does-not-exist".to_string(),
            })
            .await,
        IpcResponse::Error { .. }
    ));

    // Trigger TOS violation on acc1 -> pool pause blocks even healthy acc2.
    assert!(matches!(
        state
            .handle_ipc(IpcRequest::ReportError {
                account_id: "acc1".to_string(),
                kind: ReportedErrorKind::TosViolation,
                message: "403 TOS_VIOLATION".to_string(),
            })
            .await,
        IpcResponse::Ok
    ));
    assert!(matches!(
        state
            .handle_ipc(IpcRequest::SelectAccount {
                model_family: ModelFamily::Gemini,
            })
            .await,
        IpcResponse::Error { .. }
    ));

    // ClearTosPause removes the pool-wide pause so healthy acc2 becomes selectable again.
    assert!(matches!(
        state.handle_ipc(IpcRequest::ClearTosPause).await,
        IpcResponse::Ok
    ));
    match state.handle_ipc(IpcRequest::Status).await {
        IpcResponse::Status {
            tos_pause_until_ms, ..
        } => assert!(tos_pause_until_ms.is_none()),
        other => panic!("expected Status, got {other:?}"),
    }
    match state
        .handle_ipc(IpcRequest::SelectAccount {
            model_family: ModelFamily::Gemini,
        })
        .await
    {
        IpcResponse::Selected { account_id, .. } => assert_eq!(account_id, "acc2"),
        other => panic!("expected Selected(acc2), got {other:?}"),
    }

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reload_config_updates_strategy_syncs_accounts_and_wakes_notify() {
    let root = temp_test_dir("reload");
    let config_path = root.join("config.toml");
    let accounts_dir = root.join("accounts");
    let state_db = root.join("state.sqlite");
    let ipc_socket = root.join("agypoold.sock");

    let initial_toml = format!(
        r#"[runtime]
accounts_dir = "{accounts_dir}"
state_db = "{state_db}"
ipc_socket = "{ipc_socket}"
link_user_gemini_config = false

[routing]
strategy = "round-robin"
"#,
        accounts_dir = accounts_dir.display(),
        state_db = state_db.display(),
        ipc_socket = ipc_socket.display(),
    );
    fs::write(&config_path, initial_toml).expect("write initial config");

    let initial_cfg = AppConfig::load_from_path(&config_path).expect("load initial config");
    let state = DaemonState::open_with_config_path(initial_cfg, config_path.clone())
        .expect("open daemon state");

    match state.handle_ipc(IpcRequest::Status).await {
        IpcResponse::Status {
            strategy, accounts, ..
        } => {
            assert_eq!(strategy, "round-robin");
            assert!(accounts.is_empty());
        }
        other => panic!("expected Status, got {other:?}"),
    }

    // Rewrite config on disk with a new strategy and a newly configured account.
    let updated_toml = format!(
        r#"[runtime]
accounts_dir = "{accounts_dir}"
state_db = "{state_db}"
ipc_socket = "{ipc_socket}"
link_user_gemini_config = false

[routing]
strategy = "weighted-round-robin"

[[accounts]]
id = "reloaded-acc"
label = "Reloaded Account"
priority = 5
weight = 3
"#,
        accounts_dir = accounts_dir.display(),
        state_db = state_db.display(),
        ipc_socket = ipc_socket.display(),
    );
    fs::write(&config_path, updated_toml).expect("write updated config");

    // Register a waiter before calling ReloadConfig to verify refresh_notify wakes.
    let notified = state.refresh_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    assert!(matches!(
        state.handle_ipc(IpcRequest::ReloadConfig).await,
        IpcResponse::Ok
    ));
    tokio::time::timeout(Duration::from_secs(1), notified)
        .await
        .expect("refresh_notify should wake on ReloadConfig");

    assert_eq!(
        state.config_snapshot().routing.strategy,
        RoutingStrategy::WeightedRoundRobin
    );

    match state.handle_ipc(IpcRequest::Status).await {
        IpcResponse::Status {
            strategy, accounts, ..
        } => {
            assert_eq!(strategy, "weighted-round-robin");
            assert_eq!(accounts.len(), 1);
            assert_eq!(accounts[0].account.id, "reloaded-acc");
            assert_eq!(accounts[0].account.weight, 3);
            assert!(accounts[0].quota_checked_at_ms.is_none());
        }
        other => panic!("expected Status, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn weighted_round_robin_selection_respects_weights() {
    let root = temp_test_dir("wrr");
    let config = base_test_config(&root, RoutingStrategy::WeightedRoundRobin);
    let state = DaemonState::open(config.clone()).expect("open daemon state");

    seed_account_weighted(&config, &state, "ultra", 10, 3, &[]);
    seed_account_weighted(&config, &state, "pro", 20, 1, &[]);

    let mut picks = Vec::new();
    for _ in 0..4 {
        picks.push(select_id(&state, ModelFamily::Gemini).await);
    }
    assert_eq!(picks, vec!["ultra", "ultra", "ultra", "pro"]);

    match state.handle_ipc(IpcRequest::Status).await {
        IpcResponse::Status { strategy, .. } => assert_eq!(strategy, "weighted-round-robin"),
        other => panic!("expected Status, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn get_binary_version_caches_and_invalidates_on_change() {
    use std::os::unix::fs::PermissionsExt;

    let root = temp_test_dir("binver");
    let script = root.join("fake-antigravity");
    let counter_file = root.join("invocations.log");

    let write_script = |ver: &str| {
        let body = format!(
            "#!/bin/sh\necho x >> \"{}\"\necho \"{}\"\n",
            counter_file.display(),
            ver
        );
        fs::write(&script, body).expect("write fake binary");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod fake binary");
    };

    write_script("1.5.28-test");

    let mut config = base_test_config(&root, RoutingStrategy::RoundRobin);
    config.runtime.binary_path = script.to_string_lossy().into_owned();
    let state = DaemonState::open(config).expect("open daemon state");

    // First call spawns the binary and populates the cache.
    match state.handle_ipc(IpcRequest::GetBinaryVersion).await {
        IpcResponse::BinaryVersion { version } => assert_eq!(version, "1.5.28-test"),
        other => panic!("expected BinaryVersion, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(&counter_file)
            .expect("read log")
            .lines()
            .count(),
        1
    );

    // Second call with unchanged binary serves from cache without spawning again.
    match state.handle_ipc(IpcRequest::GetBinaryVersion).await {
        IpcResponse::BinaryVersion { version } => assert_eq!(version, "1.5.28-test"),
        other => panic!("expected cached BinaryVersion, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(&counter_file)
            .expect("read log")
            .lines()
            .count(),
        1
    );

    // Modify binary on disk (different length) -> cache invalidates and re-executes.
    write_script("1.6.0-updated-version");
    match state.handle_ipc(IpcRequest::GetBinaryVersion).await {
        IpcResponse::BinaryVersion { version } => assert_eq!(version, "1.6.0-updated-version"),
        other => panic!("expected updated BinaryVersion, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(&counter_file)
            .expect("read log")
            .lines()
            .count(),
        2
    );

    let _ = fs::remove_dir_all(&root);
}
