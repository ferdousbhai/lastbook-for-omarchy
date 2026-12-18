// SPDX-License-Identifier: MIT
//! PDF pages drawn by PDFium into textures.
//!
//! PDFium is the one the engine draws with: pypdfium2's `libpdfium.so`, which the package ships. The window loads that
//! file when a PDF is first opened (`library`, `dlopen`), so it is not linked against it and there is no second PDFium.
//!
//! A page can take seconds to draw, and PDFium does one thing at a time (`PDFIUM`), so nothing here runs on the main
//! thread and the window stays answering meanwhile: the reader's pages are drawn on a thread of their own
//! (`draw_later`), the search results' thumbnails on another (`thumb_later`), so a list of thumbnails never keeps the
//! reader's page waiting for more than the one being drawn; a document's page sizes (`open`) and the places of a
//! page's matches (`find`) come from GLib's thread pool.

use std::{
    ffi::{CString, c_char, c_double, c_int, c_ulong, c_ushort, c_void},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, Once, OnceLock},
};

use gtk::{gdk, gio, glib};

unsafe extern "C" {
    fn dlopen(file: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}
const RTLD_NOW: c_int = 2;

/// PDFium's functions used here (its public/fpdfview.h, fpdf_text.h and fpdf_formfill.h), found by name in the loaded file.
macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }

        impl Api {
            fn load(file: &Path) -> Result<Self, String> {
                let name = CString::new(file.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
                // SAFETY: a NUL-terminated path; the file is never closed, so the functions live as long as the program.
                let lib = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
                if lib.is_null() {
                    return Err(format!("{} could not be loaded", file.display()));
                }
                Ok(Self { $($name: {
                    // SAFETY: a NUL-terminated name, looked for in the file just loaded.
                    let found = unsafe { dlsym(lib, concat!(stringify!($name), "\0").as_ptr().cast()) };
                    if found.is_null() {
                        return Err(format!("{} has no {}", file.display(), stringify!($name)));
                    }
                    // SAFETY: the function of this name has this signature in PDFium's headers.
                    unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(found) }
                },)* })
            }
        }
    };
}

type Ptr = *mut c_void;

#[repr(C)]
struct SizeF {
    width: f32,
    height: f32,
}

api! {
    FPDF_InitLibrary: fn();
    FPDF_LoadDocument: fn(*const c_char, *const c_char) -> Ptr;
    FPDF_CloseDocument: fn(Ptr);
    FPDF_GetPageCount: fn(Ptr) -> c_int;
    FPDF_GetPageSizeByIndexF: fn(Ptr, c_int, *mut SizeF) -> c_int;
    FPDF_LoadPage: fn(Ptr, c_int) -> Ptr;
    FPDF_ClosePage: fn(Ptr);
    FPDFBitmap_CreateEx: fn(c_int, c_int, c_int, *mut c_void, c_int) -> Ptr;
    FPDFBitmap_Destroy: fn(Ptr);
    FPDF_RenderPageBitmap: fn(Ptr, Ptr, c_int, c_int, c_int, c_int, c_int, c_int);
    FPDF_PageToDevice: fn(Ptr, c_int, c_int, c_int, c_int, c_int, c_double, c_double, *mut c_int, *mut c_int) -> c_int;
    FPDFText_LoadPage: fn(Ptr) -> Ptr;
    FPDFText_ClosePage: fn(Ptr);
    FPDFText_FindStart: fn(Ptr, *const c_ushort, c_ulong, c_int) -> Ptr;
    FPDFText_FindNext: fn(Ptr) -> c_int;
    FPDFText_GetSchResultIndex: fn(Ptr) -> c_int;
    FPDFText_GetSchCount: fn(Ptr) -> c_int;
    FPDFText_FindClose: fn(Ptr);
    FPDFText_CountRects: fn(Ptr, c_int, c_int) -> c_int;
    FPDFText_GetRect: fn(Ptr, c_int, *mut c_double, *mut c_double, *mut c_double, *mut c_double) -> c_int;
    FPDF_GetFormType: fn(Ptr) -> c_int;
    FPDFDOC_InitFormFillEnvironment: fn(Ptr, *mut c_void) -> Ptr;
    FPDFDOC_ExitFormFillEnvironment: fn(Ptr);
    FORM_OnAfterLoadPage: fn(Ptr, Ptr);
    FORM_OnBeforeClosePage: fn(Ptr, Ptr);
    FPDF_FFLDraw: fn(Ptr, Ptr, Ptr, c_int, c_int, c_int, c_int, c_int, c_int);
}

