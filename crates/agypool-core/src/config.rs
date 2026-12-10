use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
}

/// Account selection strategy for new ACP sessions (`session/new`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoutingStrategy {
    #[default]
    RoundRobin,
    WeightedRoundRobin,
    SoonestResetFirst,
    MostRemaining,
    FillFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub binary_path: String,
    pub accounts_dir: String,
    pub state_db: String,
    pub ipc_socket: String,
    pub link_user_gemini_config: bool,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            binary_path: String::new(),
            accounts_dir: "~/.local/share/agypool/accounts".to_string(),
            state_db: "~/.local/share/agypool/state.sqlite".to_string(),
            ipc_socket: "~/.local/share/agypool/agypoold.sock".to_string(),
            link_user_gemini_config: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    pub strategy: RoutingStrategy,
    pub model_family_aware: bool,
    pub tos_pause_window_secs: u64,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            strategy: RoutingStrategy::RoundRobin,
            model_family_aware: true,
            tos_pause_window_secs: 6 * 3600,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PollingConfig {
    pub usage_refresh_interval_secs: u64,
    pub transient_cooldown_secs: u64,
}

impl Default for PollingConfig {
    fn default() -> Self {
        Self {
            usage_refresh_interval_secs: 60,
            transient_cooldown_secs: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpQuotaConfig {
    pub enabled: bool,
    pub bind: String,
    pub path: String,
    pub bearer_token: String,
    pub provider_instance_id: String,
}

impl Default for HttpQuotaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: "127.0.0.1:8318".to_string(),
            path: "/t3/usage-limits".to_string(),
            bearer_token: String::new(),
            provider_instance_id: "antigravity".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfigEntry {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default = "default_weight")]
    pub weight: u32,
}

const fn default_true() -> bool {
    true
}

const fn default_priority() -> i32 {
    10
}

const fn default_weight() -> u32 {
    1
}

/// Complete `agypool` configuration loaded from `~/.config/agypool/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub runtime: RuntimeConfig,
    pub routing: RoutingConfig,
    pub polling: PollingConfig,
    pub http_quota: HttpQuotaConfig,
    #[serde(default)]
    pub accounts: Vec<AccountConfigEntry>,
}

impl AppConfig {
    #[must_use]
    pub fn default_config_path() -> PathBuf {
        if let Ok(explicit) = std::env::var("AGYPOOL_CONFIG")
            && !explicit.trim().is_empty()
        {
            return expand_tilde(&explicit);
        }
        dirs::config_dir()
            .unwrap_or_else(|| expand_tilde("~/.config"))
            .join("agypool")
            .join("config.toml")
    }

    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        toml::from_str(&content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }

    pub fn load_default() -> Result<Self, ConfigError> {
        Self::load_from_path(&Self::default_config_path())
    }

    #[must_use]
    pub fn accounts_dir_path(&self) -> PathBuf {
        expand_tilde(&self.runtime.accounts_dir)
    }

    #[must_use]
    pub fn state_db_path(&self) -> PathBuf {
        expand_tilde(&self.runtime.state_db)
    }

    #[must_use]
    pub fn ipc_socket_path(&self) -> PathBuf {
        expand_tilde(&self.runtime.ipc_socket)
    }
}

/// Expands a leading `~` or `~/` to the current user's home directory.
#[must_use]
pub fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

#[cfg(test)]
mod tests {
    use super::{AppConfig, RoutingStrategy};

    #[test]
    fn parses_example_config_toml() {
        let example = include_str!("../../../config.example.toml");
        let parsed: AppConfig = toml::from_str(example).expect("example config must parse");
        assert_eq!(parsed.routing.strategy, RoutingStrategy::RoundRobin);
        assert!(parsed.routing.model_family_aware);
        assert_eq!(parsed.http_quota.bind, "127.0.0.1:8318");
        assert_eq!(parsed.http_quota.path, "/t3/usage-limits");
        assert_eq!(parsed.http_quota.provider_instance_id, "antigravity");
    }
}
