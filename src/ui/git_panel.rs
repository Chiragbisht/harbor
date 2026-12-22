//! The right-hand source control panel, laid out like VS Code's:
//! message + Commit, Staged Changes / Changes with file icons, and a Graph.

use super::*;

pub(super) struct GitPanel {
    pub(super) root: gtk::Box,
    branch: gtk::Label,
    sync: gtk::Label,
    path: gtk::Label,
    msg: gtk::Label,
    entry: gtk::Entry,
    commit_btn: gtk::Button,
    commit_label: gtk::Label,
    push_btn: gtk::Button,
    pull_btn: gtk::Button,
    refresh_btn: gtk::Button,
    files: gtk::ListBox,
    graph: gtk::ListBox,
    graph_box: gtk::Box,
    files_view: Rc<files::FilesPanel>,
    files_tab: gtk::ToggleButton,
    pages: gtk::Stack,
    dir: RefCell<Option<String>>,
    status: RefCell<GitStatus>,
    commits: RefCell<Vec<Commit>>,
    /// What each row of `files` stands for: (file, staged group?).
    rows: RefCell<Vec<Option<(FileChange, bool)>>>,
    pub(super) req: Cell<u64>,
}

/// VS Code's git decoration colours (Dark Modern).
fn status_style(f: &FileChange, staged: bool) -> (&'static str, &'static str, char) {
    let letter = if staged {
        match f.index {
            ' ' | '?' => f.letter(),
            c => c,
        }
    } else if f.index == '?' {
        'U'
    } else {
        f.work
    };
    match letter {
        'M' => ("st-mod", "Modified", 'M'),
        'A' => ("st-add", "Added", 'A'),
        'U' if f.index == '?' => ("st-new", "Untracked", 'U'),
        'U' => ("st-conflict", "Conflict", '!'),
        'D' => ("st-del", "Deleted", 'D'),
        'R' | 'C' => ("st-new", "Renamed", 'R'),
        'T' => ("st-mod", "Type changed", 'T'),
        c => ("st-mod", "Changed", c),
    }
}

impl GitPanel {
    pub(super) fn new() -> GitPanel {
        let root = vbox(0, &["gitpanel"]);
        root.set_width_request(320);

        let head = hbox(4, &["git-head"]);
        let branch_icon = gtk::Image::from_icon_name("harbor-branch-symbolic");
        branch_icon.add_css_class("muted-icon");
        let branch = label("", &["git-branch"]);
        branch.set_ellipsize(pango::EllipsizeMode::End);
        let sync = label("", &["tag", "mono"]);
        sync.set_visible(false);
        sync.set_valign(gtk::Align::Center);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let pull_btn = gtk::Button::with_label("Pull");
        pull_btn.add_css_class("ghost");
        pull_btn.set_valign(gtk::Align::Center);
        pull_btn.set_tooltip_text(Some("Get new commits from the remote and put yours on top (git pull --rebase)"));
        let push_btn = gtk::Button::with_label("Push");
        push_btn.add_css_class("ghost");
        push_btn.set_valign(gtk::Align::Center);
        push_btn.set_tooltip_text(Some("Send your commits to the remote"));
        let refresh_btn = icon_button("view-refresh-symbolic", "Refresh");
        head.append(&branch_icon);
        head.append(&branch);
        head.append(&sync);
        head.append(&spacer);
        head.append(&pull_btn);
        head.append(&push_btn);
        head.append(&refresh_btn);

        let path = label("", &["git-path"]);
        path.set_ellipsize(pango::EllipsizeMode::Middle);
        let msg = label("", &["git-msg"]);
        msg.set_wrap(true);
        msg.set_selectable(true);
        msg.set_visible(false);

        let commit = vbox(8, &["git-commit"]);
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("Message"));
        let commit_btn = gtk::Button::new();
        commit_btn.add_css_class("primary");
        let cb = hbox(8, &[]);
        cb.set_halign(gtk::Align::Center);
        cb.append(&gtk::Image::from_icon_name("object-select-symbolic"));
        let commit_label = gtk::Label::new(Some("Commit"));
        cb.append(&commit_label);
        commit_btn.set_child(Some(&cb));
        commit.append(&entry);
        commit.append(&commit_btn);

