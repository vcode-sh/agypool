/// Operational lifecycle state of a pooled Antigravity account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    Active,
    NeedsReauth,
    TosDisabled,
}

/// Metadata describing one isolated Antigravity account home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub status: AccountStatus,
    pub priority: i32,
    pub weight: u32,
    /// Unix epoch milliseconds until which this account is cooled down, if any.
    pub cooldown_until_ms: Option<i64>,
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
