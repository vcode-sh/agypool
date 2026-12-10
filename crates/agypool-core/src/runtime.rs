use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::expand_tilde;

#[derive(Debug, Deserialize)]
struct T3ActiveRelease {
    #[serde(rename = "releaseId")]
    release_id: String,
}

/// Resolves the official `antigravity` / `agy` executable path without ever resolving back to `agypool`.
///
/// Resolution order:
/// 1. Explicit `configured_path` from `config.toml`
/// 2. T3 Code's managed runtime (`~/.t3/tools/antigravity-acp/<platform>-<arch>/active.json`)
/// 3. `agy` / `antigravity` on `PATH`
#[must_use]
pub fn resolve_antigravity_binary(configured_path: &str) -> Option<PathBuf> {
    let self_canonical = std::env::current_exe()
        .ok()
        .and_then(|p| fs::canonicalize(p).ok());

    let is_valid_candidate = |candidate: &Path| -> bool {
        if !candidate.is_file() {
            return false;
        }
        let canonical = fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
        if self_canonical.as_ref() == Some(&canonical) {
            return false;
        }
        !is_desktop_ide_launcher(&canonical)
    };

    if !configured_path.trim().is_empty() {
        let p = expand_tilde(configured_path);
        if is_valid_candidate(&p) {
            return Some(p);
        }
    }

    if let Some(t3_managed) = resolve_t3_managed_antigravity()
        && is_valid_candidate(&t3_managed)
    {
        return Some(t3_managed);
    }

    if let Ok(path_var) = std::env::var("PATH") {
        let names: &[&str] = if cfg!(windows) {
            &["agy.exe", "antigravity.exe"]
        } else {
            &["agy", "antigravity"]
        };
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(name);
                if is_valid_candidate(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

/// The Antigravity desktop IDE ships its own `antigravity` launcher (e.g. `/usr/local/bin/antigravity`
/// -> `/opt/antigravity/antigravity`). It is an Electron app, not the ACP CLI: running it as
/// `antigravity usage --json` opens the IDE and its Google sign-in window instead.
#[must_use]
pub fn is_desktop_ide_launcher(canonical: &Path) -> bool {
    if canonical
        .components()
        .any(|c| c.as_os_str().to_string_lossy().ends_with(".app"))
    {
        return true;
    }
    canonical.parent().is_some_and(|dir| {
        dir.join("chrome-sandbox").exists()
            || dir.join("resources").join("app.asar").exists()
            || dir.join("LICENSE.electron.txt").exists()
    })
}

/// Resolves T3 Code's auto-updated managed `antigravity` binary from `active.json`.
#[must_use]
pub fn resolve_t3_managed_antigravity() -> Option<PathBuf> {
    let home = crate::paths::user_home()?;
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let base = home
        .join(".t3")
        .join("tools")
        .join("antigravity-acp")
        .join(format!("{platform}-{arch}"));
    let active_json = fs::read_to_string(base.join("active.json")).ok()?;
    let active: T3ActiveRelease = serde_json::from_str(&active_json).ok()?;
    let exe_name = if cfg!(windows) {
        "agy.exe"
    } else {
        "antigravity"
    };
    let candidate = base.join("versions").join(active.release_id).join(exe_name);
    candidate.is_file().then_some(candidate)
}

/// Detects the system CA bundle path on Linux (mirrors T3 Code `resolveAntigravityCaBundle`).
#[must_use]
pub fn resolve_linux_ca_bundle() -> Option<PathBuf> {
    if std::env::consts::OS != "linux" {
        return None;
    }
    if let Ok(nix) = std::env::var("NIX_SSL_CERT_FILE") {
        let p = PathBuf::from(nix);
        if p.is_absolute() && p.is_file() {
            return Some(p);
        }
    }
    for candidate in [
        "/etc/ssl/certs/ca-bundle.crt",
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/cert.pem",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::is_desktop_ide_launcher;

    #[test]
    fn detects_electron_desktop_ide_launchers() {
        let dir = std::env::temp_dir().join(format!("agypool-ide-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ide = dir.join("opt-antigravity");
        let cli = dir.join("cli");
        std::fs::create_dir_all(&ide).unwrap();
        std::fs::create_dir_all(&cli).unwrap();
        std::fs::write(ide.join("antigravity"), b"").unwrap();
        std::fs::write(ide.join("chrome-sandbox"), b"").unwrap();
        std::fs::write(cli.join("antigravity"), b"").unwrap();

        assert!(is_desktop_ide_launcher(&ide.join("antigravity")));
        assert!(!is_desktop_ide_launcher(&cli.join("antigravity")));
        assert!(is_desktop_ide_launcher(std::path::Path::new(
            "/Applications/Antigravity.app/Contents/Resources/app/bin/antigravity"
        )));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