        let files = gtk::ListBox::new();
        files.add_css_class("files");
        files.set_activate_on_single_click(true);
        let files_scroll = gtk::ScrolledWindow::builder()
            .child(&files)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();

        let graph = gtk::ListBox::new();
        graph.add_css_class("graph-list");
        graph.set_activate_on_single_click(true);
        let graph_box = vbox(0, &[]);
        let gh = hbox(8, &["section-head"]);
        gh.append(&label("Graph", &["section-name"]));
        graph_box.append(&gh);
        graph_box.append(
            &gtk::ScrolledWindow::builder()
                .child(&graph)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
        );

        let split = gtk::Paned::new(gtk::Orientation::Vertical);
        split.set_start_child(Some(&files_scroll));
        split.set_end_child(Some(&graph_box));
        split.set_vexpand(true);
        split.set_shrink_start_child(false);
        split.set_shrink_end_child(false);
        split.set_position(420);

        // Source control and Files, switched like VS Code's activity bar.
        let scm = vbox(0, &[]);
        scm.append(&head);
        scm.append(&path);
        scm.append(&msg);
        scm.append(&commit);
        scm.append(&split);
        let files_view = files::FilesPanel::new();
        let pages = gtk::Stack::new();
        pages.set_transition_type(gtk::StackTransitionType::Crossfade);
        pages.set_transition_duration(150);
        pages.set_vexpand(true);
        pages.add_named(&scm, Some("scm"));
        pages.add_named(&files_view.root, Some("files"));
        let (switch, tabs) = segmented(&["Source control", "Files"]);
        switch.add_css_class("panel-switch");
        let files_tab = tabs[1].clone();
        root.append(&switch);
        root.append(&pages);

