//! A session's own shell tabs (dev servers, builds, logs), shown under the chat or terminal.
//! Each tab can have a start command and can be restarted on its own.

use super::*;
use crate::model::TermSpec;

struct DockTerm {
    id: String,
    holder: gtk::Box,
    term: RefCell<Option<vte4::Terminal>>,
    pid: Rc<Cell<Option<i32>>>,
    tab: gtk::Box,
    name: gtk::Label,
}

pub(super) struct Dock {
    pub(super) root: gtk::Box,
    tabs: gtk::Box,
    stack: gtk::Stack,
    terms: RefCell<Vec<DockTerm>>,
    session: String,
    app: Weak<App>,
    pub(super) count: gtk::Label,
}

impl Dock {
    pub(super) fn new(app: &Rc<App>, session: &str) -> Rc<Dock> {
        let root = vbox(0, &["dock"]);
        let head = hbox(4, &["dock-head"]);
        let tabs = hbox(2, &[]);
        let tabs_scroll = gtk::ScrolledWindow::builder()
            .child(&tabs)
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .build();
        let add = icon_button("list-add-symbolic", "New terminal for this session");
        let hide = icon_button("pan-down-symbolic", "Hide terminals (Ctrl+`)");
        head.append(&tabs_scroll);
        head.append(&add);
        head.append(&hide);
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        root.append(&head);
        root.append(&stack);
        let dock = Rc::new(Dock {
            root,
            tabs,
            stack,
            terms: RefCell::new(Vec::new()),
            session: session.to_string(),
            app: Rc::downgrade(app),
            count: label("", &["mono-meta"]),
        });
        let w = Rc::downgrade(&dock);
        add.connect_clicked(move |_| {
            if let Some(d) = w.upgrade() {
                d.add_new();
            }
        });
        let r = dock.root.clone();
        hide.connect_clicked(move |_| r.set_visible(false));
        let specs: Vec<TermSpec> = app
            .state
            .borrow()
            .session(session)
            .map(|s| s.terminals.clone())
            .unwrap_or_default();
        for spec in specs {
            dock.add(&spec);
        }
        dock.root.set_visible(false);
        dock.update_count();
        dock
    }

    fn update_count(&self) {
        let n = self.terms.borrow().len();
        self.count.set_text(&if n == 0 { String::new() } else { n.to_string() });
        self.count.set_visible(n > 0);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.terms.borrow().is_empty()
    }

    /// Show the panel; opens a first terminal if there is none.
    pub(super) fn show(self: &Rc<Self>) {
        if self.is_empty() {
            self.add_new();
        }
        self.root.set_visible(true);
        if let Some(t) = self.current_term() {
            t.grab_focus();
        }
    }

    pub(super) fn toggle(self: &Rc<Self>) {
        if self.root.is_visible() {
            self.root.set_visible(false);
        } else {
            self.show();
        }
    }

    fn current_term(&self) -> Option<vte4::Terminal> {
        let name = self.stack.visible_child_name()?;
        self.terms
            .borrow()
            .iter()
            .find(|t| t.id == name.as_str())
            .and_then(|t| t.term.borrow().clone())
    }

    fn add_new(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let n = self.terms.borrow().len() + 1;
        let spec = TermSpec {
            id: model::new_id(),
            name: if n == 1 { "Terminal".into() } else { format!("Terminal {n}") },
            command: None,
        };
        if let Some(s) = app.state.borrow_mut().sessions.iter_mut().find(|s| s.id == self.session) {
            s.terminals.push(spec.clone());
        }
        app.save();
        self.add(&spec);
        self.select(&spec.id);
        self.root.set_visible(true);
    }

