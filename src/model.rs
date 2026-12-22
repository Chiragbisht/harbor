//! Saved state (projects, sessions) and Claude account discovery.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Code: repos, branches, worktrees. General: everyday agent work, each session in its own folder.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Space {
    #[default]
    Code,
    General,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    /// Account picked for the last session started in this project.
    #[serde(default)]
    pub last_account: Option<String>,
    #[serde(default)]
    pub space: Space,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Claude,
    Shell,
}

/// How a Claude session is shown: native chat, or Claude Code's own terminal screen.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum View {
    #[default]
    Chat,
    Terminal,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Session {
    /// Also used as the Claude Code session id, so the conversation can be resumed.
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub kind: Kind,
    pub account: String,
    /// Name passed to `claude -w`; the session then works in its own git worktree.
    #[serde(default)]
    pub worktree: Option<String>,
    /// Unix seconds of the last time this session was working (or was created).
    #[serde(default)]
    pub last_active: u64,
    #[serde(default)]
    pub view: View,
    /// Claude permission mode flag for chat view ("default", "acceptEdits", "auto", "plan").
    #[serde(default)]
    pub mode: Option<String>,
    /// Model alias for chat view (None = Claude Code's default).
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Plain shell tabs that belong to this session (dev servers etc).
    #[serde(default)]
    pub terminals: Vec<TermSpec>,
    /// Which master chat created this session; it gets a note when the session finishes a task it gave.
    #[serde(default)]
    pub parent: Option<Space>,
    /// The Claude conversation this session is on now, when it has moved off `id`
    /// (after /clear, /new or /resume in the Claude terminal). Reopening resumes this one.
    #[serde(default)]
    pub conversation: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TermSpec {
    pub id: String,
    pub name: String,
    /// Run when the terminal starts or restarts, e.g. "npm run dev".
    #[serde(default)]
    pub command: Option<String>,
}

/// The master chat: one Claude conversation that can hand work to the sessions.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Master {
    pub id: String,
    pub account: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "now", "4m", "2h", "3d".
pub fn ago(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let d = now_secs().saturating_sub(secs);
    match d {
        0..60 => "now".into(),
        60..3600 => format!("{}m", d / 60),
        3600..86400 => format!("{}h", d / 3600),
        _ => format!("{}d", d / 86400),
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct State {
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub sessions: Vec<Session>,
    #[serde(default = "yes")]
    pub git_panel: bool,
    #[serde(default)]
    pub window_size: Option<(i32, i32)>,
    #[serde(default)]
    pub font_scale: Option<f64>,
    #[serde(default)]
    pub master: Option<Master>,
    #[serde(default)]
    pub general_master: Option<Master>,
    /// Which space the sidebar shows.
    #[serde(default)]
    pub space: Space,
    /// Last model / effort / mode picked in any chat: the default for chats with no choice of their own.
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
    #[serde(default)]
    pub default_mode: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for State {
    fn default() -> Self {
        State {
            projects: Vec::new(),
            sessions: Vec::new(),
            git_panel: true,
            window_size: None,
            font_scale: None,
            master: None,
            general_master: None,
            space: Space::Code,
            default_model: None,
            default_effort: None,
            default_mode: None,
        }
    }
}

fn state_path() -> PathBuf {
    gtk::glib::user_config_dir().join("harbor").join("state.json")
}

impl State {
    pub fn load() -> State {
        fs::read_to_string(state_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = state_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(self)
            && fs::write(&tmp, text).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }
}

pub fn new_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/uuid")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| {
            // Should never happen on Linux; fall back to something unique enough.
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            format!("{:08x}-0000-4000-8000-{:012x}", (t >> 64) as u32, t as u64 & 0xffff_ffff_ffff)
        })
}

/// A Claude Code login. `dir == None` is the default `~/.claude` login.
#[derive(Clone, Debug)]
pub struct Account {
    pub name: String,
    pub dir: Option<PathBuf>,
}

impl Account {
    pub fn config_dir(&self) -> PathBuf {
        self.dir
            .clone()
            .unwrap_or_else(|| gtk::glib::home_dir().join(".claude"))
    }
}

/// `main` (the default login) plus every folder in `~/.claude-accounts`.
pub fn accounts() -> Vec<Account> {
    let mut out = vec![Account {
        name: "main".into(),
        dir: None,
    }];
    let root = gtk::glib::home_dir().join(".claude-accounts");
    if let Ok(entries) = fs::read_dir(&root) {
        let mut extra: Vec<Account> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                (!name.starts_with('.') && name != "main").then(|| Account {
                    name,
                    dir: Some(e.path()),
                })
            })
            .collect();
        extra.sort_by(|a, b| a.name.cmp(&b.name));
        out.extend(extra);
    }
    out
}

