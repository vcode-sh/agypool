use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Antigravity meters Gemini models and third-party (Claude/GPT) models in separate pools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelFamily {
    Gemini,
    ThirdParty,
    #[default]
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

/// Normalized snapshot of one quota window reported by `antigravity usage --json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    pub fn used_percent(&self) -> f64 {
        ((1.0 - self.remaining_fraction) * 100.0).clamp(0.0, 100.0)
    }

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

    #[must_use]
    pub fn resets_at_iso(&self) -> Option<String> {
        let ms = self.resets_at_ms?;
        if ms <= 0 {
            return None;
        }
        DateTime::<Utc>::from_timestamp_millis(ms).map(|dt| dt.to_rfc3339())
    }
}

// --- Raw `antigravity usage --json` schema (verified on antigravity 1.5.28) ---

#[derive(Debug, Deserialize)]
struct RawUsageOutput {
    status: String,
    command: RawUsageCommand,
}

#[derive(Debug, Deserialize)]
struct RawUsageCommand {
    name: String,
    data: RawUsageData,
}

#[derive(Debug, Deserialize)]
struct RawUsageData {
    groups: Vec<RawUsageGroup>,
}

#[derive(Debug, Deserialize)]
struct RawUsageGroup {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    buckets: Vec<RawUsageBucket>,
}

#[derive(Debug, Deserialize)]
struct RawUsageBucket {
    id: String,
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    remaining_fraction: Option<f64>,
    #[serde(default)]
    reset_time: Option<String>,
}

/// Parses stdout of `antigravity usage --json` into normalized [`QuotaBucket`] entries.
pub fn parse_antigravity_usage_json(stdout: &str) -> Result<Vec<QuotaBucket>, String> {
    let trimmed = stdout.trim();
    let parsed: RawUsageOutput =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid usage JSON: {e}"))?;
    if parsed.status != "SUCCESS" || parsed.command.name != "usage" {
        return Err(format!(
            "unexpected usage response status={} command={}",
            parsed.status, parsed.command.name
        ));
    }

    let mut buckets = Vec::new();
    for group in parsed.command.data.groups {
        let group_name = group
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Antigravity")
            .to_string();
        for bucket in group.buckets {
            let Some(fraction) = bucket.remaining_fraction else {
                continue;
            };
            if !fraction.is_finite() {
                continue;
            }
            let resets_at_ms = bucket
                .reset_time
                .as_deref()
                .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                .map(|dt| dt.timestamp_millis())
                .filter(|&ms| ms > 0);

            buckets.push(QuotaBucket {
                id: bucket.id,
                group_name: group_name.clone(),
                window_kind: bucket.window.unwrap_or_else(|| "other".to_string()),
                remaining_fraction: fraction.clamp(0.0, 1.0),
                resets_at_ms,
            });
        }
    }
    Ok(buckets)
}

/// Builds an aggregated `antigravity usage --json` document (best available remaining fraction per bucket)
/// compatible with T3 Code's `antigravityUsageLimits.ts`.
#[must_use]
pub fn build_aggregated_usage_json(per_account_buckets: &[&[QuotaBucket]]) -> serde_json::Value {
    use std::collections::BTreeMap;

    // Group -> BucketId -> best bucket (highest remaining_fraction; tie-break earliest reset)
    let mut grouped: BTreeMap<String, BTreeMap<String, QuotaBucket>> = BTreeMap::new();
    for buckets in per_account_buckets {
        for bucket in *buckets {
            let group_entry = grouped.entry(bucket.group_name.clone()).or_default();
            group_entry
                .entry(bucket.id.clone())
                .and_modify(|existing| {
                    if bucket.remaining_fraction > existing.remaining_fraction {
                        *existing = bucket.clone();
                    }
                })
                .or_insert_with(|| bucket.clone());
        }
    }

    let groups: Vec<serde_json::Value> = grouped
        .into_iter()
        .map(|(group_name, buckets)| {
            let bucket_values: Vec<serde_json::Value> = buckets
                .into_values()
                .map(|b| {
                    let mut obj = serde_json::Map::new();
                    obj.insert("id".to_string(), serde_json::Value::String(b.id.clone()));
                    obj.insert(
                        "window".to_string(),
                        serde_json::Value::String(b.window_kind.clone()),
                    );
                    obj.insert(
                        "remaining_fraction".to_string(),
                        serde_json::json!(b.remaining_fraction),
                    );
                    if let Some(iso) = b.resets_at_iso() {
                        obj.insert("reset_time".to_string(), serde_json::Value::String(iso));
                    }
                    serde_json::Value::Object(obj)
                })
                .collect();
            serde_json::json!({
                "name": group_name,
                "buckets": bucket_values,
            })
        })
        .collect();

    serde_json::json!({
        "conversation_id": "",
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": groups,
            }
        }
    })
}

