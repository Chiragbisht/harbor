//! PDF pages through the system's poppler-glib, loaded at run time, so Harbor does not need
//! it to build or start. Without it, PDFs fall back to "open with the default app".

use std::ffi::{CString, c_char, c_double, c_int, c_void};
use std::sync::OnceLock;

type NewFromFile = unsafe extern "C" fn(*const c_char, *const c_char, *mut *mut c_void) -> *mut c_void;
type NPages = unsafe extern "C" fn(*mut c_void) -> c_int;
type GetPage = unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void;
type PageSize = unsafe extern "C" fn(*mut c_void, *mut c_double, *mut c_double);
type Render = unsafe extern "C" fn(*mut c_void, *mut c_void);
type Unref = unsafe extern "C" fn(*mut c_void);
type ErrFree = unsafe extern "C" fn(*mut c_void);

struct Lib {
    new_from_file: NewFromFile,
    n_pages: NPages,
    get_page: GetPage,
    page_size: PageSize,
    render: Render,
    unref: Unref,
    err_free: ErrFree,
}

fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: dlopen/dlsym with constant names; each symbol is cast to its documented
        // poppler-glib / GObject signature, and a missing one disables PDF viewing.
        unsafe {
            let mut h = std::ptr::null_mut();
            for name in [c"libpoppler-glib.so.8", c"libpoppler-glib.so"] {
                h = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                if !h.is_null() {
                    break;
                }
            }
            if h.is_null() {
                return None;
            }
            let sym = |n: &std::ffi::CStr| {
                let p = libc::dlsym(h, n.as_ptr());
                if p.is_null() { libc::dlsym(libc::RTLD_DEFAULT, n.as_ptr()) } else { p }
            };
            let s = [
                sym(c"poppler_document_new_from_file"),
                sym(c"poppler_document_get_n_pages"),
                sym(c"poppler_document_get_page"),
                sym(c"poppler_page_get_size"),
                sym(c"poppler_page_render"),
                sym(c"g_object_unref"),
                sym(c"g_error_free"),
            ];
            if s.iter().any(|p| p.is_null()) {
                return None;
            }
            Some(Lib {
                new_from_file: std::mem::transmute::<*mut c_void, NewFromFile>(s[0]),
                n_pages: std::mem::transmute::<*mut c_void, NPages>(s[1]),
                get_page: std::mem::transmute::<*mut c_void, GetPage>(s[2]),
                page_size: std::mem::transmute::<*mut c_void, PageSize>(s[3]),
                render: std::mem::transmute::<*mut c_void, Render>(s[4]),
                unref: std::mem::transmute::<*mut c_void, Unref>(s[5]),
                err_free: std::mem::transmute::<*mut c_void, ErrFree>(s[6]),
            })
        }
    })
    .as_ref()
}

pub fn available() -> bool {
    lib().is_some()
}

/// An open PDF. Used from one thread only (the renderer thread).
pub struct Doc {
    ptr: *mut c_void,
}

/// One rendered page: premultiplied BGRA (cairo ARGB32) pixels.
pub struct Page {
    pub width: i32,
    pub height: i32,
    pub stride: usize,
    pub data: Vec<u8>,
}

impl Doc {
    pub fn open(path: &std::path::Path) -> Result<Doc, String> {
        let l = lib().ok_or("PDF support needs poppler-glib")?;
        let uri = gtk::gio::prelude::FileExt::uri(&gtk::gio::File::for_path(path));
        let uri = CString::new(uri.as_str()).map_err(|e| e.to_string())?;
        let mut err: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated uri, null password, out-pointer for a GError.
        let ptr = unsafe { (l.new_from_file)(uri.as_ptr(), std::ptr::null(), &mut err) };
        if ptr.is_null() {
            if !err.is_null() {
                // SAFETY: err is a GError we own.
                unsafe { (l.err_free)(err) };
            }
            return Err("This PDF could not be opened (damaged or password protected)".into());
        }
        Ok(Doc { ptr })
    }

    pub fn pages(&self) -> i32 {
        // SAFETY: self.ptr is a live PopplerDocument.
        lib().map(|l| unsafe { (l.n_pages)(self.ptr) }).unwrap_or(0)
    }

    /// Page size in points.
    pub fn size(&self, i: i32) -> (f64, f64) {
        let Some(l) = lib() else { return (612.0, 792.0) };
        // SAFETY: live document; the page is unreffed after use.
        unsafe {
            let p = (l.get_page)(self.ptr, i);
            if p.is_null() {
                return (612.0, 792.0);
            }
            let (mut w, mut h) = (0.0, 0.0);
            (l.page_size)(p, &mut w, &mut h);
            (l.unref)(p);
            if w > 0.0 && h > 0.0 { (w, h) } else { (612.0, 792.0) }
        }
    }

    /// Render page `i` to `px_width` pixels wide on white.
    pub fn render(&self, i: i32, px_width: i32) -> Option<Page> {
        use gtk::cairo;
        let l = lib()?;
        let (w, h) = self.size(i);
        let scale = px_width as f64 / w;
        let (pw, ph) = (px_width.max(1), ((h * scale).round() as i32).max(1));
        let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, pw, ph).ok()?;
        {
            let cr = cairo::Context::new(&surf).ok()?;
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().ok()?;
            cr.scale(scale, scale);
            // SAFETY: live document and cairo context; the page is unreffed after use.
            unsafe {
                let p = (l.get_page)(self.ptr, i);
                if p.is_null() {
                    return None;
                }
                (l.render)(p, cr.to_raw_none().cast());
                (l.unref)(p);
            }
        }
        surf.flush();
        let stride = surf.stride() as usize;
        let data = surf.data().ok()?.to_vec();
        Some(Page { width: pw, height: ph, stride, data })
    }
}

impl Drop for Doc {
    fn drop(&mut self) {
        if let Some(l) = lib() {
            // SAFETY: we own one reference to the document.
            unsafe { (l.unref)(self.ptr) };
        }
    }
}