/// FPDFBitmap_BGRx: four bytes a pixel, the fourth unused.
const BGRX: c_int = 3;
/// FPDF_ANNOT: notes, links' borders and the like are drawn with the page, as on paper.
const ANNOT: c_int = 1;
/// The documents kept open: the one being read and those of the thumbnails on show, not every one of a session.
const DOCS_KEPT: usize = 8;

/// A place on a page, in points from its top left as it is shown: left, top, right, bottom.
pub type Rect = (f64, f64, f64, f64);

/// An open document, and its form fields' state when it has a form: a filled field is drawn only through that.
struct Doc {
    file: PathBuf,
    doc: Ptr,
    form: Ptr,
    /// FPDF_FORMFILLINFO, which PDFium keeps a pointer to: its version (2) and no callbacks, as nothing is edited.
    _form_info: Box<[usize; 64]>,
}

struct Pdfium {
    api: Api,
    /// The newest first.
    docs: Vec<Doc>,
}

// SAFETY: the pointers are PDFium's own objects, used only by whoever holds `PDFIUM`.
unsafe impl Send for Pdfium {}

enum Loaded {
    NotYet,
    Yes(Box<Pdfium>),
    Failed,
}

/// PDFium, loaded when first needed. It is not made for threads: every call into it is made holding this.
static PDFIUM: Mutex<Loaded> = Mutex::new(Loaded::NotYet);

/// The shipped PDFium: beside the engine's Python packages, where the engine itself loads it from. A checkout run
/// (LASTBOOK_DEV=1) has those in PYTHONPATH (`bin/test-deps`).
#[cfg(not(test))]
fn library() -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if std::env::var_os("LASTBOOK_DEV").is_some()
        && let Some(path) = std::env::var_os("PYTHONPATH")
    {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.push(PathBuf::from("/usr/lib/lastbook-for-omarchy/lib"));
    dirs.into_iter().map(|d| d.join("pypdfium2_raw/libpdfium.so")).find(|p| p.is_file())
}

/// The tests': the pinned wheel's, as `bin/test-deps` unpacks it.
#[cfg(test)]
fn library() -> Option<PathBuf> {
    let deps = std::process::Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/test-deps")).output().ok()?;
    Some(PathBuf::from(String::from_utf8(deps.stdout).ok()?.trim()).join("pypdfium2_raw/libpdfium.so"))
}

/// Runs `work` with PDFium to itself; None when PDFium could not be loaded, which is said once on standard error.
fn with<T>(work: impl FnOnce(&mut Pdfium) -> Option<T>) -> Option<T> {
    let mut held = PDFIUM.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(*held, Loaded::NotYet) {
        let api = library().ok_or_else(|| "pypdfium2's libpdfium.so was not found".to_owned()).and_then(|file| Api::load(&file));
        *held = match api {
            Ok(api) => {
                // SAFETY: once, before any other call.
                unsafe { (api.FPDF_InitLibrary)() };
                Loaded::Yes(Box::new(Pdfium { api, docs: Vec::new() }))
            }
            Err(why) => {
                eprintln!("lastbook: PDF pages cannot be drawn: {why}");
                Loaded::Failed
            }
        };
    }
    match &mut *held {
        Loaded::Yes(pdfium) => work(pdfium),
        _ => None,
    }
}

