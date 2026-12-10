use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use agypool_core::config::AppConfig;
use agypool_core::runtime::resolve_linux_ca_bundle;
use agypool_store::SqliteStore;
use tracing::warn;

use crate::DaemonError;

/// Isolated filesystem paths for a single pooled Antigravity account.
#[derive(Debug, Clone)]
pub struct AccountPaths {
    pub root: PathBuf,
    pub gemini_home: PathBuf,
    pub usage_home: PathBuf,
}

impl AccountPaths {
    #[must_use]
    pub fn new(accounts_dir: &Path, account_id: &str) -> Self {
        let root = accounts_dir.join(account_id);
        Self {
            gemini_home: root.join("gemini-home"),
            usage_home: root.join("usage-home"),
            root,
        }
    }

    /// Location where `antigravity acp` writes the isolated file-based OAuth token.
    #[must_use]
    pub fn token_file(&self) -> PathBuf {
        self.gemini_home
            .join("antigravity-acp")
            .join("antigravity-oauth-token")
    }

    /// Location where `antigravity usage --json` expects the OAuth token under `$HOME`.
    #[must_use]
    pub fn usage_token_file(&self) -> PathBuf {
        self.usage_home
            .join(".gemini")
            .join("antigravity-cli")
            .join("antigravity-oauth-token")
    }

    /// Directory scanned by T3 Code's `AntigravityUsage.ts` when listed in `ANTIGRAVITY_DATA_DIR`.
    #[must_use]
    pub fn antigravity_data_dir(&self) -> PathBuf {
        self.gemini_home.join("antigravity-acp")
    }

    /// Creates isolated directories with `0700` permissions, links shared `~/.gemini` config, and syncs usage token link.
    pub fn prepare_dirs(&self, link_user_gemini_config: bool) -> std::io::Result<()> {
        for dir in [
            &self.root,
            &self.gemini_home,
            &self.gemini_home.join("antigravity-acp"),
            &self.gemini_home.join("config"),
            &self.usage_home.join(".gemini").join("antigravity-cli"),
        ] {
            fs::create_dir_all(dir)?;
            set_owner_only_dir(dir);
        }

        if link_user_gemini_config {
            link_shared_user_gemini_config(&self.gemini_home);
        }
        let _ = self.sync_usage_token_link();
        Ok(())
    }

    /// Keeps `usage-home/.gemini/antigravity-cli/antigravity-oauth-token` pointing to the live ACP token file.
    pub fn sync_usage_token_link(&self) -> std::io::Result<()> {
        let target = self.token_file();
        let link = self.usage_token_file();
        if !target.is_file() {
            return Ok(());
        }
        if let Some(parent) = link.parent() {
            fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        {
            if let Ok(existing) = fs::read_link(&link)
                && existing == target
            {
                return Ok(());
            }
            let _ = fs::remove_file(&link);
            std::os::unix::fs::symlink(&target, &link)?;
        }
        #[cfg(not(unix))]
        {
            fs::copy(&target, &link)?;
        }
        Ok(())
    }
}

/// Validates an account identifier for safe filesystem usage.
#[must_use]
pub fn is_valid_account_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Subdirectory under each account's `gemini-home` used by `antigravity acp --app-data-dir`.
pub const ANTIGRAVITY_APP_DATA_DIR: &str = "antigravity-acp";

/// Rewrites client-forwarded `antigravity acp` flags so each account worker is strictly isolated
/// to its own `--gemini-dir` and `--app-data-dir` (preventing T3 Code's single-profile flags or
/// default `$HOME/.gemini/antigravity-cli` paths from leaking across pooled accounts).
#[must_use]
pub fn rewrite_acp_args_for_account(
    forwarded_args: &[String],
    paths: &AccountPaths,
) -> Vec<String> {
    let mut out = Vec::with_capacity(forwarded_args.len() + 4);
    let mut skip_next = false;

    for arg in forwarded_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        match arg.as_str() {
            "--gemini-dir" | "--gemini_dir" | "--app-data-dir" | "--app_data_dir" => {
                skip_next = true;
            }
            s if s.starts_with("--gemini-dir=")
                || s.starts_with("--gemini_dir=")
                || s.starts_with("--app-data-dir=")
                || s.starts_with("--app_data_dir=") => {}
            _ => out.push(arg.clone()),
        }
    }

