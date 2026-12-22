//! The main window: title-bar tabs, session sidebar, terminals, git panel.

mod accounts;
mod chat;
mod diff;
mod dock;
mod files;
mod master;
mod viewer;
mod git_panel;

use crate::git::{self, Commit, FileChange, Status as GitStatus};
use crate::icons::FileIcons;
use git_panel::GitPanel;
use crate::model::{self, Kind, Project, Session, State};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use vte4::prelude::*;

const SIDEBAR_W: i32 = 228;
const PCRE2_MULTILINE: u32 = 0x0000_0400;
const URL_PATTERN: &str = r#"https?://[^\s<>"'`)\]]+[^\s<>"'`)\].,;:!?]"#;
/// No screen change for this long means the session has stopped working.
const QUIET: Duration = Duration::from_millis(1500);

type Action = Rc<dyn Fn()>;
/// (project id, path) and (session id, project id, worktree name), for the background refresh.
type ProjectRows = (Vec<(String, String)>, Vec<(String, String, Option<String>)>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Run {
    Working,
    Idle,
    NeedsYou,
    Exited,
}

struct Live {
    page: gtk::Box,
    body: gtk::Stack,
    diff_slot: gtk::Box,
    term: Option<vte4::Terminal>,
    chat: Option<Rc<chat::Chat>>,
    dock: Rc<dock::Dock>,
    /// A Chat ⇄ Claude terminal switch waiting for the current turn to finish.
    pending_view: Cell<bool>,
    switch_note: gtk::Label,
    banner: gtk::Revealer,
    banner_label: gtk::Label,
    crumb_dir: gtk::Label,
    crumb_branch: gtk::Label,
    pid: Cell<Option<i32>>,
    run: Cell<Run>,
    last_change: Cell<Instant>,
    work_started: Cell<Option<Instant>>,
}

struct SessRow {
    dot: gtk::Box,
    time: gtk::Label,
    branch: gtk::Label,
}

pub struct App {
    gapp: gtk::Application,
    window: gtk::ApplicationWindow,
    state: RefCell<State>,
    list: gtk::ListBox,
    tabs: gtk::Box,
    stack: gtk::Stack,
    empty_text: gtk::Label,
    footer: gtk::Label,
    live: RefCell<HashMap<String, Rc<Live>>>,
    tab_order: RefCell<Vec<String>>,
    tab_widgets: RefCell<HashMap<String, (gtk::Box, gtk::Box)>>,
    selected: RefCell<Option<String>>,
    rows: RefCell<HashMap<String, SessRow>>,
    proj_meta: RefCell<HashMap<String, gtk::Label>>,
    branches: RefCell<HashMap<String, String>>,
    rebuilding: Cell<bool>,
    quitting: Cell<bool>,
    /// Sidebar button shown when a newer release is out.
    update_btn: gtk::Button,
    /// 0 none, 1 available, 2 installing, 3 installed (restart), 4 failed.
    update_state: Cell<u8>,
    update_ver: RefCell<String>,
    /// Start Harbor again after this window closes (to switch to an update).
    relaunch: Cell<bool>,
    git: GitPanel,
    git_toggle: gtk::ToggleButton,
    icons: RefCell<Rc<FileIcons>>,
    masters: RefCell<HashMap<model::Space, master::MasterView>>,
    master_row: gtk::Button,
    master_label: gtk::Label,
    master_dot: gtk::Box,
    master_runs: RefCell<HashMap<model::Space, Run>>,
    space: Cell<model::Space>,
    space_general: gtk::ToggleButton,
    /// Limits left per account, and when they were last read.
    usage: RefCell<HashMap<String, crate::usage::Usage>>,
    /// Don't ask the usage endpoint for this account until then (it rate-limits).
    usage_backoff: RefCell<HashMap<String, Instant>>,
    ctl: RefCell<Option<gio::SocketService>>,
}

/// `harbor ctl ...` from a shell (used by the master chat).
pub fn run_ctl(args: &[String]) -> i32 {
    master::run_client(args)
}


// ---------- small widget helpers ----------

/// Run `work` on a worker thread, then `done` with its result on the UI thread.
fn spawn_git<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) {
    glib::spawn_future_local(async move {
        if let Ok(v) = gio::spawn_blocking(work).await {
            done(v);
        }
    });
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

fn hbox(spacing: i32, classes: &[&str]) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, spacing);
    for c in classes {
        b.add_css_class(c);
    }
    b
}

fn vbox(spacing: i32, classes: &[&str]) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    for c in classes {
        b.add_css_class(c);
    }
    b
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("ghost");
    b.add_css_class("icon");
    b.set_valign(gtk::Align::Center);
    b.set_tooltip_text(Some(tip));
    b
}

fn dot() -> gtk::Box {
    let d = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    d.add_css_class("sdot");
    d.set_valign(gtk::Align::Center);
    d.set_halign(gtk::Align::Center);
    d
}

fn set_dot(d: &gtk::Box, run: Option<Run>) {
    let (class, tip) = match run {
        Some(Run::Working) => ("working", "Working…"),
        Some(Run::Idle) => ("idle", "Ready for you"),
        Some(Run::NeedsYou) => ("needs", "Finished: take a look"),
        Some(Run::Exited) => ("off", "Ended"),
        None => ("off", "Not running: click to open"),
    };
    for c in ["working", "idle", "needs", "off"] {
        if c != class {
            d.remove_css_class(c);
        }
    }
    d.add_css_class(class);
    d.set_tooltip_text(Some(tip));
}

fn first_line(s: &str) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    line.chars().take(160).collect()
}

fn base_name(path: &str) -> String {
    std::path::Path::new(path.trim_end_matches('/'))
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// A small tag with the branch icon; returns (tag, its text label).
/// Harbor's logo mark: two piers with the harbor light between them (an "H").
fn mark(scale: f64) -> gtk::Box {
    let px = |v: f64| (v * scale).round() as i32;
    let b = hbox(px(3.0), &["mark"]);
    b.set_valign(gtk::Align::Center);
    let bar = || {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        r.add_css_class("mark-bar");
        r.set_size_request(px(4.0), px(16.0));
        r
    };
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("mark-dot");
    dot.set_size_request(px(6.0), px(6.0));
    dot.set_valign(gtk::Align::Center);
    b.append(&bar());
    b.append(&dot);
    b.append(&bar());
    b
}

fn branch_tag(text: &str) -> (gtk::Box, gtk::Label) {
    let tag = hbox(4, &["tag"]);
    tag.set_valign(gtk::Align::Center);
    let icon = gtk::Image::from_icon_name("harbor-branch-symbolic");
    icon.set_pixel_size(12);
    let l = label(text, &["mono-meta"]);
    l.set_ellipsize(pango::EllipsizeMode::Middle);
    l.set_max_width_chars(28);
    tag.append(&icon);
    tag.append(&l);
    tag.set_tooltip_text(Some("Branch"));
    (tag, l)
}

fn close_diff(l: &Live) {
    l.body.set_visible_child_name("main");
    while let Some(c) = l.diff_slot.first_child() {
        l.diff_slot.remove(&c);
    }
    match (&l.chat, &l.term) {
        (Some(c), _) => c.focus(),
        (_, Some(t)) => {
            t.grab_focus();
        }
        _ => {}
    }
}

/// A "⋯" button whose popover lists actions. Actions run after the popover closes.
fn menu_button(items: Vec<(&str, bool, Action)>) -> gtk::MenuButton {
    let mb = gtk::MenuButton::new();
    mb.set_icon_name("view-more-horizontal-symbolic");
    mb.add_css_class("ghost");
    mb.add_css_class("icon");
    mb.set_valign(gtk::Align::Center);
    mb.set_has_frame(false);
    let pop = gtk::Popover::new();
    pop.set_has_arrow(false);
    let vb = vbox(0, &[]);
    for (text, danger, f) in items {
        let b = gtk::Button::new();
        b.set_child(Some(&label(text, &[])));
        b.add_css_class("menu-item");
        if danger {
            b.add_css_class("danger");
        }
        let pop2 = pop.clone();
        b.connect_clicked(move |_| {
            pop2.popdown();
            let f = f.clone();
            glib::idle_add_local_once(move || f());
        });
        vb.append(&b);
    }
    pop.set_child(Some(&vb));
    mb.set_popover(Some(&pop));
    mb
}

fn nav_row(icon: &str, text: &str, kbd: Option<&str>) -> gtk::Button {
    let b = gtk::Button::new();
    b.add_css_class("nav-row");
    let hb = hbox(10, &[]);
    hb.append(&gtk::Image::from_icon_name(icon));
    let l = label(text, &[]);
    l.set_hexpand(true);
    hb.append(&l);
    if let Some(k) = kbd {
        hb.append(&label(k, &["kbd"]));
    }
    b.set_child(Some(&hb));
    b
}

/// Two or more toggle buttons that behave like tabs.
fn segmented(names: &[&str]) -> (gtk::Box, Vec<gtk::ToggleButton>) {
    let seg = hbox(0, &["seg"]);
    seg.set_homogeneous(true);
    let mut out: Vec<gtk::ToggleButton> = Vec::new();
    for n in names {
        let t = gtk::ToggleButton::with_label(n);
        if let Some(first) = out.first() {
            t.set_group(Some(first));
        }
        seg.append(&t);
        out.push(t);
    }
    if let Some(first) = out.first() {
        first.set_active(true);
    }
    (seg, out)
}

fn subtitle_chip(s: &Session) -> String {
    match s.kind {
        Kind::Shell => format!("terminal · {}", s.account),
        Kind::Claude => s.account.clone(),
    }
}

// ---------- window ----------

pub fn build(gapp: &gtk::Application) {
    let state = State::load();
    let window = gtk::ApplicationWindow::builder()
        .application(gapp)
        .title("Harbor")
        .icon_name(crate::APP_ID)
        .build();
    window.add_css_class("harbor");
    let (w, h) = state.window_size.unwrap_or((1440, 900));
    window.set_default_size(w, h);

    // Title bar: brand | session tabs | git toggle + window buttons.
    let tb = hbox(0, &["titlebar"]);
    let brand = hbox(8, &[]);
    brand.set_width_request(SIDEBAR_W - 8);
    brand.append(&mark(1.0));
    brand.append(&label("Harbor", &["brand"]));
    tb.append(&brand);
    let tabs = hbox(0, &["tabs"]);
    let tabs_scroll = gtk::ScrolledWindow::builder()
        .child(&tabs)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .hexpand(true)
        .build();
    tb.append(&tabs_scroll);
    let git_toggle = gtk::ToggleButton::new();
    let gt = hbox(6, &[]);
    gt.append(&gtk::Image::from_icon_name("harbor-branch-symbolic"));
    gt.append(&gtk::Label::new(Some("Git")));
    git_toggle.set_child(Some(&gt));
    git_toggle.add_css_class("ghost");
    git_toggle.set_valign(gtk::Align::Center);
    git_toggle.set_tooltip_text(Some("Show or hide the git panel (Ctrl+Shift+G)"));
    git_toggle.set_margin_end(4);
    tb.append(&git_toggle);
    let controls = gtk::WindowControls::new(gtk::PackType::End);
    // Keep the buttons their own small size instead of stretching to the bar's height.
    controls.set_valign(gtk::Align::Center);
    tb.append(&controls);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&tb));
    window.set_titlebar(Some(&handle));

    // Sidebar.
    let side = vbox(0, &["sidebar"]);
    side.set_width_request(SIDEBAR_W);
    let new_btn = nav_row("list-add-symbolic", "New session", Some("Ctrl+Shift+N"));
    new_btn.set_margin_top(8);
    let master_row = gtk::Button::new();
    master_row.add_css_class("nav-row");
    master_row.add_css_class("master-row");
    let mr = hbox(10, &[]);
    mr.append(&gtk::Image::from_icon_name("system-users-symbolic"));
    let ml = label("Master chat", &[]);
    ml.set_hexpand(true);
    mr.append(&ml);
    let (space_seg, space_btns) = segmented(&["Code", "General"]);
    space_seg.add_css_class("space-switch");
    let master_dot = dot();
    set_dot(&master_dot, None);
    mr.append(&master_dot);
    master_row.set_child(Some(&mr));
    master_row.set_tooltip_text(Some("One chat that plans work and hands tasks to your sessions"));
    side.append(&space_seg);
    side.append(&new_btn);
    side.append(&master_row);
    let list = gtk::ListBox::new();
    list.add_css_class("sessions");
    list.set_selection_mode(gtk::SelectionMode::Single);
    let list_scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    side.append(&list_scroll);
    let footer = label("", &[]);
    footer.set_hexpand(true);
    let accounts_btn = gtk::Button::new();
    accounts_btn.add_css_class("ghost");
    let ab = hbox(6, &[]);
    ab.append(&gtk::Image::from_icon_name("avatar-default-symbolic"));
    ab.append(&gtk::Label::new(Some("Accounts")));
    accounts_btn.set_child(Some(&ab));
    accounts_btn.set_tooltip_text(Some("Claude accounts: add, sign in, remove"));
    let update_btn = gtk::Button::with_label("Update");
    update_btn.add_css_class("update-pill");
    update_btn.set_visible(false);
    let foot = hbox(8, &["footer"]);
    foot.append(&footer);
    foot.append(&update_btn);
    foot.append(&accounts_btn);
    side.append(&foot);

    // Center.
    let stack = gtk::Stack::new();
    stack.add_css_class("center");
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    let empty = vbox(10, &[]);
    empty.set_valign(gtk::Align::Center);
    empty.set_halign(gtk::Align::Center);
    let mark = mark(2.5);
    mark.set_halign(gtk::Align::Center);
    mark.set_margin_bottom(8);
    let title = label("Harbor", &["empty-title"]);
    title.set_xalign(0.5);
    let empty_text = label("", &["empty-text"]);
    empty_text.set_xalign(0.5);
    empty_text.set_justify(gtk::Justification::Center);
    let empty_btns = hbox(8, &[]);
    empty_btns.set_halign(gtk::Align::Center);
    empty_btns.set_margin_top(10);
    let empty_new = gtk::Button::with_label("New session");
    empty_new.add_css_class("primary");
    empty_btns.append(&empty_new);
    empty.append(&mark);
    empty.append(&title);
    empty.append(&empty_text);
    empty.append(&empty_btns);
    stack.add_named(&empty, Some("empty"));

    let git = GitPanel::new();
    let inner = gtk::Paned::new(gtk::Orientation::Horizontal);
    inner.set_start_child(Some(&stack));
    inner.set_end_child(Some(&git.root));
    inner.set_resize_end_child(false);
    inner.set_shrink_end_child(false);
    inner.set_shrink_start_child(false);
    inner.set_position((w - SIDEBAR_W - 380).max(420));
    let outer = gtk::Paned::new(gtk::Orientation::Horizontal);
    outer.set_start_child(Some(&side));
    outer.set_end_child(Some(&inner));
    outer.set_resize_start_child(false);
    outer.set_shrink_start_child(false);
    outer.set_position(SIDEBAR_W);
    window.set_child(Some(&outer));

    git_toggle.set_active(state.git_panel);
    git.root.set_visible(state.git_panel);

    let app = Rc::new(App {
        gapp: gapp.clone(),
        window: window.clone(),
        state: RefCell::new(state),
        list: list.clone(),
        tabs,
        stack,
        empty_text,
        footer,
        live: RefCell::new(HashMap::new()),
        tab_order: RefCell::new(Vec::new()),
        tab_widgets: RefCell::new(HashMap::new()),
        selected: RefCell::new(None),
        rows: RefCell::new(HashMap::new()),
        proj_meta: RefCell::new(HashMap::new()),
        branches: RefCell::new(HashMap::new()),
        rebuilding: Cell::new(false),
        quitting: Cell::new(false),
        update_btn: update_btn.clone(),
        update_state: Cell::new(0),
        update_ver: RefCell::new(String::new()),
        relaunch: Cell::new(false),
        git,
        git_toggle: git_toggle.clone(),
        icons: RefCell::new(Rc::new(FileIcons::default())),
        masters: RefCell::new(HashMap::new()),
        master_row: master_row.clone(),
        master_label: ml.clone(),
        master_dot,
        master_runs: RefCell::new(HashMap::new()),
        space: Cell::new(model::Space::Code),
        space_general: space_btns[1].clone(),
        usage: RefCell::new(crate::usage::load_cache()),
        usage_backoff: RefCell::new(HashMap::new()),
        ctl: RefCell::new(None),
    });
    {
        let a = app.clone();
        master_row.connect_clicked(move |_| a.open_master());
        let a = app.clone();
        accounts_btn.connect_clicked(move |_| a.accounts_dialog());
        let a = app.clone();
        update_btn.connect_clicked(move |_| a.on_update_clicked());
        let a = app.clone();
        space_btns[1].connect_toggled(move |t| {
            a.set_space(if t.is_active() { model::Space::General } else { model::Space::Code });
        });
    }
    app.start_ctl_server();
    app.start_update_checks();
    {
        // VS Code's file icons load off the UI thread, then the list redraws with them.
        let w = Rc::downgrade(&app);
        spawn_git(FileIcons::load, move |icons| {
            let Some(a) = w.upgrade() else { return };
            if let Some(fm) = a.window.pango_context().font_map() {
                for f in &icons.font_files {
                    crate::icons::add_font_file(&fm, f);
                }
            }
            *a.icons.borrow_mut() = Rc::new(icons);
            a.git.redraw(&a);
        });
        let theme = gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(&app.window));
        theme.add_search_path(crate::icon_dir());
    }

    {
        let a = app.clone();
        new_btn.connect_clicked(move |_| a.new_session_for_space());
        let a = app.clone();
        empty_new.connect_clicked(move |_| a.new_session_for_space());
        let a = app.clone();
        git_toggle.connect_toggled(move |t| {
            a.git.root.set_visible(t.is_active());
            a.state.borrow_mut().git_panel = t.is_active();
            a.save();
            if t.is_active() {
                a.refresh_git(true);
            }
        });
        let a = app.clone();
        list.connect_row_selected(move |_, row| {
            if a.rebuilding.get() {
                return;
            }
            if let Some(row) = row
                && let Some(id) = row.widget_name().strip_prefix("s:")
            {
                a.select_session(id);
            }
        });
    }

    app.git.wire(&app);
    app.install_shortcuts();
    app.install_timers();

    {
        let a = app.clone();
        window.connect_close_request(move |win| a.on_close_request(win));
        let a = app.clone();
        window.connect_is_active_notify(move |win| {
            if win.is_active() {
                a.mark_viewed();
                a.refresh_projects();
                a.refresh_git(false);
            }
        });
    }

    app.rebuild_sidebar();
    app.show_empty();
    if app.state.borrow().space == model::Space::General {
        app.space_general.set_active(true);
    }
    app.git.show_none();
    window.present();
    // For testing: HARBOR_OPEN=<session id> opens that session at startup.
    if let Ok(id) = std::env::var("HARBOR_OPEN") {
        app.select_row_for(&id);
    }
}