impl Pdfium {
    /// The document at `file`, opened if it is not among the last ones used.
    fn doc(&mut self, file: &Path) -> Option<&Doc> {
        match self.docs.iter().position(|d| d.file == file) {
            Some(at) => self.docs[..=at].rotate_right(1),
            None => {
                let name = CString::new(file.as_os_str().as_bytes()).ok()?;
                // SAFETY: a NUL-terminated path and no password.
                let doc = unsafe { (self.api.FPDF_LoadDocument)(name.as_ptr(), std::ptr::null()) };
                if doc.is_null() {
                    return None;
                }
                let mut form_info = Box::new([0usize; 64]);
                // SAFETY: the structure begins with its version, an int; the box outlives the form state made from it.
                let form = unsafe {
                    form_info.as_mut_ptr().cast::<c_int>().write(2);
                    match (self.api.FPDF_GetFormType)(doc) {
                        0 => std::ptr::null_mut(),
                        _ => (self.api.FPDFDOC_InitFormFillEnvironment)(doc, form_info.as_mut_ptr().cast()),
                    }
                };
                self.docs.insert(0, Doc { file: file.to_owned(), doc, form, _form_info: form_info });
                if let Some(old) = (self.docs.len() > DOCS_KEPT).then(|| self.docs.pop()).flatten() {
                    // SAFETY: no page of it is open: each call here closes the pages it opened.
                    unsafe {
                        if !old.form.is_null() {
                            (self.api.FPDFDOC_ExitFormFillEnvironment)(old.form);
                        }
                        (self.api.FPDF_CloseDocument)(old.doc);
                    }
                }
            }
        }
        self.docs.first()
    }

    /// Page `index` of the document at `file`, handed to `work` with the document and closed after it.
    fn page<T>(&mut self, file: &Path, index: i32, work: impl FnOnce(&Api, &Doc, Ptr) -> Option<T>) -> Option<T> {
        self.doc(file)?;
        let (api, doc) = (&self.api, &self.docs[0]);
        // SAFETY: an open document; the page is closed below, after the form state has let go of it.
        unsafe {
            let page = (api.FPDF_LoadPage)(doc.doc, index);
            if page.is_null() {
                return None;
            }
            if !doc.form.is_null() {
                (api.FORM_OnAfterLoadPage)(page, doc.form);
            }
            let answer = work(api, doc, page);
            if !doc.form.is_null() {
                (api.FORM_OnBeforeClosePage)(page, doc.form);
            }
            (api.FPDF_ClosePage)(page);
            answer
        }
    }

    /// The size of page `index` of an already-open document in points, if it has one to draw at.
    fn size_of(&self, doc: Ptr, index: i32) -> Option<(f64, f64)> {
        let mut size = SizeF { width: 0.0, height: 0.0 };
        // SAFETY: an open document, and a size for PDFium to fill in.
        let known = unsafe { (self.api.FPDF_GetPageSizeByIndexF)(doc, index, &mut size) } != 0;
        (known && size.width > 0.0 && size.height > 0.0).then_some((f64::from(size.width), f64::from(size.height)))
    }

    /// The size of page `index` in points, if it has one to draw at.
    fn size(&mut self, file: &Path, index: i32) -> Option<(f64, f64)> {
        let doc = self.doc(file)?.doc;
        self.size_of(doc, index)
    }

    fn sizes(&mut self, file: &Path) -> Option<Vec<Option<(f64, f64)>>> {
        let doc = self.doc(file)?.doc;
        // SAFETY: an open document.
        let pages = unsafe { (self.api.FPDF_GetPageCount)(doc) };
        Some((0..pages).map(|i| self.size_of(doc, i)).collect())
    }

    fn draw_longer_side(&mut self, file: &Path, index: i32, longer_side: i32) -> Option<Drawn> {
        let (pw, ph) = self.size(file, index)?;
        let scale = f64::from(longer_side) / pw.max(ph);
        let width = (pw * scale).round().max(1.0) as i32;
        self.draw(file, index, width)
    }

