//! Read-only viewers for files that are not plain code: images, PDFs, CSV/TSV tables,
//! and a card for anything else, with "Open with default app".

use super::*;
use std::path::Path;
use std::sync::mpsc;

pub(super) enum What {
    Image,
    Pdf,
    Table(u8),
    Text,
}

pub(super) fn what_for(name: &str) -> What {
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "avif" | "heic" | "tif" | "tiff" | "jxl"
        | "tga" | "xpm" | "qoi" => What::Image,
        "pdf" => What::Pdf,
        "csv" => What::Table(b','),
        "tsv" | "tab" => What::Table(b'\t'),
        _ => What::Text,
    }
}

/// Open a file with the desktop's default app for its type.
pub(super) fn open_default(path: &str) {
    let uri = gio::File::for_path(path).uri();
    let _ = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
}

/// Open the file manager on the folder that holds the file, with the file selected if it can.
pub(super) fn show_in_folder(path: &str) {
    let uri = gio::File::for_path(path).uri().to_string();
    let shown = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)
        .ok()
        .and_then(|bus| {
            bus.call_sync(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1",
                "ShowItems",
                Some(&(vec![uri.clone()], String::new()).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                None::<&gio::Cancellable>,
            )
            .ok()
        })
        .is_some();
    if !shown && let Some(parent) = Path::new(path).parent() {
        open_default(&parent.to_string_lossy());
    }
}

pub(super) fn human_size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} bytes"),
        1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MB", n as f64 / 1_048_576.0),
        _ => format!("{:.2} GB", n as f64 / 1_073_741_824.0),
    }
}

/// The header row shared by every viewer: icon, name, folder, extra widgets, buttons, close.
fn header(
    icon: gtk::Widget,
    title: &str,
    subtitle: &str,
    extra: &[gtk::Widget],
    path: &str,
    on_close: impl Fn() + 'static,
) -> gtk::Box {
    let head = hbox(8, &["diff-header"]);
    head.append(&icon);
    let t = label(title, &["diff-file"]);
    t.set_ellipsize(pango::EllipsizeMode::Middle);
    head.append(&t);
    let sub = label(subtitle, &["muted"]);
    sub.set_ellipsize(pango::EllipsizeMode::Start);
    sub.set_hexpand(true);
    head.append(&sub);
    for w in extra {
        w.set_valign(gtk::Align::Center);
        head.append(w);
    }
    let open = gtk::Button::with_label("Open with default app");
    open.add_css_class("ghost");
    let p = path.to_string();
    open.connect_clicked(move |_| open_default(&p));
    head.append(&open);
    let close = icon_button("window-close-symbolic", "Close (Esc)");
    close.connect_clicked(move |_| on_close());
    head.append(&close);
    head
}

// ---------- images ----------

pub(super) fn image_page(
    icon: gtk::Widget,
    title: &str,
    subtitle: &str,
    path: &str,
    on_close: impl Fn() + 'static,
) -> gtk::Box {
    let page = vbox(0, &["diff-page"]);
    let dims = label("", &["tag"]);
    dims.set_visible(false);
    page.append(&header(icon, title, subtitle, &[dims.clone().upcast()], path, on_close));
    let pic = gtk::Picture::for_filename(path);
    pic.set_can_shrink(true);
    pic.set_content_fit(gtk::ContentFit::ScaleDown);
    pic.set_vexpand(true);
    pic.set_hexpand(true);
    pic.add_css_class("image-view");
    if let Some(p) = pic.paintable() {
        let (w, h) = (p.intrinsic_width(), p.intrinsic_height());
        if w > 0 && h > 0 {
            dims.set_text(&format!("{w} × {h}"));
            dims.set_visible(true);
        }
    }
    if pic.paintable().is_none() {
        page.append(&message_box("This image could not be shown here.", path));
    } else {
        page.append(&pic);
    }
    page
}

fn message_box(text: &str, path: &str) -> gtk::Box {
    let b = vbox(12, &[]);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    b.set_vexpand(true);
    let l = label(text, &["muted"]);
    l.set_justify(gtk::Justification::Center);
    l.set_xalign(0.5);
    b.append(&l);
    let open = gtk::Button::with_label("Open with default app");
    open.add_css_class("ghost");
    open.set_halign(gtk::Align::Center);
    let p = path.to_string();
    open.connect_clicked(move |_| open_default(&p));
    b.append(&open);
    b
}