impl App {
    fn save(&self) {
        self.state.borrow().save();
    }

    fn weak(self: &Rc<Self>) -> Weak<Self> {
        Rc::downgrade(self)
    }

    // ---------- sidebar ----------

    fn rebuild_sidebar(self: &Rc<Self>) {
        self.rebuilding.set(true);
        self.list.remove_all();
        self.rows.borrow_mut().clear();
        self.proj_meta.borrow_mut().clear();
        let selected = self.selected.borrow().clone();
        let branches = self.branches.borrow().clone();
        let mut select_row = None;
        let st = self.state.borrow();
        let home = gtk::glib::home_dir().to_string_lossy().to_string();
        if self.space.get() == model::Space::General {
            // General: one flat list of sessions, newest first, each in its own folder.
            let mut general: Vec<(&Session, &Project)> = st
                .sessions
                .iter()
                .filter_map(|s| {
                    st.project(&s.project_id)
                        .filter(|p| p.space == model::Space::General)
                        .map(|p| (s, p))
                })
                .collect();
            general.sort_by_key(|x| std::cmp::Reverse(x.0.last_active));
            let head = gtk::ListBoxRow::new();
            head.set_selectable(false);
            head.set_activatable(false);
            head.add_css_class("section");
            let hb = hbox(6, &[]);
            hb.set_margin_start(10);
            hb.append(&label("Sessions", &["section-title"]));
            let n = label(&general.len().to_string(), &["section-meta"]);
            n.set_hexpand(true);
            hb.append(&n);
            head.set_child(Some(&hb));
            self.list.append(&head);
            if general.is_empty() {
                let row = gtk::ListBoxRow::new();
                row.set_selectable(false);
                row.set_activatable(false);
                let hint = label("None yet. Ask the General agent, or start one with New session", &["card-meta"]);
                hint.set_wrap(true);
                hint.set_margin_start(10);
                hint.set_margin_end(10);
                hint.set_margin_top(4);
                row.set_child(Some(&hint));
                self.list.append(&row);
            }
            for (sess, p) in general {
                let row = self.session_card(sess, &branches, Some(&p.name));
                if selected.as_deref() == Some(sess.id.as_str()) {
                    select_row = Some(row);
                }
            }
            drop(st);
            self.empty_text.set_text(
                "Give the General agent a job, or start a session yourself.\nSessions the agent starts work in parallel and report back to it.",
            );
            if let Some(r) = select_row {
                self.list.select_row(Some(&r));
            }
            self.rebuilding.set(false);
            self.refresh_dots();
            self.refresh_projects();
            return;
        }
        for p in &st.projects {
            // General sessions live in the other space; "Home" only shows once it has a session.
            if p.space == model::Space::General
                || (p.path == home && !st.sessions.iter().any(|s| s.project_id == p.id))
            {
                continue;
            }
            let row = gtk::ListBoxRow::new();
            row.set_selectable(false);
            row.set_activatable(false);
            row.add_css_class("section");
            row.set_widget_name(&format!("p:{}", p.id));
            let hb = hbox(6, &[]);
            hb.set_margin_start(10);
            let title = label(&p.name, &["section-title"]);
            title.set_ellipsize(pango::EllipsizeMode::End);
            title.set_tooltip_text(Some(&p.path));
            let meta = label("", &["section-meta"]);
            meta.set_hexpand(true);
            meta.set_ellipsize(pango::EllipsizeMode::End);
            meta.set_max_width_chars(10);
            title.set_width_chars(p.name.chars().count().min(18) as i32);
            self.proj_meta.borrow_mut().insert(p.id.clone(), meta.clone());
            let remove = icon_button("user-trash-symbolic", "Remove this project from Harbor (files stay on disk)");
            remove.add_css_class("danger-hover");
            let a = self.clone();
            let pid = p.id.clone();
            remove.connect_clicked(move |_| a.remove_project(&pid));
            hb.append(&title);
            hb.append(&meta);
            hb.append(&remove);
            row.set_child(Some(&hb));
            self.list.append(&row);

            let in_project: Vec<&Session> =
                st.sessions.iter().filter(|s| s.project_id == p.id).collect();
            if in_project.is_empty() {
                let row = gtk::ListBoxRow::new();
                row.set_selectable(false);
                row.set_activatable(false);
                let hint = label("No sessions yet", &["card-meta"]);
                hint.set_margin_start(10);
                hint.set_margin_top(4);
                hint.set_margin_bottom(4);
                row.set_child(Some(&hint));
                self.list.append(&row);
            }
            for s in in_project {
                let row = self.session_card(s, &branches, None);
                if selected.as_deref() == Some(s.id.as_str()) {
                    select_row = Some(row);
                }
            }
        }
        let has_projects = st.projects.iter().any(|p| p.space == model::Space::Code);
        drop(st);
        self.empty_text.set_text(if has_projects {
            "Pick a session on the left, or start a new one.\nEach session is its own Claude Code, side by side."
        } else {
            "Click New session and pick a repo folder.\nEach session is its own Claude Code, side by side."
        });
        if let Some(r) = select_row {
            self.list.select_row(Some(&r));
        }
        self.rebuilding.set(false);
        self.refresh_dots();
        self.refresh_projects();
    }