    fn draw(&mut self, file: &Path, index: i32, width: i32) -> Option<Drawn> {
        const MAX_DIM: i32 = 16384;
        const MAX_BYTES: usize = 256 * 1024 * 1024;
        let (pw, ph) = self.size(file, index).filter(|_| width > 0 && width <= MAX_DIM)?;
        let h = (ph * f64::from(width) / pw).round().max(1.0);
        if !h.is_finite() || h > f64::from(MAX_DIM) {
            return None;
        }
        let height = h as i32;
        let stride = (width as usize).checked_mul(4)?;
        let total = stride.checked_mul(height as usize).filter(|&n| n <= MAX_BYTES)?;
        // White paper, which the page is drawn over.
        let mut data = vec![0xff_u8; total];
        self.page(file, index, |api, doc, page| {
            // SAFETY: the bitmap is `data`, of this size, and is let go of before `data` is moved.
            unsafe {
                let bitmap = (api.FPDFBitmap_CreateEx)(width, height, BGRX, data.as_mut_ptr().cast(), stride as c_int);
                if bitmap.is_null() {
                    return None;
                }
                (api.FPDF_RenderPageBitmap)(bitmap, page, 0, 0, width, height, 0, ANNOT);
                if !doc.form.is_null() {
                    (api.FPDF_FFLDraw)(doc.form, bitmap, page, 0, 0, width, height, 0, ANNOT);
                }
                (api.FPDFBitmap_Destroy)(bitmap);
            }
            Some(())
        })?;
        Some(Drawn { width, height, stride, data })
    }

    fn find(&mut self, file: &Path, index: i32, text: &str) -> Option<Vec<Vec<Rect>>> {
        let (pw, ph) = self.size(file, index)?;
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        // PDFium answers where a point of the page falls on a picture of it in whole pixels: on one this many times
        // the page's size in points, that is fine enough.
        const FINE: f64 = 64.0;
        let (dw, dh) = ((pw * FINE).round() as c_int, (ph * FINE).round() as c_int);
        self.page(file, index, |api, _, page| {
            let mut found = Vec::new();
            // SAFETY: the page is open; the text and the search are closed here, before it is.
            unsafe {
                let chars = (api.FPDFText_LoadPage)(page);
                if chars.is_null() {
                    return None;
                }
                // No flags: letters match whatever their case, anywhere in a word.
                let search = (api.FPDFText_FindStart)(chars, text.as_ptr(), 0, 0);
                while !search.is_null() && (api.FPDFText_FindNext)(search) != 0 {
                    let n = (api.FPDFText_CountRects)(chars, (api.FPDFText_GetSchResultIndex)(search), (api.FPDFText_GetSchCount)(search));
                    let rects = (0..n).filter_map(|i| {
                        let (mut left, mut top, mut right, mut bottom) = (0.0, 0.0, 0.0, 0.0);
                        if (api.FPDFText_GetRect)(chars, i, &mut left, &mut top, &mut right, &mut bottom) == 0 {
                            return None;
                        }
                        // The page's own measure (from its foot, before any turn or crop) to the picture's.
                        let (mut ax, mut ay, mut bx, mut by) = (0, 0, 0, 0);
                        (api.FPDF_PageToDevice)(page, 0, 0, dw, dh, 0, left, top, &mut ax, &mut ay);
                        (api.FPDF_PageToDevice)(page, 0, 0, dw, dh, 0, right, bottom, &mut bx, &mut by);
                        let (ax, ay, bx, by) = (f64::from(ax) / FINE, f64::from(ay) / FINE, f64::from(bx) / FINE, f64::from(by) / FINE);
                        Some((ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)))
                    });
                    found.push(rects.collect());
                }
                if !search.is_null() {
                    (api.FPDFText_FindClose)(search);
                }
                (api.FPDFText_ClosePage)(chars);
            }
            Some(found)
        })
    }
}

/// Encodes 4-byte BGRX pixels (`Drawn`) to an 8-bit RGB PNG using GLib's zlib compressor (zero extra crates).
fn encode_png_rgb(drawn: &Drawn) -> Option<Vec<u8>> {
    use gio::prelude::InputStreamExtManual;
    let w = u32::try_from(drawn.width).ok()?;
    let h = u32::try_from(drawn.height).ok()?;
    let row_bytes = (w as usize).checked_mul(3)?;
    let mut raw = Vec::with_capacity((row_bytes + 1).checked_mul(h as usize)?);
    for y in 0..h as usize {
        raw.push(0); // PNG filter: None
        let row = &drawn.data[y * drawn.stride..y * drawn.stride + (w as usize) * 4];
        for px in row.as_chunks::<4>().0 {
            raw.push(px[2]); // R
            raw.push(px[1]); // G
            raw.push(px[0]); // B
        }
    }
    let mem = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(raw));
    let comp = gio::ConverterInputStream::new(&mem, &gio::ZlibCompressor::new(gio::ZlibCompressorFormat::Zlib, 6));
    let mut idat = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = comp.read(&mut buf, gio::Cancellable::NONE).ok()?;
        if n == 0 {
            break;
        }
        idat.extend_from_slice(&buf[..n]);
    }
    let mut out = Vec::with_capacity(64 + idat.len());
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let push_chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&png_crc32(kind, data).to_be_bytes());
    };
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // RGB
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &idat);
    push_chunk(&mut out, b"IEND", &[]);
    Some(out)
}

