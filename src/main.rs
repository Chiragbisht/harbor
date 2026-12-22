//! Harbor: run several Claude Code sessions side by side, one window, with git at hand.

mod git;
mod icons;
mod model;
mod pdf;
mod update;
mod usage;
mod ui;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

pub const APP_ID: &str = "local.chirag.Harbor";

const CSS: &str = include_str!("style.css");
const BRANCH_ICON: &str = include_str!("../assets/icons/harbor-branch-symbolic.svg");
const CODE_STYLE: &str = include_str!("../assets/styles/harbor-dark.xml");

/// Register Harbor's code colour scheme (written on start, so the binary is self-contained).
fn install_code_style() {
    let dir = gtk::glib::user_cache_dir().join("harbor").join("styles");
    let file = dir.join("harbor-dark.xml");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(CODE_STYLE) {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&file, CODE_STYLE);
    }
    sourceview5::init();
    sourceview5::StyleSchemeManager::default().append_search_path(&dir.to_string_lossy());
}

/// Folder holding Harbor's own icons (written on start, so the binary is self-contained).
pub fn icon_dir() -> std::path::PathBuf {
    let dir = gtk::glib::user_cache_dir().join("harbor").join("icons");
    let file = dir.join("hicolor/scalable/actions/harbor-branch-symbolic.svg");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(BRANCH_ICON) {
        let _ = std::fs::create_dir_all(file.parent().unwrap_or(&dir));
        let _ = std::fs::write(&file, BRANCH_ICON);
    }
    dir
}

fn main() -> glib::ExitCode {
    // `harbor ctl ...`: talk to the running app instead of opening a window.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("ctl") {
        std::process::exit(ui::run_ctl(&args[2..]));
    }
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::empty())
        .build();
    app.connect_startup(|_| {
        if let Some(settings) = gtk::Settings::default() {
            // GTK's own theme, not the desktop's: Harbor draws its own look on top.
            settings.set_gtk_theme_name(Some("Adwaita"));
            settings.set_gtk_application_prefer_dark_theme(true);
            settings.set_gtk_font_name(Some("Adwaita Sans 10"));
            // One icon set everywhere, whatever the desktop uses.
            settings.set_gtk_icon_theme_name(Some("Adwaita"));
        }
        install_code_style();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(CSS);
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
    app.connect_activate(|app| {
        // A second launch just brings the existing window forward.
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        ui::build(app);
    });
    app.run()
}
