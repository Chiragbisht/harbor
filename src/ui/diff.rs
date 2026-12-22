//! A full-size diff page shown inside a session, like VS Code's diff editor (inline).

use super::*;

/// Builds the page. `icon` is the file-type icon, `subtitle` says what is compared.
pub(super) fn diff_page(
    icon: gtk::Widget,
    title: &str,
    subtitle: &str,
    text: &str,
    on_close: impl Fn() + 'static,
) -> gtk::Box {
    let page = vbox(0, &["diff-page"]);
    let head = hbox(8, &["diff-header"]);
    head.append(&icon);
    let t = label(title, &["diff-file"]);
    t.set_ellipsize(pango::EllipsizeMode::Middle);
    head.append(&t);
    let sub = label(subtitle, &["muted"]);
    sub.set_ellipsize(pango::EllipsizeMode::End);
    sub.set_hexpand(true);
    head.append(&sub);
    let (adds, dels) = count(text);
    if adds + dels > 0 {
        let stats = hbox(8, &[]);
        stats.append(&label(&format!("+{adds}"), &["mono", "stat-add"]));
        stats.append(&label(&format!("−{dels}"), &["mono", "stat-del"]));
        head.append(&stats);
    }
    let close = icon_button("window-close-symbolic", "Close diff (Esc)");
    close.connect_clicked(move |_| on_close());
    head.append(&close);

    let view = gtk::TextView::new();
    view.set_editable(false);
    view.set_cursor_visible(false);
    view.set_monospace(true);
    view.add_css_class("diff-text");
    view.set_top_margin(8);
    view.set_bottom_margin(24);
    fill(&view.buffer(), text);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&view)
        .vexpand(true)
        .hexpand(true)
        .build();
    page.append(&head);
    page.append(&scroll);
    page
}

fn count(text: &str) -> (usize, usize) {
    let mut a = 0;
    let mut d = 0;
    for l in text.lines() {
        if l.starts_with('+') && !l.starts_with("+++") {
            a += 1;
        } else if l.starts_with('-') && !l.starts_with("---") {
            d += 1;
        }
    }
    (a, d)
}

fn hunk_start(line: &str) -> Option<(u32, u32)> {
    // @@ -12,7 +12,9 @@ context
    let mut parts = line.split_whitespace().skip(1);
    let old = parts.next()?.trim_start_matches('-');
    let new = parts.next()?.trim_start_matches('+');
    let o = old.split(',').next()?.parse().ok()?;
    let n = new.split(',').next()?.parse().ok()?;
    Some((o, n))
}

fn fill(buf: &gtk::TextBuffer, text: &str) {
    for (name, props) in [
        ("gutter", vec![("foreground", "#6a6a72")]),
        ("add", vec![("paragraph-background", "#1f3328")]),
        ("del", vec![("paragraph-background", "#3a2124")]),
        ("add-mark", vec![("foreground", "#4cc38a")]),
        ("del-mark", vec![("foreground", "#e5484d")]),
        ("hunk", vec![("foreground", "#85858b"), ("paragraph-background", "#26262b")]),
        ("file", vec![("foreground", "#ededed"), ("paragraph-background", "#2a2a2f")]),
        ("meta", vec![("foreground", "#a1a1a6")]),
    ] {
        let tag = gtk::TextTag::new(Some(name));
        for (k, v) in props {
            tag.set_property(k, v);
        }
        if name == "file" {
            tag.set_weight(600);
            tag.set_pixels_above_lines(10);
            tag.set_pixels_below_lines(6);
        }
        if name == "hunk" {
            tag.set_pixels_above_lines(6);
            tag.set_pixels_below_lines(2);
        }
        buf.tag_table().add(&tag);
    }
    let multi = text.matches("\ndiff --git ").count() + usize::from(text.starts_with("diff --git ")) > 1;
    let is_diff = text.contains("\n@@ ") || text.starts_with("@@ ");
    let mut end = buf.end_iter();
    if !is_diff {
        buf.insert_with_tags_by_name(&mut end, text, &["meta"]);
        return;
    }
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunks = false;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("diff --git ") {
            in_hunks = false;
            if multi {
                let shown = path.rsplit(" b/").next().unwrap_or(path);
                buf.insert_with_tags_by_name(&mut end, &format!("  {shown}\n"), &["file"]);
            }
            continue;
        }
        if !in_hunks && !line.starts_with("@@") {
            // Commit header (git show) before the first file; skip per-file headers.
            let skip = ["index ", "--- ", "+++ ", "new file mode", "deleted file mode", "similarity", "rename ", "old mode", "new mode"];
            if !skip.iter().any(|s| line.starts_with(s)) {
                buf.insert_with_tags_by_name(&mut end, &format!("  {line}\n"), &["meta"]);
            }
            continue;
        }
        if line.starts_with("@@") {
            in_hunks = true;
            if let Some((o, n)) = hunk_start(line) {
                old = o;
                new = n;
            }
            let ctx = line.rsplit("@@").next().unwrap_or("").trim();
            let text = if ctx.is_empty() { "  ⋯\n".to_string() } else { format!("  ⋯  {ctx}\n") };
            buf.insert_with_tags_by_name(&mut end, &text, &["hunk"]);
            continue;
        }
        let (mark, body) = line.split_at(line.chars().next().map_or(0, |c| c.len_utf8()));
        match mark {
            "+" => {
                buf.insert_with_tags_by_name(&mut end, &format!("{:>5} {:>5} ", "", new), &["gutter", "add"]);
                buf.insert_with_tags_by_name(&mut end, "+ ", &["add-mark", "add"]);
                buf.insert_with_tags_by_name(&mut end, &format!("{body}\n"), &["add"]);
                new += 1;
            }
            "-" => {
                buf.insert_with_tags_by_name(&mut end, &format!("{:>5} {:>5} ", old, ""), &["gutter", "del"]);
                buf.insert_with_tags_by_name(&mut end, "− ", &["del-mark", "del"]);
                buf.insert_with_tags_by_name(&mut end, &format!("{body}\n"), &["del"]);
                old += 1;
            }
            "\\" => {
                buf.insert_with_tags_by_name(&mut end, &format!("            {line}\n"), &["gutter"]);
            }
            _ => {
                buf.insert_with_tags_by_name(&mut end, &format!("{:>5} {:>5}   ", old, new), &["gutter"]);
                buf.insert(&mut end, &format!("{body}\n"));
                old += 1;
                new += 1;
            }
        }
    }
}