// ---------- anything else ----------

/// A card for files Harbor cannot show: their type, size and ways to open them.
pub(super) fn other_page(
    icon: gtk::Widget,
    title: &str,
    subtitle: &str,
    path: &str,
    on_close: impl Fn() + 'static,
) -> gtk::Box {
    let page = vbox(0, &["diff-page"]);
    page.append(&header(icon, title, subtitle, &[], path, on_close));
    let (ctype, _) = gio::content_type_guess(Some(path), None);
    let desc = gio::content_type_get_description(&ctype);
    let size = std::fs::metadata(path).map(|m| human_size(m.len())).unwrap_or_default();

    let card = vbox(10, &["file-card"]);
    card.set_valign(gtk::Align::Center);
    card.set_halign(gtk::Align::Center);
    card.set_vexpand(true);
    let big = gtk::Image::from_gicon(&gio::content_type_get_icon(&ctype));
    big.set_pixel_size(64);
    card.append(&big);
    let name = label(title, &["file-card-name"]);
    name.set_xalign(0.5);
    card.append(&name);
    let info = label(&format!("{desc}  ·  {size}"), &["muted"]);
    info.set_xalign(0.5);
    card.append(&info);
    let row = hbox(8, &[]);
    row.set_halign(gtk::Align::Center);
    row.set_margin_top(8);
    let open = gtk::Button::with_label("Open with default app");
    open.add_css_class("primary");
    let p = path.to_string();
    open.connect_clicked(move |_| open_default(&p));
    row.append(&open);
    let folder = gtk::Button::with_label("Show in folder");
    folder.add_css_class("ghost");
    let p = path.to_string();
    folder.connect_clicked(move |_| show_in_folder(&p));
    row.append(&folder);
    card.append(&row);
    page.append(&card);
    page
}

// ---------- CSV / TSV ----------

pub(super) struct Table {
    pub rows: Vec<Vec<String>>,
    pub cut: bool,
    pub text: String,
}

const MAX_ROWS: usize = 100_000;
const MAX_COLS: usize = 200;

/// Split CSV/TSV text into rows and cells (quoted cells may hold separators, quotes and newlines).
pub(super) fn parse_table(text: &str, sep: u8) -> Table {
    let sep = sep as char;
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut cut = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cell.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                cell.push(c);
            }
            continue;
        }
        match c {
            '"' if cell.is_empty() => quoted = true,
            c if c == sep => row.push(std::mem::take(&mut cell)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
                if rows.len() > MAX_ROWS {
                    cut = true;
                    break;
                }
            }
            c => cell.push(c),
        }
    }
    if !cut && (!cell.is_empty() || !row.is_empty()) {
        row.push(cell);
        rows.push(row);
    }
    for r in rows.iter_mut() {
        if r.len() > MAX_COLS {
            r.truncate(MAX_COLS);
            cut = true;
        }
    }
    Table { rows, cut, text: String::new() }
}

