//! Resident daemon runtime for `agypool`.
//!
//! Responsibilities (Phase 1):
//! - Unix domain socket IPC server for `agypool` CLI shims
//! - Background `antigravity usage --json` poller per isolated account home
//! - Loopback HTTP Quota Source (`/t3/usage-limits`) for T3 Code

use agypool_core::config::PoolConfig;

/// Runtime handle placeholder for the `agypool` daemon.
#[derive(Debug, Clone)]
pub struct DaemonRuntime {
    config: PoolConfig,
}

impl DaemonRuntime {
    #[must_use]
    pub fn new(config: PoolConfig) -> Self {
        Self { config }
    }

    #[must_use]
    pub fn config(&self) -> &PoolConfig {
        &self.config
    }
}
