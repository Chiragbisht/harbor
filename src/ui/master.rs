//! The two master chats (Code and General) and the `harbor ctl` control socket
//! they use to see, create and direct sessions. Sessions a master starts report
//! back to it when they finish the task it gave them.

use super::*;
use crate::model::{Master, Space};

pub(super) struct MasterView {
    pub(super) page: gtk::Box,
    pub(super) chat: Rc<chat::Chat>,
}

const CODE_GUIDE: &str = r#"# Harbor master chat (Code)

You coordinate the user's Claude Code sessions that run inside the Harbor app.
You do the planning and delegation; the sessions do the coding in their own repos.

Use the `harbor ctl` command (through Bash) to see and direct them:

- `harbor ctl list`: every session with its project, state (working / ready / waiting for you / not open), branch, account and view
- `harbor ctl projects`: the projects (repo folders) Harbor knows
- `harbor ctl read <session> [n]`: the last n messages and steps of a session (default 12)
- `harbor ctl send <session> <message>`: give a session a task or a follow-up (opens it if needed)
- `harbor ctl new <project> <name> [--worktree] [--account NAME] [--model ALIAS] -- <task>`: create a session and give it a task

When a session finishes a task you gave it, Harbor sends you a message starting with `[harbor]`
that includes its last reply. Check the result, then either follow up with `send`, start the next
step, or tell the user what's done. Don't answer those notes with chit-chat.

Guidelines:
- Check `harbor ctl list` before sending, and don't interrupt a session that is working unless the user asks.
- Pick the session whose project matches the work. Create a new one when none fits.
- Use `--worktree` for a new session when another session is already working in the same project, so they don't edit the same files.
- Write tasks the way you'd brief a colleague: goal, where to look, what done looks like.
- Quote session names that contain spaces.
- After assigning, tell the user in one or two lines what went where.
"#;

const GENERAL_GUIDE: &str = r#"# Harbor General agent

You are the user's general-purpose agent inside the Harbor app: research, writing, planning,
data work, admin tasks, anything that isn't tied to one code repo.

You can do work yourself, use your own subagents (the Task/Agent tool) for quick parallel
lookups, or start **sessions**: separate, full Claude Code agents that each work in their own
folder under ~/Harbor/<name>, in parallel, while the user can watch and talk to them.

Use sessions for bigger or longer pieces of work, for things that should run side by side, or
when the user will want to look at or continue that thread later. Do small things yourself.

`harbor ctl` (through Bash):

- `harbor ctl spawn <name> [--account NAME] [--model ALIAS] -- <task>`: start a new session in ~/Harbor/<name> and give it the task
- `harbor ctl list`: all sessions and their state (working / ready / waiting for you / not open)
- `harbor ctl read <session> [n]`: the last n messages and steps of a session
- `harbor ctl send <session> <message>`: follow up with a session

When a session finishes a task you gave it, Harbor sends you a message starting with `[harbor]`
with its last reply. Check the result; then start the next step, follow up, or combine the results
for the user. Don't answer those notes with chit-chat, and don't spawn sessions in a loop.

Guidelines:
- Name sessions short and clear (`flight-research`, `q4-report`). Quote names with spaces.
- Brief each session like a colleague: goal, constraints, what to produce and where to save it.
- Tell the user in a line or two what you started and why; report results when they come in.
"#;

fn master_dir(space: Space) -> std::path::PathBuf {
    match space {
        Space::Code => gtk::glib::user_data_dir().join("harbor").join("master"),
        Space::General => general_root(),
    }
}

/// Where General sessions keep their folders.
pub(super) fn general_root() -> std::path::PathBuf {
    gtk::glib::home_dir().join("Harbor")
}

pub(crate) fn socket_path() -> std::path::PathBuf {
    // HARBOR_SOCKET lets a test copy run next to the real one without taking its socket.
    std::env::var_os("HARBOR_SOCKET")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| gtk::glib::user_runtime_dir().join("harbor.sock"))
}

