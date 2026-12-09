//! Claude accounts: list them, add one (a folder in ~/.claude-accounts + Claude's own login),
//! sign in again, or remove one (its folder goes to the Trash).

use super::*;

/// A slot holding the list's own redraw function, filled in right after it's made.
type RefillSlot = Rc<RefCell<Option<Action>>>;

impl App {
    /// The Accounts window.
    pub(super) fn accounts_dialog(self: &Rc<Self>) {
        let (win, content) = self.dialog("Claude accounts", 560);
        let intro = label(
            "Each account is its own Claude login. Sessions pick one when you start them. Extra accounts live in ~/.claude-accounts.",
            &["hint"],
        );
        intro.set_wrap(true);
        intro.set_max_width_chars(60);
        let list = vbox(8, &[]);
        let (buttons, close, add) = Self::dialog_buttons("Add account");
        close.set_label("Close");
        content.append(&intro);
        content.append(&list);
        content.append(&buttons);

        let fill: RefillSlot = Rc::new(RefCell::new(None));
        let refill = {
            let (a, list, win, fill) = (self.clone(), list.clone(), win.clone(), fill.clone());
            Rc::new(move || {
                while let Some(c) = list.first_child() {
                    list.remove(&c);
                }
                for acc in model::accounts() {
                    // The list redraws itself after any change made from one of its rows.
                    let again = fill.borrow().clone().unwrap_or_else(|| Rc::new(|| {}));
                    list.append(&a.account_row(&acc, &win, again));
                }
            }) as Rc<dyn Fn()>
        };
        *fill.borrow_mut() = Some(refill.clone());
        refill();

        let w2 = win.clone();
        close.connect_clicked(move |_| w2.close());
        let (a, w3, r) = (self.clone(), win.clone(), refill.clone());
        add.connect_clicked(move |_| a.add_account(&w3, r.clone()));
        win.present();
    }

    fn account_row(self: &Rc<Self>, acc: &model::Account, win: &gtk::Window, refill: Rc<dyn Fn()>) -> gtk::Box {
        let info = model::account_info(acc);
        let row = hbox(12, &["option-row"]);
        let badge = label(&acc.name.chars().next().unwrap_or('?').to_uppercase().to_string(), &["acct-badge"]);
        badge.set_valign(gtk::Align::Center);
        let text = vbox(2, &[]);
        text.set_hexpand(true);
        let title = hbox(8, &[]);
        let shown = if acc.dir.is_none() { "main (default)".to_string() } else { acc.name.clone() };
        title.append(&label(&shown, &["card-title"]));
        if let Some(p) = &info.plan {
            let t = label(p, &["tag"]);
            t.set_valign(gtk::Align::Center);
            title.append(&t);
        }
        text.append(&title);
        let email = label(
            info.email.as_deref().unwrap_or(if info.signed_in { "signed in" } else { "not signed in yet" }),
            &["hint"],
        );
        email.set_ellipsize(pango::EllipsizeMode::End);
        text.append(&email);
        let used = self.state.borrow().sessions.iter().filter(|s| s.account == acc.name).count();
        if used > 0 {
            text.append(&label(
                &format!("{used} session{}", if used == 1 { "" } else { "s" }),
                &["hint"],
            ));
        }
        row.append(&badge);
        row.append(&text);

        if !info.signed_in {
            let sign = gtk::Button::with_label("Sign in");
            sign.add_css_class("primary");
            sign.set_valign(gtk::Align::Center);
            let (a, acc2, w, r) = (self.clone(), acc.clone(), win.clone(), refill.clone());
            sign.connect_clicked(move |_| a.sign_in(&acc2, &w, r.clone()));
            row.append(&sign);
        }
        let mut items: Vec<(&str, bool, Action)> = Vec::new();
        {
            let (a, acc2, w, r) = (self.clone(), acc.clone(), win.clone(), refill.clone());
            items.push(("Sign in again", false, Rc::new(move || a.sign_in(&acc2, &w, r.clone()))));
        }
        {
            let (a, dir) = (self.clone(), acc.config_dir().to_string_lossy().to_string());
            items.push(("Open folder", false, Rc::new(move || a.open_folder(&dir))));
        }
        if acc.dir.is_some() {
            let (a, acc2, w, r) = (self.clone(), acc.clone(), win.clone(), refill.clone());
            items.push(("Remove account", true, Rc::new(move || a.remove_account(&acc2, &w, r.clone()))));
        }
        row.append(&menu_button(items));
        row
    }

