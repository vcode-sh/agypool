/// Account selection strategy for new ACP sessions (`session/new`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoutingStrategy {
    #[default]
    RoundRobin,
    SoonestResetFirst,
    MostRemaining,
    FillFirst,
}

/// Top-level runtime configuration defaults for `agypool`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolConfig {
    pub strategy: RoutingStrategy,
    pub model_family_aware: bool,
    pub tos_pause_window_secs: u64,
    pub usage_refresh_interval_secs: u64,
    pub transient_cooldown_secs: u64,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            strategy: RoutingStrategy::RoundRobin,
            model_family_aware: true,
            tos_pause_window_secs: 6 * 3600,
            usage_refresh_interval_secs: 60,
            transient_cooldown_secs: 30,
        }
    }
}
