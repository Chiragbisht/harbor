//! How much is left on an account's 5-hour and weekly limits.
//!
//! Two sources: Anthropic's usage endpoint (the same one Claude Code's `/usage` and the
//! user's account switcher use), read with the account's own login, and the
//! `rate_limit_event` Claude Code emits after every turn.

use crate::model::Account;
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    /// Percent left, 0–100.
    pub five_left: Option<f64>,
    pub five_reset: Option<i64>,
    pub week_left: Option<f64>,
    pub week_reset: Option<i64>,
}

fn iso_to_unix(s: &str) -> Option<i64> {
    gtk::glib::DateTime::from_iso8601(s, None).ok().map(|d| d.to_unix())
}

/// Ask the usage endpoint. Blocking (runs `curl`); call off the UI thread.
/// Returns None when the login is expired (Claude refreshes it itself) or offline.
pub fn fetch(acc: &Account) -> Fetched {
    match fetch_inner(acc) {
        Ok(u) => Fetched::Ok(u),
        Err(true) => Fetched::Busy,
        Err(false) => Fetched::Nothing,
    }
}

/// Err(true) = the endpoint refused (429/5xx), Err(false) = nothing to try or no answer.
fn fetch_inner(acc: &Account) -> Result<Usage, bool> {
    let no = |_| false;
    let text = std::fs::read_to_string(acc.config_dir().join(".credentials.json")).map_err(no)?;
    let cred: Value = serde_json::from_str(&text).map_err(|_| false)?;
    let oauth = &cred["claudeAiOauth"];
    let token = oauth["accessToken"].as_str().ok_or(false)?;
    let expires = oauth["expiresAt"].as_i64().unwrap_or(0);
    if expires <= now_unix() * 1000 {
        return Err(false);
    }
    // The token goes in on stdin, never on the command line.
    let mut child = Command::new("curl")
        .args([
            "-s",
            "-m",
            "4",
            "-w",
            "\n%{http_code}",
            "https://api.anthropic.com/api/oauth/usage",
            "-H",
            "@-",
            "-H",
            "anthropic-beta: oauth-2025-04-20",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(no)?;
    child
        .stdin
        .take()
        .ok_or(false)?
        .write_all(format!("Authorization: Bearer {token}\n").as_bytes())
        .map_err(no)?;
    let out = child.wait_with_output().map_err(no)?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let (body, code) = text.rsplit_once('\n').unwrap_or((&text, "0"));
    let code: u32 = code.trim().parse().unwrap_or(0);
    if code == 429 || code >= 500 {
        return Err(true);
    }
    if code != 200 {
        return Err(false);
    }
    let v: Value = serde_json::from_str(body).map_err(|_| false)?;
    let window = |k: &str| -> (Option<f64>, Option<i64>) {
        let w = &v[k];
        if w.is_null() {
            return (None, None);
        }
        let used = w["utilization"].as_f64().unwrap_or(0.0);
        let reset = w["resets_at"].as_str().and_then(iso_to_unix);
        (Some((100.0 - used).clamp(0.0, 100.0)), reset)
    };
    let (five_left, five_reset) = window("five_hour");
    let (week_left, week_reset) = window("seven_day");
    Ok(Usage {
        // No 5-hour window in the answer means nothing is used yet.
        five_left: five_left.or(Some(100.0)),
        five_reset,
        week_left,
        week_reset,
    })
}

/// From Claude Code's `rate_limit_event` (utilization there is a 0–1 fraction).
pub fn from_event(info: &Value) -> Option<Usage> {
    let w = &info["unifiedWindows"];
    if !w.is_object() {
        return None;
    }
    let window = |k: &str| -> (Option<f64>, Option<i64>) {
        let x = &w[k];
        let left = x["utilization"].as_f64().map(|u| (100.0 - u * 100.0).clamp(0.0, 100.0));
        let reset = x["resetsAt"]
            .as_i64()
            .or_else(|| x["resets_at"].as_str().and_then(iso_to_unix));
        (left, reset)
    };
    let (five_left, mut five_reset) = window("five_hour");
    let (week_left, mut week_reset) = window("seven_day");
    // The top-level reset belongs to whichever window this event is about.
    if let Some(r) = info["resetsAt"].as_i64() {
        match info["rateLimitType"].as_str() {
            Some("five_hour") if five_reset.is_none() => five_reset = Some(r),
            Some("seven_day") if week_reset.is_none() => week_reset = Some(r),
            _ => {}
        }
    }
    (five_left.is_some() || week_left.is_some()).then_some(Usage {
        five_left,
        five_reset,
        week_left,
        week_reset,
    })
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Usage {
    /// A window whose reset time has passed is full again.
    pub fn current(&self) -> Usage {
        let now = now_unix();
        let fix = |left: Option<f64>, reset: Option<i64>| match reset {
            Some(r) if r <= now => (left.map(|_| 100.0), None),
            _ => (left, reset),
        };
        let (five_left, five_reset) = fix(self.five_left, self.five_reset);
        let (week_left, week_reset) = fix(self.week_left, self.week_reset);
        Usage { five_left, five_reset, week_left, week_reset }
    }
}

fn cache_path() -> std::path::PathBuf {
    gtk::glib::user_cache_dir().join("harbor").join("usage.json")
}

/// Last known numbers per account (so a fresh start shows something without asking the network).
pub fn load_cache() -> std::collections::HashMap<String, Usage> {
    std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_cache(map: &std::collections::HashMap<String, Usage>) {
    let p = cache_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(t) = serde_json::to_string(map) {
        let _ = std::fs::write(p, t);
    }
}

/// Outcome of asking the endpoint.
pub enum Fetched {
    Ok(Usage),
    /// Too many requests (or a server error): don't ask again for a while.
    Busy,
    /// Expired login or offline: nothing to show yet.
    Nothing,
}

/// "18:40" for today, "Fri 09:00" otherwise.
pub fn reset_text(unix: i64) -> String {
    let Ok(t) = gtk::glib::DateTime::from_unix_local(unix) else { return String::new() };
    let Ok(now) = gtk::glib::DateTime::now_local() else { return String::new() };
    let fmt = if t.day_of_year() == now.day_of_year() && t.year() == now.year() { "%H:%M" } else { "%a %H:%M" };
    t.format(fmt).map(|s| s.to_string()).unwrap_or_default()
}