    /// One session card in the sidebar. `folder` replaces the branch line (General sessions).
    fn session_card(self: &Rc<Self>, s: &Session, branches: &HashMap<String, String>, folder: Option<&str>) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::new();
        row.set_widget_name(&format!("s:{}", s.id));
        let card = vbox(2, &["card"]);
        let top = hbox(8, &[]);
        let d = dot();
        let name = label(&s.name, &["card-title"]);
        name.set_hexpand(true);
        name.set_ellipsize(pango::EllipsizeMode::End);
        let time = label(&model::ago(s.last_active), &["card-time"]);
        let (a1, a2, a3, a4, a5) = (self.clone(), self.clone(), self.clone(), self.clone(), self.clone());
        let (i1, i2, i3, i4, i5) = (s.id.clone(), s.id.clone(), s.id.clone(), s.id.clone(), s.id.clone());
        let menu = menu_button(vec![
            ("Open in VS Code", false, Rc::new(move || a4.open_in_code(&a4.shell_command(&i4).1))),
            ("Open folder", false, Rc::new(move || a5.open_folder(&a5.shell_command(&i5).1))),
            ("Rename", false, Rc::new(move || a1.rename_session(&i1))),
            ("Restart", false, Rc::new(move || a2.restart_session(&i2))),
            ("Delete session", true, Rc::new(move || a3.delete_session(&i3))),
        ]);
        top.append(&d);
        top.append(&name);
        top.append(&time);
        top.append(&menu);
        let bottom = hbox(6, &[]);
        bottom.set_margin_start(15);
        let br = match folder {
            // The folder is usually just the session's name; only show it when it says something new.
            Some(f) if f == model::slug(&s.name) => String::new(),
            Some(f) => f.to_string(),
            None => branches.get(&s.id).cloned().unwrap_or_default(),
        };
        let bbox = hbox(4, &["card-meta"]);
        bbox.set_hexpand(true);
        let bicon = gtk::Image::from_icon_name(if folder.is_some() { "folder-symbolic" } else { "harbor-branch-symbolic" });
        bicon.set_pixel_size(12);
        let branch = label(&br, &["mono-meta"]);
        branch.set_ellipsize(pango::EllipsizeMode::End);
        bbox.append(&bicon);
        bbox.append(&branch);
        bbox.set_visible(!br.is_empty());
        let filler = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        filler.set_hexpand(br.is_empty());
        let chip = label(&subtitle_chip(s), &["tag"]);
        bottom.append(&bbox);
        bottom.append(&filler);
        if folder.is_some() && s.parent.is_some() {
            let by = label("by agent", &["tag"]);
            by.set_tooltip_text(Some("Started by the agent; it hears back when this finishes its task"));
            bottom.append(&by);
        }
        if s.worktree.is_some() {
            let wt = label("own copy", &["tag"]);
            wt.set_tooltip_text(Some("Works in its own git worktree"));
            bottom.append(&wt);
        }
        bottom.append(&chip);
        card.append(&top);
        card.append(&bottom);
        row.set_child(Some(&card));
        self.list.append(&row);
        self.rows.borrow_mut().insert(
            s.id.clone(),
            SessRow {
                dot: d,
                time,
                branch,
            },
        );
        row
    }

    /// Every open chat (session or master) that uses this account.
    fn chats_for(&self, account: &str) -> Vec<Rc<chat::Chat>> {
        let mut out = Vec::new();
        let st = self.state.borrow();
        for (id, l) in self.live.borrow().iter() {
            if let (Some(c), Some(s)) = (&l.chat, st.session(id))
                && s.account == account
            {
                out.push(c.clone());
            }
        }
        for (space, mv) in self.masters.borrow().iter() {
            let acc = match space {
                model::Space::Code => st.master.as_ref().map(|m| m.account.clone()),
                model::Space::General => st.general_master.as_ref().map(|m| m.account.clone()),
            };
            if acc.as_deref() == Some(account) {
                out.push(mv.chat.clone());
            }
        }
        out
    }

    /// New numbers for an account: keep anything the new reading doesn't include, then show them.
    fn update_usage(&self, account: &str, new: crate::usage::Usage) {
        let merged = {
            let mut map = self.usage.borrow_mut();
            let old = map.get(account).cloned().unwrap_or_default();
            let merged = crate::usage::Usage {
                five_left: new.five_left.or(old.five_left),
                five_reset: new.five_reset.or(old.five_reset),
                week_left: new.week_left.or(old.week_left),
                week_reset: new.week_reset.or(old.week_reset),
            };
            map.insert(account.to_string(), merged.clone());
            crate::usage::save_cache(&map);
            merged
        };
        let shown = merged.current();
        for c in self.chats_for(account) {
            c.set_usage(&shown);
        }
    }

    /// Show what we know right away. Claude Code reports fresh numbers after every turn; the
    /// usage endpoint is only asked when we know nothing yet, and never while it's refusing.
    fn refresh_usage(self: &Rc<Self>, account: &str, _force: bool) {
        let cached = self.usage.borrow().get(account).cloned();
        if let Some(u) = &cached {
            let shown = u.current();
            for c in self.chats_for(account) {
                c.set_usage(&shown);
            }
            return;
        }
        if self.usage_backoff.borrow().get(account).is_some_and(|t| Instant::now() < *t) {
            return;
        }
        // One request at a time per account.
        self.usage_backoff
            .borrow_mut()
            .insert(account.to_string(), Instant::now() + Duration::from_secs(60));
        let acc = model::account(account);
        let (w, name) = (self.weak(), account.to_string());
        spawn_git(
            move || crate::usage::fetch(&acc),
            move |res| {
                let Some(a) = w.upgrade() else { return };
                match res {
                    crate::usage::Fetched::Ok(u) => a.update_usage(&name, u),
                    crate::usage::Fetched::Busy => {
                        a.usage_backoff.borrow_mut().insert(name, Instant::now() + Duration::from_secs(15 * 60));
                    }
                    crate::usage::Fetched::Nothing => {}
                }
            },
        );
    }

    fn session_space(&self, id: &str) -> model::Space {
        let st = self.state.borrow();
        st.session(id)
            .and_then(|s| st.project(&s.project_id))
            .map(|p| p.space)
            .unwrap_or_default()
    }

    /// Switch the sidebar between Code and General.
    fn set_space(self: &Rc<Self>, space: model::Space) {
        if self.space.get() == space {
            return;
        }
        self.space.set(space);
        self.state.borrow_mut().space = space;
        self.save();
        self.master_label.set_text(if space == model::Space::Code { "Master chat" } else { "General agent" });
        self.master_row.set_tooltip_text(Some(if space == model::Space::Code {
            "One chat that plans work and hands tasks to your code sessions"
        } else {
            "Your general agent: does tasks itself or starts sessions that report back"
        }));
        self.master_row.remove_css_class("active");
        // Leave a session or master of the other space.
        let sel = self.selected.borrow().clone();
        if sel.as_deref().is_some_and(|id| self.session_space(id) != space) || sel.is_none() {
            *self.selected.borrow_mut() = None;
            self.show_empty();
            self.git.show_none();
        }
        self.rebuild_sidebar();
        self.rebuild_tabs();
        self.update_master_dot();
        if space == model::Space::General {
            // The agent is the main way in here, and General work has files, not branches.
            self.open_master();
            self.git.show_files();
        }
    }

    fn new_session_for_space(self: &Rc<Self>) {
        match self.space.get() {
            model::Space::Code => self.new_session_dialog(None),
            model::Space::General => self.general_session_dialog(),
        }
    }

    /// New General session: just a name, an account and a type; it gets its own folder in ~/Harbor.
    fn general_session_dialog(self: &Rc<Self>) {
        let accounts = model::accounts();
        let (win, content) = self.dialog("New general session", 420);
        let name = gtk::Entry::new();
        let n = self.state.borrow().projects.iter().filter(|p| p.space == model::Space::General).count() + 1;
        name.set_text(&format!("task {n}"));
        let (kind_seg, kinds) = segmented(&["Chat", "Claude terminal", "Terminal"]);
        let acc_names: Vec<&str> = accounts.iter().map(|a| a.name.as_str()).collect();
        let acc_dd = gtk::DropDown::from_strings(&acc_names);
        let last = self.state.borrow().sessions.last().map(|s| s.account.clone());
        if let Some(i) = last.and_then(|l| accounts.iter().position(|a| a.name == l)) {
            acc_dd.set_selected(i as u32);
        }
        let hint = label("It works in its own folder under ~/Harbor, so whatever it makes stays together.", &["hint"]);
        hint.set_wrap(true);
        hint.set_max_width_chars(44);
        content.append(&Self::field("Name", &name));
        content.append(&Self::field("Type", &kind_seg));
        content.append(&Self::field("Account", &acc_dd));
        content.append(&hint);
        let (buttons, cancel, start) = Self::dialog_buttons("Start session");
        content.append(&buttons);
        let submit = {
            let (a, win, name, claude_term, shell, acc_dd) =
                (self.clone(), win.clone(), name.clone(), kinds[1].clone(), kinds[2].clone(), acc_dd.clone());
            Rc::new(move || {
                let mut n = name.text().trim().to_string();
                if n.is_empty() {
                    n = "task".into();
                }
                let account = accounts[acc_dd.selected() as usize].name.clone();
                let kind = if shell.is_active() { Kind::Shell } else { Kind::Claude };
                let view = if claude_term.is_active() { model::View::Terminal } else { model::View::Chat };
                let id = a.create_general_session(&n, &account, kind, view, None, None);
                win.close();
                *a.selected.borrow_mut() = Some(id.clone());
                a.rebuild_sidebar();
                a.select_session(&id);
            })
        };
        let s1 = submit.clone();
        start.connect_clicked(move |_| s1());
        let s2 = submit.clone();
        name.connect_activate(move |_| s2());
        let w2 = win.clone();
        cancel.connect_clicked(move |_| w2.close());
        win.present();
        name.grab_focus();
        name.select_region(0, -1);
    }

    fn refresh_dots(&self) {
        let live = self.live.borrow();
        let st = self.state.borrow();
        for (id, row) in self.rows.borrow().iter() {
            let l = live.get(id);
            set_dot(&row.dot, l.map(|l| l.run.get()));
            let t = if l.is_some_and(|l| l.run.get() == Run::Working) {
                "now".to_string()
            } else {
                st.session(id).map(|s| model::ago(s.last_active)).unwrap_or_default()
            };
            if row.time.text() != t {
                row.time.set_text(&t);
            }
        }
        for (id, (_, d)) in self.tab_widgets.borrow().iter() {
            set_dot(d, live.get(id).map(|l| l.run.get()));
        }
        let running = live.values().filter(|l| l.run.get() != Run::Exited).count();
        let waiting = live.values().filter(|l| l.run.get() == Run::NeedsYou).count();
        let text = match (running, waiting) {
            (0, _) => "No sessions running".to_string(),
            (r, 0) => format!("{r} running"),
            (r, w) => format!("{r} running · {w} waiting for you"),
        };
        if self.footer.text() != text {
            self.footer.set_text(&text);
        }
    }

    fn refresh_projects(self: &Rc<Self>) {
        let (projects, sessions): ProjectRows = {
            let st = self.state.borrow();
            (
                st.projects.iter().map(|p| (p.id.clone(), p.path.clone())).collect(),
                st.sessions
                    .iter()
                    .map(|s| (s.id.clone(), s.project_id.clone(), s.worktree.clone()))
                    .collect(),
            )
        };
        if projects.is_empty() {
            return;
        }
        let w = self.weak();
        spawn_git(
            move || {
                let mut metas = Vec::new();
                let mut proj_branch: HashMap<String, (String, String)> = HashMap::new();
                for (id, path) in &projects {
                    let st = git::status(path);
                    let text = if !std::path::Path::new(path).is_dir() {
                        "folder missing".to_string()
                    } else if !st.is_repo {
                        "not git".to_string()
                    } else if st.files.is_empty() {
                        st.branch.clone()
                    } else {
                        format!("{} · {}", st.branch, st.files.len())
                    };
                    metas.push((id.clone(), text));
                    proj_branch.insert(id.clone(), (path.clone(), st.branch.clone()));
                }
                let mut branches = HashMap::new();
                for (sid, pid, wt) in sessions {
                    let Some((path, b)) = proj_branch.get(&pid) else { continue };
                    let b = match wt {
                        Some(w) => git::worktree_path(path, &w)
                            .and_then(|p| git::branch(&p))
                            .unwrap_or_else(|| format!("{w} (starts on first run)")),
                        None => b.clone(),
                    };
                    if !b.is_empty() {
                        branches.insert(sid, b);
                    }
                }
                (metas, branches)
            },
            move |(metas, branches)| {
                let Some(a) = w.upgrade() else { return };
                for (id, text) in metas {
                    if let Some(l) = a.proj_meta.borrow().get(&id)
                        && l.text() != text
                    {
                        l.set_text(&text);
                    }
                }
                for (sid, b) in &branches {
                    if let Some(r) = a.rows.borrow().get(sid)
                        && r.branch.text() != b.as_str()
                    {
                        r.branch.set_text(b);
                        if let Some(p) = r.branch.parent() {
                            p.set_visible(true);
                        }
                    }
                    if let Some(l) = a.live.borrow().get(sid)
                        && l.crumb_branch.text() != b.as_str()
                    {
                        l.crumb_branch.set_text(b);
                        if let Some(p) = l.crumb_branch.parent() {
                            p.set_visible(true);
                        }
                    }
                }
                *a.branches.borrow_mut() = branches;
            },
        );
    }

    fn show_empty(&self) {
        self.stack.set_visible_child_name("empty");
    }

    fn session_ids_in_order(&self) -> Vec<String> {
        let st = self.state.borrow();
        st.projects
            .iter()
            .flat_map(|p| st.sessions.iter().filter(move |s| s.project_id == p.id))
            .map(|s| s.id.clone())
            .collect()
    }

    fn select_row_for(&self, id: &str) {
        let mut child = self.list.first_child();
        while let Some(c) = child {
            if let Some(row) = c.downcast_ref::<gtk::ListBoxRow>()
                && row.widget_name() == format!("s:{id}")
            {
                self.list.select_row(Some(row));
                return;
            }
            child = c.next_sibling();
        }
    }

    fn cycle_session(self: &Rc<Self>, step: i32) {
        // Cycle through open tabs first; fall back to all sessions.
        let tabs = self.tab_order.borrow().clone();
        let ids = if tabs.len() > 1 { tabs } else { self.session_ids_in_order() };
        if ids.is_empty() {
            return;
        }
        let cur = self.selected.borrow().clone();
        let pos = cur.and_then(|c| ids.iter().position(|i| *i == c));
        let next = match pos {
            Some(p) => (p as i32 + step).rem_euclid(ids.len() as i32) as usize,
            None => 0,
        };
        self.select_row_for(&ids[next]);
    }

    // ---------- tabs ----------

    fn rebuild_tabs(self: &Rc<Self>) {
        while let Some(c) = self.tabs.first_child() {
            self.tabs.remove(&c);
        }
        self.tab_widgets.borrow_mut().clear();
        let order = self.tab_order.borrow().clone();
        let selected = self.selected.borrow().clone();
        for id in order {
            if self.session_space(&id) != self.space.get() {
                continue;
            }
            let Some(name) = self.state.borrow().session(&id).map(|s| s.name.clone()) else {
                continue;
            };
            let tab = hbox(7, &["tab"]);
            if selected.as_deref() == Some(id.as_str()) {
                tab.add_css_class("active");
            }
            let d = dot();
            let l = label(&name, &[]);
            l.set_ellipsize(pango::EllipsizeMode::End);
            l.set_max_width_chars(22);
            let close = gtk::Button::from_icon_name("window-close-symbolic");
            close.add_css_class("tab-close");
            close.set_tooltip_text(Some("Close tab (the session stays in the sidebar)"));
            close.set_valign(gtk::Align::Center);
            tab.append(&d);
            tab.append(&l);
            tab.append(&close);
            let click = gtk::GestureClick::new();
            click.set_button(0);
            let a = self.clone();
            let sid = id.clone();
            click.connect_released(move |g, _, _, _| match g.current_button() {
                2 => a.close_tab(&sid),
                1 => a.select_row_for(&sid),
                _ => {}
            });
            tab.add_controller(click);
            let a = self.clone();
            let sid = id.clone();
            close.connect_clicked(move |_| a.close_tab(&sid));
            self.tabs.append(&tab);
            self.tab_widgets.borrow_mut().insert(id, (tab, d));
        }
        self.refresh_dots();
    }

    fn mark_active_tab(&self) {
        let selected = self.selected.borrow().clone();
        for (id, (tab, _)) in self.tab_widgets.borrow().iter() {
            if selected.as_deref() == Some(id.as_str()) {
                tab.add_css_class("active");
            } else {
                tab.remove_css_class("active");
            }
        }
    }

    fn close_tab(self: &Rc<Self>, id: &str) {
        let working = self
            .live
            .borrow()
            .get(id)
            .is_some_and(|l| l.run.get() == Run::Working);
        let a = self.clone();
        let sid = id.to_string();
        let doit = move || {
            let was_selected = a.selected.borrow().as_deref() == Some(sid.as_str());
            let order = a.tab_order.borrow().clone();
            let pos = order.iter().position(|i| *i == sid).unwrap_or(0);
            a.stop_live(&sid);
            a.rebuild_tabs();
            if was_selected {
                let order = a.tab_order.borrow().clone();
                if order.is_empty() {
                    a.list.unselect_all();
                    *a.selected.borrow_mut() = None;
                    a.show_empty();
                    a.git.show_none();
                } else {
                    a.select_row_for(&order[pos.min(order.len() - 1)]);
                }
            }
            a.refresh_dots();
        };
        if working {
            self.confirm(
                "Stop this session?",
                "Claude is still working. Closing the tab stops it; you can pick the conversation up again from the sidebar.",
                "Stop",
                doit,
            );
        } else {
            doit();
        }
    }

    // ---------- sessions ----------

    fn select_session(self: &Rc<Self>, id: &str) {
        *self.selected.borrow_mut() = Some(id.to_string());
        if self.session_space(id) == model::Space::General {
            self.git.show_files();
        }
        self.master_row.remove_css_class("active");
        let running = self.live.borrow().contains_key(id);
        if !running {
            self.start_session(id);
        }
        let live = self.live.borrow().get(id).cloned();
        if let Some(l) = live {
            self.stack.set_visible_child(&l.page);
            if l.run.get() == Run::NeedsYou {
                l.run.set(Run::Idle);
            }
            match (&l.chat, &l.term) {
                (Some(c), _) if l.body.visible_child_name().as_deref() == Some("main") => c.focus(),
                (_, Some(t)) => {
                    t.grab_focus();
                }
                _ => {}
            }
        }
        self.mark_active_tab();
        self.refresh_dots();
        self.refresh_git(true);
    }

    fn mark_viewed(&self) {
        let sel = self.selected.borrow().clone();
        if let Some(id) = sel
            && let Some(l) = self.live.borrow().get(&id)
            && l.run.get() == Run::NeedsYou
        {
            l.run.set(Run::Idle);
        }
        self.refresh_dots();
    }

    /// argv + working directory for a session.
    fn command_for(&self, s: &Session, p: &Project) -> (Vec<String>, String) {
        let acc = model::account(&s.account);
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        let mut argv: Vec<String> = [
            "/usr/bin/env",
            "-u",
            "CLAUDE_CONFIG_DIR",
            "-u",
            "CLAUDECODE",
            "-u",
            "CLAUDE_CODE_ENTRYPOINT",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if let Some(dir) = &acc.dir {
            argv.push(format!("CLAUDE_CONFIG_DIR={}", dir.display()));
        }
        let wt_path = s
            .worktree
            .as_deref()
            .and_then(|w| git::worktree_path(&p.path, w));
        let mut cwd = wt_path.clone().unwrap_or_else(|| p.path.clone());
        match s.kind {
            Kind::Shell => argv.push(shell),
            Kind::Claude => {
                // A login shell gives Claude the same PATH and tools as Konsole does.
                argv.extend([shell, "-lc".into(), "exec \"$@\"".into(), "claude".into()]);
                argv.extend(["claude".into(), "-n".into(), s.name.clone()]);
                if let Some(c) = model::resume_target(&acc, s) {
                    argv.extend(["--resume".into(), c]);
                } else {
                    argv.extend(["--session-id".into(), s.id.clone()]);
                    if let (Some(w), None) = (&s.worktree, &wt_path) {
                        argv.extend(["-w".into(), w.clone()]);
                        cwd = p.path.clone();
                    }
                }
            }
        }
        (argv, cwd)
    }

    /// A plain login-less shell for a session's terminals, with its account set.
    fn shell_command(&self, id: &str) -> (Vec<String>, String) {
        let (acc_name, dir) = {
            let st = self.state.borrow();
            let s = st.session(id);
            let p = s.and_then(|s| st.project(&s.project_id));
            let dir = match (s, p) {
                (Some(s), Some(p)) => s
                    .worktree
                    .as_deref()
                    .and_then(|w| git::worktree_path(&p.path, w))
                    .unwrap_or_else(|| p.path.clone()),
                _ => gtk::glib::home_dir().to_string_lossy().to_string(),
            };
            (s.map(|s| s.account.clone()).unwrap_or_else(|| "main".into()), dir)
        };
        let acc = model::account(&acc_name);
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        let mut argv: Vec<String> = ["/usr/bin/env", "-u", "CLAUDE_CONFIG_DIR", "-u", "CLAUDECODE", "-u", "CLAUDE_CODE_ENTRYPOINT"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if let Some(d) = &acc.dir {
            argv.push(format!("CLAUDE_CONFIG_DIR={}", d.display()));
        }
        argv.push(shell);
        (argv, dir)
    }

    fn start_session(self: &Rc<Self>, id: &str) {
        let (s, p) = {
            let st = self.state.borrow();
            let Some(s) = st.session(id).cloned() else { return };
            let Some(p) = st.project(&s.project_id).cloned() else { return };
            (s, p)
        };
        let use_chat = s.kind == Kind::Claude && s.view == model::View::Chat;

        // Header bar: project / folder · branch · account · view switch.
        let crumbs = hbox(8, &["crumbs"]);
        let crumb_project = label(&p.name, &["crumb-dim"]);
        let slash = label("/", &["crumb-dim"]);
        let crumb_dir = label(&base_name(&p.path), &["crumb"]);
        crumb_dir.set_ellipsize(pango::EllipsizeMode::Middle);
        crumb_dir.set_tooltip_text(Some(&p.path));
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let br = self.branches.borrow().get(id).cloned().unwrap_or_default();
        let (branch_tag, crumb_branch) = branch_tag(&br);
        branch_tag.set_visible(!br.is_empty());
        let acc = label(&subtitle_chip(&s), &["tag"]);
        acc.set_valign(gtk::Align::Center);
        crumbs.append(&crumb_project);
        crumbs.append(&slash);
        crumbs.append(&crumb_dir);
        crumbs.append(&spacer);
        crumbs.append(&branch_tag);
        crumbs.append(&acc);
        let dock = dock::Dock::new(self, id);
        let term_btn = gtk::Button::new();
        term_btn.add_css_class("ghost");
        term_btn.set_valign(gtk::Align::Center);
        term_btn.set_tooltip_text(Some("This session's terminals: dev servers, builds (Ctrl+`)"));
        let tb = hbox(6, &[]);
        tb.append(&gtk::Image::from_icon_name("utilities-terminal-symbolic"));
        tb.append(&gtk::Label::new(Some("Terminals")));
        tb.append(&dock.count);
        term_btn.set_child(Some(&tb));
        let d2 = dock.clone();
        term_btn.connect_clicked(move |_| d2.toggle());
        crumbs.append(&term_btn);
        let switch_note = label("", &["switch-note"]);
        switch_note.set_visible(false);
        switch_note.set_valign(gtk::Align::Center);
        crumbs.append(&switch_note);
        if s.kind == Kind::Claude {
            let (seg, views) = segmented(&["Chat", "Claude terminal"]);
            seg.add_css_class("seg-small");
            seg.set_valign(gtk::Align::Center);
            views[if use_chat { 0 } else { 1 }].set_active(true);
            let a = self.clone();
            let sid = id.to_string();
            views[1].connect_toggled(move |t| {
                let view = if t.is_active() { model::View::Terminal } else { model::View::Chat };
                a.set_view(&sid, view);
            });
            crumbs.append(&seg);
        }

        let banner_label = label("", &[]);
        banner_label.set_hexpand(true);
        banner_label.set_wrap(true);
        let again = gtk::Button::with_label("Start again");
        again.add_css_class("primary");
        let close = gtk::Button::with_label("Close tab");
        close.add_css_class("soft");
        let bb = hbox(8, &["banner"]);
        bb.append(&banner_label);
        bb.append(&again);
        bb.append(&close);
        let banner = gtk::Revealer::new();
        banner.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        banner.set_transition_duration(250);
        banner.set_child(Some(&bb));

        let body = gtk::Stack::new();
        body.set_transition_type(gtk::StackTransitionType::Crossfade);
        body.set_transition_duration(160);
        body.set_vexpand(true);
        let diff_slot = vbox(0, &[]);
        let split = gtk::Paned::new(gtk::Orientation::Vertical);
        split.set_start_child(Some(&body));
        split.set_end_child(Some(&dock.root));
        split.set_resize_end_child(false);
        split.set_shrink_end_child(false);
        split.set_shrink_start_child(false);
        split.set_vexpand(true);
        {
            // Give the terminals a third of the height when they open, and never let a visible
            // panel be squashed to a sliver (e.g. when a session reopens before it has a size).
            let fit = |sp: &gtk::Paned, dock_visible: bool| {
                let max = sp.max_position();
                let pos = sp.position();
                if dock_visible && max > 0 && (pos < max / 3 || pos > max - 120) {
                    sp.set_position(max * 2 / 3);
                }
            };
            let (sp, d) = (split.clone(), dock.root.clone());
            dock.root.connect_visible_notify(move |r| fit(&sp, r.is_visible()));
            split.connect_notify_local(Some("max-position"), move |sp, _| fit(sp, d.is_visible()));
        }
        let page = vbox(0, &[]);
        page.append(&crumbs);
        page.append(&banner);
        page.append(&split);
        self.stack.add_named(&page, Some(id));

        let mut term = None;
        let mut chat_view = None;
        if use_chat {
            let prefs = self.prefs_for(&s.account, s.mode.clone(), s.model.clone(), s.effort.clone());
            let wa = self.weak();
            let sid = id.to_string();
            let make_spec: Rc<dyn Fn(&chat::Prefs) -> chat::Spec> = Rc::new(move |p| {
                wa.upgrade().map(|a| a.chat_spec(&sid, p)).unwrap_or(chat::Spec {
                    argv: vec!["false".into()],
                    cwd: "/".into(),
                    set_env: vec![],
                    unset_env: vec![],
                })
            });
            let wa = self.weak();
            let sid = id.to_string();
            let on_event: Rc<dyn Fn(chat::ChatEvent)> = Rc::new(move |e| {
                if let Some(a) = wa.upgrade() {
                    a.on_chat_event(&sid, e);
                }
            });
            let wa = self.weak();
            let sid = id.to_string();
            let on_prefs: Rc<dyn Fn(&chat::Prefs)> = Rc::new(move |p| {
                if let Some(a) = wa.upgrade() {
                    {
                        let mut st = a.state.borrow_mut();
                        if let Some(s) = st.sessions.iter_mut().find(|s| s.id == sid) {
                            s.mode = p.mode.clone();
                            s.model = p.model.clone();
                            s.effort = p.effort.clone();
                        }
                        st.default_mode = p.mode.clone();
                        st.default_model = p.model.clone();
                        st.default_effort = p.effort.clone();
                    }
                    a.save();
                }
            });
            let c = chat::Chat::new(prefs, make_spec, on_event, on_prefs);
            body.add_named(&c.root, Some("main"));
            // Show the earlier conversation of a resumed session.
            let acc = model::account(&s.account);
            if let Some(path) = model::transcript_path(&acc, &s.id) {
                let wc = Rc::downgrade(&c);
                spawn_git(move || chat::load_history(path), move |items| {
                    if let Some(c) = wc.upgrade() {
                        c.add_history(items);
                    }
                });
            }
            chat_view = Some(c);
        } else {
            let t = vte4::Terminal::new();
            setup_terminal(&t, self.state.borrow().font_scale.unwrap_or(1.0));
            let scroll = gtk::ScrolledWindow::builder()
                .child(&t)
                .hexpand(true)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build();
            body.add_named(&scroll, Some("main"));
            term = Some(t);
        }
        body.add_named(&diff_slot, Some("diff"));
        body.set_visible_child_name("main");

        let live = Rc::new(Live {
            page,
            body,
            diff_slot,
            term: term.clone(),
            chat: chat_view.clone(),
            dock: dock.clone(),
            pending_view: Cell::new(false),
            switch_note,
            banner,
            banner_label,
            crumb_dir,
            crumb_branch,
            pid: Cell::new(None),
            run: Cell::new(if use_chat { Run::Idle } else { Run::Working }),
            last_change: Cell::new(Instant::now()),
            work_started: Cell::new(None),
        });
        self.live.borrow_mut().insert(id.to_string(), live.clone());
        if !self.tab_order.borrow().iter().any(|i| i == id) {
            self.tab_order.borrow_mut().push(id.to_string());
        }
        self.rebuild_tabs();

        let a = self.clone();
        let sid = id.to_string();
        again.connect_clicked(move |_| a.restart_now(&sid));
        let a = self.clone();
        let sid = id.to_string();
        close.connect_clicked(move |_| a.close_tab(&sid));

        if let Some(c) = &chat_view {
            c.start();
            self.refresh_usage(&s.account, false);
        }
        if !dock.is_empty() {
            dock.root.set_visible(true);
        }
        if let Some(term) = term {
            let wl = Rc::downgrade(&live);
            term.connect_contents_changed(move |_| {
                if let Some(l) = wl.upgrade() {
                    l.last_change.set(Instant::now());
                }
            });
            let wl = Rc::downgrade(&live);
            let wa = self.weak();
            let sid = id.to_string();
            term.connect_bell(move |_| {
                if let (Some(l), Some(a)) = (wl.upgrade(), wa.upgrade())
                    && !a.is_viewing(&sid)
                    && l.run.get() != Run::Exited
                {
                    l.run.set(Run::NeedsYou);
                    a.refresh_dots();
                }
            });
            let wl = Rc::downgrade(&live);
            let wa = self.weak();
            term.connect_child_exited(move |_, code| {
                if let (Some(l), Some(a)) = (wl.upgrade(), wa.upgrade()) {
                    l.run.set(Run::Exited);
                    l.pid.set(None);
                    l.banner_label.set_text(&if code == 0 {
                        "This session has ended".to_string()
                    } else {
                        format!("This session stopped (exit code {})", code >> 8)
                    });
                    l.banner.set_reveal_child(true);
                    a.refresh_dots();
                }
            });

            let (argv, cwd) = self.command_for(&s, &p);
            let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            let wl = Rc::downgrade(&live);
            term.spawn_async(
                vte4::PtyFlags::DEFAULT,
                Some(&cwd),
                &argv_refs,
                &[],
                glib::SpawnFlags::DEFAULT,
                || {},
                -1,
                None::<&gio::Cancellable>,
                move |res| {
                    let Some(l) = wl.upgrade() else { return };
                    match res {
                        Ok(pid) => l.pid.set(Some(pid.0)),
                        Err(e) => {
                            l.run.set(Run::Exited);
                            l.banner_label.set_text(&format!("Could not start: {}", e.message()));
                            l.banner.set_reveal_child(true);
                        }
                    }
                },
            );
        }
        {
            let mut st = self.state.borrow_mut();
            if let Some(s) = st.sessions.iter_mut().find(|s| s.id == id) {
                s.last_active = model::now_secs();
            }
        }
        self.save();
        for ms in [2500, 6000] {
            let w = self.weak();
            glib::timeout_add_local_once(Duration::from_millis(ms), move || {
                if let Some(a) = w.upgrade() {
                    a.refresh_git(false);
                    a.refresh_projects();
                }
            });
        }
    }

    /// Picker values for a chat: its own choice, else the last choice made anywhere in
    /// Harbor, else the account's Claude Code settings.
    fn prefs_for(&self, account: &str, mode: Option<String>, model_: Option<String>, effort: Option<String>) -> chat::Prefs {
        let st = self.state.borrow();
        let (cc_model, cc_effort) = model::claude_defaults(&model::account(account));
        chat::Prefs {
            mode: mode.or_else(|| st.default_mode.clone()),
            model: model_.or_else(|| st.default_model.clone()).or(cc_model),
            effort: effort.or_else(|| st.default_effort.clone()).or(cc_effort),
        }
    }

    /// How to launch `claude` in stream-json mode for the chat view.
    fn chat_spec(&self, id: &str, prefs: &chat::Prefs) -> chat::Spec {
        let (s, p) = {
            let st = self.state.borrow();
            let s = st.session(id).cloned();
            let p = s.as_ref().and_then(|s| st.project(&s.project_id).cloned());
            (s, p)
        };
        let (Some(s), Some(p)) = (s, p) else {
            return chat::Spec { argv: vec!["false".into()], cwd: "/".into(), set_env: vec![], unset_env: vec![] };
        };
        let acc = model::account(&s.account);
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        let wt_path = s.worktree.as_deref().and_then(|w| git::worktree_path(&p.path, w));
        let mut cwd = wt_path.clone().unwrap_or_else(|| p.path.clone());
        let mut argv: Vec<String> = vec![
            shell,
            "-lc".into(),
            "exec \"$@\"".into(),
            "claude".into(),
            "claude".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--permission-prompt-tool".into(),
            "stdio".into(),
            "--include-partial-messages".into(),
            "--setting-sources=user,project,local".into(),
            "--settings".into(),
            "{}".into(),
            "--permission-mode".into(),
            prefs.mode.clone().unwrap_or_else(|| "auto".into()),
            "-n".into(),
            s.name.clone(),
        ];
        if let Some(m) = &prefs.model {
            argv.extend(["--model".into(), m.clone()]);
        }
        if let Some(e) = &prefs.effort {
            argv.extend(["--effort".into(), e.clone()]);
        }
        if let Some(c) = model::resume_target(&acc, &s) {
            argv.extend(["--resume".into(), c]);
        } else {
            argv.extend(["--session-id".into(), s.id.clone()]);
            if let (Some(w), None) = (&s.worktree, &wt_path) {
                argv.extend(["-w".into(), w.clone()]);
                cwd = p.path.clone();
            }
        }
        let mut set_env = Vec::new();
        let mut unset_env = vec!["CLAUDECODE".to_string(), "CLAUDE_CODE_ENTRYPOINT".to_string()];
        match &acc.dir {
            Some(d) => set_env.push(("CLAUDE_CONFIG_DIR".to_string(), d.display().to_string())),
            None => unset_env.push("CLAUDE_CONFIG_DIR".to_string()),
        }
        chat::Spec { argv, cwd, set_env, unset_env }
    }

    fn on_chat_event(self: &Rc<Self>, id: &str, e: chat::ChatEvent) {
        let Some(l) = self.live.borrow().get(id).cloned() else { return };
        match e {
            chat::ChatEvent::Working => {
                l.run.set(Run::Working);
                let mut st = self.state.borrow_mut();
                if let Some(s) = st.sessions.iter_mut().find(|s| s.id == id) {
                    s.last_active = model::now_secs();
                }
            }
            chat::ChatEvent::NeedsYou => {
                l.run.set(Run::NeedsYou);
                if !self.is_viewing(id) {
                    self.notify(id, "is asking for your OK", "Claude is waiting for permission in Harbor");
                }
            }
            chat::ChatEvent::Idle(worked) => {
                let viewing = self.is_viewing(id);
                l.run.set(if viewing { Run::Idle } else { Run::NeedsYou });
                if !viewing && worked > Duration::from_secs(5) {
                    self.notify(id, "is waiting for you", "Claude finished working in Harbor");
                }
                // If a master gave this task, tell it the result.
                self.report_to_master(id, worked);
                self.apply_pending_view(id);
            }
            chat::ChatEvent::Exited => l.run.set(Run::Idle),
            chat::ChatEvent::Usage(info) => {
                if let Some(u) = crate::usage::from_event(&info) {
                    let acc = self.state.borrow().session(id).map(|s| s.account.clone());
                    if let Some(acc) = acc {
                        self.update_usage(&acc, u);
                    }
                }
                return;
            }
        }
        self.save();
        self.refresh_dots();
    }

    fn set_view(self: &Rc<Self>, id: &str, view: model::View) {
        let changed = {
            let mut st = self.state.borrow_mut();
            match st.sessions.iter_mut().find(|s| s.id == id) {
                Some(s) if s.view != view => {
                    s.view = view;
                    true
                }
                _ => false,
            }
        };
        if !changed {
            return;
        }
        self.save();
        let live = self.live.borrow().get(id).cloned();
        if let Some(l) = live {
            let busy = l.chat.as_ref().is_some_and(|c| c.is_busy())
                || (l.term.is_some() && l.run.get() == Run::Working);
            if busy {
                // Never cut Claude off mid-task: switch once this turn is done.
                let showing = if l.chat.is_some() { model::View::Chat } else { model::View::Terminal };
                if view == showing {
                    l.pending_view.set(false);
                    l.switch_note.set_visible(false);
                } else {
                    l.pending_view.set(true);
                    l.switch_note.set_text(match view {
                        model::View::Terminal => "Switches after this turn",
                        model::View::Chat => "Switches after this turn",
                    });
                    l.switch_note.set_tooltip_text(Some("Claude is still working; the view changes as soon as this turn is done, so nothing gets cut off"));
                    l.switch_note.set_visible(true);
                }
                return;
            }
        }
        // Idle: swap over right away (same conversation, nothing is lost).
        let a = self.clone();
        let sid = id.to_string();
        glib::idle_add_local_once(move || a.restart_now(&sid));
    }

    /// Carry out a view switch that was waiting for Claude to finish.
    fn apply_pending_view(self: &Rc<Self>, id: &str) {
        let Some(l) = self.live.borrow().get(id).cloned() else { return };
        if !l.pending_view.replace(false) {
            return;
        }
        l.switch_note.set_visible(false);
        let showing = if l.chat.is_some() { model::View::Chat } else { model::View::Terminal };
        let wanted = self.state.borrow().session(id).map(|s| s.view).unwrap_or(showing);
        if wanted != showing {
            let a = self.clone();
            let sid = id.to_string();
            glib::idle_add_local_once(move || a.restart_now(&sid));
        }
    }

    /// Open a file from the Files tree as a read-only page in the selected session:
    /// code with highlighting, images, PDFs, CSV/TSV as a table, anything else as a card.
    fn open_file(self: &Rc<Self>, dir: &str, rel: &str) {
        let path = format!("{dir}/{rel}");
        let name = base_name(rel);
        let folder = std::path::Path::new(rel).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        let icon = self.icons.borrow().widget(&name);
        let closer = self.diff_closer();
        match viewer::what_for(&name) {
            viewer::What::Image => self.show_page(&viewer::image_page(icon, &name, &folder, &path, closer)),
            viewer::What::Pdf => self.show_page(&viewer::pdf_page(icon, &name, &folder, &path, closer)),
            viewer::What::Table(sep) => {
                let w = self.weak();
                let p2 = path.clone();
                spawn_git(
                    move || {
                        let bytes = std::fs::read(&p2).ok()?;
                        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(64 << 20)]).into_owned();
                        let mut t = viewer::parse_table(&text, sep);
                        let max = 2_000_000;
                        t.text = if text.len() > max {
                            let mut end = max;
                            while !text.is_char_boundary(end) {
                                end -= 1;
                            }
                            format!("{}\n… (cut here: file too long to show)", &text[..end])
                        } else {
                            text
                        };
                        Some(t)
                    },
                    move |t| {
                        let Some(a) = w.upgrade() else { return };
                        let closer = a.diff_closer();
                        match t {
                            Some(t) => a.show_page(&viewer::table_page(icon, &name, &folder, &path, t, closer)),
                            None => a.show_page(&viewer::other_page(icon, &name, &folder, &path, closer)),
                        }
                    },
                );
            }
            viewer::What::Text => {
                let w = self.weak();
                let p2 = path.clone();
                spawn_git(
                    move || {
                        let bytes = std::fs::read(&p2).ok()?;
                        if bytes.iter().take(8192).any(|b| *b == 0) {
                            return None;
                        }
                        let max = 600_000;
                        let mut t = String::from_utf8_lossy(&bytes[..bytes.len().min(max)]).into_owned();
                        if bytes.len() > max {
                            t.push_str("\n… (cut here: file too long to show)");
                        }
                        Some(t)
                    },
                    move |text| {
                        let Some(a) = w.upgrade() else { return };
                        let closer = a.diff_closer();
                        let Some(text) = text else {
                            a.show_page(&viewer::other_page(icon, &name, &folder, &path, closer));
                            return;
                        };
                        let has_code = ["code-insiders", "code"].iter().any(|b| glib::find_program_in_path(b).is_some());
                        let (a2, full) = (a.clone(), path.clone());
                        let page = diff::file_page(
                            icon,
                            &name,
                            &folder,
                            &text,
                            if has_code { "Open in VS Code" } else { "Open with default app" },
                            move || {
                                if has_code {
                                    a2.open_in_code(&full)
                                } else {
                                    viewer::open_default(&full)
                                }
                            },
                            closer,
                        );
                        a.show_page(&page);
                    },
                );
            }
        }
    }

    /// Closes the file/diff page of the selected session.
    fn diff_closer(self: &Rc<Self>) -> impl Fn() + 'static {
        let wl = self
            .selected
            .borrow()
            .as_ref()
            .and_then(|id| self.live.borrow().get(id).map(Rc::downgrade));
        move || {
            if let Some(l) = wl.as_ref().and_then(|w| w.upgrade()) {
                close_diff(&l);
            }
        }
    }

    /// Put a page in place of the selected session's chat/terminal.
    fn show_page(&self, page: &gtk::Box) {
        let Some(id) = self.selected.borrow().clone() else { return };
        let Some(l) = self.live.borrow().get(&id).cloned() else { return };
        while let Some(c) = l.diff_slot.first_child() {
            l.diff_slot.remove(&c);
        }
        l.diff_slot.append(page);
        l.body.set_visible_child_name("diff");
    }

    /// Show a diff inside the selected session, in place of its chat/terminal.
    fn open_diff(self: &Rc<Self>, file_for_icon: &str, title: &str, subtitle: &str, text: &str) {
        let Some(id) = self.selected.borrow().clone() else { return };
        let Some(l) = self.live.borrow().get(&id).cloned() else { return };
        let icon = if file_for_icon.is_empty() {
            let i = gtk::Image::from_icon_name("harbor-branch-symbolic");
            i.add_css_class("muted-icon");
            i.upcast::<gtk::Widget>()
        } else {
            self.icons.borrow().widget(file_for_icon)
        };
        let wl = Rc::downgrade(&l);
        let page = diff::diff_page(icon, title, subtitle, text, move || {
            if let Some(l) = wl.upgrade() {
                close_diff(&l);
            }
        });
        while let Some(c) = l.diff_slot.first_child() {
            l.diff_slot.remove(&c);
        }
        l.diff_slot.append(&page);
        l.body.set_visible_child_name("diff");
    }

    fn is_viewing(&self, id: &str) -> bool {
        self.window.is_active() && self.selected.borrow().as_deref() == Some(id)
    }

    fn is_running(&self, id: &str) -> bool {
        self.live
            .borrow()
            .get(id)
            .is_some_and(|l| l.run.get() != Run::Exited)
    }

    /// Stop the process (if any) and drop the terminal page; keeps the saved session.
    fn stop_live(&self, id: &str) {
        let live = self.live.borrow_mut().remove(id);
        if let Some(l) = live {
            if let Some(pid) = l.pid.get() {
                // SAFETY: plain kill(2) on a pid we spawned.
                unsafe {
                    libc::kill(pid, libc::SIGHUP);
                }
            }
            if let Some(c) = &l.chat {
                c.stop();
            }
            l.dock.stop_all();
            self.stack.remove(&l.page);
        }
        self.tab_order.borrow_mut().retain(|i| i != id);
    }

    fn restart_now(self: &Rc<Self>, id: &str) {
        self.stop_live(id);
        self.start_session(id);
        if self.selected.borrow().as_deref() == Some(id) {
            self.select_session(id);
        } else {
            self.select_row_for(id);
        }
    }

    fn restart_session(self: &Rc<Self>, id: &str) {
        if self.is_running(id) {
            let a = self.clone();
            let sid = id.to_string();
            self.confirm(
                "Restart this session?",
                "Claude Code is stopped and started again. The conversation is kept.",
                "Restart",
                move || a.restart_now(&sid),
            );
        } else {
            self.restart_now(id);
        }
    }

    fn delete_session(self: &Rc<Self>, id: &str) {
        let a = self.clone();
        let sid = id.to_string();
        self.confirm(
            "Delete this session from Harbor?",
            "It is stopped and removed from the sidebar. Your files are not touched, and Claude keeps the conversation in its history (claude --resume).",
            "Delete",
            move || {
                a.stop_live(&sid);
                {
                    let mut st = a.state.borrow_mut();
                    let pid = st.session(&sid).map(|s| s.project_id.clone());
                    st.sessions.retain(|s| s.id != sid);
                    if let Some(pid) = pid
                        && st.project(&pid).is_some_and(|p| p.space == model::Space::General)
                        && !st.sessions.iter().any(|s| s.project_id == pid)
                    {
                        st.projects.retain(|p| p.id != pid);
                    }
                }
                a.save();
                if a.selected.borrow().as_deref() == Some(sid.as_str()) {
                    *a.selected.borrow_mut() = None;
                    a.show_empty();
                    a.git.show_none();
                }
                a.rebuild_tabs();
                a.rebuild_sidebar();
            },
        );
    }

    fn rename_session(self: &Rc<Self>, id: &str) {
        let current = self
            .state
            .borrow()
            .session(id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let a = self.clone();
        let sid = id.to_string();
        self.prompt("Rename session", &current, false, move |name| {
            {
                let mut st = a.state.borrow_mut();
                if let Some(s) = st.sessions.iter_mut().find(|s| s.id == sid) {
                    s.name = name;
                }
            }
            a.save();
            a.rebuild_sidebar();
            a.rebuild_tabs();
        });
    }

    // ---------- projects ----------

    fn pick_folder(&self, parent: &impl IsA<gtk::Window>, done: impl FnOnce(Option<String>) + 'static) {
        let dialog = gtk::FileDialog::builder()
            .title("Choose a project folder")
            .modal(true)
            .build();
        dialog.select_folder(Some(parent), None::<&gio::Cancellable>, move |res| {
            done(res.ok().and_then(|f| f.path()).map(|p| p.to_string_lossy().to_string()));
        });
    }

    /// Add a folder as a project (or find it if it's already there); returns its id.
    fn add_project_path(self: &Rc<Self>, path: &str) -> String {
        if let Some(id) = self.state.borrow().projects.iter().find(|p| p.path == path).map(|p| p.id.clone()) {
            return id;
        }
        let p = Project {
            id: model::new_id(),
            name: base_name(path),
            path: path.to_string(),
            last_account: None,
            space: model::Space::Code,
        };
        let id = p.id.clone();
        self.state.borrow_mut().projects.push(p);
        self.save();
        self.rebuild_sidebar();
        id
    }

    fn remove_project(self: &Rc<Self>, pid: &str) {
        let name = self
            .state
            .borrow()
            .project(pid)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let a = self.clone();
        let pid = pid.to_string();
        self.confirm(
            &format!("Remove “{name}” from Harbor?"),
            "Its sessions are stopped and removed from the sidebar. Your files and git history are not touched.",
            "Remove",
            move || {
                let ids: Vec<String> = a
                    .state
                    .borrow()
                    .sessions
                    .iter()
                    .filter(|s| s.project_id == pid)
                    .map(|s| s.id.clone())
                    .collect();
                for id in &ids {
                    a.stop_live(id);
                }
                {
                    let mut st = a.state.borrow_mut();
                    st.sessions.retain(|s| s.project_id != pid);
                    st.projects.retain(|p| p.id != pid);
                }
                a.save();
                let sel = a.selected.borrow().clone();
                if sel.is_some_and(|s| ids.contains(&s)) {
                    *a.selected.borrow_mut() = None;
                    a.show_empty();
                    a.git.show_none();
                }
                a.rebuild_tabs();
                a.rebuild_sidebar();
            },
        );
    }

    fn open_folder(&self, path: &str) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        launcher.launch(Some(&self.window), None::<&gio::Cancellable>, |_| {});
    }

    fn open_in_code(&self, path: &str) {
        let bin = ["code-insiders", "code"]
            .into_iter()
            .find(|b| glib::find_program_in_path(b).is_some());
        if let Some(bin) = bin {
            let _ = gio::Subprocess::newv(
                &[std::ffi::OsStr::new(bin), std::ffi::OsStr::new(path)],
                gio::SubprocessFlags::NONE,
            );
        }
    }

    // ---------- dialogs ----------

    fn confirm(&self, title: &str, detail: &str, action: &str, ok: impl Fn() + 'static) {
        let d = gtk::AlertDialog::builder()
            .message(title)
            .detail(detail)
            .buttons(["Cancel", action])
            .cancel_button(0)
            .default_button(1)
            .modal(true)
            .build();
        d.choose(Some(&self.window), None::<&gio::Cancellable>, move |res| {
            if res == Ok(1) {
                ok();
            }
        });
    }

    /// A small dark dialog window with its own title row; returns (window, content box).
    fn dialog(&self, title: &str, width: i32) -> (gtk::Window, gtk::Box) {
        let win = gtk::Window::builder()
            .title(title)
            .modal(true)
            .transient_for(&self.window)
            .default_width(width)
            .resizable(false)
            .build();
        win.add_css_class("harbor-dialog");
        let head = hbox(0, &["dialog-head"]);
        let t = label(title, &["dialog-title"]);
        t.set_hexpand(true);
        let x = icon_button("window-close-symbolic", "Close");
        let w2 = win.clone();
        x.connect_clicked(move |_| w2.close());
        head.append(&t);
        head.append(&x);
        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&head));
        win.set_titlebar(Some(&handle));
        let content = vbox(14, &[]);
        content.set_margin_top(6);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        win.set_child(Some(&content));
        let esc = gtk::ShortcutController::new();
        let w2 = win.clone();
        esc.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Escape"),
            Some(gtk::CallbackAction::new(move |_, _| {
                w2.close();
                glib::Propagation::Stop
            })),
        ));
        win.add_controller(esc);
        (win, content)
    }

    fn field(name: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
        let b = vbox(0, &["field"]);
        b.append(&label(name, &["field-label"]));
        b.append(widget);
        b
    }

    fn dialog_buttons(ok_text: &str) -> (gtk::Box, gtk::Button, gtk::Button) {
        let hb = hbox(8, &[]);
        hb.set_halign(gtk::Align::End);
        hb.set_margin_top(4);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("ghost");
        let ok = gtk::Button::with_label(ok_text);
        ok.add_css_class("primary");
        hb.append(&cancel);
        hb.append(&ok);
        (hb, cancel, ok)
    }

    fn prompt(&self, title: &str, initial: &str, allow_empty: bool, ok: impl Fn(String) + 'static) {
        let (win, content) = self.dialog(title, 380);
        let entry = gtk::Entry::new();
        entry.set_text(initial);
        content.append(&Self::field("Name", &entry));
        let (buttons, cancel, save) = Self::dialog_buttons("Save");
        content.append(&buttons);
        let ok = Rc::new(ok);
        let submit = {
            let (win, entry, ok) = (win.clone(), entry.clone(), ok.clone());
            move || {
                let text = entry.text().trim().to_string();
                if allow_empty || !text.is_empty() {
                    ok(text);
                    win.close();
                }
            }
        };
        let s1 = submit.clone();
        save.connect_clicked(move |_| s1());
        entry.connect_activate(move |_| submit());
        let w2 = win.clone();
        cancel.connect_clicked(move |_| w2.close());
        win.present();
        entry.grab_focus();
    }

    /// The "Home" pseudo-project for sessions that don't belong to a repo.
    fn home_project(&self) -> String {
        let home = gtk::glib::home_dir().to_string_lossy().to_string();
        if let Some(p) = self.state.borrow().projects.iter().find(|p| p.path == home) {
            return p.id.clone();
        }
        let p = Project {
            id: model::new_id(),
            name: "Home".into(),
            path: home,
            last_account: None,
            space: model::Space::Code,
        };
        let id = p.id.clone();
        self.state.borrow_mut().projects.insert(0, p);
        self.save();
        id
    }

    fn new_session_dialog(self: &Rc<Self>, project: Option<String>) {
        // "Home" is always offered, so a session never needs a repo.
        self.home_project();
        // Code projects only: General sessions' folders belong to the other space.
        let code_projects = |a: &App| -> Vec<Project> {
            a.state.borrow().projects.iter().filter(|p| p.space == model::Space::Code).cloned().collect()
        };
        let projects: Rc<RefCell<Vec<Project>>> = Rc::new(RefCell::new(code_projects(self)));
        let current_project = project.or_else(|| {
            let sel = self.selected.borrow().clone()?;
            self.state.borrow().session(&sel).map(|s| s.project_id.clone())
        });
        let accounts = model::accounts();
        let (win, content) = self.dialog("New session", 440);

        // Project list, with "Add folder…" as the last entry.
        let proj_dd = gtk::DropDown::from_strings(&[]);
        let fill_projects = {
            let (projects, proj_dd) = (projects.clone(), proj_dd.clone());
            move |select_id: Option<&str>| {
                let ps = projects.borrow();
                let mut names: Vec<String> = ps.iter().map(|p| p.name.clone()).collect();
                names.push("Add folder…".into());
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                proj_dd.set_model(Some(&gtk::StringList::new(&refs)));
                let idx = select_id.and_then(|id| ps.iter().position(|p| p.id == id)).unwrap_or(0);
                proj_dd.set_selected(idx as u32);
            }
        };
        fill_projects(current_project.as_deref());
        let name = gtk::Entry::new();
        let acc_names: Vec<&str> = accounts.iter().map(|a| a.name.as_str()).collect();
        let acc_dd = gtk::DropDown::from_strings(&acc_names);
        // Chat = Claude in Harbor's chat view, Claude terminal = Claude's own terminal screen,
        // Terminal = a plain shell with no Claude.
        let (kind_seg, kinds) = segmented(&["Chat", "Claude terminal", "Terminal"]);
        let kind_field = Self::field("Type", &kind_seg);
        let home_path = gtk::glib::home_dir().to_string_lossy().to_string();

        let wt_switch = gtk::Switch::new();
        wt_switch.set_valign(gtk::Align::Center);
        let wt_row = hbox(12, &["option-row"]);
        let wt_text = vbox(2, &[]);
        wt_text.set_hexpand(true);
        wt_text.append(&label("Separate copy of the repo", &["card-title"]));
        let hint = label(
            "Use when another session already works in this repo, so they never overwrite each other (git worktree).",
            &["hint"],
        );
        hint.set_wrap(true);
        hint.set_max_width_chars(44);
        wt_text.append(&hint);
        wt_row.append(&wt_text);
        wt_row.append(&wt_switch);

        content.append(&Self::field("Project", &proj_dd));
        content.append(&kind_field);
        content.append(&Self::field("Name", &name));
        content.append(&Self::field("Account", &acc_dd));
        content.append(&wt_row);
        let (buttons, cancel, start) = Self::dialog_buttons("Start session");
        content.append(&buttons);

        // Defaults that follow the chosen project.
        let update = {
            let (a, projects, accounts) = (self.clone(), projects.clone(), accounts.clone());
            let (proj_dd, acc_dd, name, wt_switch, wt_row, home_path, shell_btn) = (
                proj_dd.clone(),
                acc_dd.clone(),
                name.clone(),
                wt_switch.clone(),
                wt_row.clone(),
                home_path.clone(),
                kinds[2].clone(),
            );
            Rc::new(move || {
                let ps = projects.borrow();
                let Some(p) = ps.get(proj_dd.selected() as usize) else { return };
                let is_repo = std::path::Path::new(&p.path).join(".git").exists();
                // A separate copy only makes sense for Claude in a repo.
                wt_row.set_visible(is_repo && p.path != home_path && !shell_btn.is_active());
                let st = a.state.borrow();
                let in_project: Vec<&Session> = st.sessions.iter().filter(|s| s.project_id == p.id).collect();
                name.set_text(&format!("session {}", in_project.len() + 1));
                let busy = in_project
                    .iter()
                    .any(|s| s.kind == Kind::Claude && s.worktree.is_none() && a.is_running(&s.id));
                wt_switch.set_active(busy);
                let want = p.last_account.clone().or_else(|| st.sessions.last().map(|s| s.account.clone()));
                let idx = want.and_then(|w| accounts.iter().position(|acc| acc.name == w)).unwrap_or(0);
                acc_dd.set_selected(idx as u32);
            })
        };
        update();
        {
            let (projects, proj_dd, wt_row, home_path) = (projects.clone(), proj_dd.clone(), wt_row.clone(), home_path.clone());
            kinds[2].connect_toggled(move |shell| {
                let ps = projects.borrow();
                if let Some(p) = ps.get(proj_dd.selected() as usize) {
                    let is_repo = std::path::Path::new(&p.path).join(".git").exists();
                    wt_row.set_visible(is_repo && p.path != home_path && !shell.is_active());
                }
            });
        }
        let last_pick = Rc::new(Cell::new(proj_dd.selected()));
        {
            let (a, win2, projects, update, last_pick) =
                (self.clone(), win.clone(), projects.clone(), update.clone(), last_pick.clone());
            let fill = Rc::new(fill_projects);
            proj_dd.connect_selected_notify(move |dd| {
                let n = projects.borrow().len() as u32;
                if dd.selected() == gtk::INVALID_LIST_POSITION {
                    return;
                }
                if dd.selected() < n {
                    last_pick.set(dd.selected());
                    update();
                    return;
                }
                // "Add folder…": pick a folder, add it, and select it.
                let (a2, projects2, fill2, update2, dd2, last2) =
                    (a.clone(), projects.clone(), fill.clone(), update.clone(), dd.clone(), last_pick.clone());
                a.pick_folder(&win2, move |path| match path {
                    Some(path) => {
                        let pid = a2.add_project_path(&path);
                        *projects2.borrow_mut() = code_projects(&a2);
                        fill2(Some(&pid));
                        last2.set(dd2.selected());
                        update2();
                    }
                    None => dd2.set_selected(last2.get()),
                });
            });
        }

        let submit = {
            let a = self.clone();
            let win = win.clone();
            let (projects, proj_dd, acc_dd, name, wt_switch, wt_row, claude_term_btn, shell_btn) = (
                projects.clone(),
                proj_dd.clone(),
                acc_dd.clone(),
                name.clone(),
                wt_switch.clone(),
                wt_row.clone(),
                kinds[1].clone(),
                kinds[2].clone(),
            );
            move || {
                let Some(p) = projects.borrow().get(proj_dd.selected() as usize).cloned() else { return };
                let kind = if shell_btn.is_active() { Kind::Shell } else { Kind::Claude };
                let view = if claude_term_btn.is_active() { model::View::Terminal } else { model::View::Chat };
                let account = accounts[acc_dd.selected() as usize].name.clone();
                let mut sname = name.text().trim().to_string();
                if sname.is_empty() {
                    sname = "session".into();
                }
                let id = model::new_id();
                let worktree = (wt_row.is_visible() && wt_switch.is_active())
                    .then(|| format!("{}-{}", model::slug(&sname), &id[..4]));
                let s = Session {
                    id: id.clone(),
                    project_id: p.id.clone(),
                    name: sname,
                    kind,
                    account: account.clone(),
                    worktree,
                    last_active: model::now_secs(),
                    view,
                    mode: None,
                    model: None,
                    effort: None,
                    terminals: Vec::new(),
                    parent: None,
                    conversation: None,
                };
                {
                    let mut st = a.state.borrow_mut();
                    if let Some(pp) = st.projects.iter_mut().find(|x| x.id == p.id) {
                        pp.last_account = Some(account);
                    }
                    st.sessions.push(s);
                }
                a.save();
                win.close();
                *a.selected.borrow_mut() = Some(id.clone());
                a.rebuild_sidebar();
                a.select_session(&id);
            }
        };
        let submit = Rc::new(submit);
        let s1 = submit.clone();
        start.connect_clicked(move |_| s1());
        let s2 = submit.clone();
        name.connect_activate(move |_| s2());
        let w2 = win.clone();
        cancel.connect_clicked(move |_| w2.close());
        win.present();
        name.grab_focus();
        name.select_region(0, -1);
    }

    // ---------- window-level behaviour ----------

    fn install_shortcuts(self: &Rc<Self>) {
        let ctrl = gtk::ShortcutController::new();
        ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
        ctrl.set_scope(gtk::ShortcutScope::Global);
        let add = |trigger: &str, f: Action| {
            let action = gtk::CallbackAction::new(move |_, _| {
                f();
                glib::Propagation::Stop
            });
            ctrl.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(action),
            ));
        };
        let a = self.clone();
        add("<Control><Shift>n", Rc::new(move || a.new_session_dialog(None)));
        let a = self.clone();
        add("<Control><Shift>g", Rc::new(move || a.git_toggle.set_active(!a.git_toggle.is_active())));
        let a = self.clone();
        add("<Control><Shift>w", Rc::new(move || {
            let sel = a.selected.borrow().clone();
            if let Some(id) = sel {
                a.close_tab(&id);
            }
        }));
        {
            let a = self.clone();
            let action = gtk::CallbackAction::new(move |_, _| {
                let sel = a.selected.borrow().clone();
                if let Some(id) = sel
                    && let Some(l) = a.live.borrow().get(&id)
                    && l.body.visible_child_name().as_deref() == Some("diff")
                {
                    close_diff(l);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            ctrl.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string("Escape"), Some(action)));
        }
        let a = self.clone();
        add("<Control>grave", Rc::new(move || {
            let sel = a.selected.borrow().clone();
            if let Some(id) = sel
                && let Some(l) = a.live.borrow().get(&id).cloned()
            {
                l.dock.toggle();
            }
        }));
        let a = self.clone();
        add("<Control>Page_Down", Rc::new(move || a.cycle_session(1)));
        let a = self.clone();
        add("<Control>Page_Up", Rc::new(move || a.cycle_session(-1)));
        let a = self.clone();
        add("<Control>equal", Rc::new(move || a.zoom(Some(0.1))));
        let a = self.clone();
        add("<Control>plus", Rc::new(move || a.zoom(Some(0.1))));
        let a = self.clone();
        add("<Control>minus", Rc::new(move || a.zoom(Some(-0.1))));
        let a = self.clone();
        add("<Control>0", Rc::new(move || a.zoom(None)));
        self.window.add_controller(ctrl);
    }

    fn zoom(&self, delta: Option<f64>) {
        let scale = match delta {
            Some(d) => (self.state.borrow().font_scale.unwrap_or(1.0) + d).clamp(0.6, 2.5),
            None => 1.0,
        };
        self.state.borrow_mut().font_scale = Some(scale);
        for l in self.live.borrow().values() {
            if let Some(t) = &l.term {
                t.set_font_scale(scale);
            }
            l.dock.set_font_scale(scale);
        }
        self.save();
    }

    /// Follow /clear, /new and /resume in Claude terminals: remember the conversation each
    /// running `claude` is on now, so reopening Harbor resumes that one and not the first.
    fn track_conversations(&self) {
        let running: Vec<(String, i32)> = self
            .live
            .borrow()
            .iter()
            .filter_map(|(id, l)| l.pid.get().map(|p| (id.clone(), p)))
            .collect();
        let mut changed = false;
        for (id, pid) in running {
            let acc = {
                let st = self.state.borrow();
                match st.session(&id) {
                    Some(s) if s.kind == Kind::Claude => model::account(&s.account),
                    _ => continue,
                }
            };
            let Some(conv) = model::live_conversation(&acc, pid) else { continue };
            let mut st = self.state.borrow_mut();
            if let Some(s) = st.sessions.iter_mut().find(|s| s.id == id) {
                let new = (conv != s.id).then_some(conv);
                if s.conversation != new {
                    s.conversation = new;
                    changed = true;
                }
            }
        }
        if changed {
            self.save();
        }
    }

    fn install_timers(self: &Rc<Self>) {
        // Session activity: working / waiting / finished.
        let w = self.weak();
        glib::timeout_add_local(Duration::from_millis(600), move || {
            let Some(a) = w.upgrade() else { return glib::ControlFlow::Break };
            for id in a.tick_activity() {
                a.apply_pending_view(&id);
            }
            glib::ControlFlow::Continue
        });
        // Git: cheap `git status` polls, only while the window is in use.
        let w = self.weak();
        glib::timeout_add_local(Duration::from_secs(3), move || {
            let Some(a) = w.upgrade() else { return glib::ControlFlow::Break };
            a.track_conversations();
            if a.window.is_active() {
                a.refresh_git(false);
                a.refresh_projects();
            }
            glib::ControlFlow::Continue
        });
        // Re-show limits each minute so a window that has reset flips back to full (no network).
        let w = self.weak();
        glib::timeout_add_local(Duration::from_secs(60), move || {
            let Some(a) = w.upgrade() else { return glib::ControlFlow::Break };
            let accounts: Vec<String> = a.usage.borrow().keys().cloned().collect();
            for acc in accounts {
                a.refresh_usage(&acc, false);
            }
            glib::ControlFlow::Continue
        });
        // "4m ago" labels.
        let w = self.weak();
        glib::timeout_add_local(Duration::from_secs(30), move || {
            let Some(a) = w.upgrade() else { return glib::ControlFlow::Break };
            a.refresh_dots();
            glib::ControlFlow::Continue
        });
    }

    /// Returns sessions whose Claude terminal just went from working to quiet.
    fn tick_activity(&self) -> Vec<String> {
        let mut changed = false;
        let mut finished: Vec<String> = Vec::new();
        let mut quiet_now: Vec<String> = Vec::new();
        let mut active: Vec<String> = Vec::new();
        for (id, l) in self.live.borrow().iter() {
            let run = l.run.get();
            if run == Run::Exited || l.chat.is_some() {
                continue;
            }
            let busy = l.last_change.get().elapsed() < QUIET;
            let viewing = self.is_viewing(id);
            if busy {
                if run != Run::Working {
                    l.run.set(Run::Working);
                    l.work_started.set(Some(Instant::now()));
                    changed = true;
                }
                active.push(id.clone());
            } else if run == Run::Working {
                let is_claude = self
                    .state
                    .borrow()
                    .session(id)
                    .is_some_and(|s| s.kind == Kind::Claude);
                l.run.set(if viewing || !is_claude { Run::Idle } else { Run::NeedsYou });
                let worked = l
                    .work_started
                    .take()
                    .map(|t| t.elapsed().saturating_sub(QUIET))
                    .unwrap_or_default();
                if !viewing && worked > Duration::from_secs(5) {
                    finished.push(id.clone());
                }
                quiet_now.push(id.clone());
                active.push(id.clone());
                changed = true;
            } else if run == Run::NeedsYou && viewing {
                l.run.set(Run::Idle);
                changed = true;
            }
        }
        if !active.is_empty() {
            let now = model::now_secs();
            let mut st = self.state.borrow_mut();
            for s in st.sessions.iter_mut().filter(|s| active.contains(&s.id)) {
                s.last_active = now;
            }
        }
        if changed {
            self.save();
            self.refresh_dots();
        }
        for id in finished {
            self.notify_finished(&id);
        }
        quiet_now
    }

    fn notify_finished(&self, id: &str) {
        self.notify(id, "is waiting for you", "Claude finished working in Harbor");
    }

    fn notify(&self, id: &str, what: &str, body: &str) {
        let Some(s) = self.state.borrow().session(id).cloned() else { return };
        if s.kind != Kind::Claude {
            return;
        }
        let n = gio::Notification::new(&format!("{} {what}", s.name));
        n.set_body(Some(body));
        self.gapp.send_notification(Some(&format!("harbor-{id}")), &n);
    }

    fn on_close_request(self: &Rc<Self>, win: &gtk::ApplicationWindow) -> glib::Propagation {
        self.track_conversations();
        {
            let mut st = self.state.borrow_mut();
            st.window_size = Some((win.width(), win.height()));
        }
        self.save();
        if self.quitting.get() {
            if self.relaunch.get() {
                crate::update::relaunch_after_exit();
            }
            return glib::Propagation::Proceed;
        }
        let running = self
            .live
            .borrow()
            .values()
            .filter(|l| l.run.get() != Run::Exited)
            .count();
        if running == 0 {
            if self.relaunch.get() {
                crate::update::relaunch_after_exit();
            }
            return glib::Propagation::Proceed;
        }
        let d = gtk::AlertDialog::builder()
            .message(format!(
                "{running} session{} still running. Quit Harbor?",
                if running == 1 { " is" } else { "s are" }
            ))
            .detail("They are stopped now. Click them next time to pick up where they left off.")
            .buttons(["Cancel", "Quit"])
            .cancel_button(0)
            .default_button(1)
            .modal(true)
            .build();
        let win2 = win.clone();
        let a = self.clone();
        d.choose(Some(win), None::<&gio::Cancellable>, move |res| {
            if res == Ok(1) {
                let ids: Vec<String> = a.live.borrow().keys().cloned().collect();
                for id in ids {
                    a.stop_live(&id);
                }
                for m in a.masters.borrow().values() {
                    m.chat.stop();
                }
                a.quitting.set(true);
                win2.close();
            }
        });
        glib::Propagation::Stop
    }

    // ---------- updates ----------

    /// Look for a newer release now (if a day has passed) and then every hour after that.
    fn start_update_checks(self: &Rc<Self>) {
        if !crate::update::enabled() {
            return;
        }
        let w = self.weak();
        glib::timeout_add_seconds_local(8, move || {
            if let Some(a) = w.upgrade() {
                a.check_for_update();
            }
            glib::ControlFlow::Break
        });
        let w = self.weak();
        glib::timeout_add_seconds_local(3600, move || {
            let Some(a) = w.upgrade() else { return glib::ControlFlow::Break };
            a.check_for_update();
            glib::ControlFlow::Continue
        });
    }

    fn check_for_update(self: &Rc<Self>) {
        if self.update_state.get() != 0 || !crate::update::due() {
            return;
        }
        let w = self.weak();
        spawn_git(crate::update::check, move |found| {
            let Some(a) = w.upgrade() else { return };
            if let Some(v) = found {
                *a.update_ver.borrow_mut() = v;
                a.set_update_state(1);
            }
        });
    }

    fn set_update_state(&self, state: u8) {
        self.update_state.set(state);
        let v = self.update_ver.borrow().clone();
        let b = &self.update_btn;
        b.set_visible(state != 0);
        b.set_sensitive(state != 2);
        let (text, tip) = match state {
            1 => ("Update".to_string(), format!("Harbor {v} is out. Click to install it; takes a few seconds")),
            2 => ("Updating…".to_string(), format!("Installing Harbor {v}")),
            3 => ("Restart".to_string(), format!("Harbor {v} is installed. Restart to use it; chats pick up where they left off")),
            4 => ("Update failed".to_string(), "Click to try again".to_string()),
            _ => (String::new(), String::new()),
        };
        b.set_label(&text);
        b.set_tooltip_text(Some(&tip));
    }

    fn on_update_clicked(self: &Rc<Self>) {
        match self.update_state.get() {
            1 | 4 => {
                self.set_update_state(2);
                let w = self.weak();
                spawn_git(crate::update::install, move |res| {
                    let Some(a) = w.upgrade() else { return };
                    match res {
                        Ok(()) => a.set_update_state(3),
                        Err(e) => {
                            a.set_update_state(4);
                            a.update_btn.set_tooltip_text(Some(&format!("{e}\nClick to try again")));
                        }
                    }
                });
            }
            3 => {
                self.relaunch.set(true);
                self.window.close();
            }
            _ => {}
        }
    }

    // ---------- git panel ----------

    /// (repo path, worktree name) of the selected session.
    fn git_target(&self) -> Option<(String, Option<String>)> {
        let sel = self.selected.borrow().clone()?;
        let st = self.state.borrow();
        let s = st.session(&sel)?;
        let p = st.project(&s.project_id)?;
        Some((p.path.clone(), s.worktree.clone()))
    }

    fn refresh_git(self: &Rc<Self>, force: bool) {
        if !self.git.root.is_visible() {
            return;
        }
        let Some((repo, wt)) = self.git_target() else {
            self.git.show_none();
            return;
        };
        let req = self.git.req.get() + 1;
        self.git.req.set(req);
        let want_log = force || self.git.graph_visible();
        let sel = self.selected.borrow().clone();
        let w = self.weak();
        spawn_git(
            move || {
                let dir = wt
                    .and_then(|w| git::worktree_path(&repo, &w))
                    .unwrap_or(repo);
                let st = git::status(&dir);
                let log = (want_log && st.is_repo).then(|| git::log(&dir));
                (dir, st, log)
            },
            move |(dir, st, log)| {
                let Some(a) = w.upgrade() else { return };
                if a.git.req.get() != req {
                    return;
                }
                if let Some(id) = &sel
                    && let Some(l) = a.live.borrow().get(id)
                {
                    let name = base_name(&dir);
                    if l.crumb_dir.text() != name {
                        l.crumb_dir.set_text(&name);
                        l.crumb_dir.set_tooltip_text(Some(&dir));
                    }
                    if st.is_repo {
                        if l.crumb_branch.text() != st.branch {
                            l.crumb_branch.set_text(&st.branch);
                        }
                        if let Some(p) = l.crumb_branch.parent() {
                            p.set_visible(true);
                        }
                    }
                }
                a.git.apply(&a, dir, st, log);
            },
        );
    }
}