    fn add(self: &Rc<Self>, spec: &TermSpec) {
        let holder = vbox(0, &[]);
        holder.set_vexpand(true);
        self.stack.add_named(&holder, Some(&spec.id));

        let tab = hbox(4, &["dock-tab"]);
        let icon = gtk::Image::from_icon_name("utilities-terminal-symbolic");
        icon.add_css_class("muted-icon");
        let name = label(&spec.name, &[]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        name.set_max_width_chars(18);
        let (w1, w2, w3, w4) = (Rc::downgrade(self), Rc::downgrade(self), Rc::downgrade(self), Rc::downgrade(self));
        let (i1, i2, i3, i4) = (spec.id.clone(), spec.id.clone(), spec.id.clone(), spec.id.clone());
        let menu = menu_button(vec![
            ("Restart", false, Rc::new(move || if let Some(d) = w1.upgrade() { d.restart(&i1) })),
            ("Rename", false, Rc::new(move || if let Some(d) = w2.upgrade() { d.rename(&i2) })),
            ("Start command…", false, Rc::new(move || if let Some(d) = w3.upgrade() { d.edit_command(&i3) })),
            ("Close", true, Rc::new(move || if let Some(d) = w4.upgrade() { d.close(&i4) })),
        ]);
        let restart = icon_button("view-refresh-symbolic", "Restart this terminal");
        restart.add_css_class("tab-close");
        tab.append(&icon);
        tab.append(&name);
        tab.append(&restart);
        tab.append(&menu);
        let click = gtk::GestureClick::new();
        click.set_button(0);
        let (w, id) = (Rc::downgrade(self), spec.id.clone());
        click.connect_released(move |g, _, _, _| {
            let Some(d) = w.upgrade() else { return };
            match g.current_button() {
                1 => d.select(&id),
                2 => d.close(&id),
                _ => {}
            }
        });
        tab.add_controller(click);
        let (w, id) = (Rc::downgrade(self), spec.id.clone());
        restart.connect_clicked(move |_| {
            if let Some(d) = w.upgrade() {
                d.restart(&id);
            }
        });
        self.tabs.append(&tab);

        self.terms.borrow_mut().push(DockTerm {
            id: spec.id.clone(),
            holder,
            term: RefCell::new(None),
            pid: Rc::new(Cell::new(None)),
            tab,
            name,
        });
        self.spawn(&spec.id);
        if self.terms.borrow().len() == 1 {
            self.select(&spec.id);
        }
        self.update_count();
    }

    fn select(&self, id: &str) {
        self.stack.set_visible_child_name(id);
        for t in self.terms.borrow().iter() {
            if t.id == id {
                t.tab.add_css_class("active");
                if let Some(term) = t.term.borrow().as_ref() {
                    term.grab_focus();
                }
            } else {
                t.tab.remove_css_class("active");
            }
        }
    }

    fn spec(&self, id: &str) -> Option<TermSpec> {
        let app = self.app.upgrade()?;
        let st = app.state.borrow();
        st.session(&self.session)?.terminals.iter().find(|t| t.id == id).cloned()
    }

    /// (Re)create the terminal widget and start a shell in the session's folder.
    fn spawn(&self, id: &str) {
        let Some(app) = self.app.upgrade() else { return };
        let Some(spec) = self.spec(id) else { return };
        let terms = self.terms.borrow();
        let Some(dt) = terms.iter().find(|t| t.id == id) else { return };
        if let Some(old) = dt.term.borrow_mut().take() {
            if let Some(pid) = dt.pid.take() {
                unsafe {
                    libc::kill(pid, libc::SIGHUP);
                }
            }
            if let Some(p) = old.parent() {
                dt.holder.remove(&p);
            }
        }
        let term = vte4::Terminal::new();
        setup_terminal(&term, app.state.borrow().font_scale.unwrap_or(1.0));
        let scroll = gtk::ScrolledWindow::builder()
            .child(&term)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        dt.holder.append(&scroll);
        *dt.term.borrow_mut() = Some(term.clone());

        let (argv, cwd) = app.shell_command(&self.session);
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let pid = dt.pid.clone();
        let command = spec.command.clone().filter(|c| !c.trim().is_empty());
        let tw = term.downgrade();
        term.spawn_async(
            vte4::PtyFlags::DEFAULT,
            Some(&cwd),
            &refs,
            &[],
            glib::SpawnFlags::DEFAULT,
            || {},
            -1,
            None::<&gio::Cancellable>,
            move |res| {
                if let Ok(p) = res {
                    pid.set(Some(p.0));
                    if let (Some(cmd), Some(t)) = (command, tw.upgrade()) {
                        t.feed_child(format!("{cmd}\n").as_bytes());
                    }
                }
            },
        );
        let pid = dt.pid.clone();
        term.connect_child_exited(move |t, _| {
            pid.set(None);
            t.feed(b"\r\n\x1b[2m[process ended: press Restart to start it again]\x1b[0m\r\n");
        });
    }

    fn restart(&self, id: &str) {
        self.spawn(id);
        self.select(id);
    }

    fn rename(self: &Rc<Self>, id: &str) {
        let (Some(app), Some(spec)) = (self.app.upgrade(), self.spec(id)) else { return };
        let (w, id) = (Rc::downgrade(self), id.to_string());
        app.prompt("Rename terminal", &spec.name, false, move |name| {
            let Some(d) = w.upgrade() else { return };
            d.update_spec(&id, |s| s.name = name.clone());
            if let Some(t) = d.terms.borrow().iter().find(|t| t.id == id) {
                t.name.set_text(&name);
            }
        });
    }

    fn edit_command(self: &Rc<Self>, id: &str) {
        let (Some(app), Some(spec)) = (self.app.upgrade(), self.spec(id)) else { return };
        let (w, id) = (Rc::downgrade(self), id.to_string());
        app.prompt(
            "Start command (runs on start and restart, e.g. npm run dev)",
            spec.command.as_deref().unwrap_or(""),
            true,
            move |cmd| {
                let Some(d) = w.upgrade() else { return };
                d.update_spec(&id, |s| s.command = (!cmd.trim().is_empty()).then(|| cmd.clone()));
                d.restart(&id);
            },
        );
    }

    fn update_spec(&self, id: &str, f: impl FnOnce(&mut TermSpec)) {
        let Some(app) = self.app.upgrade() else { return };
        {
            let mut st = app.state.borrow_mut();
            if let Some(t) = st
                .sessions
                .iter_mut()
                .find(|s| s.id == self.session)
                .and_then(|s| s.terminals.iter_mut().find(|t| t.id == id))
            {
                f(t);
            }
        }
        app.save();
    }

    fn close(&self, id: &str) {
        let removed = {
            let mut terms = self.terms.borrow_mut();
            terms.iter().position(|t| t.id == id).map(|i| terms.remove(i))
        };
        let Some(t) = removed else { return };
        if let Some(pid) = t.pid.get() {
            unsafe {
                libc::kill(pid, libc::SIGHUP);
            }
        }
        self.stack.remove(&t.holder);
        self.tabs.remove(&t.tab);
        if let Some(app) = self.app.upgrade() {
            if let Some(s) = app.state.borrow_mut().sessions.iter_mut().find(|s| s.id == self.session) {
                s.terminals.retain(|x| x.id != id);
            }
            app.save();
        }
        let next = self.terms.borrow().first().map(|t| t.id.clone());
        match next {
            Some(n) => self.select(&n),
            None => self.root.set_visible(false),
        }
        self.update_count();
    }

    /// Stop every shell (session closed or app quitting).
    pub(super) fn stop_all(&self) {
        for t in self.terms.borrow().iter() {
            if let Some(pid) = t.pid.get() {
                unsafe {
                    libc::kill(pid, libc::SIGHUP);
                }
            }
        }
    }

    pub(super) fn set_font_scale(&self, scale: f64) {
        for t in self.terms.borrow().iter() {
            if let Some(term) = t.term.borrow().as_ref() {
                term.set_font_scale(scale);
            }
        }
    }
}
