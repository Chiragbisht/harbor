//! Chat view: drives `claude` over its stream-json stdio protocol and renders the
//! conversation natively (messages, tool steps, permission cards) with an input bar.

use super::*;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Ask,
    Edits,
    Auto,
    Plan,
}

impl Mode {
    pub(super) const ALL: [Mode; 4] = [Mode::Ask, Mode::Edits, Mode::Auto, Mode::Plan];
    pub(super) fn flag(self) -> &'static str {
        match self {
            Mode::Ask => "default",
            Mode::Edits => "acceptEdits",
            Mode::Auto => "auto",
            Mode::Plan => "plan",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Mode::Ask => "Ask before acting",
            Mode::Edits => "Accept edits",
            Mode::Auto => "Auto",
            Mode::Plan => "Plan only",
        }
    }
    pub(super) fn from_flag(s: &str) -> Mode {
        Mode::ALL.into_iter().find(|m| m.flag() == s).unwrap_or(Mode::Auto)
    }
}

/// What the user picked in the input bar; persisted per session.
#[derive(Clone, Debug, Default)]
pub(super) struct Prefs {
    pub(super) mode: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

#[derive(Clone, Debug)]
struct ModelInfo {
    value: String,
    name: String,
    efforts: Vec<String>,
}

const EFFORTS: [(&str, &str); 6] = [
    ("", "Effort auto"),
    ("low", "Low effort"),
    ("medium", "Medium effort"),
    ("high", "High effort"),
    ("xhigh", "Extra high effort"),
    ("max", "Max effort"),
];

struct TaskRow {
    row: gtk::Box,
    state: gtk::Stack,
    title: gtk::Label,
    last: gtk::Label,
}

pub(super) enum ChatEvent {
    Working,
    Idle(Duration),
    NeedsYou,
    Exited,
    /// Claude Code reported the account's limits (rate_limit_info).
    Usage(Value),
}

/// One "5h ▬▬▬ 74%" meter in the input bar.
struct Meter {
    root: gtk::Box,
    bar: gtk::LevelBar,
    pct: gtk::Label,
}

fn meter(name: &str) -> Meter {
    let root = hbox(6, &["limit"]);
    root.set_valign(gtk::Align::Center);
    let n = label(name, &["limit-name"]);
    let bar = gtk::LevelBar::new();
    bar.add_css_class("limit-bar");
    bar.set_min_value(0.0);
    bar.set_max_value(1.0);
    for o in [gtk::LEVEL_BAR_OFFSET_LOW, gtk::LEVEL_BAR_OFFSET_HIGH, gtk::LEVEL_BAR_OFFSET_FULL] {
        bar.remove_offset_value(Some(o));
    }
    bar.set_size_request(72, -1);
    bar.set_valign(gtk::Align::Center);
    let pct = label("", &["limit-pct"]);
    root.append(&n);
    root.append(&bar);
    root.append(&pct);
    root.set_visible(false);
    Meter { root, bar, pct }
}

/// How to launch `claude` for this session (recomputed on every start).
pub(super) struct Spec {
    pub(super) argv: Vec<String>,
    pub(super) cwd: String,
    pub(super) set_env: Vec<(String, String)>,
    pub(super) unset_env: Vec<String>,
}

struct ToolRow {
    status: gtk::Stack,
    detail: gtk::Label,
    input_text: String,
    /// What a helper agent started by this step is doing.
    sub: gtk::Box,
}

struct Block {
    holder: gtk::Box,
    text: String,
    dirty: bool,
}

pub(super) struct Chat {
    pub(super) root: gtk::Box,
    msgs: gtk::Box,
    history: gtk::Box,
    scroll: gtk::ScrolledWindow,
    input: gtk::TextView,
    placeholder: gtk::Label,
    send_btn: gtk::Button,
    stop_btn: gtk::Button,
    mode_dd: gtk::DropDown,
    model_dd: gtk::DropDown,
    effort_dd: gtk::DropDown,
    models: RefCell<Vec<ModelInfo>>,
    updating: Cell<bool>,
    tasks_box: gtk::Box,
    tasks_list: gtk::Box,
    tasks: RefCell<HashMap<String, TaskRow>>,
    from_label: RefCell<Option<String>>,
    /// The current turn was started by a master chat (so it should hear back).
    external: Cell<bool>,
    last_reply: RefCell<String>,
    status: gtk::Label,
    spinner: gtk::Spinner,
    five: Meter,
    week: Meter,
    proc: RefCell<Option<gio::Subprocess>>,
    stdin: RefCell<Option<gio::OutputStream>>,
    queue: RefCell<VecDeque<String>>,
    writing: Cell<bool>,
    req_n: Cell<u64>,
    busy: Cell<bool>,
    turn_started: Cell<Option<Instant>>,
    blocks: RefCell<HashMap<u64, Block>>,
    thinking: RefCell<Option<gtk::Box>>,
    tools: RefCell<HashMap<String, ToolRow>>,
    cards: RefCell<HashMap<String, gtk::Box>>,
    restart_when_idle: Cell<bool>,
    model: RefCell<String>,
    stderr_tail: RefCell<VecDeque<String>>,
    make_spec: Rc<dyn Fn(&Prefs) -> Spec>,
    on_event: Rc<dyn Fn(ChatEvent)>,
    on_prefs: Rc<dyn Fn(&Prefs)>,
}

// ---------- markdown → widgets ----------

fn escape(s: &str) -> String {
    glib::markup_escape_text(s).to_string()
}

/// Inline markdown (bold, code, links) for one line → Pango markup.
fn inline(line: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = line.chars().collect();
    let (mut i, mut bold, mut code) = (0, false, false);
    while i < chars.len() {
        let c = chars[i];
        if c == '`' {
            out.push_str(if code { "</span>" } else { "<span font_family=\"JetBrains Mono, monospace\" background=\"#232325\" size=\"92%\">" });
            code = !code;
            i += 1;
            continue;
        }
        if !code && c == '*' && chars.get(i + 1) == Some(&'*') {
            out.push_str(if bold { "</b>" } else { "<b>" });
            bold = !bold;
            i += 2;
            continue;
        }
        if !code && c == '[' {
            // [text](url)
            let rest: String = chars[i..].iter().collect();
            if let Some(close) = rest.find("](")
                && let Some(end) = rest[close + 2..].find(')')
            {
                let text = &rest[1..close];
                let url = &rest[close + 2..close + 2 + end];
                if url.starts_with("http") || url.starts_with('/') || url.starts_with("file:") {
                    out.push_str(&format!("<a href=\"{}\">{}</a>", escape(url), escape(text)));
                    i += close + 2 + end + 1;
                    continue;
                }
            }
        }
        out.push_str(&escape(&c.to_string()));
        i += 1;
    }
    if code {
        out.push_str("</span>");
    }
    if bold {
        out.push_str("</b>");
    }
    out
}

fn text_label(markup: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(None);
    l.set_markup(markup);
    l.set_wrap(true);
    l.set_wrap_mode(pango::WrapMode::WordChar);
    l.set_xalign(0.0);
    l.set_selectable(true);
    l.set_max_width_chars(100);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

pub(super) fn render_markdown(holder: &gtk::Box, text: &str) {
    while let Some(c) = holder.first_child() {
        holder.remove(&c);
    }
    let mut para: Vec<String> = Vec::new();
    let flush = |para: &mut Vec<String>, holder: &gtk::Box| {
        if !para.is_empty() {
            holder.append(&text_label(&para.join("\n"), &["md"]));
            para.clear();
        }
    };
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        if t.starts_with("```") {
            flush(&mut para, holder);
            let mut code = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                code.push(l);
            }
            let block = vbox(0, &["code-block"]);
            let l = label(&code.join("\n"), &["mono"]);
            l.set_selectable(true);
            l.set_wrap(true);
            l.set_wrap_mode(pango::WrapMode::Char);
            block.append(&l);
            holder.append(&block);
        } else if t.is_empty() {
            flush(&mut para, holder);
        } else if let Some(h) = t.strip_prefix("### ").or(t.strip_prefix("## ")).or(t.strip_prefix("# ")) {
            flush(&mut para, holder);
            holder.append(&text_label(&inline(h), &["md-h"]));
        } else if t.starts_with('|') {
            // Tables stay monospaced so columns line up.
            para.push(format!("<span font_family=\"JetBrains Mono, monospace\" size=\"92%\">{}</span>", escape(line)));
        } else if let Some(item) = t.strip_prefix("- ").or(t.strip_prefix("* ")) {
            let indent = "    ".repeat((line.len() - t.len()) / 2);
            para.push(format!("{indent}•  {}", inline(item)));
        } else {
            para.push(inline(line));
        }
    }
    flush(&mut para, holder);
}