pub(super) fn table_page(
    icon: gtk::Widget,
    title: &str,
    subtitle: &str,
    path: &str,
    table: Table,
    on_close: impl Fn() + 'static,
) -> gtk::Box {
    let page = vbox(0, &["diff-page"]);
    let rows = std::rc::Rc::new(table.rows);
    let ncols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let nrows = rows.len().saturating_sub(1);
    let info = label(
        &format!(
            "{} row{} · {ncols} column{}{}",
            nrows,
            if nrows == 1 { "" } else { "s" },
            if ncols == 1 { "" } else { "s" },
            if table.cut { " (cut)" } else { "" }
        ),
        &["tag"],
    );
    let as_text = gtk::ToggleButton::with_label("Text");
    as_text.add_css_class("ghost");
    as_text.set_tooltip_text(Some("Show the file as plain text"));
    page.append(&header(icon, title, subtitle, &[info.upcast(), as_text.clone().upcast()], path, on_close));

    let model = gtk::StringList::new(&[]);
    let idx: Vec<String> = (1..rows.len()).map(|i| i.to_string()).collect();
    let refs: Vec<&str> = idx.iter().map(String::as_str).collect();
    model.splice(0, 0, &refs);
    let cv = gtk::ColumnView::new(Some(gtk::NoSelection::new(Some(model))));
    cv.set_show_row_separators(true);
    cv.set_show_column_separators(true);
    cv.set_reorderable(false);
    cv.add_css_class("data-table");
    // Row numbers.
    {
        let f = gtk::SignalListItemFactory::new();
        f.connect_setup(|_, item| {
            let l = label("", &["muted"]);
            l.set_xalign(1.0);
            item.downcast_ref::<gtk::ListItem>().unwrap().set_child(Some(&l));
        });
        f.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let (Some(l), Some(s)) = (
                item.child().and_downcast::<gtk::Label>(),
                item.item().and_downcast::<gtk::StringObject>(),
            ) else {
                return;
            };
            l.set_text(&s.string());
        });
        let col = gtk::ColumnViewColumn::new(Some(""), Some(f));
        cv.append_column(&col);
    }
    let header_row = rows.first().cloned().unwrap_or_default();
    for c in 0..ncols {
        let f = gtk::SignalListItemFactory::new();
        f.connect_setup(|_, item| {
            let l = gtk::Label::new(None);
            l.set_xalign(0.0);
            l.set_ellipsize(pango::EllipsizeMode::End);
            l.set_max_width_chars(48);
            l.set_single_line_mode(true);
            item.downcast_ref::<gtk::ListItem>().unwrap().set_child(Some(&l));
        });
        let r = rows.clone();
        f.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let (Some(l), Some(s)) = (
                item.child().and_downcast::<gtk::Label>(),
                item.item().and_downcast::<gtk::StringObject>(),
            ) else {
                return;
            };
            let i: usize = s.string().parse().unwrap_or(0);
            let v = r.get(i).and_then(|row| row.get(c)).map(String::as_str).unwrap_or("");
            let one_line = v.replace('\n', " ⏎ ");
            l.set_text(&one_line);
            l.set_tooltip_text(if v.chars().count() > 48 || v.contains('\n') { Some(v) } else { None });
        });
        let name = header_row.get(c).cloned().filter(|h| !h.trim().is_empty()).unwrap_or_else(|| format!("Column {}", c + 1));
        let col = gtk::ColumnViewColumn::new(Some(&name), Some(f));
        col.set_resizable(true);
        cv.append_column(&col);
    }
    let table_scroll = gtk::ScrolledWindow::builder().child(&cv).vexpand(true).hexpand(true).build();

    let stack = gtk::Stack::new();
    stack.add_named(&table_scroll, Some("table"));
    let s2 = stack.clone();
    let text = table.text;
    as_text.connect_toggled(move |b| {
        if b.is_active() && s2.child_by_name("text").is_none() {
            let view = gtk::TextView::new();
            view.buffer().set_text(&text);
            view.set_editable(false);
            view.set_cursor_visible(false);
            view.set_monospace(true);
            view.add_css_class("code-view");
            view.set_top_margin(8);
            view.set_left_margin(12);
            s2.add_named(&gtk::ScrolledWindow::builder().child(&view).vexpand(true).build(), Some("text"));
        }
        s2.set_visible_child_name(if b.is_active() { "text" } else { "table" });
    });
    page.append(&stack);
    page
}

// ---------- PDF ----------

enum FromPdf {
    Sizes(Vec<(f64, f64)>),
    Page(i32, u32, crate::pdf::Page),
    Failed(String),
}

struct PdfView {
    scroller: glib::WeakRef<gtk::ScrolledWindow>,
    frames: RefCell<Vec<gtk::Picture>>,
    sizes: RefCell<Vec<(f64, f64)>>,
    /// Per page: the render generation it shows, or is waiting for.
    have: RefCell<Vec<Option<u32>>>,
    zoom: Cell<f64>,
    /// Until the user zooms, pages fit the width of the panel.
    fit: Cell<bool>,
    generation: Cell<u32>,
    req: mpsc::Sender<(i32, i32, u32)>,
}

const PDF_BASE_WIDTH: f64 = 820.0;