fn png_crc32(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in kind.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Whether `libpdfium.so` is available on disk for direct Rust PDF rendering.
pub fn available() -> bool {
    library().is_some()
}

/// Renders 1-based page `page_1based` of `file` to PNG bytes with `longer_side` pixels on the longer side.
pub fn render_png(file: &Path, page_1based: i32, longer_side: i32) -> Option<Vec<u8>> {
    if page_1based < 1 || !(160..=4096).contains(&longer_side) {
        return None;
    }
    let drawn = with(|pdfium| pdfium.draw_longer_side(file, page_1based - 1, longer_side))?;
    encode_png_rgb(&drawn)
}

/// The size of each page of the PDF at `file` in points, None for a page with no size to draw at; None if the file
/// cannot be opened as a PDF. Off the main thread.
pub async fn open(file: &Path) -> Option<Vec<Option<(f64, f64)>>> {
    let file = file.to_owned();
    gio::spawn_blocking(move || with(|pdfium| pdfium.sizes(&file))).await.ok().flatten()
}

/// Where `text` is on page `index` (0-based) of the PDF at `file`, whatever the case of its letters: for each match
/// the rectangles that cover it, one a line it is on; none where the PDF has no text of its own. Off the main thread.
pub async fn find(file: &Path, index: i32, text: &str) -> Vec<Vec<Rect>> {
    let (file, text) = (file.to_owned(), text.to_owned());
    gio::spawn_blocking(move || with(|pdfium| pdfium.find(&file, index, &text))).await.ok().flatten().unwrap_or_default()
}

/// A drawn page as plain bytes, which may cross threads; the main thread makes a texture of it.
pub struct Drawn {
    width: i32,
    height: i32,
    stride: usize,
    data: Vec<u8>,
}

impl Drawn {
    /// What the picture holds in memory.
    pub fn bytes(&self) -> usize {
        self.data.len()
    }

    pub fn texture(self) -> gdk::MemoryTexture {
        gdk::MemoryTexture::new(self.width, self.height, gdk::MemoryFormat::B8g8r8x8, &glib::Bytes::from_owned(self.data), self.stride)
    }
}

/// One urgent job and one lower-priority prefetch job, where only the newest of each matters: an urgent job always
/// runs before any prefetch, and putting another into a slot drops the one still waiting there.
struct Latest<T> {
    slots: Mutex<(Option<T>, Option<T>)>,
    wake: Condvar,
}

impl<T> Latest<T> {
    const fn new() -> Self {
        Self { slots: Mutex::new((None, None)), wake: Condvar::new() }
    }

    fn put(&self, job: T) {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(job);
        self.wake.notify_one();
    }

    fn put_prefetch(&self, job: T) {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).1 = Some(job);
        self.wake.notify_one();
    }

    /// Waits for the next job, always taking an urgent one before a prefetch.
    fn take(&self) -> T {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(job) = slots.0.take().or_else(|| slots.1.take()) {
                return job;
            }
            slots = self.wake.wait(slots).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct Job {
    file: PathBuf,
    index: i32,
    width: i32,
    answer: crate::engine::chan::Sender<Option<Drawn>>,
}

/// A thread that draws pages, started when first asked, and the one page it is to draw next.
struct Drawer {
    name: &'static str,
    jobs: Latest<Job>,
    started: Once,
    /// Why the thread could not be started, if it could not.
    failed: OnceLock<String>,
}

impl Drawer {
    const fn new(name: &'static str) -> Self {
        Self { name, jobs: Latest::new(), started: Once::new(), failed: OnceLock::new() }
    }

    fn ask(&'static self, file: &Path, index: i32, width: i32, prefetch: bool) -> crate::engine::chan::Receiver<Option<Drawn>> {
        let (answer, rx) = crate::engine::chan::unbounded();
        self.started.call_once(|| {
            let spawned = std::thread::Builder::new().name(self.name.into()).spawn(|| {
                loop {
                    let job = self.jobs.take();
                    let drawn = with(|pdfium| pdfium.draw(&job.file, job.index, job.width));
                    let _ = job.answer.send(drawn);
                }
            });
            if let Err(e) = spawned {
                let _ = self.failed.set(format!("Lastbook cannot draw PDF pages: this computer would not start another thread ({e})."));
            }
        });
        let job = Job { file: file.to_owned(), index, width, answer };
        match self.failed.get() {
            Some(_) => refuse(job),
            None if prefetch => self.jobs.put_prefetch(job),
            None => self.jobs.put(job),
        }
        rx
    }
}

static PAGES: Drawer = Drawer::new("lastbook-pdf");
static THUMBS: Drawer = Drawer::new("lastbook-thumbs");

/// What stops every page from being drawn, in a sentence for the reader to show; None while pages can be drawn.
pub fn drawer_error() -> Option<&'static str> {
    PAGES.failed.get().map(String::as_str)
}

/// Answers a job nothing will draw, so the reader says so instead of waiting for a page that never comes.
fn refuse(job: Job) {
    let _ = job.answer.send(None);
}

/// Has page `index` (0-based) of the PDF at `file` drawn `width` device pixels wide off the main thread. The answer
/// comes on the channel: the page, or None if it cannot be drawn. The channel closes with no answer when a later call
/// came before this page's turn: the reader shows one page, so only the newest asked for is drawn. A page already
/// being drawn is finished first (PDFium cannot be stopped), and its answer is still sent.
pub fn draw_later(file: &Path, index: i32, width: i32) -> crate::engine::chan::Receiver<Option<Drawn>> {
    PAGES.ask(file, index, width, false)
}

/// Speculatively draws the next page at lower priority than `draw_later`: never delays an urgent page turn.
pub fn prefetch_later(file: &Path, index: i32, width: i32) -> crate::engine::chan::Receiver<Option<Drawn>> {
    PAGES.ask(file, index, width, true)
}

/// The same for a thumbnail, on a thread of its own, answered as `draw_later` answers. Search asks for the next
/// thumbnail once the one before has come, so none is dropped unless the results it was for are gone.
pub fn thumb_later(file: &Path, index: i32, width: i32) -> crate::engine::chan::Receiver<Option<Drawn>> {
    THUMBS.ask(file, index, width, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PDF written by hand, a page for each (what goes in its dictionary beside the font, its content).
    fn pdf(name: &str, pages: &[(&str, &str)]) -> PathBuf {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!("<< /Type /Pages /Kids [{}] /Count {} >>", (0..pages.len()).map(|i| format!("{} 0 R ", 4 + 2 * i)).collect::<String>(), pages.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        for (i, (dict, content)) in pages.iter().enumerate() {
            objects.push(format!("<< /Type /Page /Parent 2 0 R {dict} /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
            objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        }
        let (mut out, mut offsets) = ("%PDF-1.4\n".to_owned(), Vec::new());
        for (n, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out += &format!("{} 0 obj\n{body}\nendobj\n", n + 1);
        }
        let xref = out.len();
        out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        out += &offsets.iter().map(|o| format!("{o:010} 00000 n \n")).collect::<String>();
        out += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1);
        let file = std::env::temp_dir().join(format!("lastbook-pdf-test-{}-{name}.pdf", std::process::id()));
        std::fs::write(&file, out).unwrap();
        file
    }

    const LETTER: &str = "/MediaBox [0 0 612 792]";
    /// A heading 60 points in and 72 down from the top of a Letter page, and a line 30 below it.
    const WATER: &str = "BT /F1 18 Tf 60 720 Td (Safe water) Tj /F1 11 Tf 0 -30 Td (Boil the water, then let the Water cool.) Tj ET";

    /// The pixels of `drawn` darker than paper, as (x, y).
    fn ink(drawn: &Drawn) -> Vec<(f64, f64)> {
        let at = |x: usize, y: usize| &drawn.data[y * drawn.stride + x * 4..][..3];
        let all = (0..drawn.height as usize).flat_map(|y| (0..drawn.width as usize).map(move |x| (x, y)));
        all.filter(|&(x, y)| at(x, y).iter().all(|&c| c < 128)).map(|(x, y)| (x as f64, y as f64)).collect()
    }

    fn within((l, t, r, b): Rect, (x, y): (f64, f64), by: f64) -> bool {
        x >= l - by && x <= r + by && y >= t - by && y <= b + by
    }

    #[test]
    fn a_document_opens_to_its_pages_sizes() {
        let file = pdf("sizes", &[(LETTER, WATER), ("/MediaBox [0 0 420 595]", WATER), ("/MediaBox [0 0 612 792] /Rotate 90", WATER)]);
        let sizes = with(|p| p.sizes(&file)).unwrap();
        assert_eq!(sizes, [Some((612.0, 792.0)), Some((420.0, 595.0)), Some((792.0, 612.0))]);   // the last lies on its side
        std::fs::remove_file(&file).unwrap();
        // Not a PDF, and no file at all.
        let not = std::env::temp_dir().join(format!("lastbook-pdf-test-{}-not.pdf", std::process::id()));
        std::fs::write(&not, "not a PDF").unwrap();
        assert!(with(|p| p.sizes(&not)).is_none());
        std::fs::remove_file(&not).unwrap();
        assert!(with(|p| p.sizes(Path::new("/nowhere/at-all.pdf"))).is_none());
    }

    #[test]
    fn a_page_is_drawn_at_the_width_asked_for_with_its_text_where_the_page_puts_it() {
        let file = pdf("draw", &[(LETTER, WATER)]);
        let drawn = with(|p| p.draw(&file, 0, 1224)).unwrap();
        assert_eq!((drawn.width, drawn.height, drawn.stride, drawn.bytes()), (1224, 1584, 4896, 4896 * 1584));
        let ink = ink(&drawn);
        // White paper but for the two lines: the heading's 18-point letters stand on the line 72 points down, and the
        // text below it ends above 110. At twice the size, as drawn.
        assert!(ink.len() > 500, "{} dark pixels", ink.len());
        assert!(ink.iter().all(|&at| within((120.0, 100.0, 560.0, 220.0), at, 0.0)), "ink outside the two lines");
        assert!(ink.iter().any(|&(_, y)| y < 144.0) && ink.iter().any(|&(_, y)| y > 180.0));
        // No such page, no width, and extreme aspect ratio that would overflow bitmap limits.
        assert!(with(|p| p.draw(&file, 1, 600)).is_none());
        assert!(with(|p| p.draw(&file, 0, 0)).is_none());
        assert!(with(|p| p.draw(&file, 0, 100_000)).is_none());
        std::fs::remove_file(&file).unwrap();
        let tall = pdf("tall", &[("/MediaBox [0 0 1 100000]", "")]);
        assert!(with(|p| p.draw(&tall, 0, 1000)).is_none());
        std::fs::remove_file(&tall).unwrap();
    }

    #[test]
    fn what_is_looked_for_is_found_where_it_is_drawn() {
        // Upright; on its side; and cut out of a larger sheet, whose corner is not where the page's measure starts.
        let moved = WATER.replace("60 720 Td", "160 820 Td");
        let file = pdf("find", &[(LETTER, WATER), ("/MediaBox [0 0 612 792] /Rotate 90", WATER), ("/MediaBox [100 100 712 892]", &moved)]);
        for page in 0..3 {
            let found = with(|p| p.find(&file, page, "water")).unwrap();
            // The heading's, and the line's two whatever their case; each on one line.
            assert_eq!(found.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1, 1], "page {page}");
            let rects: Vec<Rect> = found.concat();
            let drawn = with(|p| p.draw(&file, page, if page == 1 { 792 } else { 612 })).unwrap();   // a pixel a point
            let ink = ink(&drawn);
            for &rect in &rects {
                // A word's length along the line and a letter's height across it: on the page on its side, down it.
                let (along, across) = if page == 1 { (rect.3 - rect.1, rect.2 - rect.0) } else { (rect.2 - rect.0, rect.3 - rect.1) };
                assert!((20.0..60.0).contains(&along) && (5.0..20.0).contains(&across), "page {page}: {rect:?}");
                assert!(ink.iter().filter(|&&at| within(rect, at, 0.0)).count() > 20, "page {page}: no letters in {rect:?}");
            }
            // The rest of the line is outside them: "Boil the" before the first, "cool." after the last.
            assert!(ink.iter().filter(|&&at| !rects.iter().any(|&rect| within(rect, at, 2.0))).count() > 100, "page {page}");
        }
        // The upright page's, in points from its top left: the heading's word ends its line 72 points down.
        let (l, t, r, b) = with(|p| p.find(&file, 0, "WATER")).unwrap()[0][0];
        assert!((95.0..110.0).contains(&l) && (140.0..160.0).contains(&r) && (50.0..62.0).contains(&t) && (70.0..80.0).contains(&b), "{:?}", (l, t, r, b));
        assert!(with(|p| p.find(&file, 0, "rope")).unwrap().is_empty());
        assert!(with(|p| p.find(&file, 3, "water")).is_none());
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn only_the_last_documents_used_stay_open() {
        let files: Vec<PathBuf> = (0..DOCS_KEPT + 2).map(|i| pdf(&format!("kept-{i}"), &[(LETTER, WATER)])).collect();
        with(|p| {
            for file in &files {
                assert_eq!(p.sizes(file).unwrap().len(), 1);
            }
            assert!(p.docs.len() <= DOCS_KEPT);
            assert_eq!(p.docs[0].file, files[DOCS_KEPT + 1]);
            assert!(!p.docs.iter().any(|d| d.file == files[0]));
            assert!(p.draw(&files[0], 0, 100).is_some());   // opened again when asked for
            Some(())
        });
        for file in &files {
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn only_the_newest_job_is_kept() {
        let jobs = Latest::new();
        jobs.put_prefetch(10);
        jobs.put(1);
        jobs.put(2);
        jobs.put(3);
        assert_eq!(jobs.take(), 3);
        assert_eq!(jobs.take(), 10);
        let slots = jobs.slots.lock().unwrap();
        assert!(slots.0.is_none() && slots.1.is_none());
    }

    #[test]
    fn a_job_put_later_wakes_the_one_waiting() {
        static JOBS: Latest<&str> = Latest::new();
        let waiting = std::thread::spawn(|| JOBS.take());
        std::thread::sleep(std::time::Duration::from_millis(30));
        JOBS.put("page");
        assert_eq!(waiting.join().unwrap(), "page");
    }

    #[test]
    fn a_job_dropped_unanswered_closes_its_channel() {
        let (answer, rx) = crate::engine::chan::unbounded::<Option<Drawn>>();
        let jobs = Latest::new();
        jobs.put(Job { file: PathBuf::from("a.pdf"), index: 0, width: 100, answer });
        let (answer, newer) = crate::engine::chan::unbounded::<Option<Drawn>>();
        jobs.put(Job { file: PathBuf::from("a.pdf"), index: 1, width: 100, answer });
        assert!(rx.recv_blocking().is_err());   // replaced before its turn
        assert_eq!(jobs.take().index, 1);
        assert!(newer.recv_blocking().is_err());   // taken and dropped here, as nothing drew it
    }

    #[test]
    fn a_job_nothing_will_draw_is_answered_at_once() {
        let (answer, rx) = crate::engine::chan::unbounded::<Option<Drawn>>();
        refuse(Job { file: PathBuf::from("a.pdf"), index: 0, width: 100, answer });
        assert!(matches!(rx.recv_blocking(), Ok(None)));   // the reader says the page could not be drawn
    }

    #[test]
    fn render_png_produces_valid_png_with_expected_dimensions() {
        let file = pdf("png", &[(LETTER, WATER)]);
        let png = render_png(&file, 1, 792).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert_eq!((w, h), (612, 792));
        assert!(render_png(&file, 2, 792).is_none());
        std::fs::remove_file(&file).unwrap();
    }
}