pub fn account(name: &str) -> Account {
    accounts()
        .into_iter()
        .find(|a| a.name == name)
        .unwrap_or(Account {
            name: "main".into(),
            dir: None,
        })
}

/// The model and effort set in an account's Claude Code settings.json ("model", "effortLevel").
pub fn claude_defaults(acc: &Account) -> (Option<String>, Option<String>) {
    let v: Option<serde_json::Value> = fs::read_to_string(acc.config_dir().join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let get = |k: &str| {
        v.as_ref()
            .and_then(|v| v.get(k))
            .and_then(|x| x.as_str())
            .map(String::from)
            .filter(|x| !x.is_empty())
    };
    (get("model"), get("effortLevel"))
}

/// Claude Code's saved transcript for this session id under the account, if any.
pub fn transcript_path(acc: &Account, session_id: &str) -> Option<PathBuf> {
    let file = format!("{session_id}.jsonl");
    fs::read_dir(acc.config_dir().join("projects"))
        .ok()?
        .flatten()
        .map(|d| d.path().join(&file))
        .find(|p| p.exists())
}

pub fn transcript_exists(acc: &Account, session_id: &str) -> bool {
    transcript_path(acc, session_id).is_some()
}

/// The conversation a running `claude` (by pid) is on, from Claude Code's own
/// `<config>/sessions/<pid>.json`. It changes when the user runs /clear, /new or /resume.
pub fn live_conversation(acc: &Account, pid: i32) -> Option<String> {
    let t = fs::read_to_string(acc.config_dir().join("sessions").join(format!("{pid}.json"))).ok()?;
    let v: serde_json::Value = serde_json::from_str(&t).ok()?;
    if v.get("pid").and_then(|p| p.as_i64()) != Some(pid as i64) {
        return None;
    }
    v.get("sessionId").and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(String::from)
}

/// Which conversation to resume for a session: the latest one it moved to, else its own id.
/// None means nothing was saved yet, so a new conversation starts under the session's id.
pub fn resume_target(acc: &Account, s: &Session) -> Option<String> {
    if let Some(c) = &s.conversation
        && transcript_exists(acc, c)
    {
        return Some(c.clone());
    }
    transcript_exists(acc, &s.id).then(|| s.id.clone())
}

/// Lowercase, dash-separated, safe for a branch / folder name.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "work".into()
    } else {
        out.chars().take(30).collect()
    }
}

/// Where extra accounts live (one folder each, used as CLAUDE_CONFIG_DIR).
pub fn accounts_root() -> PathBuf {
    gtk::glib::home_dir().join(".claude-accounts")
}

/// What Harbor can tell about an account from Claude Code's own files (nothing is sent anywhere).
#[derive(Clone, Debug, Default)]
pub struct AccountInfo {
    pub email: Option<String>,
    pub plan: Option<String>,
    pub signed_in: bool,
}

pub fn account_info(acc: &Account) -> AccountInfo {
    let read = |p: PathBuf| -> Option<serde_json::Value> {
        fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok())
    };
    // The default login keeps its profile in ~/.claude.json; others inside their own folder.
    let profile = match &acc.dir {
        Some(d) => d.join(".claude.json"),
        None => gtk::glib::home_dir().join(".claude.json"),
    };
    let email = read(profile).and_then(|v| v["oauthAccount"]["emailAddress"].as_str().map(String::from));
    let cred = read(acc.config_dir().join(".credentials.json"));
    let oauth = cred.as_ref().map(|c| c["claudeAiOauth"].clone()).unwrap_or_default();
    let signed_in = oauth["refreshToken"].as_str().is_some() || oauth["accessToken"].as_str().is_some();
    let sub = oauth["subscriptionType"].as_str().unwrap_or("");
    let tier = oauth["rateLimitTier"].as_str().unwrap_or("");
    let plan = match sub {
        "" => None,
        "pro" => Some("Pro".to_string()),
        "max" => Some(if tier.contains("20x") { "Max 20x" } else { "Max 5x" }.to_string()),
        "team" => Some(if tier.contains("max") { "Team Premium" } else { "Team Standard" }.to_string()),
        "enterprise" => Some("Enterprise".to_string()),
        other => Some(other.to_string()),
    };
    AccountInfo { email, plan, signed_in }
}

/// Account names become folder names: letters, digits, - and _.
pub fn check_account_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Give the account a name, like work".into());
    }
    if name == "main" {
        return Err("\"main\" is the default account".into());
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Use only letters, numbers, - and _".into());
    }
    if accounts_root().join(name).exists() {
        return Err(format!("There is already an account called \"{name}\""));
    }
    Ok(())
}