impl PdfView {
    fn page_px(&self) -> i32 {
        (PDF_BASE_WIDTH * self.zoom.get()).round() as i32
    }

    /// Fit the pages to the panel's width (at most 1.4× the base size).
    fn fit_width(&self) {
        let Some(sc) = self.scroller.upgrade() else { return };
        let avail = sc.width() as f64 - 56.0;
        if self.fit.get() && avail > 100.0 {
            let z = (avail / PDF_BASE_WIDTH).clamp(0.3, 1.4);
            if (z - self.zoom.get()).abs() > 0.01 {
                self.zoom.set(z);
                self.generation.set(self.generation.get() + 1);
                self.layout();
            }
        }
    }

    fn layout(&self) {
        let w = self.page_px();
        for (pic, (pw, ph)) in self.frames.borrow().iter().zip(self.sizes.borrow().iter()) {
            pic.set_size_request(w, (w as f64 * ph / pw).round() as i32);
        }
    }

    /// Ask for the pages on screen (and one screen around), drop far-away ones to save memory.
    fn update(&self) {
        let Some(sc) = self.scroller.upgrade() else { return };
        let view_h = sc.height() as f32;
        let scale = sc.scale_factor().max(1);
        let px = self.page_px() * scale;
        let gen_now = self.generation.get();
        let frames = self.frames.borrow();
        let mut have = self.have.borrow_mut();
        for (i, pic) in frames.iter().enumerate() {
            let Some(b) = pic.compute_bounds(&sc) else { continue };
            let (top, bottom) = (b.y(), b.y() + b.height());
            let near = bottom > -view_h && top < view_h * 2.0;
            let far = bottom < -view_h * 4.0 || top > view_h * 5.0;
            if near && have[i] != Some(gen_now) {
                have[i] = Some(gen_now);
                let _ = self.req.send((i as i32, px, gen_now));
            } else if far && have[i].is_some() {
                have[i] = None;
                pic.set_paintable(None::<&gdk::Paintable>);
            }
        }
    }
}