/// A read-only view of one file, with line numbers and an "Open in VS Code" button.
pub(super) fn file_page(
    icon: gtk::Widget,
    title: &str,
    subtitle: &str,
    text: &str,
    code_label: &str,
    on_code: impl Fn() + 'static,
    on_close: impl Fn() + 'static,
) -> gtk::Box {
    let page = vbox(0, &["diff-page"]);
    let head = hbox(8, &["diff-header"]);
    head.append(&icon);
    let t = label(title, &["diff-file"]);
    t.set_ellipsize(pango::EllipsizeMode::Middle);
    head.append(&t);
    let sub = label(subtitle, &["muted"]);
    sub.set_ellipsize(pango::EllipsizeMode::Start);
    sub.set_hexpand(true);
    head.append(&sub);
    let code = gtk::Button::with_label(code_label);
    code.add_css_class("ghost");
    code.connect_clicked(move |_| on_code());
    head.append(&code);
    let close = icon_button("window-close-symbolic", "Close (Esc)");
    close.connect_clicked(move |_| on_close());
    head.append(&close);

    // Highlighted like VS Code: language from the file name, Harbor's Dark+ colours.
    use sourceview5::prelude::*;
    let buf = sourceview5::Buffer::new(None::<&gtk::TextTagTable>);
    if let Some(lang) = language_for(title) {
        let lower = title.to_lowercase();
        let shown = if lower.starts_with(".env") || lower.ends_with(".env") { "Env file".to_string() } else { lang.name().to_string() };
        let lang_name = label(&shown, &["tag"]);
        lang_name.set_valign(gtk::Align::Center);
        head.insert_child_after(&lang_name, Some(&sub));
        buf.set_language(Some(&lang));
    }
    buf.set_highlight_syntax(true);
    buf.set_highlight_matching_brackets(false);
    if let Some(scheme) = sourceview5::StyleSchemeManager::default().scheme("harbor-dark") {
        buf.set_style_scheme(Some(&scheme));
    }
    buf.set_text(text.trim_end_matches('\n'));
    buf.place_cursor(&buf.start_iter());
    let view = sourceview5::View::with_buffer(&buf);
    view.set_editable(false);
    view.set_cursor_visible(false);
    view.set_monospace(true);
    view.set_show_line_numbers(true);
    view.set_highlight_current_line(false);
    view.set_tab_width(4);
    view.add_css_class("code-view");
    view.set_top_margin(8);
    view.set_bottom_margin(24);
    view.set_left_margin(12);
    page.append(&head);
    page.append(&gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build());
    page
}

/// The highlighting language for a file name (".env" files read as shell, so `#` comments colour).
fn language_for(name: &str) -> Option<sourceview5::Language> {
    let lm = sourceview5::LanguageManager::default();
    let lower = name.to_lowercase();
    if lower == ".env" || lower.starts_with(".env.") || lower.ends_with(".env") {
        return lm.language("sh");
    }
    lm.guess_language(Some(name), None::<&str>)
}
