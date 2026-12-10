//! File icons taken from the user's VS Code: its configured file icon theme
//! (default "vs-seti"), resolved the same way VS Code does it.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
enum Def {
    Glyph { ch: char, color: String, family: String },
    Svg(PathBuf),
}

#[derive(Default, Debug)]
pub struct FileIcons {
    defs: HashMap<String, Def>,
    file_names: HashMap<String, String>,
    file_exts: HashMap<String, String>,
    lang_ids: HashMap<String, String>,
    default_file: Option<String>,
    folder: Option<String>,
    folder_open: Option<String>,
    folder_names: HashMap<String, String>,
    folder_names_open: HashMap<String, String>,
    lang_by_ext: HashMap<String, String>,
    lang_by_name: HashMap<String, String>,
    /// Font files to register with Pango before drawing glyphs.
    pub font_files: Vec<PathBuf>,
}

/// (app extensions dir, user settings dir, user extensions dir) for installed VS Code builds.
fn installs() -> Vec<(PathBuf, PathBuf, PathBuf)> {
    let home = gtk::glib::home_dir();
    let cfg = gtk::glib::user_config_dir();
    [
        ("/usr/share/code-insiders", "Code - Insiders", ".vscode-insiders"),
        ("/usr/share/code", "Code", ".vscode"),
        ("/opt/visual-studio-code", "Code", ".vscode"),
        ("/usr/lib/code", "Code - OSS", ".vscode-oss"),
    ]
    .into_iter()
    .map(|(app, conf, ext)| {
        (
            Path::new(app).join("resources/app/extensions"),
            cfg.join(conf).join("User"),
            home.join(ext).join("extensions"),
        )
    })
    .filter(|(app, _, _)| app.is_dir())
    .collect()
}

/// settings.json is JSON with comments and trailing commas.
fn parse_jsonc(text: &str) -> Option<serde_json::Value> {
    let mut out = String::with_capacity(text.len());
    let b = text.as_bytes();
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c as char);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
        } else if c == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
        } else {
            out.push(c as char);
            i += 1;
        }
    }
    // Drop trailing commas before } or ].
    let mut clean = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    for (k, ch) in chars.iter().enumerate() {
        if *ch == ',' {
            let next = chars[k + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}') | Some(']')) {
                continue;
            }
        }
        clean.push(*ch);
    }
    serde_json::from_str(&clean).ok()
}

fn read_json(p: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&fs::read_to_string(p).ok()?).ok()
}

fn extension_dirs(app_ext: &Path, user_ext: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in [app_ext, user_ext] {
        if let Ok(rd) = fs::read_dir(root) {
            dirs.extend(rd.flatten().map(|e| e.path()).filter(|p| p.join("package.json").exists()));
        }
    }
    dirs
}