    out.push("--gemini-dir".to_string());
    out.push(paths.gemini_home.to_string_lossy().into_owned());
    out.push("--app-data-dir".to_string());
    out.push(ANTIGRAVITY_APP_DATA_DIR.to_string());
    out
}

/// Builds clean environment overrides for spawning official `antigravity acp` against an isolated account.
#[must_use]
pub fn build_acp_env(paths: &AccountPaths) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let ssh_conn = std::env::var("SSH_CONNECTION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "127.0.0.1 0 127.0.0.1 0".to_string());
    env.insert("SSH_CONNECTION".to_string(), ssh_conn);
    env.insert(
        "GEMINI_HOME".to_string(),
        paths.gemini_home.to_string_lossy().into_owned(),
    );
    env.insert("AGY_ACP_FORCE_FILE_STORAGE".to_string(), "1".to_string());
    env.insert(
        "AGY_CLI_DISABLE_AUTO_UPDATE".to_string(),
        "true".to_string(),
    );
    env.insert("PYTHONUNBUFFERED".to_string(), "1".to_string());

    if std::env::var_os("SSL_CERT_FILE").is_none()
        && std::env::var_os("SSL_CERT_DIR").is_none()
        && let Some(ca) = resolve_linux_ca_bundle()
    {
        env.insert(
            "SSL_CERT_FILE".to_string(),
            ca.to_string_lossy().into_owned(),
        );
    }
    env
}

/// Builds clean environment overrides for spawning `antigravity usage --json` against an isolated account.
#[must_use]
pub fn build_usage_env(paths: &AccountPaths) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let home = paths.usage_home.to_string_lossy().into_owned();
    let ssh_conn = std::env::var("SSH_CONNECTION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "127.0.0.1 0 127.0.0.1 0".to_string());
    env.insert("HOME".to_string(), home.clone());
    env.insert("USERPROFILE".to_string(), home);
    env.insert("SSH_CONNECTION".to_string(), ssh_conn);
    env.insert("AGY_ACP_FORCE_FILE_STORAGE".to_string(), "1".to_string());
    env.insert(
        "AGY_CLI_DISABLE_AUTO_UPDATE".to_string(),
        "true".to_string(),
    );
    if std::env::var_os("SSL_CERT_FILE").is_none()
        && std::env::var_os("SSL_CERT_DIR").is_none()
        && let Some(ca) = resolve_linux_ca_bundle()
    {
        env.insert(
            "SSL_CERT_FILE".to_string(),
            ca.to_string_lossy().into_owned(),
        );
    }
    env
}

/// Environment keys stripped before spawning `antigravity` to prevent ambient API-key / project leakage.
pub const STRIPPED_ENV_KEYS: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "GEMINI_HOME",
];

/// Synchronizes accounts from `config.toml` and existing subdirectories under `accounts_dir` into SQLite.
pub fn discover_and_sync_accounts(
    config: &AppConfig,
    store: &SqliteStore,
) -> Result<(), DaemonError> {
    let accounts_dir = config.accounts_dir_path();
    fs::create_dir_all(&accounts_dir)?;
    set_owner_only_dir(&accounts_dir);

    for entry in &config.accounts {
        if !is_valid_account_id(&entry.id) {
            warn!(id = %entry.id, "ignoring invalid account id in config");
            continue;
        }
        let label = entry.label.as_deref().unwrap_or(&entry.id);
        store.ensure_account(
            &entry.id,
            label,
            entry.enabled,
            entry.priority,
            entry.weight,
        )?;
        let paths = AccountPaths::new(&accounts_dir, &entry.id);
        let _ = paths.prepare_dirs(config.runtime.link_user_gemini_config);
    }

    if let Ok(entries) = fs::read_dir(&accounts_dir) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_valid_account_id(&name) {
                continue;
            }
            store.ensure_account(&name, &name, true, 10, 1)?;
            let paths = AccountPaths::new(&accounts_dir, &name);
            let _ = paths.prepare_dirs(config.runtime.link_user_gemini_config);
        }
    }

    Ok(())
}