pub(super) fn pdf_page(
    icon: gtk::Widget,
    title: &str,
    subtitle: &str,
    path: &str,
    on_close: impl Fn() + 'static,
) -> gtk::Box {
    let page = vbox(0, &["diff-page"]);
    if !crate::pdf::available() {
        page.append(&header(icon, title, subtitle, &[], path, on_close));
        page.append(&message_box(
            "To see PDFs here, install poppler-glib\n(Fedora: poppler-glib, Ubuntu/Debian: libpoppler-glib8, Arch: poppler-glib).",
            path,
        ));
        return page;
    }
    let count = label("", &["tag"]);
    count.set_visible(false);
    let zoom_out = gtk::Button::with_label("−");
    zoom_out.add_css_class("ghost");
    zoom_out.add_css_class("zoom");
    zoom_out.set_tooltip_text(Some("Smaller"));
    let zoom_in = gtk::Button::with_label("+");
    zoom_in.add_css_class("ghost");
    zoom_in.add_css_class("zoom");
    zoom_in.set_tooltip_text(Some("Bigger"));
    page.append(&header(
        icon,
        title,
        subtitle,
        &[count.clone().upcast(), zoom_out.clone().upcast(), zoom_in.clone().upcast()],
        path,
        on_close,
    ));

    let pages_box = vbox(14, &["pdf-pages"]);
    pages_box.set_halign(gtk::Align::Center);
    let sc = gtk::ScrolledWindow::builder().child(&pages_box).vexpand(true).hexpand(true).build();
    let status = label("Opening…", &["muted"]);
    status.set_xalign(0.5);
    status.set_margin_top(40);
    pages_box.append(&status);
    page.append(&sc);

    // The renderer thread owns the document; pages come back over a channel.
    let (req_tx, req_rx) = mpsc::channel::<(i32, i32, u32)>();
    let (res_tx, res_rx) = mpsc::channel::<FromPdf>();
    let file = std::path::PathBuf::from(path);
    std::thread::spawn(move || {
        let doc = match crate::pdf::Doc::open(&file) {
            Ok(d) => d,
            Err(e) => {
                let _ = res_tx.send(FromPdf::Failed(e));
                return;
            }
        };
        let n = doc.pages().min(5000);
        if res_tx.send(FromPdf::Sizes((0..n).map(|i| doc.size(i)).collect())).is_err() {
            return;
        }
        while let Ok(first) = req_rx.recv() {
            // Newest requests win: skip ones already replaced by a newer zoom.
            let mut batch = vec![first];
            batch.extend(req_rx.try_iter());
            let newest = batch.iter().map(|r| r.2).max().unwrap_or(0);
            for (i, px, g) in batch.into_iter().filter(|r| r.2 == newest) {
                if let Some(p) = doc.render(i, px.clamp(200, 4000))
                    && res_tx.send(FromPdf::Page(i, g, p)).is_err()
                {
                    return;
                }
            }
        }
    });

    let view = Rc::new(PdfView {
        scroller: sc.downgrade(),
        frames: RefCell::new(Vec::new()),
        sizes: RefCell::new(Vec::new()),
        have: RefCell::new(Vec::new()),
        zoom: Cell::new(1.0),
        fit: Cell::new(true),
        generation: Cell::new(1),
        req: req_tx,
    });

    let v = view.clone();
    sc.vadjustment().connect_value_changed(move |_| v.update());
    let set_zoom = {
        let v = view.clone();
        move |factor: f64| {
            let z = (v.zoom.get() * factor).clamp(0.3, 4.0);
            v.fit.set(false);
            v.zoom.set(z);
            v.generation.set(v.generation.get() + 1);
            v.layout();
            let v2 = v.clone();
            glib::idle_add_local_once(move || v2.update());
        }
    };
    let z = set_zoom.clone();
    zoom_in.connect_clicked(move |_| z(1.2));
    zoom_out.connect_clicked(move |_| set_zoom(1.0 / 1.2));

    let v = view.clone();
    let pb = pages_box.downgrade();
    glib::timeout_add_local(Duration::from_millis(40), move || {
        if v.scroller.upgrade().is_none() {
            return glib::ControlFlow::Break; // page closed: drop the channel, the thread ends
        }
        for msg in res_rx.try_iter() {
            match msg {
                FromPdf::Failed(e) => status.set_text(&e),
                FromPdf::Sizes(sizes) => {
                    let Some(pb) = pb.upgrade() else { return glib::ControlFlow::Break };
                    pb.remove(&status);
                    count.set_text(&format!("{} page{}", sizes.len(), if sizes.len() == 1 { "" } else { "s" }));
                    count.set_visible(true);
                    let mut frames = Vec::new();
                    for _ in 0..sizes.len() {
                        let pic = gtk::Picture::new();
                        pic.set_can_shrink(true);
                        pic.set_content_fit(gtk::ContentFit::Fill);
                        pic.add_css_class("pdf-page");
                        pb.append(&pic);
                        frames.push(pic);
                    }
                    *v.have.borrow_mut() = vec![None; sizes.len()];
                    *v.sizes.borrow_mut() = sizes;
                    *v.frames.borrow_mut() = frames;
                    v.fit_width();
                    v.layout();
                    let v2 = v.clone();
                    glib::idle_add_local_once(move || v2.update());
                }
                FromPdf::Page(i, g, p) => {
                    let ok = v.have.borrow().get(i as usize).copied().flatten() == Some(g);
                    if !ok {
                        continue; // dropped or re-zoomed meanwhile
                    }
                    let bytes = glib::Bytes::from_owned(p.data);
                    let tex = gdk::MemoryTexture::new(
                        p.width,
                        p.height,
                        gdk::MemoryFormat::B8g8r8a8Premultiplied,
                        &bytes,
                        p.stride,
                    );
                    if let Some(pic) = v.frames.borrow().get(i as usize) {
                        pic.set_paintable(Some(&tex));
                    }
                }
            }
        }
        glib::ControlFlow::Continue
    });
    // First paint once the page has a size, and refit when the panel is resized.
    let v = view.clone();
    sc.connect_map(move |_| {
        let v2 = v.clone();
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            v2.fit_width();
            v2.update();
        });
    });
    let v = view.clone();
    sc.hadjustment().connect_page_size_notify(move |_| {
        v.fit_width();
        let v2 = v.clone();
        glib::idle_add_local_once(move || v2.update());
    });
    page
}
