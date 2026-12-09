//! Thin wrappers around the `git` command. All functions block; call them off the UI thread.

use std::process::Command;

const MAX_TEXT: usize = 400_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// Status letter in the index (staged side), ' ' if none, '?' for untracked.
    pub index: char,
    /// Status letter in the working tree.
    pub work: char,
}

impl FileChange {
    pub fn staged(&self) -> bool {
        self.index != ' ' && self.index != '?'
    }
    pub fn unstaged(&self) -> bool {
        self.work != ' '
    }
    /// One letter to show: what kind of change this is overall.
    pub fn letter(&self) -> char {
        match (self.index, self.work) {
            ('?', _) => 'U',
            ('U', _) | (_, 'U') => '!',
            (i, ' ') => i,
            (_, w) => w,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Status {
    pub is_repo: bool,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<FileChange>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub graph: String,
    pub hash: String,
    pub refs: String,
    pub subject: String,
    pub author: String,
    pub date: String,
}

fn git(dir: &str) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_PAGER", "cat");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        c.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    c
}

/// Run git; Ok(stdout) on success, Err(stderr or stdout) on failure.
pub fn run(dir: &str, args: &[&str]) -> Result<String, String> {
    match git(dir).args(args).output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
            Err(if err.is_empty() { out } else { err })
        }
        Err(e) => Err(format!("could not run git: {e}")),
    }
}

/// Run git and return stdout whatever the exit code (for `diff --no-index`).
fn run_any(dir: &str, args: &[&str]) -> String {
    git(dir)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

pub fn status(dir: &str) -> Status {
    let Ok(out) = run(
        dir,
        &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"],
    ) else {
        return Status::default();
    };
    let mut st = Status {
        is_repo: true,
        ..Default::default()
    };
    let mut recs = out.split('\0');
    while let Some(rec) = recs.next() {
        if let Some(h) = rec.strip_prefix("# branch.head ") {
            st.branch = h.to_string();
        } else if let Some(u) = rec.strip_prefix("# branch.upstream ") {
            st.upstream = Some(u.to_string());
        } else if let Some(ab) = rec.strip_prefix("# branch.ab ") {
            for part in ab.split(' ') {
                if let Some(n) = part.strip_prefix('+') {
                    st.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix('-') {
                    st.behind = n.parse().unwrap_or(0);
                }
            }
        } else if rec.starts_with('#') || rec.is_empty() {
            continue;
        } else {
            let kind = rec.as_bytes()[0];
            let fields = match kind {
                b'1' => 9,
                b'2' => 10,
                b'u' => 11,
                _ => 0,
            };
            if fields > 0 {
                let parts: Vec<&str> = rec.splitn(fields, ' ').collect();
                if parts.len() == fields {
                    let xy: Vec<char> = parts[1].chars().collect();
                    let conv = |c: char| if c == '.' { ' ' } else { c };
                    st.files.push(FileChange {
                        path: parts[fields - 1].to_string(),
                        index: conv(xy[0]),
                        work: conv(xy[1]),
                    });
                }
                if kind == b'2' {
                    recs.next(); // original path of a rename
                }
            } else if let Some(p) = rec.strip_prefix("? ") {
                st.files.push(FileChange {
                    path: p.to_string(),
                    index: '?',
                    work: '?',
                });
            }
        }
    }
    st
}

fn cap(mut s: String) -> String {
    if s.len() > MAX_TEXT {
        let mut cut = MAX_TEXT;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n\n… (cut here: too long to show)\n");
    }
    s
}

pub fn diff_file(dir: &str, f: &FileChange) -> String {
    if f.index == '?' {
        if f.path.ends_with('/') {
            let list = run_any(dir, &["ls-files", "--others", "--exclude-standard", "--", &f.path]);
            return format!("New folder, not tracked yet:\n\n{list}");
        }
        return cap(run_any(dir, &["diff", "--no-index", "--", "/dev/null", &f.path]));
    }
    let text = match run(dir, &["diff", "HEAD", "--", &f.path]) {
        Ok(t) => t,
        // No commits yet: show staged + unstaged separately.
        Err(_) => {
            run_any(dir, &["diff", "--cached", "--", &f.path]) + &run_any(dir, &["diff", "--", &f.path])
        }
    };
    if text.trim().is_empty() {
        "(no text changes: mode change or binary file)".into()
    } else {
        cap(text)
    }
}

pub fn log(dir: &str) -> Vec<Commit> {
    let Ok(out) = run(
        dir,
        &[
            "log",
            "--graph",
            "--decorate=short",
            "--color=never",
            "-n",
            "300",
            "--pretty=format:%x1f%h%x1f%D%x1f%s%x1f%an%x1f%ar",
        ],
    ) else {
        return Vec::new();
    };
    out.lines()
        .filter_map(|line| {
            let mut parts = line.split('\x1f');
            let graph = parts.next()?.trim_end().to_string();
            let hash = parts.next()?.to_string();
            Some(Commit {
                graph,
                hash,
                refs: parts.next().unwrap_or("").to_string(),
                subject: parts.next().unwrap_or("").to_string(),
                author: parts.next().unwrap_or("").to_string(),
                date: parts.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

pub fn show(dir: &str, hash: &str) -> String {
    cap(run(dir, &["show", "--stat", "--patch", "--format=fuller", hash]).unwrap_or_else(|e| e))
}

pub fn stage(dir: &str, path: &str) -> Result<String, String> {
    run(dir, &["add", "-A", "--", path])
}

pub fn unstage(dir: &str, path: &str) -> Result<String, String> {
    run(dir, &["restore", "--staged", "--", path])
        .or_else(|_| run(dir, &["rm", "--cached", "-r", "-q", "--", path]))
}

pub fn stage_all(dir: &str) -> Result<String, String> {
    run(dir, &["add", "-A"])
}

pub fn commit(dir: &str, message: &str) -> Result<String, String> {
    run(dir, &["commit", "-m", message])
}

pub fn push(dir: &str, has_upstream: bool) -> Result<String, String> {
    if has_upstream {
        run(dir, &["push"])
    } else {
        run(dir, &["push", "-u", "origin", "HEAD"])
    }
}

pub fn pull(dir: &str) -> Result<String, String> {
    run(dir, &["pull", "--ff-only"])
}

/// Folder of the worktree Claude made for `claude -w <name>`, if it exists.
pub fn worktree_path(repo: &str, name: &str) -> Option<String> {
    let out = run(repo, &["worktree", "list", "--porcelain"]).ok()?;
    let paths: Vec<&str> = out
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .collect();
    let claude_style = format!("/.claude/worktrees/{name}");
    paths
        .iter()
        .find(|p| p.ends_with(&claude_style))
        .or_else(|| {
            paths
                .iter()
                .find(|p| std::path::Path::new(p).file_name().is_some_and(|f| f == name))
        })
        .map(|p| p.to_string())
}

/// Current branch name of a checkout, if it is one.
pub fn branch(dir: &str) -> Option<String> {
    run(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// What `git add` would stage: working tree vs index (VS Code's "Working Tree" view).
pub fn diff_worktree(dir: &str, f: &FileChange) -> String {
    if f.index == '?' {
        return diff_file(dir, f);
    }
    let t = run_any(dir, &["diff", "--", &f.path]);
    if t.trim().is_empty() { diff_file(dir, f) } else { cap(t) }
}

/// What is staged: index vs HEAD (VS Code's "Index" view).
pub fn diff_staged(dir: &str, path: &str) -> String {
    let t = run_any(dir, &["diff", "--cached", "--", path]);
    if t.trim().is_empty() { "(no text changes: mode change or binary file)".into() } else { cap(t) }
}
