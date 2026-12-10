use std::path::Path;
use std::time::Duration;

use agypool_core::quota::{QuotaBucket, parse_antigravity_usage_json};
use tokio::process::Command;

use crate::accounts::{AccountPaths, STRIPPED_ENV_KEYS, build_usage_env};

const USAGE_POLL_TIMEOUT: Duration = Duration::from_secs(15);

/// Executes `antigravity usage --json` in the account's isolated `usage-home` and parses its buckets.
pub async fn poll_account_usage(
    binary: &Path,
    paths: &AccountPaths,
) -> Result<Vec<QuotaBucket>, String> {
    let mut cmd = Command::new(binary);
    cmd.arg("usage").arg("--json").kill_on_drop(true);
    for key in STRIPPED_ENV_KEYS {
        cmd.env_remove(key);
    }
    for (k, v) in build_usage_env(paths) {
        cmd.env(k, v);
    }

    let output = tokio::time::timeout(USAGE_POLL_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "antigravity usage --json timed out".to_string())?
        .map_err(|e| format!("failed to spawn antigravity usage: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "antigravity usage exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }

    parse_antigravity_usage_json(&stdout)
}
