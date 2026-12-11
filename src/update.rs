//! "Update available" for copies installed from a GitHub release (the one-line installer).
//!
//! Once a day Harbor asks GitHub which release is newest. If it is newer than this build,
//! the sidebar shows an Update button; clicking it runs the same installer again, and a
//! restart switches over. Builds made from source don't check: they update with git.
//! Set HARBOR_NO_UPDATE_CHECK=1 to turn the check off.

use std::process::{Command, Stdio};

const REPO: &str = "Chiragbisht/harbor";
const DAY: u64 = 24 * 60 * 60;

/// The release version this binary was built as (set by the release workflow), if any.
pub fn this_version() -> Option<&'static str> {
    option_env!("HARBOR_VERSION").filter(|v| !v.is_empty())
}

/// Whether to look for updates at all.
pub fn enabled() -> bool {
    this_version().is_some() && std::env::var_os("HARBOR_NO_UPDATE_CHECK").is_none()
}

fn stamp_path() -> std::path::PathBuf {
    gtk::glib::user_cache_dir().join("harbor").join("update-checked")
}

/// True if the last check was more than a day ago (or never).
pub fn due() -> bool {
    let last = std::fs::read_to_string(stamp_path())
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .unwrap_or(0);
    crate::model::now_secs().saturating_sub(last) >= DAY
}

fn mark_checked() {
    let p = stamp_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, crate::model::now_secs().to_string());
}

/// "1.2.10" > "1.2.9"; anything that isn't numbers compares as 0.
fn newer(candidate: &str, current: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split(['.', '-'])
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parts(candidate), parts(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// Ask GitHub for the newest release. Blocking; call off the UI thread.
/// Some(version) only when it is newer than this build.
pub fn check() -> Option<String> {
    let current = this_version()?;
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            "harbor-update-check",
            &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        ])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    mark_checked();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let tag = v["tag_name"].as_str()?.trim_start_matches('v').to_string();
    newer(&tag, current).then_some(tag)
}

/// Run the installer again (it replaces the binary next to the running one). Blocking.
pub fn install() -> Result<(), String> {
    let script = format!("curl -fsSL https://raw.githubusercontent.com/{REPO}/main/get.sh | sh");
    let out = Command::new("sh")
        .args(["-c", &script])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("the installer failed");
        Err(line.trim().to_string())
    }
}

/// Start Harbor again once this process has exited (single-instance apps can't overlap).
pub fn relaunch_after_exit() {
    let installed = gtk::glib::home_dir().join(".local/bin/harbor");
    let bin = if installed.exists() {
        installed
    } else {
        std::env::current_exe().unwrap_or(installed)
    };
    let pid = std::process::id();
    let _ = Command::new("sh")
        .args([
            "-c",
            "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec \"$2\"",
            "harbor-relaunch",
            &pid.to_string(),
            &bin.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn compares_versions() {
        assert!(newer("0.1.1", "0.1.0"));
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(newer("0.1.10", "0.1.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.1.1"));
        assert!(newer("1.0", "0.9.9"));
    }
}
