//! A VS Code-style folder tree for the selected session's repo, with the user's
//! VS Code file icons, git status colours and dimmed ignored files.

use super::*;
use std::collections::HashSet;

#[derive(Clone, PartialEq, Eq, Debug)]
struct Item {
    rel: String,
    name: String,
    dir: bool,
    depth: usize,
    ignored: bool,
}

pub(super) struct FilesPanel {
    pub(super) root: gtk::Box,
    list: gtk::ListBox,
    title: gtk::Label,
    dir: RefCell<Option<String>>,
    expanded: RefCell<HashSet<String>>,
    items: RefCell<Vec<Item>>,
    /// Status class per changed path (st-mod, st-new, ...), and folders that contain changes.
    marks: RefCell<HashMap<String, (&'static str, char)>>,
    req: Cell<u64>,
}

/// List the visible tree: the root plus every expanded folder, folders first.
fn walk(base: &str, expanded: &HashSet<String>) -> Vec<Item> {
    let ignored: Vec<String> = git::run(base, &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory"])
        .map(|o| o.lines().map(|l| l.trim_end_matches('/').to_string()).collect())
        .unwrap_or_default();
    let is_ignored = |rel: &str| ignored.iter().any(|i| rel == i || rel.starts_with(&format!("{i}/")));
    let mut out = Vec::new();
    fn go(
        base: &str,
        rel: &str,
        depth: usize,
        expanded: &HashSet<String>,
        is_ignored: &dyn Fn(&str) -> bool,
        out: &mut Vec<Item>,
    ) {
        let dir = if rel.is_empty() { base.to_string() } else { format!("{base}/{rel}") };
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let mut entries: Vec<(String, bool)> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if name == ".git" {
                    return None;
                }
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                Some((name, is_dir))
            })
            .collect();
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        for (name, is_dir) in entries {
            if out.len() > 4000 {
                return;
            }
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            out.push(Item {
                rel: r.clone(),
                name,
                dir: is_dir,
                depth,
                ignored: is_ignored(&r),
            });
            if is_dir && expanded.contains(&r) {
                go(base, &r, depth + 1, expanded, is_ignored, out);
            }
        }
    }
    go(base, "", 0, expanded, &is_ignored, &mut out);
    out
}