/// Discovers existing signed-in T3 Code Antigravity token files under `~/.t3/userdata/providers/antigravity`.
#[must_use]
pub fn discover_t3_antigravity_tokens() -> Vec<PathBuf> {
    let Some(home) = agypool_core::paths::user_home() else {
        return Vec::new();
    };
    let root = home
        .join(".t3")
        .join("userdata")
        .join("providers")
        .join("antigravity");
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let token = entry
            .path()
            .join("antigravity-acp")
            .join("antigravity-oauth-token");
        if token.is_file() {
            found.push(token);
        }
    }
    found.sort();
    found
}

fn link_shared_user_gemini_config(gemini_home: &Path) {
    #[cfg(unix)]
    {
        let Some(home) = agypool_core::paths::user_home() else {
            return;
        };
        let user_gemini = home.join(".gemini");
        if !user_gemini.is_dir() {
            return;
        }
        let items: &[(&[&str], bool)] = &[
            (&["AGENTS.md"], false),
            (&["GEMINI.md"], false),
            (&["config", "skills.json"], false),
            (&["config", "mcp_config.json"], false),
            (&["skills"], true),
            (&["antigravity-cli", "skills"], true),
        ];
        for (segments, _is_dir) in items {
            let mut target = user_gemini.clone();
            let mut link = gemini_home.to_path_buf();
            for seg in *segments {
                target.push(seg);
                link.push(seg);
            }
            if !target.exists() {
                if fs::read_link(&link).is_ok() {
                    let _ = fs::remove_file(&link);
                }
                continue;
            }
            if let Ok(existing) = fs::read_link(&link)
                && existing == target
            {
                continue;
            }
            if let Ok(meta) = fs::symlink_metadata(&link) {
                if meta.file_type().is_symlink() || (meta.is_file() && meta.len() == 0) {
                    let _ = fs::remove_file(&link);
                } else {
                    // Never clobber an existing non-empty profile-owned file or directory.
                    continue;
                }
            }
            if let Some(parent) = link.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = std::os::unix::fs::symlink(&target, &link);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = gemini_home;
    }
}

fn set_owner_only_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{ANTIGRAVITY_APP_DATA_DIR, AccountPaths, rewrite_acp_args_for_account};

    #[test]
    fn rewrites_client_gemini_and_app_data_dir_flags_for_account_isolation() {
        let paths = AccountPaths::new(Path::new("/tmp/accounts"), "secondary");
        let forwarded = vec![
            "--gemini-dir".to_string(),
            "/home/user/.t3/userdata/providers/antigravity/abc".to_string(),
            "--app-data-dir=antigravity-acp".to_string(),
            "--log-file".to_string(),
            "/tmp/t3.log".to_string(),
            "--gemini_dir=/other".to_string(),
            "--app_data_dir".to_string(),
            "other-dir".to_string(),
            "--sandbox".to_string(),
        ];

        let rewritten = rewrite_acp_args_for_account(&forwarded, &paths);
        assert_eq!(
            rewritten,
            vec![
                "--log-file",
                "/tmp/t3.log",
                "--sandbox",
                "--gemini-dir",
                "/tmp/accounts/secondary/gemini-home",
                "--app-data-dir",
                ANTIGRAVITY_APP_DATA_DIR,
            ]
        );
    }

    #[test]
    fn injects_account_isolation_flags_when_client_passes_none() {
        let paths = AccountPaths::new(Path::new("/tmp/accounts"), "primary");
        let rewritten = rewrite_acp_args_for_account(&[], &paths);
        assert_eq!(
            rewritten,
            vec![
                "--gemini-dir",
                "/tmp/accounts/primary/gemini-home",
                "--app-data-dir",
                ANTIGRAVITY_APP_DATA_DIR,
            ]
        );
    }
}
