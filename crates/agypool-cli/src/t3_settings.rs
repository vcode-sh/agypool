//! Read-only checks of T3 Code's `settings.json` for `agypool doctor`.
//!
//! Catches the setup mistakes seen in practice: a Binary path T3 Code rejects, a duplicated or
//! stale `ANTIGRAVITY_DATA_DIR`, and a missing HTTP quota source. Never writes to T3 Code's files.

use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Info,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub message: String,
}

impl Finding {
    fn new(level: Level, message: impl Into<String>) -> Self {
        Self {
            level,
            message: message.into(),
        }
    }
}

/// What agypool expects T3 Code to be configured with.
pub struct Expected<'a> {
    /// Canonical path of the running `agypool` binary.
    pub agypool_exe: &'a Path,
    /// The `antigravity`-named shim T3 Code should use as Binary path.
    pub shim: &'a Path,
    /// Value printed by `agypool t3-env`.
    pub data_dir_csv: &'a str,
    /// `http://<bind><path>` of the HTTP quota source.
    pub quota_url: &'a str,
}

/// `~/.t3/userdata/settings.json` of the real user.
#[must_use]
pub fn settings_path() -> Option<PathBuf> {
    agypool_core::paths::user_home().map(|h| h.join(".t3").join("userdata").join("settings.json"))
}

const DATA_DIR_ENV: &str = "ANTIGRAVITY_DATA_DIR";

fn is_accepted_binary_name(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".cmd"))
        .or_else(|| name.strip_suffix(".bat"))
        .unwrap_or(name);
    stem.eq_ignore_ascii_case("agy") || stem.eq_ignore_ascii_case("antigravity")
}

fn path_set(csv: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = csv
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    parts.sort_unstable();
    parts.dedup();
    parts
}

/// Checks T3 Code settings. `canonicalize` resolves a configured Binary path (symlinks included).
pub fn check(
    settings: &Value,
    expected: &Expected<'_>,
    canonicalize: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let instances = settings
        .get("providerInstances")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, v)| v.get("driver").and_then(Value::as_str) == Some("antigravity"));

    let mut routed = 0usize;
    for (id, instance) in instances {
        if instance.get("enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let binary = instance
            .pointer("/config/binaryPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if binary.is_empty() {
            findings.push(Finding::new(
                Level::Info,
                format!("`{id}` uses T3 Code's own Antigravity, not agypool"),
            ));
            continue;
        }
        if canonicalize(binary).as_deref() != Some(expected.agypool_exe) {
            findings.push(Finding::new(
                Level::Info,
                format!("`{id}` runs {binary}, not agypool"),
            ));
            continue;
        }
        if !is_accepted_binary_name(binary) {
            findings.push(Finding::new(
                Level::Fail,
                format!(
                    "`{id}` Binary path {binary} is rejected by T3 Code (name must be `agy` or `antigravity`); use {}",
                    expected.shim.display()
                ),
            ));
            continue;
        }
        routed += 1;
        findings.push(Finding::new(
            Level::Ok,
            format!("`{id}` Binary path {binary} runs agypool"),
        ));
        check_data_dir(id, instance, expected, &mut findings);
    }

    if routed == 0 && findings.is_empty() {
        findings.push(Finding::new(
            Level::Info,
            "no Antigravity provider in T3 Code yet",
        ));
    }
    if routed > 0 {
        check_quota_source(settings, expected, &mut findings);
    }
    findings
}

fn check_data_dir(id: &str, instance: &Value, expected: &Expected<'_>, out: &mut Vec<Finding>) {
    let values: Vec<&str> = instance
        .get("environment")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| e.get("name").and_then(Value::as_str) == Some(DATA_DIR_ENV))
        .map(|e| e.get("value").and_then(Value::as_str).unwrap_or_default())
        .collect();
    let Some(last) = values.last() else {
        out.push(Finding::new(
            Level::Warn,
            format!(
                "`{id}` has no {DATA_DIR_ENV}; the Usage tab misses your agypool accounts. Add: {DATA_DIR_ENV}={}",
                expected.data_dir_csv
            ),
        ));
        return;
    };
    if values.len() > 1 {
        out.push(Finding::new(
            Level::Warn,
            format!(
                "`{id}` has {} {DATA_DIR_ENV} entries; T3 Code uses only the last one. Keep one",
                values.len()
            ),
        ));
    }
    if path_set(last) == path_set(expected.data_dir_csv) {
        out.push(Finding::new(
            Level::Ok,
            format!("`{id}` {DATA_DIR_ENV} covers every account"),
        ));
    } else {
        out.push(Finding::new(
            Level::Warn,
            format!(
                "`{id}` {DATA_DIR_ENV} does not match `agypool t3-env` (got `{last}`). Set it to: {}",
                expected.data_dir_csv
            ),
        ));
    }
}