impl FilesPanel {
    pub(super) fn new() -> Rc<FilesPanel> {
        let root = vbox(0, &[]);
        let head = hbox(8, &["section-head"]);
        let title = label("", &["section-name"]);
        title.set_ellipsize(pango::EllipsizeMode::End);
        title.set_hexpand(true);
        head.append(&title);
        let list = gtk::ListBox::new();
        list.add_css_class("files");
        list.add_css_class("tree");
        list.set_activate_on_single_click(true);
        root.append(&head);
        root.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
        );
        Rc::new(FilesPanel {
            root,
            list,
            title,
            dir: RefCell::new(None),
            expanded: RefCell::new(HashSet::new()),
            items: RefCell::new(Vec::new()),
            marks: RefCell::new(HashMap::new()),
            req: Cell::new(0),
        })
    }

    pub(super) fn wire(self: &Rc<Self>, app: &Rc<App>) {
        let (w, wa) = (Rc::downgrade(self), Rc::downgrade(app));
        self.list.connect_row_activated(move |_, row| {
            let (Some(f), Some(a)) = (w.upgrade(), wa.upgrade()) else { return };
            let Some(item) = f.items.borrow().get(row.index() as usize).cloned() else { return };
            if item.dir {
                {
                    let mut ex = f.expanded.borrow_mut();
                    if !ex.remove(&item.rel) {
                        ex.insert(item.rel.clone());
                    }
                }
                f.reload(&a);
            } else if let Some(dir) = f.dir.borrow().clone() {
                a.open_file(&dir, &item.rel);
            }
        });
    }

    /// Called on every git refresh: new folder, new status colours, maybe new files.
    pub(super) fn update(self: &Rc<Self>, app: &Rc<App>, dir: Option<&str>, st: &GitStatus) {
        let changed_dir = self.dir.borrow().as_deref() != dir;
        if changed_dir {
            *self.dir.borrow_mut() = dir.map(String::from);
            self.expanded.borrow_mut().clear();
            self.items.borrow_mut().clear();
            self.list.remove_all();
            self.title.set_text(dir.map(base_name).as_deref().unwrap_or("No session selected"));
        }
        // Status marks, VS Code style: the file's own colour, and its folders get the colour too.
        let mut marks: HashMap<String, (&'static str, char)> = HashMap::new();
        for f in &st.files {
            let (class, letter) = match f.letter() {
                'U' => ("st-new", 'U'),
                'A' => ("st-add", 'A'),
                'D' => ("st-del", 'D'),
                '!' => ("st-conflict", '!'),
                'R' | 'C' => ("st-new", 'R'),
                c => ("st-mod", c),
            };
            let path = f.path.trim_end_matches('/').to_string();
            let mut parent = std::path::Path::new(&path).parent();
            while let Some(p) = parent {
                let ps = p.to_string_lossy().to_string();
                if ps.is_empty() {
                    break;
                }
                marks.entry(ps).or_insert((class, '•'));
                parent = p.parent();
            }
            marks.insert(path, (class, letter));
        }
        let marks_changed = *self.marks.borrow() != marks;
        *self.marks.borrow_mut() = marks;
        if self.root.is_mapped() || changed_dir {
            self.reload_if(app, changed_dir || marks_changed);
        }
    }

    /// No session selected.
    pub(super) fn clear(&self) {
        *self.dir.borrow_mut() = None;
        self.items.borrow_mut().clear();
        self.list.remove_all();
        self.title.set_text("Open a session to browse its files");
    }

    pub(super) fn reload(self: &Rc<Self>, app: &Rc<App>) {
        self.reload_if(app, true);
    }

    fn reload_if(self: &Rc<Self>, app: &Rc<App>, force: bool) {
        let Some(dir) = self.dir.borrow().clone() else { return };
        let expanded = self.expanded.borrow().clone();
        let req = self.req.get() + 1;
        self.req.set(req);
        let (w, wa) = (Rc::downgrade(self), Rc::downgrade(app));
        spawn_git(
            move || walk(&dir, &expanded),
            move |items| {
                let (Some(f), Some(a)) = (w.upgrade(), wa.upgrade()) else { return };
                if f.req.get() != req || (!force && *f.items.borrow() == items) {
                    return;
                }
                f.fill(&a, items);
            },
        );
    }

    fn fill(&self, app: &Rc<App>, items: Vec<Item>) {
        // Keep the scroll position across refreshes.
        let adj = self
            .list
            .parent()
            .and_then(|p| p.parent())
            .and_downcast::<gtk::ScrolledWindow>()
            .map(|s| s.vadjustment());
        let pos = adj.as_ref().map(|a| a.value());
        self.list.remove_all();
        let icons = app.icons.borrow().clone();
        let marks = self.marks.borrow();
        let expanded = self.expanded.borrow();
        for it in &items {
            let row = gtk::ListBoxRow::new();
            let hb = hbox(6, &["tree-row"]);
            hb.set_margin_start(8 + (it.depth as i32) * 14);
            if it.dir {
                let open = expanded.contains(&it.rel);
                let chev = gtk::Image::from_icon_name(if open { "pan-down-symbolic" } else { "pan-end-symbolic" });
                chev.add_css_class("muted-icon");
                chev.set_pixel_size(12);
                hb.append(&chev);
                if let Some(icon) = icons.folder_widget(&it.name, open) {
                    hb.append(&icon);
                }
            } else {
                let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                spacer.set_size_request(12, -1);
                hb.append(&spacer);
                hb.append(&icons.widget(&it.name));
            }
            let name = label(&it.name, &["file-name"]);
            name.set_ellipsize(pango::EllipsizeMode::End);
            name.set_hexpand(true);
            if it.ignored {
                name.add_css_class("ignored");
            }
            hb.append(&name);
            if let Some((class, letter)) = marks.get(&it.rel) {
                name.add_css_class(class);
                let l = label(&letter.to_string(), &["letter", class]);
                hb.append(&l);
            }
            hb.set_tooltip_text(Some(&it.rel));
            row.set_child(Some(&hb));
            self.list.append(&row);
        }
        drop(marks);
        drop(expanded);
        *self.items.borrow_mut() = items;
        if let (Some(adj), Some(pos)) = (adj, pos) {
            glib::idle_add_local_once(move || adj.set_value(pos));
        }
    }
}
