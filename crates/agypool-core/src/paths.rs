//! Home-directory anchoring for every path `agypool` owns.
//!
//! ACP clients routinely rewrite `$HOME` for the processes they spawn. T3 Code, for example, runs
//! its usage probe (`<binary> usage --json`) with `HOME` pointing at a private `usage-home`
//! directory. If `agypool` derived its config, socket, account and T3-runtime paths from `$HOME`,
//! such a probe would miss the running daemon, start a second one inside the client's sandbox
//! directory, and fall back to whatever `antigravity` happens to be on `PATH`.
//!
//! `agypool` therefore resolves the user's home from the account database (`getpwuid`), never
//! from `$HOME`. `AGYPOOL_HOME` overrides it explicitly (used by tests and unusual setups).

use std::path::PathBuf;

/// Environment variable that overrides the home directory `agypool` anchors its paths to.
pub const AGYPOOL_HOME_ENV: &str = "AGYPOOL_HOME";

/// The real home directory of the current user, independent of `$HOME`.
#[must_use]
pub fn user_home() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os(AGYPOOL_HOME_ENV)
        && !explicit.is_empty()
    {
        return Some(PathBuf::from(explicit));
    }
    account_database_home().or_else(dirs::home_dir)
}

#[cfg(unix)]
fn account_database_home() -> Option<PathBuf> {
    nix::unistd::User::from_uid(nix::unistd::getuid())
        .ok()
        .flatten()
        .map(|user| user.dir)
        .filter(|dir| dir.is_absolute())
}

#[cfg(not(unix))]
fn account_database_home() -> Option<PathBuf> {
    None
}

fn home_or_dot() -> PathBuf {
    user_home().unwrap_or_else(|| PathBuf::from("."))
}

/// `~/.config/agypool`
#[must_use]
pub fn config_dir() -> PathBuf {
    home_or_dot().join(".config").join("agypool")
}

/// `~/.local/share/agypool`
#[must_use]
pub fn data_dir() -> PathBuf {
    home_or_dot().join(".local").join("share").join("agypool")
}

#[cfg(test)]
mod tests {
    use super::user_home;

    #[cfg(unix)]
    #[test]
    fn user_home_ignores_overridden_home_env() {
        // Only meaningful when no explicit override is set for the test process.
        if std::env::var_os(super::AGYPOOL_HOME_ENV).is_some() {
            return;
        }
        let from_db = super::account_database_home();
        assert!(from_db.is_some(), "passwd entry should have a home dir");
        assert_eq!(user_home(), from_db);
    }
}