fn check_quota_source(settings: &Value, expected: &Expected<'_>, out: &mut Vec<Finding>) {
    let normalize = |u: &str| u.trim().trim_end_matches('/').to_string();
    let wanted = normalize(expected.quota_url);
    let source = settings
        .get("usageLimitSources")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(_, v)| v)
        .find(|v| {
            v.get("kind").and_then(Value::as_str) == Some("http")
                && v.get("url")
                    .and_then(Value::as_str)
                    .map(normalize)
                    .as_deref()
                    == Some(wanted.as_str())
        });
    match source {
        Some(s) if s.get("enabled").and_then(Value::as_bool) == Some(false) => out.push(
            Finding::new(Level::Warn, format!("HTTP quota source {wanted} is disabled in T3 Code")),
        ),
        Some(_) => out.push(Finding::new(
            Level::Ok,
            format!("HTTP quota source {wanted} is set"),
        )),
        None => out.push(Finding::new(
            Level::Info,
            format!(
                "no HTTP quota source for agypool; add {wanted} in Settings → Providers → Usage providers to see every account's limits"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::{Expected, Level, check};

    const EXE: &str = "/home/u/.local/bin/agypool";
    const SHIM: &str = "/home/u/.local/share/agypool/bin/antigravity";
    const CSV: &str = "/a/primary/antigravity-acp,/a/secondary/antigravity-acp";
    const URL: &str = "http://127.0.0.1:8318/t3/usage-limits";

    fn run(settings: &serde_json::Value) -> Vec<(Level, String)> {
        let expected = Expected {
            agypool_exe: Path::new(EXE),
            shim: Path::new(SHIM),
            data_dir_csv: CSV,
            quota_url: URL,
        };
        // Both the shim and the plain binary resolve to agypool.
        let canonicalize = |p: &str| {
            (p == SHIM || p == EXE)
                .then(|| PathBuf::from(EXE))
                .or_else(|| Some(PathBuf::from(p)))
        };
        check(settings, &expected, canonicalize)
            .into_iter()
            .map(|f| (f.level, f.message))
            .collect()
    }

    fn settings(
        binary: &str,
        env: &serde_json::Value,
        sources: &serde_json::Value,
    ) -> serde_json::Value {
        json!({
            "providerInstances": {
                "antigravity": {
                    "driver": "antigravity",
                    "enabled": true,
                    "environment": env,
                    "config": { "binaryPath": binary }
                },
                "codex": { "driver": "codex" }
            },
            "usageLimitSources": sources
        })
    }

    fn levels(found: &[(Level, String)]) -> Vec<Level> {
        found.iter().map(|(l, _)| *l).collect()
    }

    #[test]
    fn healthy_setup_is_all_ok() {
        let found = run(&settings(
            SHIM,
            &json!([{ "name": "ANTIGRAVITY_DATA_DIR", "value": "/a/secondary/antigravity-acp, /a/primary/antigravity-acp" }]),
            &json!({ "x": { "kind": "http", "url": format!("{URL}/"), "enabled": true } }),
        ));
        assert_eq!(
            levels(&found),
            [Level::Ok, Level::Ok, Level::Ok],
            "{found:?}"
        );
    }

    #[test]
    fn plain_agypool_binary_path_fails() {
        let found = run(&settings(EXE, &json!([]), &json!({})));
        assert_eq!(levels(&found), [Level::Fail], "{found:?}");
        assert!(found[0].1.contains(SHIM));
    }

    #[test]
    fn duplicated_data_dir_warns_and_checks_the_last_entry() {
        let found = run(&settings(
            SHIM,
            &json!([
                { "name": "ANTIGRAVITY_DATA_DIR", "value": CSV },
                { "name": "ANTIGRAVITY_DATA_DIR", "value": "agypool t3-env" }
            ]),
            &json!({}),
        ));
        assert_eq!(
            levels(&found),
            [Level::Ok, Level::Warn, Level::Warn, Level::Info],
            "{found:?}"
        );
        assert!(found[2].1.contains("agypool t3-env"));
    }

    #[test]
    fn missing_data_dir_and_other_binaries() {
        let found = run(&settings(SHIM, &json!([]), &json!({})));
        assert_eq!(
            levels(&found),
            [Level::Ok, Level::Warn, Level::Info],
            "{found:?}"
        );

        let other = run(&settings("/usr/local/bin/agy", &json!([]), &json!({})));
        assert_eq!(levels(&other), [Level::Info], "{other:?}");

        let none = run(&json!({}));
        assert_eq!(levels(&none), [Level::Info], "{none:?}");
    }
}
