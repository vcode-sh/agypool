use serde::{Deserialize, Serialize};

/// Operational lifecycle state of a pooled Antigravity account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    #[default]
    Active,
    NeedsReauth,
    TosDisabled,
}

impl AccountStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::NeedsReauth => "needs_reauth",
            Self::TosDisabled => "tos_disabled",
        }
    }

    #[must_use]
    pub fn from_db(value: &str) -> Self {
        match value {
            "needs_reauth" => Self::NeedsReauth,
            "tos_disabled" => Self::TosDisabled,
            _ => Self::Active,
        }
    }
}

/// Metadata describing one isolated Antigravity account home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub status: AccountStatus,
    pub priority: i32,
    pub weight: u32,
    /// Unix epoch milliseconds until which this account is cooled down, if any.
    pub cooldown_until_ms: Option<i64>,
    pub last_error: Option<String>,
}

impl Account {
    #[must_use]
    pub fn is_available(&self, now_ms: i64) -> bool {
        if !self.enabled || self.status != AccountStatus::Active {
            return false;
        }
        match self.cooldown_until_ms {
            Some(until) => until <= now_ms,
            None => true,
        }
    }
}