// ---------- tool summaries ----------

fn tool_icon(name: &str) -> &'static str {
    match name {
        "Bash" | "BashOutput" | "KillShell" => "utilities-terminal-symbolic",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "document-edit-symbolic",
        "Read" => "document-open-symbolic",
        "Glob" | "Grep" | "WebSearch" | "ToolSearch" => "system-search-symbolic",
        "WebFetch" => "web-browser-symbolic",
        "TodoWrite" => "view-list-bullet-symbolic",
        "Task" | "Agent" => "system-run-symbolic",
        _ => "applications-system-symbolic",
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

fn tool_summary(name: &str, input: &Value) -> (String, String) {
    let file = |k: &str| base_name(s(input, k));
    match name {
        "Bash" => ("Run".into(), s(input, "command").lines().next().unwrap_or("").to_string()),
        "Read" => ("Read".into(), file("file_path")),
        "Edit" | "MultiEdit" => ("Edit".into(), file("file_path")),
        "Write" => ("Write".into(), file("file_path")),
        "NotebookEdit" => ("Edit notebook".into(), file("notebook_path")),
        "Glob" => ("Find files".into(), s(input, "pattern").into()),
        "Grep" => ("Search".into(), s(input, "pattern").into()),
        "WebFetch" => ("Fetch".into(), s(input, "url").into()),
        "WebSearch" => ("Web search".into(), s(input, "query").into()),
        "TodoWrite" => ("Update plan".into(), String::new()),
        "Task" | "Agent" => ("Agent".into(), s(input, "description").into()),
        other => (other.to_string(), String::new()),
    }
}

pub(super) fn summary(name: &str, input: &Value) -> (String, String) {
    tool_summary(name, input)
}

fn tool_detail(name: &str, input: &Value) -> String {
    match name {
        "Bash" => s(input, "command").to_string(),
        "Edit" => {
            let mut out = format!("{}\n", s(input, "file_path"));
            for l in s(input, "old_string").lines().take(40) {
                out.push_str(&format!("- {l}\n"));
            }
            for l in s(input, "new_string").lines().take(40) {
                out.push_str(&format!("+ {l}\n"));
            }
            out
        }
        "Write" => format!("{}\n{}", s(input, "file_path"), s(input, "content").lines().take(40).collect::<Vec<_>>().join("\n")),
        "TodoWrite" => input
            .get("todos")
            .and_then(|t| t.as_array())
            .map(|t| {
                t.iter()
                    .map(|i| {
                        let mark = match s(i, "status") {
                            "completed" => "[x]",
                            "in_progress" => "[~]",
                            _ => "[ ]",
                        };
                        format!("{mark} {}", s(i, "content"))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        _ => serde_json::to_string_pretty(input).unwrap_or_default(),
    }
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(t) => t.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| i.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn short(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: String = lines.iter().take(max_lines).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > max_lines {
        out.push_str(&format!("\n… {} more lines", lines.len() - max_lines));
    }
    if out.len() > 8000 {
        let mut cut = 8000;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push('…');
    }
    out
}

/// Past messages of a resumed session, read from Claude's transcript file.
pub(super) enum Past {
    User(String),
    Text(String),
    Tool { id: String, name: String, input: Value },
    ToolDone { id: String, error: bool, text: String },
}

pub(super) fn load_history(path: PathBuf) -> Vec<Past> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v.get("isMeta").and_then(|m| m.as_bool()) == Some(true)
            || v.get("isSidechain").and_then(|m| m.as_bool()) == Some(true)
        {
            continue;
        }
        let kind = s(&v, "type");
        let content = &v["message"]["content"];
        match kind {
            "user" => match content {
                Value::String(t) => {
                    if !t.starts_with('<') {
                        out.push(Past::User(t.clone()));
                    }
                }
                Value::Array(items) => {
                    for i in items {
                        match s(i, "type") {
                            "text" => {
                                let t = s(i, "text");
                                if !t.starts_with('<') && !t.starts_with("[Request interrupted") {
                                    out.push(Past::User(t.to_string()));
                                }
                            }
                            "tool_result" => out.push(Past::ToolDone {
                                id: s(i, "tool_use_id").into(),
                                error: i.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false),
                                text: result_text(&i["content"]),
                            }),
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
            "assistant" => {
                for i in content.as_array().into_iter().flatten() {
                    match s(i, "type") {
                        "text" => out.push(Past::Text(s(i, "text").into())),
                        "tool_use" => out.push(Past::Tool {
                            id: s(i, "id").into(),
                            name: s(i, "name").into(),
                            input: i["input"].clone(),
                        }),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // Only the recent part, to keep opening fast.
    let keep = out.len().saturating_sub(400);
    out.split_off(keep)
}

impl Chat {
    pub(super) fn new(
        prefs: Prefs,
        make_spec: Rc<dyn Fn(&Prefs) -> Spec>,
        on_event: Rc<dyn Fn(ChatEvent)>,
        on_prefs: Rc<dyn Fn(&Prefs)>,
    ) -> Rc<Chat> {
        let mode = Mode::from_flag(prefs.mode.as_deref().unwrap_or("auto"));
        let root = vbox(0, &["chat"]);
        let msgs = vbox(16, &["chat-msgs"]);
        msgs.set_valign(gtk::Align::End);
        let hint = label("Ask Claude to build, fix or explain something in this repo.\nIt can read and edit files, run commands and use git. Changes show up on the right.", &["empty-text"]);
        hint.set_justify(gtk::Justification::Center);
        hint.set_xalign(0.5);
        hint.set_margin_bottom(24);
        hint.set_widget_name("chat-hint");
        msgs.append(&hint);
        // Earlier messages of a resumed session always go above anything new.
        let history = vbox(16, &[]);
        msgs.append(&history);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&msgs)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();

        // Input bar.
        let composer = vbox(8, &["composer"]);
        let overlay = gtk::Overlay::new();
        let input = gtk::TextView::new();
        input.set_wrap_mode(gtk::WrapMode::WordChar);
        input.add_css_class("composer-input");
        input.set_accepts_tab(false);
        let input_scroll = gtk::ScrolledWindow::builder()
            .child(&input)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(220)
            .min_content_height(24)
            .build();
        overlay.set_child(Some(&input_scroll));
        let placeholder = label("Ask Claude to build, fix or explain something", &["placeholder"]);
        placeholder.set_can_target(false);
        placeholder.set_valign(gtk::Align::Start);
        overlay.add_overlay(&placeholder);
        let bar = hbox(8, &[]);
        let names: Vec<&str> = Mode::ALL.iter().map(|m| m.label()).collect();
        let mode_dd = gtk::DropDown::from_strings(&names);
        mode_dd.add_css_class("mode-dd");
        mode_dd.set_selected(Mode::ALL.iter().position(|m| *m == mode).unwrap_or(0) as u32);
        mode_dd.set_tooltip_text(Some("What Claude may do without asking you"));
        let saved_model = prefs.model.clone().unwrap_or_else(|| "default".into());
        let model_dd = gtk::DropDown::from_strings(&[if saved_model == "default" { "Default model" } else { saved_model.as_str() }]);
        model_dd.add_css_class("mode-dd");
        model_dd.set_tooltip_text(Some("Model"));
        let effort_names: Vec<&str> = EFFORTS.iter().map(|e| e.1).collect();
        let effort_dd = gtk::DropDown::from_strings(&effort_names);
        effort_dd.add_css_class("mode-dd");
        effort_dd.set_tooltip_text(Some("How hard Claude thinks"));
        effort_dd.set_selected(
            EFFORTS.iter().position(|e| Some(e.0) == prefs.effort.as_deref()).unwrap_or(0) as u32,
        );
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        let status = label("", &["muted", "mono-meta"]);
        status.set_hexpand(true);
        status.set_ellipsize(pango::EllipsizeMode::End);
        let stop_btn = gtk::Button::from_icon_name("media-playback-stop-symbolic");
        stop_btn.add_css_class("round-btn");
        stop_btn.set_tooltip_text(Some("Stop (Esc)"));
        stop_btn.set_visible(false);
        let send_btn = gtk::Button::from_icon_name("go-up-symbolic");
        send_btn.add_css_class("round-btn");
        send_btn.add_css_class("primary");
        send_btn.set_tooltip_text(Some("Send (Enter). New line: Shift+Enter"));
        bar.append(&mode_dd);
        bar.append(&model_dd);
        bar.append(&effort_dd);
        bar.append(&spinner);
        bar.append(&status);
        let five = meter("5h");
        let week = meter("Week");
        let limits = hbox(14, &[]);
        limits.set_margin_end(6);
        limits.append(&five.root);
        limits.append(&week.root);
        bar.append(&limits);
        bar.append(&stop_btn);
        bar.append(&send_btn);
        composer.append(&overlay);
        composer.append(&bar);
        let tasks_box = vbox(4, &["bg-tasks"]);
        let th = hbox(8, &[]);
        th.append(&label("Running in the background", &["section-name"]));
        tasks_box.append(&th);
        let tasks_list = vbox(2, &[]);
        tasks_box.append(&tasks_list);
        tasks_box.set_visible(false);
        root.append(&scroll);
        root.append(&tasks_box);
        root.append(&composer);

        let chat = Rc::new(Chat {
            root,
            msgs,
            history,
            scroll,
            input,
            placeholder,
            send_btn,
            stop_btn,
            mode_dd,
            model_dd,
            effort_dd,
            models: RefCell::new(vec![ModelInfo {
                value: saved_model.clone(),
                name: String::new(),
                efforts: Vec::new(),
            }]),
            updating: Cell::new(false),
            tasks_box,
            tasks_list,
            tasks: RefCell::new(HashMap::new()),
            from_label: RefCell::new(None),
            external: Cell::new(false),
            last_reply: RefCell::new(String::new()),
            status,
            spinner,
            five,
            week,
            proc: RefCell::new(None),
            stdin: RefCell::new(None),
            queue: RefCell::new(VecDeque::new()),
            writing: Cell::new(false),
            req_n: Cell::new(1),
            busy: Cell::new(false),
            turn_started: Cell::new(None),
            blocks: RefCell::new(HashMap::new()),
            thinking: RefCell::new(None),
            tools: RefCell::new(HashMap::new()),
            cards: RefCell::new(HashMap::new()),
            restart_when_idle: Cell::new(false),
            model: RefCell::new(String::new()),
            stderr_tail: RefCell::new(VecDeque::new()),
            make_spec,
            on_event,
            on_prefs,
        });
        chat.wire();
        chat
    }

    fn wire(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.input.buffer().connect_changed(move |b| {
            if let Some(c) = w.upgrade() {
                c.placeholder.set_visible(b.char_count() == 0);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(c) = w.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter if !mods.contains(gdk::ModifierType::SHIFT_MASK) => {
                    c.send_input();
                    glib::Propagation::Stop
                }
                gdk::Key::Escape if c.busy.get() => {
                    c.interrupt();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.input.add_controller(keys);
        let w = Rc::downgrade(self);
        self.send_btn.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.send_input();
            }
        });
        let w = Rc::downgrade(self);
        self.stop_btn.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.interrupt();
            }
        });
        for dd in [&self.mode_dd, &self.model_dd, &self.effort_dd] {
            let w = Rc::downgrade(self);
            dd.connect_selected_notify(move |_| {
                if let Some(c) = w.upgrade() {
                    c.prefs_changed();
                }
            });
        }
        // Busy timer in the input bar.
        let w = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(c) = w.upgrade() else { return glib::ControlFlow::Break };
            if c.busy.get()
                && let Some(t) = c.turn_started.get()
            {
                c.status.set_text(&format!("Working… {}", fmt_dur(t.elapsed())));
            }
            glib::ControlFlow::Continue
        });
    }

    fn mode(&self) -> Mode {
        Mode::ALL[self.mode_dd.selected() as usize]
    }

    fn prefs(&self) -> Prefs {
        let model = self
            .models
            .borrow()
            .get(self.model_dd.selected() as usize)
            .map(|m| m.value.clone())
            .filter(|v| v != "default");
        let effort = EFFORTS
            .get(self.effort_dd.selected() as usize)
            .map(|e| e.0.to_string())
            .filter(|e| !e.is_empty());
        Prefs {
            mode: Some(self.mode().flag().to_string()),
            model,
            effort,
        }
    }

    /// Hide the effort picker for models that have no effort levels.
    fn sync_effort(&self) {
        let supports = self
            .models
            .borrow()
            .get(self.model_dd.selected() as usize)
            .is_none_or(|m| m.name.is_empty() || !m.efforts.is_empty());
        self.effort_dd.set_visible(supports);
    }

    fn prefs_changed(self: &Rc<Self>) {
        if self.updating.get() {
            return;
        }
        self.sync_effort();
        (self.on_prefs)(&self.prefs());
        if self.proc.borrow().is_some() {
            if self.busy.get() {
                self.restart_when_idle.set(true);
            } else {
                self.restart();
            }
        }
    }

    /// Fill the model picker from the list Claude Code reports.
    fn set_models(&self, list: &Value) {
        let Some(arr) = list.as_array() else { return };
        let current = self.prefs().model.unwrap_or_else(|| "default".into());
        let models: Vec<ModelInfo> = arr
            .iter()
            .filter_map(|m| {
                Some(ModelInfo {
                    value: m.get("value")?.as_str()?.to_string(),
                    name: m.get("displayName").and_then(|d| d.as_str()).unwrap_or("").to_string(),
                    efforts: m["supportedEffortLevels"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|e| e.as_str().map(String::from)).collect())
                        .unwrap_or_default(),
                })
            })
            .collect();
        if models.is_empty() {
            return;
        }
        let names: Vec<String> = models
            .iter()
            .map(|m| if m.value == "default" { format!("Default · {}", self.model.borrow()) } else { m.name.clone() })
            .map(|n| n.trim_end_matches(" · ").to_string())
            .collect();
        let idx = models.iter().position(|m| m.value == current).unwrap_or(0);
        self.updating.set(true);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        self.model_dd.set_model(Some(&gtk::StringList::new(&refs)));
        self.model_dd.set_selected(idx as u32);
        *self.models.borrow_mut() = models;
        self.updating.set(false);
        self.sync_effort();
    }

    pub(super) fn focus(&self) {
        self.input.grab_focus();
    }

    /// Show how much is left on the account's limits.
    pub(super) fn set_usage(&self, u: &crate::usage::Usage) {
        let show = |m: &Meter, left: Option<f64>, reset: Option<i64>, what: &str| {
            let Some(left) = left else {
                m.root.set_visible(false);
                return;
            };
            m.bar.set_value(left / 100.0);
            m.pct.set_text(&format!("{}%", left.round() as i64));
            for c in ["good", "mid", "low", "crit"] {
                m.root.remove_css_class(c);
            }
            m.root.add_css_class(match left {
                l if l < 10.0 => "crit",
                l if l < 25.0 => "low",
                l if l < 50.0 => "mid",
                _ => "good",
            });
            let when = reset.map(|r| format!(" · resets {}", crate::usage::reset_text(r))).unwrap_or_default();
            m.root.set_tooltip_text(Some(&format!("{what}: {}% left{when}", left.round() as i64)));
            m.root.set_visible(true);
        };
        show(&self.five, u.five_left, u.five_reset, "5-hour limit");
        show(&self.week, u.week_left, u.week_reset, "Weekly limit");
    }

    /// Claude is in the middle of a turn (including waiting on a permission card).
    pub(super) fn is_busy(&self) -> bool {
        self.busy.get()
    }

    pub(super) fn is_running(&self) -> bool {
        self.proc.borrow().is_some()
    }

    // ---------- process ----------

    pub(super) fn start(self: &Rc<Self>) {
        let spec = (self.make_spec)(&self.prefs());
        let launcher = gio::SubprocessLauncher::new(
            gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
        );
        launcher.set_cwd(&spec.cwd);
        for k in &spec.unset_env {
            launcher.unsetenv(k);
        }
        for (k, v) in &spec.set_env {
            launcher.setenv(k, v, true);
        }
        launcher.set_child_setup(|| {
            // Own process group, so stopping it also stops the tools it started.
            unsafe {
                libc::setpgid(0, 0);
            }
        });
        let argv: Vec<&std::ffi::OsStr> = spec.argv.iter().map(std::ffi::OsStr::new).collect();
        let proc = match launcher.spawn(&argv) {
            Ok(p) => p,
            Err(e) => {
                self.notice(&format!("Could not start Claude Code: {}", e.message()), true);
                (self.on_event)(ChatEvent::Exited);
                return;
            }
        };
        *self.stdin.borrow_mut() = proc.stdin_pipe();
        let stdout = proc.stdout_pipe();
        let stderr = proc.stderr_pipe();
        *self.proc.borrow_mut() = Some(proc.clone());
        self.status.set_text("Starting…");
        self.send_control(json!({"subtype": "initialize"}));

        if let Some(err) = stderr {
            let w = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let data = gio::DataInputStream::new(&err);
                while let Ok(Some(line)) = data.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    let Some(c) = w.upgrade() else { break };
                    let mut t = c.stderr_tail.borrow_mut();
                    t.push_back(line.to_string());
                    if t.len() > 12 {
                        t.pop_front();
                    }
                }
            });
        }
        if let Some(out) = stdout {
            let w = Rc::downgrade(self);
            let proc2 = proc.clone();
            glib::spawn_future_local(async move {
                let data = gio::DataInputStream::new(&out);
                while let Ok(Some(line)) = data.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    let Some(c) = w.upgrade() else { break };
                    let line = line.trim();
                    if line.starts_with('{')
                        && let Ok(v) = serde_json::from_str::<Value>(line)
                    {
                        c.handle(&v);
                    }
                }
                let _ = proc2.wait_future().await;
                let Some(c) = w.upgrade() else { return };
                let same = c.proc.borrow().as_ref() == Some(&proc2);
                if same {
                    *c.proc.borrow_mut() = None;
                    *c.stdin.borrow_mut() = None;
                    c.set_busy(false);
                    let code = if proc2.has_exited() { proc2.exit_status() } else { -1 };
                    if code != 0 {
                        let tail: Vec<String> = c.stderr_tail.borrow().iter().cloned().collect();
                        let msg = if tail.is_empty() {
                            format!("Claude Code stopped (exit code {code})")
                        } else {
                            format!("Claude Code stopped:\n{}", tail.join("\n"))
                        };
                        c.notice(&msg, true);
                    }
                    c.status.set_text("Stopped. Send a message to continue");
                    (c.on_event)(ChatEvent::Exited);
                }
            });
        }
    }

    /// Stop the process (and everything it started).
    pub(super) fn stop(&self) {
        let p = self.proc.borrow_mut().take();
        *self.stdin.borrow_mut() = None;
        self.queue.borrow_mut().clear();
        if let Some(p) = p
            && let Some(pid) = p.identifier().and_then(|i| i.parse::<i32>().ok())
        {
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
            glib::timeout_add_local_once(Duration::from_secs(2), move || {
                if !p.has_exited() {
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
            });
        }
        self.set_busy(false);
    }

    fn restart(self: &Rc<Self>) {
        self.stop();
        self.start();
        self.status.set_text("Restarting with new settings…");
    }

    fn write_line(self: &Rc<Self>, v: Value) {
        self.queue.borrow_mut().push_back(format!("{v}\n"));
        if self.writing.get() {
            return;
        }
        self.writing.set(true);
        let w = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let Some(c) = w.upgrade() else { break };
                let next = c.queue.borrow_mut().pop_front();
                let stdin = c.stdin.borrow().clone();
                let (Some(line), Some(stdin)) = (next, stdin) else {
                    c.writing.set(false);
                    break;
                };
                drop(c);
                let _ = stdin.write_all_future(line.into_bytes(), glib::Priority::DEFAULT).await;
                let _ = stdin.flush_future(glib::Priority::DEFAULT).await;
            }
        });
    }

    fn send_control(self: &Rc<Self>, request: Value) {
        let n = self.req_n.get() + 1;
        self.req_n.set(n);
        self.write_line(json!({"type": "control_request", "request_id": format!("harbor_{n}"), "request": request}));
    }

    fn respond(self: &Rc<Self>, request_id: &str, response: Value) {
        self.write_line(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": response}
        }));
    }

    fn interrupt(self: &Rc<Self>) {
        if !self.busy.get() {
            return;
        }
        self.send_control(json!({"subtype": "interrupt"}));
        self.set_busy(false);
        self.notice("Stopped", false);
    }

    fn send_input(self: &Rc<Self>) {
        let buf = self.input.buffer();
        let text = buf.text(&buf.start_iter(), &buf.end_iter(), false).trim().to_string();
        if text.is_empty() {
            return;
        }
        buf.set_text("");
        self.external.set(false);
        self.add_user(&text);
        if !self.is_running() {
            self.start();
        }
        self.write_line(json!({
            "type": "user",
            "session_id": "",
            "parent_tool_use_id": null,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]}
        }));
        self.set_busy(true);
        self.scroll_to_end();
    }

    fn set_busy(&self, on: bool) {
        let was = self.busy.replace(on);
        self.spinner.set_visible(on);
        self.spinner.set_spinning(on);
        self.stop_btn.set_visible(on);
        if on && !was {
            self.turn_started.set(Some(Instant::now()));
            self.status.set_text("Working…");
            (self.on_event)(ChatEvent::Working);
        }
        if !on {
            self.clear_thinking();
        }
    }

    // ---------- protocol ----------

    fn handle(self: &Rc<Self>, v: &Value) {
        // Subagent traffic stays out of the main conversation.
        let from_subagent = !v.get("parent_tool_use_id").is_none_or(|p| p.is_null());
        if from_subagent && s(v, "type") == "assistant" {
            let parent = s(v, "parent_tool_use_id").to_string();
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                if s(b, "type") == "tool_use" {
                    let (verb, target) = tool_summary(s(b, "name"), &b["input"]);
                    self.sub_activity(&parent, &format!("{verb}  {target}"));
                }
            }
        }
        match s(v, "type") {
            "control_request" | "sdk_control_request" => self.on_control(v),
            "control_response" => {
                let r = &v["response"]["response"];
                if r.get("models").is_some() {
                    self.set_models(&r["models"]);
                }
                if !self.busy.get()
                    && matches!(self.status.text().as_str(), "Starting…" | "Restarting with new settings…")
                {
                    self.status.set_text("Ready");
                }
            }
            "system" if s(v, "subtype").starts_with("task_") || s(v, "subtype") == "background_tasks_changed" => {
                self.on_task(v);
            }
            "control_cancel_request" => {
                if let Some(card) = self.cards.borrow_mut().remove(s(v, "request_id")) {
                    self.msgs.remove(&card);
                }
            }
            "system" if s(v, "subtype") == "init" => {
                let m = s(v, "model").to_string();
                *self.model.borrow_mut() = pretty_model(&m);
                if !self.busy.get() {
                    self.status.set_text(&self.model.borrow());
                }
            }
            "stream_event" if !from_subagent => self.on_stream(&v["event"]),
            "assistant" if !from_subagent => {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if s(b, "type") == "tool_use" {
                        self.add_tool(s(b, "id"), s(b, "name"), &b["input"]);
                    }
                }
            }
            "user" if !from_subagent => {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if s(b, "type") == "tool_result" {
                        let error = b.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false);
                        self.finish_tool(s(b, "tool_use_id"), error, &result_text(&b["content"]));
                    }
                }
            }
            "rate_limit_event" => {
                let info = &v["rate_limit_info"];
                (self.on_event)(ChatEvent::Usage(info.clone()));
                if s(info, "status") == "rejected" && !info["isUsingOverage"].as_bool().unwrap_or(false) {
                    self.notice("This account has hit its usage limit for now", true);
                }
            }
            "result" if !from_subagent => self.on_result(v),
            _ => {}
        }
    }

    fn on_stream(self: &Rc<Self>, e: &Value) {
        let idx = e.get("index").and_then(|i| i.as_u64()).unwrap_or(0);
        match s(e, "type") {
            "message_start" => {
                self.flush_blocks();
                self.blocks.borrow_mut().clear();
            }
            "content_block_start" => match s(&e["content_block"], "type") {
                "text" => {
                    self.clear_thinking();
                    self.drop_hint();
                    let holder = vbox(8, &["assistant"]);
                    self.msgs.append(&holder);
                    self.blocks.borrow_mut().insert(
                        idx,
                        Block {
                            holder,
                            text: String::new(),
                            dirty: false,
                        },
                    );
                }
                "thinking" => self.show_thinking(),
                _ => {}
            },
            "content_block_delta" => {
                let d = &e["delta"];
                if s(d, "type") == "text_delta" {
                    let mut blocks = self.blocks.borrow_mut();
                    if let Some(b) = blocks.get_mut(&idx) {
                        b.text.push_str(s(d, "text"));
                        if !b.dirty {
                            b.dirty = true;
                            let w = Rc::downgrade(self);
                            glib::timeout_add_local_once(Duration::from_millis(60), move || {
                                if let Some(c) = w.upgrade() {
                                    c.flush_blocks();
                                }
                            });
                        }
                    }
                }
            }
            "content_block_stop" => {
                self.flush_blocks();
                if !self.blocks.borrow().contains_key(&idx) {
                    self.clear_thinking();
                }
            }
            _ => {}
        }
    }

    fn flush_blocks(&self) {
        let near_end = self.near_end();
        for b in self.blocks.borrow_mut().values_mut() {
            if b.dirty {
                b.dirty = false;
                render_markdown(&b.holder, &b.text);
            }
        }
        if near_end {
            self.scroll_to_end();
        }
    }

    fn on_result(self: &Rc<Self>, v: &Value) {
        self.flush_blocks();
        {
            let blocks = self.blocks.borrow();
            let mut keys: Vec<&u64> = blocks.keys().collect();
            keys.sort();
            let text: Vec<&str> = keys.iter().map(|k| blocks[k].text.as_str()).collect();
            let text = text.join("\n\n");
            *self.last_reply.borrow_mut() = if text.trim().is_empty() { s(v, "result").to_string() } else { text };
        }
        let worked = self.turn_started.take().map(|t| t.elapsed()).unwrap_or_default();
        let was_busy = self.busy.get();
        self.set_busy(false);
        let interrupted = matches!(s(v, "terminal_reason"), "aborted_streaming" | "aborted_tools");
        if v["is_error"].as_bool().unwrap_or(false) && !interrupted {
            let errs: Vec<String> = v["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| e.as_str())
                .filter(|e| !e.starts_with("[ede_diagnostic]"))
                .map(String::from)
                .collect();
            let msg = if errs.is_empty() { s(v, "result").to_string() } else { errs.join("\n") };
            if !msg.is_empty() {
                self.notice(&msg, true);
            }
        } else if was_busy && worked > Duration::from_secs(2) {
            let l = label(&format!("Worked for {}", fmt_dur(worked)), &["turn-meta"]);
            self.msgs.append(&l);
        }
        self.status.set_text(&self.model.borrow());
        self.scroll_to_end();
        (self.on_event)(ChatEvent::Idle(worked));
        if self.restart_when_idle.take() {
            self.restart();
        }
    }

    fn on_control(self: &Rc<Self>, v: &Value) {
        let id = s(v, "request_id").to_string();
        let req = &v["request"];
        if s(req, "subtype") != "can_use_tool" {
            self.respond(&id, json!({}));
            return;
        }
        let tool = s(req, "tool_name").to_string();
        let input = req["input"].clone();
        let card = match tool.as_str() {
            "AskUserQuestion" => self.question_card(&id, &input),
            "ExitPlanMode" => self.plan_card(&id, &input),
            _ => self.permission_card(&id, &tool, &input, s(req, "description")),
        };
        self.msgs.append(&card);
        self.cards.borrow_mut().insert(id, card);
        self.scroll_to_end();
        (self.on_event)(ChatEvent::NeedsYou);
    }

    fn answer_card(self: &Rc<Self>, id: &str, response: Value, note: &str) {
        if let Some(card) = self.cards.borrow_mut().remove(id) {
            while let Some(c) = card.first_child() {
                card.remove(&c);
            }
            card.remove_css_class("card-ask");
            card.add_css_class("card-done");
            card.append(&label(note, &["muted"]));
        }
        self.respond(id, response);
        (self.on_event)(ChatEvent::Working);
    }

    fn permission_card(self: &Rc<Self>, id: &str, tool: &str, input: &Value, description: &str) -> gtk::Box {
        let card = vbox(8, &["card-ask"]);
        let (verb, target) = tool_summary(tool, input);
        let title = match (tool, target.is_empty()) {
            ("Bash", _) if !description.is_empty() => format!("Allow Claude to run this? {description}"),
            (_, false) => format!("Allow Claude to {} {target}?", verb.to_lowercase()),
            _ => format!("Allow Claude to use {tool}?"),
        };
        card.append(&label(&title, &["card-title"]));
        let detail = short(&tool_detail(tool, input), 24);
        let shown = if detail.trim().is_empty() { target } else { detail };
        if !shown.is_empty() {
            let d = label(&shown, &["mono", "detail-box"]);
            d.set_wrap(true);
            d.set_wrap_mode(pango::WrapMode::Char);
            d.set_selectable(true);
            card.append(&d);
        }
        let row = hbox(8, &[]);
        let allow = gtk::Button::with_label("Allow");
        allow.add_css_class("primary");
        let deny = gtk::Button::with_label("Deny");
        deny.add_css_class("soft");
        row.append(&allow);
        row.append(&deny);
        card.append(&row);
        let (w, rid, inp) = (Rc::downgrade(self), id.to_string(), input.clone());
        allow.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.answer_card(&rid, json!({"behavior": "allow", "updatedInput": inp}), "Allowed");
            }
        });
        let (w, rid) = (Rc::downgrade(self), id.to_string());
        deny.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.answer_card(&rid, json!({"behavior": "deny", "message": "The user declined this."}), "Denied");
            }
        });
        card
    }

    fn question_card(self: &Rc<Self>, id: &str, input: &Value) -> gtk::Box {
        let card = vbox(12, &["card-ask"]);
        let questions = input["questions"].as_array().cloned().unwrap_or_default();
        let picks: Rc<RefCell<HashMap<String, Vec<String>>>> = Rc::new(RefCell::new(HashMap::new()));
        for q in &questions {
            let qtext = s(q, "question").to_string();
            let ql = label(&qtext, &["card-title"]);
            ql.set_wrap(true);
            card.append(&ql);
            let multi = q["multiSelect"].as_bool().unwrap_or(false);
            let opts = vbox(4, &[]);
            let mut group: Option<gtk::ToggleButton> = None;
            for o in q["options"].as_array().into_iter().flatten() {
                let olabel = s(o, "label").to_string();
                let t = gtk::ToggleButton::new();
                t.add_css_class("option");
                let ob = vbox(2, &[]);
                ob.append(&label(&olabel, &[]));
                let desc = s(o, "description");
                if !desc.is_empty() {
                    let dl = label(desc, &["muted"]);
                    dl.set_wrap(true);
                    ob.append(&dl);
                }
                t.set_child(Some(&ob));
                if !multi {
                    if let Some(g) = &group {
                        t.set_group(Some(g));
                    } else {
                        group = Some(t.clone());
                    }
                }
                let (picks, qtext, olabel) = (picks.clone(), qtext.clone(), olabel.clone());
                t.connect_toggled(move |t| {
                    let mut p = picks.borrow_mut();
                    let e = p.entry(qtext.clone()).or_default();
                    e.retain(|x| *x != olabel);
                    if t.is_active() {
                        e.push(olabel.clone());
                    }
                });
                opts.append(&t);
            }
            card.append(&opts);
        }
        let row = hbox(8, &[]);
        let send = gtk::Button::with_label("Answer");
        send.add_css_class("primary");
        let skip = gtk::Button::with_label("Skip");
        skip.add_css_class("soft");
        row.append(&send);
        row.append(&skip);
        card.append(&row);
        let (w, rid, inp) = (Rc::downgrade(self), id.to_string(), input.clone());
        send.connect_clicked(move |_| {
            let Some(c) = w.upgrade() else { return };
            let answers: serde_json::Map<String, Value> = picks
                .borrow()
                .iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, v)| (k.clone(), Value::String(v.join(", "))))
                .collect();
            let note = answers.values().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(" · ");
            c.answer_card(
                &rid,
                json!({"behavior": "allow", "updatedInput": {"questions": inp["questions"], "answers": answers}}),
                &format!("Answered: {note}"),
            );
        });
        let (w, rid) = (Rc::downgrade(self), id.to_string());
        skip.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.answer_card(&rid, json!({"behavior": "deny", "message": "User cancelled tool execution."}), "Skipped");
            }
        });
        card
    }

    fn plan_card(self: &Rc<Self>, id: &str, input: &Value) -> gtk::Box {
        let card = vbox(12, &["card-ask"]);
        card.append(&label("Claude's plan", &["card-title"]));
        let body = vbox(8, &["assistant"]);
        render_markdown(&body, s(input, "plan"));
        card.append(&body);
        let row = hbox(8, &[]);
        let go = gtk::Button::with_label("Approve plan");
        go.add_css_class("primary");
        let keep = gtk::Button::with_label("Keep planning");
        keep.add_css_class("soft");
        row.append(&go);
        row.append(&keep);
        card.append(&row);
        let (w, rid, inp) = (Rc::downgrade(self), id.to_string(), input.clone());
        go.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.answer_card(&rid, json!({"behavior": "allow", "updatedInput": inp}), "Plan approved");
            }
        });
        let (w, rid) = (Rc::downgrade(self), id.to_string());
        keep.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.answer_card(
                    &rid,
                    json!({"behavior": "deny", "message": "The user wants to keep planning. Stop and wait for their feedback."}),
                    "Kept planning",
                );
            }
        });
        card
    }

    // ---------- transcript widgets ----------

    /// Different wording for the master chat.
    pub(super) fn set_texts(&self, placeholder: &str, hint: &str) {
        self.placeholder.set_text(placeholder);
        if let Some(f) = self.msgs.first_child()
            && f.widget_name() == "chat-hint"
            && let Some(l) = f.downcast_ref::<gtk::Label>()
        {
            l.set_text(hint);
        }
    }

    fn drop_hint(&self) {
        if let Some(f) = self.msgs.first_child()
            && f.widget_name() == "chat-hint"
        {
            self.msgs.remove(&f);
        }
    }

    pub(super) fn add_user(&self, text: &str) {
        self.drop_hint();
        let wrap = hbox(0, &[]);
        wrap.set_halign(gtk::Align::End);
        let bubble = vbox(4, &["user-msg"]);
        if let Some(from) = self.from_label.borrow_mut().take() {
            bubble.append(&label(&from, &["from-tag"]));
        }
        let l = label(text, &[]);
        l.set_wrap(true);
        l.set_wrap_mode(pango::WrapMode::WordChar);
        l.set_selectable(true);
        l.set_max_width_chars(80);
        bubble.append(&l);
        wrap.append(&bubble);
        self.msgs.append(&wrap);
    }

    pub(super) fn add_text(&self, text: &str) {
        self.drop_hint();
        let holder = vbox(8, &["assistant"]);
        render_markdown(&holder, text);
        self.msgs.append(&holder);
    }

    pub(super) fn add_tool(&self, id: &str, name: &str, input: &Value) {
        if id.is_empty() || self.tools.borrow().contains_key(id) {
            return;
        }
        self.drop_hint();
        self.clear_thinking();
        let root = vbox(0, &["tool"]);
        let head = gtk::Button::new();
        head.add_css_class("tool-head");
        let hb = hbox(8, &[]);
        let icon = gtk::Image::from_icon_name(tool_icon(name));
        icon.add_css_class("muted-icon");
        let (verb, target) = tool_summary(name, input);
        hb.append(&icon);
        hb.append(&label(&verb, &["tool-verb"]));
        let t = label(&target, &["mono", "muted"]);
        t.set_ellipsize(pango::EllipsizeMode::End);
        t.set_hexpand(true);
        hb.append(&t);
        let status = gtk::Stack::new();
        let sp = gtk::Spinner::new();
        sp.set_spinning(true);
        status.add_named(&sp, Some("run"));
        status.add_named(&gtk::Image::from_icon_name("object-select-symbolic"), Some("ok"));
        let err = gtk::Image::from_icon_name("dialog-error-symbolic");
        err.add_css_class("err-icon");
        status.add_named(&err, Some("err"));
        hb.append(&status);
        head.set_child(Some(&hb));
        let detail = label("", &["mono", "detail-box"]);
        detail.set_wrap(true);
        detail.set_wrap_mode(pango::WrapMode::Char);
        detail.set_selectable(true);
        let input_text = short(&tool_detail(name, input), 40);
        detail.set_text(&input_text);
        let rev = gtk::Revealer::new();
        rev.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        rev.set_transition_duration(200);
        rev.set_child(Some(&detail));
        let r2 = rev.clone();
        head.connect_clicked(move |_| r2.set_reveal_child(!r2.reveals_child()));
        let sub = vbox(2, &["sub-activity"]);
        sub.set_visible(false);
        root.append(&head);
        root.append(&sub);
        root.append(&rev);
        self.msgs.append(&root);
        self.tools.borrow_mut().insert(
            id.to_string(),
            ToolRow {
                status,
                detail,
                input_text,
                sub,
            },
        );
        if self.near_end() {
            self.scroll_to_end();
        }
    }

    pub(super) fn finish_tool(&self, id: &str, error: bool, text: &str) {
        if let Some(t) = self.tools.borrow().get(id) {
            t.status.set_visible_child_name(if error { "err" } else { "ok" });
            let out = short(text, 30);
            if !out.trim().is_empty() {
                t.detail.set_text(&format!("{}\n\n{}", t.input_text, out));
            }
        }
    }

    /// A line under a step showing what its helper agent is doing (last few kept).
    fn sub_activity(&self, parent: &str, text: &str) {
        if let Some(t) = self.tools.borrow().get(parent) {
            let l = label(&format!("↳ {text}"), &["mono", "muted"]);
            l.set_ellipsize(pango::EllipsizeMode::End);
            t.sub.append(&l);
            t.sub.set_visible(true);
            let mut n = 0;
            let mut c = t.sub.first_child();
            while let Some(w) = c {
                n += 1;
                c = w.next_sibling();
            }
            if n > 6
                && let Some(first) = t.sub.first_child()
            {
                t.sub.remove(&first);
            }
        }
        // Also mirror into the background strip, if a task is linked to this step.
        for t in self.tasks.borrow().values() {
            if t.row.widget_name() == parent {
                t.last.set_text(text);
            }
        }
    }

    /// Background tasks and helper agents (system task_* events).
    fn on_task(self: &Rc<Self>, v: &Value) {
        let id = s(v, "task_id").to_string();
        match s(v, "subtype") {
            "task_started" => {
                if v["ambient"].as_bool() == Some(true) {
                    return;
                }
                self.task_row(&id, s(v, "description"), s(v, "tool_use_id"));
            }
            "task_progress" => {
                let what = [s(v, "last_tool_name"), s(v, "summary")]
                    .into_iter()
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                self.task_row(&id, s(v, "description"), s(v, "tool_use_id"));
                if let Some(t) = self.tasks.borrow().get(&id)
                    && !what.is_empty()
                {
                    t.last.set_text(&what);
                }
            }
            "task_updated" => {
                let p = &v["patch"];
                if let Some(t) = self.tasks.borrow().get(&id) {
                    let d = s(p, "description");
                    if !d.is_empty() {
                        t.title.set_text(d);
                    }
                }
                let st = s(p, "status");
                if matches!(st, "completed" | "failed" | "killed" | "stopped" | "error") {
                    self.task_done(&id, st != "completed", s(p, "error"));
                }
            }
            "task_notification" => {
                let st = s(v, "status");
                self.task_done(&id, st != "completed" && !st.is_empty(), s(v, "summary"));
            }
            "background_tasks_changed" => {
                let live: Vec<String> = v["tasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| t["ambient"].as_bool() != Some(true))
                    .map(|t| {
                        let tid = s(t, "task_id").to_string();
                        self.task_row(&tid, s(t, "description"), "");
                        tid
                    })
                    .collect();
                let gone: Vec<String> =
                    self.tasks.borrow().keys().filter(|k| !live.contains(k)).cloned().collect();
                for g in gone {
                    self.task_done(&g, false, "");
                }
            }
            _ => {}
        }
    }

    fn task_row(&self, id: &str, description: &str, tool_use_id: &str) {
        if id.is_empty() || self.tasks.borrow().contains_key(id) {
            return;
        }
        let row = hbox(8, &["bg-task"]);
        row.set_widget_name(tool_use_id);
        let state = gtk::Stack::new();
        let sp = gtk::Spinner::new();
        sp.set_spinning(true);
        state.add_named(&sp, Some("run"));
        state.add_named(&gtk::Image::from_icon_name("object-select-symbolic"), Some("ok"));
        let err = gtk::Image::from_icon_name("dialog-error-symbolic");
        err.add_css_class("err-icon");
        state.add_named(&err, Some("err"));
        let title = label(if description.is_empty() { "Helper agent" } else { description }, &["tool-verb"]);
        title.set_ellipsize(pango::EllipsizeMode::End);
        let last = label("", &["mono", "muted"]);
        last.set_ellipsize(pango::EllipsizeMode::End);
        last.set_hexpand(true);
        row.append(&state);
        row.append(&title);
        row.append(&last);
        self.tasks_list.append(&row);
        self.tasks_box.set_visible(true);
        self.tasks.borrow_mut().insert(id.to_string(), TaskRow { row, state, title, last });
    }

    fn task_done(self: &Rc<Self>, id: &str, failed: bool, note: &str) {
        let found = if let Some(t) = self.tasks.borrow().get(id) {
            t.state.set_visible_child_name(if failed { "err" } else { "ok" });
            if !note.is_empty() {
                t.last.set_text(&first_line(note));
                t.row.set_tooltip_text(Some(note));
            }
            true
        } else {
            false
        };
        if !found {
            return;
        }
        let (w, id) = (Rc::downgrade(self), id.to_string());
        glib::timeout_add_local_once(Duration::from_secs(5), move || {
            let Some(c) = w.upgrade() else { return };
            if let Some(t) = c.tasks.borrow_mut().remove(&id) {
                c.tasks_list.remove(&t.row);
            }
            c.tasks_box.set_visible(!c.tasks.borrow().is_empty());
        });
    }

    /// Send a message on someone else's behalf (the master chat); `from` labels the bubble.
    /// Whether the turn that just ended was started by a master (and forget it).
    pub(super) fn take_external(&self) -> bool {
        self.external.replace(false)
    }

    pub(super) fn last_reply(&self) -> String {
        self.last_reply.borrow().clone()
    }

    pub(super) fn send_external(self: &Rc<Self>, text: &str, from: &str) {
        self.send_from(text, from, true);
    }

    /// Like send_external, but the reply is not reported anywhere (used for notes to a master).
    pub(super) fn send_note(self: &Rc<Self>, text: &str, from: &str) {
        self.send_from(text, from, false);
    }

    fn send_from(self: &Rc<Self>, text: &str, from: &str, report: bool) {
        if report {
            self.external.set(true);
        }
        *self.from_label.borrow_mut() = Some(from.to_string());
        self.add_user(text);
        if !self.is_running() {
            self.start();
        }
        self.write_line(json!({
            "type": "user",
            "session_id": "",
            "parent_tool_use_id": null,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]}
        }));
        self.set_busy(true);
        self.scroll_to_end();
    }

    fn show_thinking(&self) {
        if self.thinking.borrow().is_some() {
            return;
        }
        let row = hbox(8, &["thinking"]);
        let sp = gtk::Spinner::new();
        sp.set_spinning(true);
        row.append(&sp);
        row.append(&label("Thinking", &["muted"]));
        self.msgs.append(&row);
        *self.thinking.borrow_mut() = Some(row);
        self.scroll_to_end();
    }

    fn clear_thinking(&self) {
        if let Some(r) = self.thinking.borrow_mut().take() {
            self.msgs.remove(&r);
        }
    }

    fn notice(&self, text: &str, error: bool) {
        let l = label(text, &[if error { "notice-err" } else { "turn-meta" }]);
        l.set_wrap(true);
        l.set_selectable(true);
        self.msgs.append(&l);
        self.scroll_to_end();
    }

    pub(super) fn add_history(&self, items: Vec<Past>) {
        if items.is_empty() {
            return;
        }
        self.drop_hint();
        // Build into a scratch box, then move the rows into the history slot.
        let live_tail: Vec<gtk::Widget> = {
            let mut v = Vec::new();
            let mut c = self.history.next_sibling();
            while let Some(w) = c {
                c = w.next_sibling();
                v.push(w);
            }
            v
        };
        for w in &live_tail {
            self.msgs.remove(w);
        }
        for it in items {
            match it {
                Past::User(t) => self.add_user(&t),
                Past::Text(t) => self.add_text(&t),
                Past::Tool { id, name, input } => self.add_tool(&id, &name, &input),
                Past::ToolDone { id, error, text } => self.finish_tool(&id, error, &text),
            }
        }
        self.msgs.append(&label("Earlier in this session", &["turn-meta"]));
        // Everything rendered after the history slot so far is history: move it in.
        let mut c = self.history.next_sibling();
        while let Some(w) = c {
            c = w.next_sibling();
            self.msgs.remove(&w);
            self.history.append(&w);
        }
        for w in live_tail {
            self.msgs.append(&w);
        }
        let w = self.scroll.clone();
        glib::idle_add_local_once(move || {
            let adj = w.vadjustment();
            adj.set_value(adj.upper());
        });
    }

    fn near_end(&self) -> bool {
        let adj = self.scroll.vadjustment();
        adj.value() + adj.page_size() >= adj.upper() - 80.0
    }

    fn scroll_to_end(&self) {
        let w = self.scroll.clone();
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            let adj = w.vadjustment();
            adj.set_value(adj.upper() - adj.page_size());
        });
    }
}

fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 { format!("{s}s") } else { format!("{}m {:02}s", s / 60, s % 60) }
}

fn pretty_model(id: &str) -> String {
    // claude-opus-5-5 → Opus 5.5
    let parts: Vec<&str> = id.trim_start_matches("claude-").split('-').collect();
    match parts.as_slice() {
        [name, major, minor, ..] if major.chars().all(|c| c.is_ascii_digit()) => {
            let mut n = name.to_string();
            if let Some(f) = n.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            format!("{n} {major}.{minor}")
        }
        _ => id.to_string(),
    }
}