    fn add_account(self: &Rc<Self>, parent: &gtk::Window, refill: Rc<dyn Fn()>) {
        let (win, content) = self.dialog("Add account", 420);
        win.set_transient_for(Some(parent));
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("work"));
        let err = label("", &["notice-err"]);
        err.set_visible(false);
        let hint = label(
            "Then Claude opens your browser to sign in to that account.",
            &["hint"],
        );
        hint.set_wrap(true);
        content.append(&Self::field("Name", &entry));
        content.append(&err);
        content.append(&hint);
        let (buttons, cancel, ok) = Self::dialog_buttons("Add and sign in");
        content.append(&buttons);
        let submit = {
            let (a, win, entry, err, parent, refill) = (self.clone(), win.clone(), entry.clone(), err.clone(), parent.clone(), refill.clone());
            Rc::new(move || {
                let name = entry.text().trim().to_string();
                if let Err(e) = model::check_account_name(&name) {
                    err.set_text(&e);
                    err.set_visible(true);
                    return;
                }
                let dir = model::accounts_root().join(&name);
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    err.set_text(&format!("Could not create {}: {e}", dir.display()));
                    err.set_visible(true);
                    return;
                }
                win.close();
                refill();
                a.sign_in(&model::Account { name, dir: Some(dir) }, &parent, refill.clone());
            })
        };
        let s1 = submit.clone();
        ok.connect_clicked(move |_| s1());
        entry.connect_activate(move |_| submit());
        let w2 = win.clone();
        cancel.connect_clicked(move |_| w2.close());
        win.present();
        entry.grab_focus();
    }

    /// Run `claude auth login` for this account in a small terminal window.
    fn sign_in(self: &Rc<Self>, acc: &model::Account, parent: &gtk::Window, refill: Rc<dyn Fn()>) {
        let (win, content) = self.dialog(&format!("Sign in: {}", acc.name), 640);
        win.set_transient_for(Some(parent));
        win.set_resizable(true);
        win.set_default_size(640, 420);
        let hint = label(
            "Claude opens your browser. Finish signing in there, then come back here. Ctrl+click a link if the browser doesn't open.",
            &["hint"],
        );
        hint.set_wrap(true);
        let term = vte4::Terminal::new();
        setup_terminal(&term, 1.0);
        term.set_size_request(-1, 260);
        let frame = gtk::ScrolledWindow::builder().child(&term).vexpand(true).build();
        frame.add_css_class("code-block");
        let status = label("", &["hint"]);
        let (buttons, _cancel, done) = Self::dialog_buttons("Done");
        _cancel.set_visible(false);
        content.append(&hint);
        content.append(&frame);
        content.append(&status);
        content.append(&buttons);

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        let mut argv: Vec<String> = ["/usr/bin/env", "-u", "CLAUDE_CONFIG_DIR", "-u", "CLAUDECODE"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if let Some(d) = &acc.dir {
            argv.push(format!("CLAUDE_CONFIG_DIR={}", d.display()));
        }
        argv.extend([shell, "-lc".into(), "exec claude auth login".into()]);
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let home = gtk::glib::home_dir().to_string_lossy().to_string();
        term.spawn_async(
            vte4::PtyFlags::DEFAULT,
            Some(&home),
            &refs,
            &[],
            glib::SpawnFlags::DEFAULT,
            || {},
            -1,
            None::<&gio::Cancellable>,
            |_| {},
        );
        let (acc2, status2, refill2) = (acc.clone(), status.clone(), refill.clone());
        term.connect_child_exited(move |_, _| {
            let info = model::account_info(&acc2);
            status2.set_text(&if info.signed_in {
                format!("Signed in{}", info.email.map(|e| format!(" as {e}")).unwrap_or_default())
            } else {
                "Not signed in. Close this and try Sign in again.".to_string()
            });
            refill2();
        });
        let (w2, r) = (win.clone(), refill.clone());
        done.connect_clicked(move |_| {
            r();
            w2.close();
        });
        win.present();
        term.grab_focus();
    }

    fn remove_account(self: &Rc<Self>, acc: &model::Account, _parent: &gtk::Window, refill: Rc<dyn Fn()>) {
        let Some(dir) = acc.dir.clone() else { return };
        let used = self.state.borrow().sessions.iter().filter(|s| s.account == acc.name).count();
        let detail = format!(
            "Its folder {} (login, settings and history) goes to the Trash, so you can still restore it.{}",
            dir.display(),
            if used > 0 { format!(" {used} session(s) using it will switch to the default account.") } else { String::new() }
        );
        let (a, name) = (self.clone(), acc.name.clone());
        self.confirm(&format!("Remove account \"{}\"?", acc.name), &detail, "Remove", move || {
            if let Err(e) = gio::File::for_path(&dir).trash(None::<&gio::Cancellable>) {
                a.git.say(&format!("Could not move the account folder to the Trash: {}", e.message()));
                return;
            }
            {
                let mut st = a.state.borrow_mut();
                for s in st.sessions.iter_mut().filter(|s| s.account == name) {
                    s.account = "main".into();
                }
            }
            a.save();
            a.rebuild_sidebar();
            refill();
        });
    }
}