/// Pango ignores WOFF files, so unpack WOFF 1.0 into a plain TrueType/OpenType file (cached).
fn woff_to_sfnt(src: &Path) -> Option<PathBuf> {
    let d = fs::read(src).ok()?;
    if d.len() < 44 || &d[0..4] != b"wOFF" {
        return None;
    }
    let be32 = |o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]);
    let be16 = |o: usize| u16::from_be_bytes([d[o], d[o + 1]]);
    let flavor = be32(4);
    let n = be16(12) as usize;
    let mut tables = Vec::with_capacity(n);
    for i in 0..n {
        let e = 44 + i * 20;
        if e + 20 > d.len() {
            return None;
        }
        let (tag, off, clen, olen, sum) =
            (&d[e..e + 4], be32(e + 4) as usize, be32(e + 8) as usize, be32(e + 12) as usize, be32(e + 16));
        let raw = d.get(off..off + clen)?;
        let data = if clen < olen {
            miniz_oxide::inflate::decompress_to_vec_zlib(raw).ok()?
        } else {
            raw.to_vec()
        };
        tables.push((tag.to_vec(), sum, data));
    }
    let log2 = (usize::BITS - 1 - n.max(1).leading_zeros()) as u16;
    let search = (1u16 << log2) * 16;
    let mut out = Vec::new();
    out.extend(flavor.to_be_bytes());
    out.extend((n as u16).to_be_bytes());
    out.extend(search.to_be_bytes());
    out.extend(log2.to_be_bytes());
    out.extend(((n as u16) * 16 - search).to_be_bytes());
    let offset = 12 + 16 * n;
    let mut body = Vec::new();
    for (tag, sum, data) in &tables {
        out.extend(tag);
        out.extend(sum.to_be_bytes());
        out.extend(((offset + body.len()) as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        body.extend(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    out.extend(body);
    let dir = gtk::glib::user_cache_dir().join("harbor").join("fonts");
    fs::create_dir_all(&dir).ok()?;
    let dst = dir.join(format!("{}.ttf", src.file_stem()?.to_string_lossy()));
    fs::write(&dst, out).ok()?;
    Some(dst)
}

fn font_family(file: &Path) -> Option<String> {
    let out = std::process::Command::new("fc-scan")
        .args(["--format", "%{family[0]}"])
        .arg(file)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn map_of(v: &serde_json::Value, key: &str) -> HashMap<String, String> {
    v.get(key)
        .and_then(|m| m.as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.to_lowercase(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

impl FileIcons {
    /// Blocking: reads VS Code's files. Returns an empty set if VS Code is not installed.
    pub fn load() -> FileIcons {
        let Some((app_ext, user_dir, user_ext)) = installs().into_iter().next() else {
            return FileIcons::default();
        };
        let theme_id = fs::read_to_string(user_dir.join("settings.json"))
            .ok()
            .and_then(|t| parse_jsonc(&t))
            .and_then(|v| v.get("workbench.iconTheme")?.as_str().map(String::from))
            .unwrap_or_else(|| "vs-seti".into());

        let mut icons = FileIcons::default();
        let mut theme_path = None;
        for dir in extension_dirs(&app_ext, &user_ext) {
            let Some(pkg) = read_json(&dir.join("package.json")) else { continue };
            let Some(contrib) = pkg.get("contributes") else { continue };
            if let Some(langs) = contrib.get("languages").and_then(|l| l.as_array()) {
                for l in langs {
                    let Some(id) = l.get("id").and_then(|i| i.as_str()) else { continue };
                    for e in l.get("extensions").and_then(|e| e.as_array()).into_iter().flatten() {
                        if let Some(e) = e.as_str() {
                            icons
                                .lang_by_ext
                                .entry(e.trim_start_matches('.').to_lowercase())
                                .or_insert_with(|| id.to_string());
                        }
                    }
                    for n in l.get("filenames").and_then(|e| e.as_array()).into_iter().flatten() {
                        if let Some(n) = n.as_str() {
                            icons.lang_by_name.entry(n.to_lowercase()).or_insert_with(|| id.to_string());
                        }
                    }
                }
            }
            for t in contrib.get("iconThemes").and_then(|t| t.as_array()).into_iter().flatten() {
                if t.get("id").and_then(|i| i.as_str()) == Some(theme_id.as_str())
                    && let Some(p) = t.get("path").and_then(|p| p.as_str())
                {
                    theme_path = Some(dir.join(p));
                }
            }
        }
        let Some(theme_path) = theme_path else { return icons };
        let Some(theme) = read_json(&theme_path) else { return icons };
        let base = theme_path.parent().unwrap_or(Path::new("/")).to_path_buf();

        let mut families: HashMap<String, String> = HashMap::new();
        let mut first_family = String::new();
        for f in theme.get("fonts").and_then(|f| f.as_array()).into_iter().flatten() {
            let id = f.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string();
            let src = f
                .get("src")
                .and_then(|s| s.as_array())
                .and_then(|s| s.first())
                .and_then(|s| s.get("path"))
                .and_then(|p| p.as_str());
            if let Some(src) = src {
                let mut file = base.join(src);
                if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("woff"))
                    && let Some(ttf) = woff_to_sfnt(&file)
                {
                    file = ttf;
                }
                if let Some(fam) = font_family(&file) {
                    if first_family.is_empty() {
                        first_family = fam.clone();
                    }
                    families.insert(id, fam);
                    icons.font_files.push(file);
                }
            }
        }
        if let Some(defs) = theme.get("iconDefinitions").and_then(|d| d.as_object()) {
            for (name, d) in defs {
                if let Some(p) = d.get("iconPath").and_then(|p| p.as_str()) {
                    icons.defs.insert(name.clone(), Def::Svg(base.join(p)));
                } else if let Some(fc) = d.get("fontCharacter").and_then(|c| c.as_str()) {
                    let hex = fc.trim_start_matches('\\');
                    let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) else {
                        continue;
                    };
                    let family = d
                        .get("fontId")
                        .and_then(|f| f.as_str())
                        .and_then(|f| families.get(f).cloned())
                        .unwrap_or_else(|| first_family.clone());
                    let color = d
                        .get("fontColor")
                        .and_then(|c| c.as_str())
                        .unwrap_or("#a1a1a6")
                        .to_string();
                    icons.defs.insert(name.clone(), Def::Glyph { ch, color, family });
                }
            }
        }
        icons.file_names = map_of(&theme, "fileNames");
        icons.file_exts = map_of(&theme, "fileExtensions");
        icons.lang_ids = map_of(&theme, "languageIds");
        icons.default_file = theme.get("file").and_then(|f| f.as_str()).map(String::from);
        icons.folder = theme.get("folder").and_then(|f| f.as_str()).map(String::from);
        icons.folder_open = theme.get("folderExpanded").and_then(|f| f.as_str()).map(String::from);
        icons.folder_names = map_of(&theme, "folderNames");
        icons.folder_names_open = map_of(&theme, "folderNamesExpanded");
        icons
    }

    fn def_for(&self, file_name: &str) -> Option<&Def> {
        let name = file_name.to_lowercase();
        let key = self
            .file_names
            .get(&name)
            .or_else(|| {
                // Longest compound extension first: "d.ts" before "ts".
                let parts: Vec<&str> = name.split('.').collect();
                (1..parts.len()).find_map(|i| self.file_exts.get(&parts[i..].join(".")))
            })
            .or_else(|| {
                let lang = self.lang_by_name.get(&name).or_else(|| {
                    let parts: Vec<&str> = name.split('.').collect();
                    (1..parts.len()).find_map(|i| self.lang_by_ext.get(&parts[i..].join(".")))
                })?;
                self.lang_ids.get(lang)
            })
            .or(self.default_file.as_ref())?;
        self.defs.get(key)
    }

    /// The theme's folder icon, if it has folder icons (Seti doesn't; VS Code then shows none).
    pub fn folder_widget(&self, name: &str, open: bool) -> Option<gtk::Widget> {
        let n = name.to_lowercase();
        let key = if open {
            self.folder_names_open.get(&n).or(self.folder_open.as_ref()).or(self.folder.as_ref())
        } else {
            self.folder_names.get(&n).or(self.folder.as_ref())
        }?;
        let def = self.defs.get(key)?;
        Some(Self::render(Some(def)))
    }

    /// A small widget showing the file's icon, or an empty box of the same size.
    pub fn widget(&self, file_name: &str) -> gtk::Widget {
        Self::render(self.def_for(file_name))
    }

    fn render(def: Option<&Def>) -> gtk::Widget {
        use gtk::prelude::*;
        match def {
            Some(Def::Glyph { ch, color, family }) => {
                let l = gtk::Label::new(None);
                let esc = gtk::glib::markup_escape_text(&ch.to_string());
                l.set_markup(&format!(
                    "<span font_family=\"{family}\" foreground=\"{color}\">{esc}</span>"
                ));
                l.add_css_class("file-icon");
                l.set_width_chars(2);
                l.set_valign(gtk::Align::Center);
                l.upcast()
            }
            Some(Def::Svg(p)) => {
                let img = gtk::Image::from_file(p);
                img.set_pixel_size(16);
                img.add_css_class("file-icon");
                img.upcast()
            }
            None => {
                let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                b.set_size_request(16, 16);
                b.upcast()
            }
        }
    }
}

/// Make a font file usable by name in this app only.
///
/// Pango 1.56+ has `pango_font_map_add_font_file`; older systems (Ubuntu 24.04 ships 1.52)
/// don't, so it is looked up at run time, with fontconfig's own call as the fallback.
pub fn add_font_file(fm: &gtk::pango::FontMap, path: &Path) {
    use gtk::glib::translate::ToGlibPtr;
    use gtk::prelude::*;
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    let Ok(file) = CString::new(path.as_os_str().as_bytes()) else { return };
    let fm_ptr: *mut gtk::pango::ffi::PangoFontMap = fm.to_glib_none().0;
    // SAFETY: the symbols are looked up by their documented C names and called with
    // their documented signatures; a missing symbol is skipped.
    unsafe {
        let pango_add = libc::dlsym(libc::RTLD_DEFAULT, c"pango_font_map_add_font_file".as_ptr());
        if !pango_add.is_null() {
            let f: extern "C" fn(*mut c_void, *const c_char, *mut *mut c_void) -> c_int =
                std::mem::transmute(pango_add);
            f(fm_ptr.cast(), file.as_ptr(), std::ptr::null_mut());
            return;
        }
        let fc_add = libc::dlsym(libc::RTLD_DEFAULT, c"FcConfigAppFontAddFile".as_ptr());
        if fc_add.is_null() {
            return;
        }
        let f: extern "C" fn(*mut c_void, *const c_char) -> c_int = std::mem::transmute(fc_add);
        if f(std::ptr::null_mut(), file.as_ptr()) == 0 {
            return;
        }
        // Tell Pango's fontconfig font map to pick the new font up.
        if fm.type_().name().contains("Fc") {
            let changed = libc::dlsym(libc::RTLD_DEFAULT, c"pango_fc_font_map_config_changed".as_ptr());
            if !changed.is_null() {
                let f: extern "C" fn(*mut c_void) = std::mem::transmute(changed);
                f(fm_ptr.cast());
            }
        }
    }
}