/// `harbor ctl ...`: send one command to the running app and print its answer.
pub(crate) fn run_client(args: &[String]) -> i32 {
    use std::io::{Read, Write};
    let Ok(mut s) = std::os::unix::net::UnixStream::connect(socket_path()) else {
        eprintln!("Harbor is not running. Open Harbor first.");
        return 1;
    };
    // Which master is asking (set in the master chats' environment), so new sessions report back to it.
    let from = std::env::var("HARBOR_PARENT").unwrap_or_default();
    let line = serde_json::json!({"args": args, "from": from}).to_string();
    if s.write_all(format!("{line}\n").as_bytes()).is_err() {
        eprintln!("Could not talk to Harbor.");
        return 1;
    }
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    print!("{out}");
    if out.starts_with("Error:") { 1 } else { 0 }
}

fn space_key(space: Space) -> &'static str {
    match space {
        Space::Code => "code",
        Space::General => "general",
    }
}

impl App {
    fn master_cfg(&self, space: Space) -> Master {
        let existing = {
            let st = self.state.borrow();
            match space {
                Space::Code => st.master.clone(),
                Space::General => st.general_master.clone(),
            }
        };
        if let Some(m) = existing {
            return m;
        }
        let account = self
            .state
            .borrow()
            .sessions
            .last()
            .map(|s| s.account.clone())
            .unwrap_or_else(|| "main".into());
        let m = Master {
            id: model::new_id(),
            account,
            mode: Some("auto".into()),
            model: None,
            effort: None,
        };
        {
            let mut st = self.state.borrow_mut();
            match space {
                Space::Code => st.master = Some(m.clone()),
                Space::General => st.general_master = Some(m.clone()),
            }
        }
        self.save();
        m
    }

    /// The master chat for a space, created (and started) if needed, without showing it.
    pub(super) fn master_chat(self: &Rc<Self>, space: Space) -> Rc<chat::Chat> {
        if let Some(mv) = self.masters.borrow().get(&space) {
            return mv.chat.clone();
        }
        let dir = master_dir(space);
        let _ = std::fs::create_dir_all(&dir);
        let guide = dir.join("CLAUDE.md");
        if !guide.exists() {
            let _ = std::fs::write(&guide, if space == Space::Code { CODE_GUIDE } else { GENERAL_GUIDE });
        }
        let m = self.master_cfg(space);
        let page = vbox(0, &[]);
        let crumbs = hbox(8, &["crumbs"]);
        let (title, sub) = match space {
            Space::Code => ("Master chat", "plans work and hands tasks to your code sessions"),
            Space::General => ("General agent", "does tasks itself or starts sessions to work in parallel"),
        };
        crumbs.append(&label(title, &["crumb"]));
        crumbs.append(&label(sub, &["crumb-dim"]));
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        crumbs.append(&spacer);
        let acc = label(&m.account, &["tag"]);
        acc.set_valign(gtk::Align::Center);
        crumbs.append(&acc);
        let wa = self.weak();
        let make_spec: Rc<dyn Fn(&chat::Prefs) -> chat::Spec> = Rc::new(move |p| {
            wa.upgrade().map(|a| a.master_spec(space, p)).unwrap_or(chat::Spec {
                argv: vec!["false".into()],
                cwd: "/".into(),
                set_env: vec![],
                unset_env: vec![],
            })
        });
        let wa = self.weak();
        let on_event: Rc<dyn Fn(chat::ChatEvent)> = Rc::new(move |e| {
            if let Some(a) = wa.upgrade() {
                a.on_master_event(space, e);
            }
        });
        let wa = self.weak();
        let on_prefs: Rc<dyn Fn(&chat::Prefs)> = Rc::new(move |p| {
            if let Some(a) = wa.upgrade() {
                {
                    let mut st = a.state.borrow_mut();
                    let m = match space {
                        Space::Code => st.master.as_mut(),
                        Space::General => st.general_master.as_mut(),
                    };
                    if let Some(m) = m {
                        m.mode = p.mode.clone();
                        m.model = p.model.clone();
                        m.effort = p.effort.clone();
                    }
                    st.default_mode = p.mode.clone();
                    st.default_model = p.model.clone();
                    st.default_effort = p.effort.clone();
                }
                a.save();
            }
        });
        let prefs = self.prefs_for(&m.account, m.mode.clone(), m.model.clone(), m.effort.clone());
        let c = chat::Chat::new(prefs, make_spec, on_event, on_prefs);
        match space {
            Space::Code => c.set_texts(
                "Tell the master what needs doing across your projects",
                "Plan work here and the master hands it to your code sessions.\nTry: \"Have the api session add rate limiting, then ask the web session to update the docs page\"",
            ),
            Space::General => c.set_texts(
                "Ask anything, or give the agent a job",
                "Your general agent. It can do things itself, use helper agents,\nor start sessions that work in parallel and report back.\nTry: \"Research three CRM tools for a 5-person sales team and compare them in a table\"",
            ),
        }
        page.append(&crumbs);
        page.append(&c.root);
        c.root.set_vexpand(true);
        self.stack.add_named(&page, Some(&format!("master-{}", space_key(space))));
        let acc = model::account(&m.account);
        if let Some(path) = model::transcript_path(&acc, &m.id) {
            let wc = Rc::downgrade(&c);
            spawn_git(move || chat::load_history(path), move |items| {
                if let Some(c) = wc.upgrade() {
                    c.add_history(items);
                }
            });
        }
        c.start();
        self.masters.borrow_mut().insert(space, MasterView { page, chat: c.clone() });
        self.refresh_usage(&m.account, false);
        c
    }