// --- T3 Code native HTTP Quota Source (`version: 1`) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct T3HttpQuotaResponse {
    pub version: u32,
    pub accounts: Vec<T3HttpQuotaAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct T3HttpQuotaAccount {
    pub id: String,
    pub label: String,
    pub provider_instance_id: String,
    pub windows: Vec<T3HttpQuotaWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct T3HttpQuotaWindow {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub used_percent: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
}

/// Converts normalized [`QuotaBucket`] entries into T3 Code `UsageLimitSources` HTTP windows.
#[must_use]
pub fn buckets_to_t3_windows(buckets: &[QuotaBucket]) -> Vec<T3HttpQuotaWindow> {
    buckets
        .iter()
        .map(|b| {
            let (kind, window_label) = match b.window_kind.as_str() {
                "5h" => ("session", "5-hour"),
                "weekly" => ("weekly", "Weekly"),
                other => ("other", other),
            };
            T3HttpQuotaWindow {
                id: b.id.clone(),
                kind: kind.to_string(),
                label: format!("{} · {window_label}", b.group_name),
                used_percent: (b.used_percent() * 10.0).round() / 10.0,
                resets_at: b.resets_at_iso(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{buckets_to_t3_windows, build_aggregated_usage_json, parse_antigravity_usage_json};

    const LIVE_SAMPLE: &str = r#"{
      "conversation_id": "",
      "status": "SUCCESS",
      "command": {
        "name": "usage",
        "data": {
          "groups": [
            {
              "name": "Gemini Models",
              "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.38, "reset_time": "2026-12-14T11:48:46Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.98, "reset_time": "2026-12-10T19:03:34Z"}
              ]
            },
            {
              "name": "Claude and GPT models",
              "buckets": [
                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1},
                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1}
              ]
            }
          ]
        }
      }
    }"#;

    #[test]
    fn parses_live_antigravity_1_5_28_usage_json() {
        let buckets = parse_antigravity_usage_json(LIVE_SAMPLE).expect("must parse");
        assert_eq!(buckets.len(), 4);
        assert_eq!(buckets[0].id, "gemini-weekly");
        assert!((buckets[0].used_percent() - 62.0).abs() < 0.01);
        assert!(buckets[0].resets_at_ms.is_some());
        assert_eq!(buckets[2].id, "3p-weekly");
        assert_eq!(buckets[2].resets_at_ms, None);
    }

    #[test]
    fn converts_to_t3_http_windows_and_aggregates() {
        let acc1 = parse_antigravity_usage_json(LIVE_SAMPLE).expect("acc1");
        let mut acc2 = acc1.clone();
        acc2[0].remaining_fraction = 0.95;

        let agg = build_aggregated_usage_json(&[&acc1, &acc2]);
        let reparsed =
            parse_antigravity_usage_json(&agg.to_string()).expect("aggregated JSON must reparse");
        let gemini_weekly = reparsed
            .iter()
            .find(|b| b.id == "gemini-weekly")
            .expect("gemini-weekly");
        assert!((gemini_weekly.remaining_fraction - 0.95).abs() < 1e-6);

        let t3_windows = buckets_to_t3_windows(&acc1);
        assert_eq!(t3_windows[0].kind, "weekly");
        assert_eq!(t3_windows[1].kind, "session");
    }
}