fn setup_terminal(term: &vte4::Terminal, scale: f64) {
    term.set_hexpand(true);
    term.set_vexpand(true);
    term.set_scrollback_lines(10_000);
    term.set_scroll_on_output(false);
    term.set_scroll_on_keystroke(true);
    term.set_mouse_autohide(true);
    term.set_audible_bell(false);
    term.set_cursor_blink_mode(vte4::CursorBlinkMode::Off);
    term.set_font(Some(&pango::FontDescription::from_string("JetBrains Mono, monospace 10.5")));
    term.set_font_scale(scale);
    term.set_cell_height_scale(1.08);

    let c = |s: &str| gdk::RGBA::parse(s).unwrap_or(gdk::RGBA::BLACK);
    let palette: Vec<gdk::RGBA> = [
        "#2a2c33", "#ff7b72", "#7ee2a8", "#f2cc60", "#79b8ff", "#c4a7ff", "#6fd8e8", "#c9ccd3",
        "#5f6168", "#ff9a92", "#97ecbb", "#f8dc87", "#9cccff", "#d6c2ff", "#8fe5f0", "#ffffff",
    ]
    .iter()
    .map(|s| c(s))
    .collect();
    let refs: Vec<&gdk::RGBA> = palette.iter().collect();
    term.set_colors(Some(&c("#e4e4e7")), Some(&c("#1e1e21")), &refs);
    term.set_color_cursor(Some(&c("#ededed")));
    term.set_color_cursor_foreground(Some(&c("#1e1e21")));
    term.set_color_highlight(Some(&c("#3d3d45")));
    term.set_color_highlight_foreground(Some(&c("#ffffff")));

    // Clickable links: Ctrl+click opens them.
    if let Ok(re) = vte4::Regex::for_match(URL_PATTERN, PCRE2_MULTILINE) {
        let tag = term.match_add_regex(&re, 0);
        term.match_set_cursor_name(tag, "pointer");
    }
    let click = gtk::GestureClick::new();
    click.set_button(1);
    let tw = term.downgrade();
    click.connect_released(move |g, _, x, y| {
        let Some(t) = tw.upgrade() else { return };
        if !g.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
            return;
        }
        if let (Some(url), _) = t.check_match_at(x, y) {
            let root = t.root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(&url).launch(root.as_ref(), None::<&gio::Cancellable>, |_| {});
        }
    });
    term.add_controller(click);

    // Ctrl+Shift+C / Ctrl+Shift+V, like Konsole.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let tw = term.downgrade();
    keys.connect_key_pressed(move |_, key, _, mods| {
        let Some(t) = tw.upgrade() else { return glib::Propagation::Proceed };
        let cs = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
        if mods & cs == cs {
            match key.to_lower() {
                gdk::Key::c => {
                    t.copy_clipboard_format(vte4::Format::Text);
                    return glib::Propagation::Stop;
                }
                gdk::Key::v => {
                    t.paste_clipboard();
                    return glib::Propagation::Stop;
                }
                _ => {}
            }
        }
        glib::Propagation::Proceed
    });
    term.add_controller(keys);

    // Right-click menu.
    let group = gio::SimpleActionGroup::new();
    let copy = gio::SimpleAction::new("copy", None);
    let tw = term.downgrade();
    copy.connect_activate(move |_, _| {
        if let Some(t) = tw.upgrade() {
            t.copy_clipboard_format(vte4::Format::Text);
        }
    });
    let paste = gio::SimpleAction::new("paste", None);
    let tw = term.downgrade();
    paste.connect_activate(move |_, _| {
        if let Some(t) = tw.upgrade() {
            t.paste_clipboard();
        }
    });
    group.add_action(&copy);
    group.add_action(&paste);
    term.insert_action_group("term", Some(&group));
    let menu = gio::Menu::new();
    menu.append(Some("Copy"), Some("term.copy"));
    menu.append(Some("Paste"), Some("term.paste"));
    term.set_context_menu_model(Some(&menu));
}