    /// Show the master chat of the space the sidebar is in.
    pub(super) fn open_master(self: &Rc<Self>) {
        let space = self.space.get();
        let c = self.master_chat(space);
        self.rebuilding.set(true);
        self.list.unselect_all();
        self.rebuilding.set(false);
        *self.selected.borrow_mut() = None;
        self.master_row.add_css_class("active");
        self.mark_active_tab();
        self.git.show_none();
        if let Some(mv) = self.masters.borrow().get(&space) {
            self.stack.set_visible_child(&mv.page);
        }
        c.focus();
        self.update_master_dot();
    }

    pub(super) fn update_master_dot(&self) {
        let run = self.master_runs.borrow().get(&self.space.get()).copied();
        set_dot(&self.master_dot, run);
    }

    fn master_spec(&self, space: Space, prefs: &chat::Prefs) -> chat::Spec {
        let m = self.master_cfg(space);
        let acc = model::account(&m.account);
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        let mut argv: Vec<String> = [
            shell.as_str(),
            "-lc",
            "exec \"$@\"",
            "claude",
            "claude",
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--permission-prompt-tool",
            "stdio",
            "--include-partial-messages",
            "--setting-sources=user,project,local",
            "--settings",
            "{}",
            "--allowedTools",
            "Bash(harbor ctl:*)",
            "-n",
            if space == Space::Code { "Harbor master" } else { "Harbor general agent" },
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        argv.extend(["--permission-mode".into(), prefs.mode.clone().unwrap_or_else(|| "auto".into())]);
        if let Some(x) = &prefs.model {
            argv.extend(["--model".into(), x.clone()]);
        }
        if let Some(x) = &prefs.effort {
            argv.extend(["--effort".into(), x.clone()]);
        }
        if model::transcript_exists(&acc, &m.id) {
            argv.extend(["--resume".into(), m.id.clone()]);
        } else {
            argv.extend(["--session-id".into(), m.id.clone()]);
        }
        let mut set_env = vec![("HARBOR_PARENT".to_string(), space_key(space).to_string())];
        let mut unset_env = vec!["CLAUDECODE".to_string(), "CLAUDE_CODE_ENTRYPOINT".to_string()];
        match &acc.dir {
            Some(d) => set_env.push(("CLAUDE_CONFIG_DIR".to_string(), d.display().to_string())),
            None => unset_env.push("CLAUDE_CONFIG_DIR".to_string()),
        }
        chat::Spec {
            argv,
            cwd: master_dir(space).to_string_lossy().to_string(),
            set_env,
            unset_env,
        }
    }

    fn on_master_event(&self, space: Space, e: chat::ChatEvent) {
        let viewing = self.window.is_active() && self.space.get() == space && self.master_row.has_css_class("active");
        if let chat::ChatEvent::Usage(info) = &e {
            if let Some(u) = crate::usage::from_event(info) {
                self.update_usage(&self.master_cfg(space).account, u);
            }
            return;
        }
        let run = match e {
            chat::ChatEvent::Usage(_) => return,
            chat::ChatEvent::Working => Run::Working,
            chat::ChatEvent::NeedsYou => Run::NeedsYou,
            chat::ChatEvent::Idle(worked) => {
                if !viewing && worked > Duration::from_secs(5) {
                    let who = if space == Space::Code { "Master chat" } else { "General agent" };
                    let n = gio::Notification::new(&format!("{who} is waiting for you"));
                    n.set_body(Some("Claude finished in Harbor"));
                    self.gapp.send_notification(Some(&format!("harbor-master-{}", space_key(space))), &n);
                }
                if viewing { Run::Idle } else { Run::NeedsYou }
            }
            chat::ChatEvent::Exited => Run::Idle,
        };
        self.master_runs.borrow_mut().insert(space, run);
        self.update_master_dot();
    }

    /// A session a master started has finished that master's task: tell the master.
    pub(super) fn report_to_master(self: &Rc<Self>, id: &str, worked: Duration) {
        let Some(s) = self.state.borrow().session(id).cloned() else { return };
        let Some(space) = s.parent else { return };
        let Some(l) = self.live.borrow().get(id).cloned() else { return };
        let Some(c) = &l.chat else { return };
        if !c.take_external() {
            return;
        }
        let mut reply = c.last_reply();
        if reply.chars().count() > 1500 {
            reply = reply.chars().take(1500).collect::<String>() + "…";
        }
        let secs = worked.as_secs();
        let took = if secs < 60 { format!("{secs}s") } else { format!("{}m {}s", secs / 60, secs % 60) };
        let note = format!(
            "[harbor] Session \"{}\" finished the task you gave it ({took}). Its last reply:\n\n{}\n\n(Use `harbor ctl read \"{}\"` for the full history or `harbor ctl send` to follow up.)",
            s.name,
            if reply.trim().is_empty() { "(no text reply)" } else { reply.trim() },
            s.name
        );
        let master = self.master_chat(space);
        let from = format!("From session {}", s.name);
        glib::idle_add_local_once(move || master.send_note(&note, &from));
    }

    // ---------- control socket ----------

    pub(super) fn start_ctl_server(self: &Rc<Self>) {
        let path = socket_path();
        let _ = std::fs::remove_file(&path);
        let service = gio::SocketService::new();
        let addr = gio::UnixSocketAddress::new(&path);
        if service
            .add_address(&addr, gio::SocketType::Stream, gio::SocketProtocol::Default, None::<&glib::Object>)
            .is_err()
        {
            return;
        }
        let w = self.weak();
        service.connect_incoming(move |_, conn, _| {
            let conn = conn.clone();
            let w = w.clone();
            glib::spawn_future_local(async move {
                let input = gio::DataInputStream::new(&conn.input_stream());
                let line = input.read_line_utf8_future(glib::Priority::DEFAULT).await.ok().flatten();
                let v: serde_json::Value = line
                    .and_then(|l| serde_json::from_str(&l).ok())
                    .unwrap_or(serde_json::Value::Null);
                // Older clients send a bare array of arguments.
                let (args, from) = match &v {
                    serde_json::Value::Array(_) => (v.clone(), String::new()),
                    _ => (v["args"].clone(), v["from"].as_str().unwrap_or("").to_string()),
                };
                let args: Vec<String> = serde_json::from_value(args).unwrap_or_default();
                let from = match from.as_str() {
                    "code" => Some(Space::Code),
                    "general" => Some(Space::General),
                    _ => None,
                };
                let reply = match w.upgrade() {
                    Some(a) => a.ctl(&args, from),
                    None => "Error: Harbor is closing\n".into(),
                };
                let out = conn.output_stream();
                let _ = out.write_all_future(reply.into_bytes(), glib::Priority::DEFAULT).await;
                let _ = conn.close_future(glib::Priority::DEFAULT).await;
            });
            true
        });
        service.start();
        *self.ctl.borrow_mut() = Some(service);
    }

    fn find_session(&self, key: &str) -> Result<Session, String> {
        let st = self.state.borrow();
        let k = key.to_lowercase();
        if let Some(s) = st.sessions.iter().find(|s| s.name.to_lowercase() == k) {
            return Ok(s.clone());
        }
        if let Some(s) = st.sessions.iter().find(|s| s.id.starts_with(key)) {
            return Ok(s.clone());
        }
        let hits: Vec<&Session> = st.sessions.iter().filter(|s| s.name.to_lowercase().contains(&k)).collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(format!("Error: no session called \"{key}\". Run `harbor ctl list`.")),
            _ => Err(format!("Error: \"{key}\" matches several sessions; use the full name.")),
        }
    }

