/// Antigravity meters Gemini models and third-party (Claude/GPT) models in separate pools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFamily {
    Gemini,
    ThirdParty,
    Unknown,
}

impl ModelFamily {
    #[must_use]
    pub fn from_model_slug(slug: &str) -> Self {
        let lower = slug.to_ascii_lowercase();
        if lower.starts_with("gemini-") {
            Self::Gemini
        } else if lower.starts_with("claude-") || lower.starts_with("gpt-") {
            Self::ThirdParty
        } else {
            Self::Unknown
        }
    }

    #[must_use]
    pub fn matches_bucket_id(self, bucket_id: &str) -> bool {
        let lower = bucket_id.to_ascii_lowercase();
        match self {
            Self::Gemini => !lower.starts_with("3p-"),
            Self::ThirdParty => !lower.starts_with("gemini-"),
            Self::Unknown => true,
        }
    }
}

/// Snapshot of one quota window reported by `antigravity usage --json`.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaBucket {
    pub id: String,
    pub group_name: String,
    pub window_kind: String,
    /// Remaining fraction in `[0.0, 1.0]`.
    pub remaining_fraction: f64,
    /// Unix epoch milliseconds when this window resets, if active.
    pub resets_at_ms: Option<i64>,
}

impl QuotaBucket {
    #[must_use]
    pub fn is_exhausted(&self, now_ms: i64) -> bool {
        if self.remaining_fraction > 0.0 {
            return false;
        }
        match self.resets_at_ms {
            Some(reset) => reset > now_ms,
            None => true,
        }
    }
}