        GitPanel {
            root,
            branch,
            sync,
            path,
            msg,
            entry,
            commit_btn,
            commit_label,
            push_btn,
            pull_btn,
            refresh_btn,
            files,
            graph,
            graph_box,
            files_view,
            files_tab,
            pages,
            dir: RefCell::new(None),
            status: RefCell::new(GitStatus::default()),
            commits: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            req: Cell::new(0),
        }
    }

    pub(super) fn graph_visible(&self) -> bool {
        self.graph_box.is_mapped()
    }

    pub(super) fn wire(&self, app: &Rc<App>) {
        self.files_view.wire(app);
        let (w, pages) = (Rc::downgrade(app), self.pages.clone());
        self.files_tab.connect_toggled(move |t| {
            pages.set_visible_child_name(if t.is_active() { "files" } else { "scm" });
            if t.is_active()
                && let Some(a) = w.upgrade()
            {
                a.git.files_view.reload(&a);
            }
        });
        let w = Rc::downgrade(app);
        self.refresh_btn.connect_clicked(move |_| {
            if let Some(a) = w.upgrade() {
                a.refresh_git(true);
            }
        });
        let w = Rc::downgrade(app);
        self.files.connect_row_activated(move |_, row| {
            let Some(a) = w.upgrade() else { return };
            let item = a.git.rows.borrow().get(row.index() as usize).cloned().flatten();
            let dir = a.git.dir.borrow().clone();
            let (Some((f, staged)), Some(dir)) = (item, dir) else { return };
            let name = base_name(&f.path);
            let folder = std::path::Path::new(f.path.trim_end_matches('/'))
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let what = if staged { "Staged" } else if f.index == '?' { "New file" } else { "Working tree" };
            let subtitle = if folder.is_empty() { what.to_string() } else { format!("{folder}  ·  {what}") };
            let wa = Rc::downgrade(&a);
            let (dir2, rel) = (dir.clone(), f.path.clone());
            spawn_git(
                move || if staged { git::diff_staged(&dir, &f.path) } else { git::diff_worktree(&dir, &f) },
                move |text| {
                    let Some(a) = wa.upgrade() else { return };
                    // A binary file (image, PDF, …) has no text diff: show the file itself.
                    let binary = text.starts_with("Binary files")
                        || text.contains("\nBinary files ")
                        || text.starts_with("(no text changes: mode change or binary file)");
                    if binary && std::path::Path::new(&dir2).join(&rel).is_file() {
                        a.open_file(&dir2, &rel);
                    } else {
                        a.open_diff(&name, &name, &subtitle, &text);
                    }
                },
            );
        });
        let w = Rc::downgrade(app);
        self.graph.connect_row_activated(move |_, row| {
            let Some(a) = w.upgrade() else { return };
            let commit = a.git.commits.borrow().get(row.index() as usize).cloned();
            let dir = a.git.dir.borrow().clone();
            let (Some(c), Some(dir)) = (commit, dir) else { return };
            let subtitle = format!("{} · {} · {}", c.hash, c.author, c.date);
            let wa = Rc::downgrade(&a);
            spawn_git(move || git::show(&dir, &c.hash), move |text| {
                if let Some(a) = wa.upgrade() {
                    a.open_diff("", &c.subject, &subtitle, &text);
                }
            });
        });

        let commit = {
            let w = Rc::downgrade(app);
            move || {
                let Some(a) = w.upgrade() else { return };
                let message = a.git.entry.text().trim().to_string();
                if message.is_empty() {
                    a.git.say("Write a commit message first");
                    a.git.entry.grab_focus();
                    return;
                }
                let Some(dir) = a.git.dir.borrow().clone() else { return };
                let stage_everything = !a.git.status.borrow().files.iter().any(|f| f.staged());
                a.git.commit_btn.set_sensitive(false);
                let wa = Rc::downgrade(&a);
                spawn_git(
                    move || {
                        if stage_everything {
                            git::stage_all(&dir)?;
                        }
                        git::commit(&dir, &message)
                    },
                    move |res| {
                        let Some(a) = wa.upgrade() else { return };
                        a.git.commit_btn.set_sensitive(true);
                        match res {
                            Ok(out) => {
                                a.git.entry.set_text("");
                                a.git.say(&format!("Committed: {}", first_line(&out)));
                            }
                            Err(e) => a.git.say(&format!("Commit failed: {e}")),
                        }
                        a.refresh_git(true);
                    },
                );
            }
        };
        let commit = Rc::new(commit);
        let c1 = commit.clone();
        self.commit_btn.connect_clicked(move |_| c1());
        self.entry.connect_activate(move |_| commit());

        let w = Rc::downgrade(app);
        self.push_btn.connect_clicked(move |b| {
            let Some(a) = w.upgrade() else { return };
            let Some(dir) = a.git.dir.borrow().clone() else { return };
            let upstream = a.git.status.borrow().upstream.is_some();
            b.set_sensitive(false);
            a.git.say("Pushing…");
            let (wa, b) = (Rc::downgrade(&a), b.clone());
            spawn_git(move || git::push(&dir, upstream), move |res| {
                b.set_sensitive(true);
                let Some(a) = wa.upgrade() else { return };
                match res {
                    Ok(_) => a.git.say("Pushed"),
                    Err(e) => a.git.say(&format!("Push failed: {e}")),
                }
                a.refresh_git(true);
            });
        });
        let w = Rc::downgrade(app);
        self.pull_btn.connect_clicked(move |b| {
            let Some(a) = w.upgrade() else { return };
            let Some(dir) = a.git.dir.borrow().clone() else { return };
            b.set_sensitive(false);
            a.git.say("Pulling…");
            let (wa, b) = (Rc::downgrade(&a), b.clone());
            spawn_git(move || git::pull(&dir), move |res| {
                b.set_sensitive(true);
                let Some(a) = wa.upgrade() else { return };
                match res {
                    Ok(out) => a.git.say(&format!("Pulled: {}", first_line(&out))),
                    Err(e) => a.git.say(&format!("Pull failed: {e}")),
                }
                a.refresh_git(true);
            });
        });
    }

    /// Switch the panel to the Files view (General sessions have no git to show).
    pub(super) fn show_files(&self) {
        self.files_tab.set_active(true);
    }

    pub(super) fn say(&self, text: &str) {
        self.msg.set_text(text);
        self.msg.set_visible(!text.is_empty());
    }

    pub(super) fn show_none(&self) {
        *self.dir.borrow_mut() = None;
        *self.status.borrow_mut() = GitStatus::default();
        self.commits.borrow_mut().clear();
        self.rows.borrow_mut().clear();
        self.files_view.clear();
        self.branch.set_text("Source control");
        self.commit_label.set_text("Commit");
        self.sync.set_visible(false);
        self.path.set_text("Open a session to see its repo");
        self.say("");
        self.files.remove_all();
        self.graph.remove_all();
        self.set_actions(false);
    }

    fn set_actions(&self, on: bool) {
        for w in [&self.commit_btn, &self.push_btn, &self.pull_btn] {
            w.set_sensitive(on);
        }
        self.entry.set_sensitive(on);
    }

    /// Force the file list to redraw (e.g. once VS Code's icons have loaded).
    pub(super) fn redraw(&self, app: &Rc<App>) {
        let st = self.status.borrow().clone();
        if let Some(dir) = self.dir.borrow().clone()
            && st.is_repo
        {
            self.fill_files(app, &dir, &st.files);
        }
    }

    pub(super) fn apply(&self, app: &Rc<App>, dir: String, st: GitStatus, log: Option<Vec<Commit>>) {
        let dir_changed = self.dir.borrow().as_deref() != Some(dir.as_str());
        if dir_changed {
            *self.dir.borrow_mut() = Some(dir.clone());
            // Show the home folder as ~ (the tooltip keeps the full path).
            let home = gtk::glib::home_dir().to_string_lossy().to_string();
            let short = match dir.strip_prefix(&home) {
                Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
                _ => dir.clone(),
            };
            self.path.set_text(&short);
            self.path.set_tooltip_text(Some(&dir));
            self.say("");
        }
        self.files_view.update(app, Some(&dir), &st);
        if !st.is_repo {
            self.branch.set_text("Not a git repository");
            self.sync.set_visible(false);
            *self.status.borrow_mut() = st;
            self.files.remove_all();
            self.graph.remove_all();
            self.rows.borrow_mut().clear();
            self.commits.borrow_mut().clear();
            self.set_actions(false);
            return;
        }
        self.set_actions(true);
        self.branch.set_text(&st.branch);
        let sync = match (&st.upstream, st.ahead, st.behind) {
            (None, _, _) => "not pushed".to_string(),
            (Some(_), 0, 0) => String::new(),
            (Some(_), a, 0) => format!("↑{a}"),
            (Some(_), 0, b) => format!("↓{b}"),
            (Some(_), a, b) => format!("↑{a} ↓{b}"),
        };
        self.sync.set_text(&sync);
        self.sync.set_visible(!sync.is_empty());

        let n = st.files.len();
        let staged = st.files.iter().filter(|f| f.staged()).count();
        self.commit_label.set_text(&if n == 0 {
            "Commit".to_string()
        } else if staged > 0 {
            format!("Commit {staged} staged")
        } else {
            format!("Commit all {n}")
        });
        self.commit_btn.set_sensitive(n > 0);

        if dir_changed || *self.status.borrow() != st {
            self.fill_files(app, &dir, &st.files);
            *self.status.borrow_mut() = st;
        }
        if let Some(log) = log
            && (dir_changed || *self.commits.borrow() != log)
        {
            self.fill_graph(&log);
            *self.commits.borrow_mut() = log;
        }
    }

    fn section_row(&self, name: &str, count: usize) {
        let row = gtk::ListBoxRow::new();
        row.set_activatable(false);
        row.set_selectable(false);
        row.add_css_class("section-row");
        let hb = hbox(8, &["section-head"]);
        let l = label(name, &["section-name"]);
        l.set_hexpand(true);
        hb.append(&l);
        hb.append(&label(&count.to_string(), &["count"]));
        row.set_child(Some(&hb));
        self.files.append(&row);
        self.rows.borrow_mut().push(None);
    }

    fn fill_files(&self, app: &Rc<App>, dir: &str, files: &[FileChange]) {
        self.files.remove_all();
        self.rows.borrow_mut().clear();
        if files.is_empty() {
            let row = gtk::ListBoxRow::new();
            row.set_activatable(false);
            row.set_selectable(false);
            row.set_child(Some(&label("No changes. Everything is committed", &["muted-note"])));
            self.files.append(&row);
            self.rows.borrow_mut().push(None);
            return;
        }
        let icons = app.icons.borrow().clone();
        let staged: Vec<&FileChange> = files.iter().filter(|f| f.staged()).collect();
        let changed: Vec<&FileChange> = files.iter().filter(|f| f.unstaged()).collect();
        for (group, list, is_staged) in [("Staged Changes", &staged, true), ("Changes", &changed, false)] {
            if list.is_empty() {
                continue;
            }
            self.section_row(group, list.len());
            for f in list.iter() {
                let (class, what, letter) = status_style(f, is_staged);
                let row = gtk::ListBoxRow::new();
                let hb = hbox(8, &["file-row"]);
                let name_text = base_name(&f.path);
                hb.append(&icons.widget(&name_text));
                let name = label(&name_text, &["file-name", class]);
                name.set_ellipsize(pango::EllipsizeMode::End);
                let folder = std::path::Path::new(f.path.trim_end_matches('/'))
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                let fl = label(&folder, &["file-path"]);
                fl.set_hexpand(true);
                fl.set_ellipsize(pango::EllipsizeMode::Start);
                let action = icon_button(
                    if is_staged { "list-remove-symbolic" } else { "list-add-symbolic" },
                    if is_staged { "Unstage" } else { "Stage" },
                );
                action.add_css_class("row-action");
                let letter_l = label(&letter.to_string(), &["letter", class]);
                letter_l.set_tooltip_text(Some(what));
                hb.append(&name);
                hb.append(&fl);
                hb.append(&action);
                hb.append(&letter_l);
                let stat = if is_staged { f.staged_stat } else { f.work_stat };
                let lines = match stat {
                    Some((a, r)) => format!("\n+{a}  −{r} lines"),
                    None if f.path.ends_with('/') => String::new(),
                    None => "\nbinary or not readable".into(),
                };
                hb.set_tooltip_text(Some(&format!("{} · {what}{lines}", f.path)));
                row.set_child(Some(&hb));
                self.files.append(&row);
                self.rows.borrow_mut().push(Some(((*f).clone(), is_staged)));

                let w = Rc::downgrade(app);
                let (dir, path) = (dir.to_string(), f.path.clone());
                action.connect_clicked(move |b| {
                    let Some(a) = w.upgrade() else { return };
                    b.set_sensitive(false);
                    let (dir, path) = (dir.clone(), path.clone());
                    let wa = Rc::downgrade(&a);
                    spawn_git(
                        move || if is_staged { git::unstage(&dir, &path) } else { git::stage(&dir, &path) },
                        move |res| {
                            let Some(a) = wa.upgrade() else { return };
                            if let Err(e) = res {
                                a.git.say(&e);
                            }
                            a.refresh_git(false);
                        },
                    );
                });
            }
        }
    }

    fn fill_graph(&self, log: &[Commit]) {
        self.graph.remove_all();
        // Deep merge history far below shouldn't push every row to the right: cap at 3 lanes.
        let lanes = log
            .iter()
            .take(60)
            .map(|c| c.graph.trim_end().chars().count().div_ceil(2))
            .max()
            .unwrap_or(1)
            .clamp(1, MAX_LANES);
        let n = log.len();
        for (i, c) in log.iter().enumerate() {
            let row = gtk::ListBoxRow::new();
            let hb = hbox(8, &["graph-row"]);
            let area = gtk::DrawingArea::new();
            area.set_content_width((lanes as i32) * LANE_W as i32 + 6);
            area.set_content_height(28);
            let cols: Vec<char> = c.graph.chars().collect();
            let head = c.refs.contains("HEAD");
            let (first, last) = (i == 0, i + 1 == n);
            area.set_draw_func(move |_, cr, _w, h| draw_lanes(cr, &cols, h as f64, first, last, head));
            hb.append(&area);
            let subj = label(&c.subject, &["commit-subject"]);
            subj.set_ellipsize(pango::EllipsizeMode::End);
            subj.set_hexpand(true);
            hb.append(&subj);
            let refs: Vec<&str> = c.refs.split(", ").filter(|r| !r.is_empty() && *r != "HEAD").collect();
            for (k, r) in refs.iter().copied().enumerate() {
                if k == 1 {
                    let more = label(&format!("+{}", refs.len() - 1), &["ref-tag"]);
                    more.set_valign(gtk::Align::Center);
                    more.set_tooltip_text(Some(&refs[1..].join("\n")));
                    hb.append(&more);
                    break;
                }
                let current = r.starts_with("HEAD -> ");
                let r = r.trim_start_matches("HEAD -> ").trim_start_matches("tag: ");
                let tag = hbox(4, &["ref-tag"]);
                if current {
                    tag.add_css_class("current");
                }
                let ic = gtk::Image::from_icon_name("harbor-branch-symbolic");
                ic.set_pixel_size(12);
                tag.append(&ic);
                let l = label(r, &[]);
                l.set_ellipsize(pango::EllipsizeMode::End);
                l.set_max_width_chars(12);
                tag.append(&l);
                tag.set_valign(gtk::Align::Center);
                tag.set_tooltip_text(Some(r));
                hb.append(&tag);
            }
            let stat_line = match c.stat {
                Some((f, a, r)) => {
                    let st = label("", &["commit-stat"]);
                    st.set_markup(&format!(
                        "<span foreground=\"#4cc38a\">+{}</span> <span foreground=\"#ee6b6e\">−{}</span>",
                        short_num(a),
                        short_num(r)
                    ));
                    st.set_valign(gtk::Align::Center);
                    hb.append(&st);
                    format!("\n+{a} −{r} in {f} file{}", if f == 1 { "" } else { "s" })
                }
                None => String::new(),
            };
            hb.set_tooltip_text(Some(&format!("{}\n{} · {} · {}{stat_line}", c.subject, c.hash, c.author, c.date)));
            row.set_child(Some(&hb));
            self.graph.append(&row);
        }
    }
}