    fn state_word(&self, id: &str) -> &'static str {
        match self.live.borrow().get(id).map(|l| l.run.get()) {
            Some(Run::Working) => "working",
            Some(Run::Idle) => "ready",
            Some(Run::NeedsYou) => "waiting for you",
            Some(Run::Exited) => "stopped",
            None => "not open",
        }
    }

    /// Make a General session in its own folder under ~/Harbor; returns its id.
    pub(super) fn create_general_session(
        self: &Rc<Self>,
        name: &str,
        account: &str,
        kind: Kind,
        view: model::View,
        model_alias: Option<String>,
        parent: Option<Space>,
    ) -> String {
        let root = general_root();
        let base = model::slug(name);
        let mut folder = root.join(&base);
        let mut n = 2;
        while self.state.borrow().projects.iter().any(|p| p.path == folder.to_string_lossy()) {
            folder = root.join(format!("{base}-{n}"));
            n += 1;
        }
        let _ = std::fs::create_dir_all(&folder);
        let path = folder.to_string_lossy().to_string();
        let p = Project {
            id: model::new_id(),
            name: base_name(&path),
            path,
            last_account: Some(account.to_string()),
            space: Space::General,
        };
        let id = model::new_id();
        let s = Session {
            id: id.clone(),
            project_id: p.id.clone(),
            name: name.to_string(),
            kind,
            account: account.to_string(),
            worktree: None,
            last_active: model::now_secs(),
            view,
            mode: None,
            model: model_alias,
            effort: None,
            terminals: Vec::new(),
            parent,
            conversation: None,
        };
        {
            let mut st = self.state.borrow_mut();
            st.projects.push(p);
            st.sessions.push(s);
        }
        self.save();
        self.rebuild_sidebar();
        id
    }

    pub(super) fn ctl(self: &Rc<Self>, args: &[String], from: Option<Space>) -> String {
        let cmd = args.first().map(String::as_str).unwrap_or("help");
        match cmd {
            "list" => {
                let st = self.state.borrow();
                let branches = self.branches.borrow();
                let line = |s: &Session, extra: String| {
                    format!(
                        "  - \"{}\"  state={}  account={}  view={}{}\n",
                        s.name,
                        self.state_word(&s.id),
                        s.account,
                        if s.kind == Kind::Shell { "shell" } else if s.view == model::View::Chat { "chat" } else { "terminal" },
                        extra,
                    )
                };
                let home = gtk::glib::home_dir().to_string_lossy().to_string();
                let mut out = String::from("Code projects:\n");
                for p in st.projects.iter().filter(|p| p.space == Space::Code) {
                    let sessions: Vec<&Session> = st.sessions.iter().filter(|s| s.project_id == p.id).collect();
                    if sessions.is_empty() && p.path == home {
                        continue;
                    }
                    out.push_str(&format!("{}  ({})\n", p.name, p.path));
                    for s in sessions {
                        let mut extra = format!("  branch={}", branches.get(&s.id).map(String::as_str).unwrap_or("?"));
                        if s.worktree.is_some() {
                            extra.push_str("  worktree=yes");
                        }
                        out.push_str(&line(s, extra));
                    }
                }
                out.push_str("\nGeneral sessions (each in its own folder):\n");
                let mut any = false;
                for p in st.projects.iter().filter(|p| p.space == Space::General) {
                    for s in st.sessions.iter().filter(|s| s.project_id == p.id) {
                        any = true;
                        let by = match s.parent {
                            Some(Space::General) => "  started_by=general agent",
                            Some(Space::Code) => "  started_by=master",
                            None => "",
                        };
                        out.push_str(&line(s, format!("  folder={}{by}", p.path)));
                    }
                }
                if !any {
                    out.push_str("  (none)\n");
                }
                out
            }
            "projects" => self
                .state
                .borrow()
                .projects
                .iter()
                .filter(|p| p.space == Space::Code)
                .map(|p| format!("{}  ({})\n", p.name, p.path))
                .collect(),
            "read" => {
                let Some(key) = args.get(1) else { return "Error: usage: harbor ctl read <session> [n]\n".into() };
                let s = match self.find_session(key) {
                    Ok(s) => s,
                    Err(e) => return e + "\n",
                };
                let n: usize = args.get(2).and_then(|x| x.parse().ok()).unwrap_or(12);
                let acc = model::account(&s.account);
                let Some(path) = model::transcript_path(&acc, &s.id) else {
                    return format!("\"{}\" ({}) has no messages yet.\n", s.name, self.state_word(&s.id));
                };
                let items = chat::load_history(path);
                let mut lines: Vec<String> = Vec::new();
                for it in items {
                    let line = match it {
                        chat::Past::User(t) => format!("user: {t}"),
                        chat::Past::Text(t) => format!("claude: {t}"),
                        chat::Past::Tool { name, input, .. } => {
                            let (verb, target) = chat::summary(&name, &input);
                            format!("step: {verb} {target}")
                        }
                        chat::Past::ToolDone { error: true, text, .. } => format!("step failed: {}", first_line(&text)),
                        chat::Past::ToolDone { .. } => continue,
                    };
                    let mut line: String = line.chars().take(600).collect();
                    if line.len() >= 600 {
                        line.push('…');
                    }
                    lines.push(line);
                }
                let start = lines.len().saturating_sub(n);
                format!(
                    "\"{}\" is {}. Last {} entries:\n{}\n",
                    s.name,
                    self.state_word(&s.id),
                    lines.len() - start,
                    lines[start..].join("\n")
                )
            }
            "send" => {
                if args.len() < 3 {
                    return "Error: usage: harbor ctl send <session> <message>\n".into();
                }
                let s = match self.find_session(&args[1]) {
                    Ok(s) => s,
                    Err(e) => return e + "\n",
                };
                // A master following up on a session should hear back when it's done.
                if from.is_some() && s.parent != from {
                    if let Some(x) = self.state.borrow_mut().sessions.iter_mut().find(|x| x.id == s.id) {
                        x.parent = from;
                    }
                    self.save();
                }
                let text = args[2..].join(" ");
                self.deliver(&s.id, &text, from);
                format!("Sent to \"{}\".\n", s.name)
            }
            "spawn" => {
                let mut rest = args[1..].iter();
                let Some(name) = rest.next() else {
                    return "Error: usage: harbor ctl spawn <name> [--account A] [--model M] -- <task>\n".into();
                };
                let (mut account, mut model_alias, mut task, mut in_task) = (None, None, Vec::new(), false);
                let mut it = rest.cloned().collect::<Vec<_>>().into_iter();
                while let Some(a) = it.next() {
                    if in_task {
                        task.push(a);
                        continue;
                    }
                    match a.as_str() {
                        "--account" => account = it.next(),
                        "--model" => model_alias = it.next(),
                        "--" => in_task = true,
                        _ => task.push(a),
                    }
                }
                let parent = from.unwrap_or(Space::General);
                let account = account.unwrap_or_else(|| self.master_cfg(parent).account);
                let id = self.create_general_session(name, &account, Kind::Claude, model::View::Chat, model_alias, Some(parent));
                let task = task.join(" ");
                if task.trim().is_empty() {
                    self.start_session(&id);
                } else {
                    self.deliver(&id, &task, Some(parent));
                }
                let folder = {
                    let st = self.state.borrow();
                    st.session(&id)
                        .and_then(|s| st.project(&s.project_id))
                        .map(|p| p.path.clone())
                        .unwrap_or_default()
                };
                format!(
                    "Started \"{name}\" in {folder}{}. It will report back here when it finishes.\n",
                    if task.trim().is_empty() { "" } else { " with the task" }
                )
            }
            "new" => {
                let mut rest = args[1..].iter();
                let (Some(project), Some(name)) = (rest.next(), rest.next()) else {
                    return "Error: usage: harbor ctl new <project> <name> [--worktree] [--account A] [--model M] -- <task>\n".into();
                };
                let pid = {
                    let st = self.state.borrow();
                    let k = project.to_lowercase();
                    let code = || st.projects.iter().filter(|p| p.space == Space::Code);
                    code()
                        .find(|p| p.name.to_lowercase() == k)
                        .or_else(|| code().find(|p| p.name.to_lowercase().contains(&k)))
                        .map(|p| (p.id.clone(), p.last_account.clone()))
                };
                let Some((pid, last_acc)) = pid else {
                    return format!("Error: no project called \"{project}\". Run `harbor ctl projects`.\n");
                };
                let (mut worktree, mut account, mut model_alias, mut task) = (false, last_acc, None, Vec::new());
                let mut in_task = false;
                let mut it = rest.cloned().collect::<Vec<_>>().into_iter();
                while let Some(a) = it.next() {
                    if in_task {
                        task.push(a);
                        continue;
                    }
                    match a.as_str() {
                        "--worktree" => worktree = true,
                        "--account" => account = it.next(),
                        "--model" => model_alias = it.next(),
                        "--" => in_task = true,
                        _ => task.push(a),
                    }
                }
                let id = model::new_id();
                let s = Session {
                    id: id.clone(),
                    project_id: pid,
                    name: name.clone(),
                    kind: Kind::Claude,
                    account: account.unwrap_or_else(|| "main".into()),
                    worktree: worktree.then(|| format!("{}-{}", model::slug(name), &id[..4])),
                    last_active: model::now_secs(),
                    view: model::View::Chat,
                    mode: None,
                    model: model_alias,
                    effort: None,
                    terminals: Vec::new(),
                    parent: from,
                    conversation: None,
                };
                self.state.borrow_mut().sessions.push(s);
                self.save();
                self.rebuild_sidebar();
                let task = task.join(" ");
                if task.trim().is_empty() {
                    self.start_session(&id);
                } else {
                    self.deliver(&id, &task, from);
                }
                format!("Created \"{name}\"{}.\n", if task.trim().is_empty() { "" } else { " and gave it the task" })
            }
            _ => "harbor ctl list | projects | read <session> [n] | send <session> <message> | spawn <name> [--account A] [--model M] -- <task> | new <project> <name> [--worktree] [--account A] [--model M] -- <task>\n".into(),
        }
    }

    /// Hand a message to a session, opening it in the background if needed.
    fn deliver(self: &Rc<Self>, id: &str, text: &str, from: Option<Space>) {
        if !self.live.borrow().contains_key(id) {
            self.start_session(id);
        }
        let Some(l) = self.live.borrow().get(id).cloned() else { return };
        let label = match from {
            Some(Space::General) => "From general agent",
            _ => "From master chat",
        };
        if let Some(c) = &l.chat {
            c.send_external(text, label);
        } else if let Some(t) = &l.term {
            t.feed_child(text.as_bytes());
            let t = t.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || t.feed_child(b"\r"));
        }
        self.refresh_dots();
    }
}
