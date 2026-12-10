use std::fs;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use agypool_core::account::AccountStatus;
use agypool_core::config::{AppConfig, RoutingStrategy};
use agypool_core::ipc::{IpcRequest, IpcResponse, ReportedErrorKind};
use agypool_core::quota::{ModelFamily, QuotaBucket};
use agypool_daemon::DaemonState;
use agypool_daemon::accounts::AccountPaths;

fn temp_test_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("agypool-test-{tag}-{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn seed_account(config: &AppConfig, state: &Arc<DaemonState>, id: &str, buckets: &[QuotaBucket]) {
    let paths = AccountPaths::new(&config.accounts_dir_path(), id);
    paths.prepare_dirs(false).expect("prepare dirs");
    fs::write(paths.token_file(), b"dummy-token").expect("write dummy token");
    paths.sync_usage_token_link().expect("sync usage link");

    let mut store = state.store.lock().expect("lock store");
    store
        .ensure_account(id, id, true, 10, 1)
        .expect("ensure account");
    store
        .replace_account_quotas(id, buckets)
        .expect("replace quotas");
}

#[tokio::test]
async fn round_robin_session_affinity_and_t3_http_quota() {
    let root = temp_test_dir("rr");
    let mut config = AppConfig::default();
    config.runtime.accounts_dir = root.join("accounts").to_string_lossy().into_owned();
    config.runtime.state_db = root.join("state.sqlite").to_string_lossy().into_owned();
    config.runtime.ipc_socket = root.join("agypoold.sock").to_string_lossy().into_owned();
    config.runtime.link_user_gemini_config = false;
    config.routing.strategy = RoutingStrategy::RoundRobin;

    let state = DaemonState::open(config.clone()).expect("open daemon state");
    seed_account(
        &config,
        &state,
        "acc1",
        &[QuotaBucket {
            id: "gemini-5h".to_string(),
            group_name: "Gemini Models".to_string(),
            window_kind: "5h".to_string(),
            remaining_fraction: 0.80,
            resets_at_ms: Some(1_900_000_000_000),
        }],
    );
    seed_account(
        &config,
        &state,
        "acc2",
        &[QuotaBucket {
            id: "gemini-5h".to_string(),
            group_name: "Gemini Models".to_string(),
            window_kind: "5h".to_string(),
            remaining_fraction: 0.95,
            resets_at_ms: Some(1_900_000_000_000),
        }],
    );

    // 1. Round-robin selects acc1 then acc2.
    let sel1 = match state.handle_ipc(IpcRequest::SelectAccount {
        model_family: ModelFamily::Gemini,
    }) {
        IpcResponse::Selected { account_id, .. } => account_id,
        other => panic!("expected Selected, got {other:?}"),
    };
    let sel2 = match state.handle_ipc(IpcRequest::SelectAccount {
        model_family: ModelFamily::Gemini,
    }) {
        IpcResponse::Selected { account_id, .. } => account_id,
        other => panic!("expected Selected, got {other:?}"),
    };
    assert_eq!(sel1, "acc1");
    assert_eq!(sel2, "acc2");

    // 2. Bind session affinity and resolve back to exact owning account.
    assert!(matches!(
        state.handle_ipc(IpcRequest::BindSession {
            session_id: "sess-xyz".to_string(),
            account_id: "acc2".to_string(),
            model_family: ModelFamily::Gemini,
        }),
        IpcResponse::Ok
    ));
    match state.handle_ipc(IpcRequest::ResolveSession {
        session_id: "sess-xyz".to_string(),
    }) {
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
    match state.handle_ipc(IpcRequest::AggregatedUsage) {
        IpcResponse::AggregatedUsage { payload } => {
            let parsed = agypool_core::quota::parse_antigravity_usage_json(&payload.to_string())
                .expect("valid aggregated usage JSON");
            assert!((parsed[0].remaining_fraction - 0.95).abs() < 1e-6);
        }
        other => panic!("expected AggregatedUsage, got {other:?}"),
    }

    // 5. Reporting TOS violation disables acc1 and arms pool-wide pause.
    assert!(matches!(
        state.handle_ipc(IpcRequest::ReportError {
            account_id: "acc1".to_string(),
            kind: ReportedErrorKind::TosViolation,
            message: "403 TOS_VIOLATION".to_string(),
        }),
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
        state.handle_ipc(IpcRequest::SelectAccount {
            model_family: ModelFamily::Gemini,
        }),
        IpcResponse::Error { .. }
    ));

    let _ = fs::remove_dir_all(&root);
}