/// 1234 -> "1.2k", so big commits don't push the row around.
fn short_num(n: u32) -> String {
    if n >= 10_000 {
        format!("{}k", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

const MAX_LANES: usize = 3;
const LANE_W: f64 = 10.0;

const LANE_COLORS: [(f64, f64, f64); 5] = [
    (0.42, 0.62, 1.0),
    (0.90, 0.64, 0.26),
    (0.30, 0.76, 0.54),
    (0.78, 0.47, 0.87),
    (0.90, 0.28, 0.30),
];

fn draw_lanes(cr: &gtk::cairo::Context, cols: &[char], h: f64, first: bool, last: bool, head: bool) {
    cr.set_line_width(1.5);
    let mid = h / 2.0;
    for (i, ch) in cols.iter().enumerate() {
        if i % 2 != 0 {
            continue;
        }
        let lane = i / 2;
        if lane >= MAX_LANES {
            break;
        }
        let x = 8.0 + lane as f64 * LANE_W;
        let (r, g, b) = LANE_COLORS[lane % LANE_COLORS.len()];
        cr.set_source_rgb(r, g, b);
        match ch {
            '|' => {
                cr.move_to(x, 0.0);
                cr.line_to(x, h);
                let _ = cr.stroke();
            }
            '*' => {
                let top = if first { mid } else { 0.0 };
                let bottom = if last { mid } else { h };
                cr.move_to(x, top);
                cr.line_to(x, bottom);
                let _ = cr.stroke();
                cr.arc(x, mid, 4.0, 0.0, std::f64::consts::TAU);
                if head {
                    cr.set_source_rgb(0.094, 0.094, 0.106);
                    let _ = cr.fill_preserve();
                    cr.set_source_rgb(r, g, b);
                    cr.set_line_width(2.0);
                    let _ = cr.stroke();
                    cr.set_line_width(1.5);
                } else {
                    let _ = cr.fill();
                }
            }
            _ => {}
        }
    }
}
