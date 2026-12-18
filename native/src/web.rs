// SPDX-License-Identifier: MIT
//! Pages that are HTML by nature: encyclopedia articles (ZIM) and the library's saved web pages, in WebKitGTK 6.
//!
//! Everything a page loads comes through the `lastbook:` scheme, which this module answers from the engine (its
//! file handler and the checks on what may be served). Nothing else loads: JavaScript is off, a content
//! filter blocks every URL that is not lastbook:, and navigation never leaves it. The session is ephemeral, so no
//! cookies, cache or storage are written. Encyclopedia articles are recoloured to the Omarchy theme; a saved web page
//! is shown as a browser would show it (`page_css`).
//!
//! Find in the page (`find`) is WebKit's own, which marks every match and scrolls to each in turn; text selected in
//! the page copies with Ctrl+C, as WebKit's keys have it. The bar lists other documents on the same subject
//! (reader::Related).

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
    time::SystemTime,
};

use gtk::{gdk, gio, glib, prelude::*};
use omui::{Theme, Tokens};
use serde_json::Value;
use webkit6::prelude::*;

use crate::{
    cards::{on_click, weak},
    engine::Engine,
    reader::{FindBar, Related, bar_meta, status_note},
    ui::{App, Route},
};

pub const ORIGIN: &str = "lastbook://app";

/// The page an article's pictures are drawn on: white, as they were made for (`page_css`).
const PAPER: &str = "#ffffff";

/// Allows lastbook: and blocks everything else (WebKit content blockers have no negative lookahead: block all, then
/// let lastbook: through).
const NO_NETWORK: &str = r#"[{"trigger":{"url-filter":".*"},"action":{"type":"block"}},
{"trigger":{"url-filter":"^lastbook:"},"action":{"type":"ignore-previous-rules"}}]"#;

type CatalogIndex = (Option<(SystemTime, u64)>, HashMap<String, (String, String)>);

pub struct WebPage {
    pub root: gtk::Widget,
    app: Weak<App>,
    view: webkit6::WebView,
    meta: gtk::Label,
    /// Why a link that was clicked went nowhere; gone with the next page.
    note: gtk::Label,
    manager: webkit6::UserContentManager,
    theme: Rc<Theme>,
    themed: Cell<bool>,
    style_applied: Cell<bool>,
    /// Cached path -> (id, kind) index from catalog.json (reloaded only if mtime/size changes).
    catalog_index: RefCell<Option<CatalogIndex>>,
    /// The filter that blocks the network is in place; until then a page asked for waits in `waiting`.
    filtered: Rc<Cell<bool>>,
    waiting: Rc<RefCell<Option<String>>>,
    find: FindBar,
    /// Which match WebKit shows, counted as it is asked and not as it answers: 0 for a new search, which starts at the
    /// first, and one on or back for each step, around the ends. WebKit answers later and in the order asked, with
    /// nothing to say which request an answer is to, so Enter pressed before a search was answered must not be counted
    /// by whichever answer comes first.
    at: Cell<i64>,
    related: Rc<Related>,
}

/// How many matches WebKit counts at most.
const MAX_MATCHES: u32 = 1000;

/// The folders of the library a page's own requests may name (the engine's SERVED_PREFIXES without /api/), and the one
/// file beside them.
const PAGE_PREFIXES: &[&str] =
    &["/zim/", "/documents/", "/pages/", "/videos/", "/videos-external/", "/transcripts/", "/metadata/videos/", "/courses/", "/collections/", "/assets/"];
const PAGE_FILES: &[&str] = &["/reader.css"];
const SERVED_FOLDERS: &[&str] = &["documents", "pages", "videos", "videos-external", "transcripts", "metadata/videos", "courses", "collections", "assets"];
const BIG_BODY: u64 = 64 * 1024 * 1024;
const VIDEO_PIECE: u64 = 8 * 1024 * 1024;
const VIDEO_CAP_SUFFIXES: &[&str] = &[".mp4", ".webm", ".mkv"];

fn name_refused(parts: &[String]) -> bool {
    let Some(last) = parts.last() else { return false };
    let name = last.to_ascii_lowercase();
    name.starts_with('.') || name.starts_with("video-auth") || name.contains("cookie") || name.ends_with(".info.json")
}

fn folder_refused(parts: &[String]) -> bool {
    if parts.iter().any(|p| p.starts_with('.')) {
        return true;
    }
    let lowered: Vec<String> = parts.iter().map(|p| p.to_ascii_lowercase()).collect();
    let joined = lowered.join("/");
    if SERVED_FOLDERS.iter().any(|f| joined.starts_with(&format!("{f}/"))) {
        return false;
    }
    lowered.iter().any(|p| matches!(p.as_str(), "tools" | "logs" | "work" | "runtime"))
}

fn parts_refused(parts: &[String], check_folders: bool) -> bool {
    name_refused(parts) || (check_folders && folder_refused(parts))
}

fn mime_for(path: &Path, sample: &[u8]) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "css" => "text/css".into(),
        "js" | "mjs" => "text/javascript".into(),
        "svg" => "image/svg+xml".into(),
        "png" => "image/png".into(),
        "jpg" | "jpeg" => "image/jpeg".into(),
        "gif" => "image/gif".into(),
        "webp" => "image/webp".into(),
        "avif" => "image/avif".into(),
        "ico" => "image/x-icon".into(),
        "bmp" => "image/bmp".into(),
        "tif" | "tiff" => "image/tiff".into(),
        "woff" => "font/woff".into(),
        "woff2" => "font/woff2".into(),
        "ttf" => "font/ttf".into(),
        "otf" => "font/otf".into(),
        "eot" => "application/vnd.ms-fontobject".into(),
        "mp4" | "m4v" => "video/mp4".into(),
        "webm" => "video/webm".into(),
        "mkv" => "video/x-matroska".into(),
        "mov" => "video/quicktime".into(),
        "mp3" => "audio/mpeg".into(),
        "ogg" | "oga" => "audio/ogg".into(),
        "opus" => "audio/opus".into(),
        "wav" => "audio/wav".into(),
        "m4a" => "audio/mp4".into(),
        "flac" => "audio/flac".into(),
        "json" => "application/json".into(),
        "txt" | "vtt" | "srt" => "text/plain".into(),
        "xml" => "application/xml".into(),
        "csv" => "text/csv".into(),
        "wasm" => "application/wasm".into(),
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation".into(),
        "zip" => "application/zip".into(),
        _ => {
            let (ctype, _) = gio::content_type_guess(Some(path), sample);
            gio::content_type_get_mime_type(&ctype).map(|s| s.to_string()).unwrap_or_else(|| "application/octet-stream".into())
        }
    }
}

#[derive(Debug, PartialEq)]
enum StaticAsset {
    Served { bytes: Vec<u8>, mime: String },
    ForwardToEngine,
    Refused(&'static str),
    NotFound,
}

/// Resolves and reads a non-HTML static library asset directly from disk with strict canonicalized `library-data/`
/// read-only confinement matching `engine/library.py::file_ok`, `server.py::Handler`, and `app/bridge.py`.
/// ZIM entries, HTML/HTM/XHTML pages (which require `saved_pages.rewrite`), directories, and PDFs (which must never
/// reach WebKit raw) return `ForwardToEngine`.
fn load_static_asset(library: &Path, target: &str) -> StaticAsset {
    if library.as_os_str().is_empty() {
        return StaticAsset::ForwardToEngine;
    }
    let no_frag = target.split('#').next().unwrap_or_default();
    let (raw_path, raw_query) = no_frag.split_once('?').unwrap_or((no_frag, ""));
    if raw_query.split('&').any(|kv| kv.starts_with("pdf-page=")) {
        return StaticAsset::ForwardToEngine;
    }
    if !raw_path.starts_with('/') || raw_path.starts_with("//") || raw_path.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return StaticAsset::Refused("bad target");
    }
    let decoded_bytes = crate::engine::percent_decode_bytes(raw_path.as_bytes());
    if decoded_bytes.contains(&0) {
        return StaticAsset::Refused("nul byte");
    }
    let Ok(decoded) = std::str::from_utf8(&decoded_bytes) else {
        return StaticAsset::Refused("invalid utf-8");
    };
    if decoded.starts_with("/zim/") {
        return StaticAsset::ForwardToEngine;
    }
    if !for_pages(target) {
        return StaticAsset::Refused("not for pages");
    }
    if decoded.contains("/..") || decoded.contains('\\') {
        return StaticAsset::Refused("path traversal");
    }
    let trailing_slash = decoded.ends_with('/');
    let mut asked_parts: Vec<String> = Vec::new();
    for seg in decoded.trim_start_matches('/').split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return StaticAsset::Refused("path traversal");
        }
        asked_parts.push(seg.to_owned());
    }
    if asked_parts.is_empty() || parts_refused(&asked_parts, true) {
        return StaticAsset::Refused("refused path");
    }
    let mut asked_path = PathBuf::from(library);
    for seg in &asked_parts {
        asked_path.push(seg);
    }
    if trailing_slash {
        return StaticAsset::ForwardToEngine;
    }
    let meta = match std::fs::metadata(&asked_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return StaticAsset::NotFound,
        Err(_) => return StaticAsset::Refused("unreadable"),
    };
    if meta.is_dir() {
        return StaticAsset::ForwardToEngine;
    }
    if !meta.is_file() {
        return StaticAsset::Refused("not a regular file");
    }
    if meta.nlink() > 1 {
        return StaticAsset::Refused("hard link refused");
    }
    let Ok(real) = std::fs::canonicalize(&asked_path) else {
        return StaticAsset::Refused("cannot canonicalize");
    };
    let mut confined = false;
    for folder in SERVED_FOLDERS {
        let Ok(folder_real) = std::fs::canonicalize(library.join(folder)) else { continue };
        if let Ok(rel) = real.strip_prefix(&folder_real) {
            let mut full_parts: Vec<String> = folder.split('/').map(str::to_owned).collect();
            for comp in rel.components() {
                match comp {
                    Component::Normal(s) => full_parts.push(s.to_string_lossy().into_owned()),
                    _ => return StaticAsset::Refused("bad component"),
                }
            }
            if parts_refused(&full_parts, true) {
                return StaticAsset::Refused("refused target");
            }
            confined = true;
            break;
        }
    }
    if !confined {
        let Ok(lib_real) = std::fs::canonicalize(library) else {
            return StaticAsset::Refused("library missing");
        };
        if let Ok(rel) = real.strip_prefix(&lib_real) {
            let parts: Vec<String> = rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            if parts.len() == 1 && parts[0] == "reader.css" && !parts_refused(&parts, true) {
                confined = true;
            }
        }
    }
    if !confined {
        return StaticAsset::Refused("outside library");
    }
    let lower_asked = decoded.to_ascii_lowercase();
    let lower_real = real.to_string_lossy().to_ascii_lowercase();
    let needs_html_rewrite = |p: &str| p.ends_with(".html") || p.ends_with(".htm") || p.ends_with(".xhtml");
    if needs_html_rewrite(&lower_asked) || needs_html_rewrite(&lower_real) {
        return StaticAsset::ForwardToEngine;
    }
    if lower_asked.ends_with(".pdf") || lower_real.ends_with(".pdf") {
        return StaticAsset::ForwardToEngine;
    }
    let Ok(file) = File::open(&real) else {
        return StaticAsset::Refused("open failed");
    };
    let Ok(fmeta) = file.metadata() else {
        return StaticAsset::Refused("stat failed");
    };
    if !fmeta.is_file() || fmeta.nlink() > 1 {
        return StaticAsset::Refused("file changed");
    }
    let is_video = VIDEO_CAP_SUFFIXES.iter().any(|s| lower_asked.ends_with(s));
    if !is_video && fmeta.len() > BIG_BODY {
        return StaticAsset::Refused("too large");
    }
    let cap = if is_video { VIDEO_PIECE } else { BIG_BODY };
    let mut bytes = Vec::with_capacity(fmeta.len().min(cap) as usize);
    let read_limit = if is_video { VIDEO_PIECE } else { BIG_BODY + 1 };
    if file.take(read_limit).read_to_end(&mut bytes).is_err() {
        return StaticAsset::Refused("read failed");
    }
    if !is_video && (bytes.len() as u64) > BIG_BODY {
        return StaticAsset::Refused("too large");
    }
    if bytes.starts_with(b"%PDF-") {
        return StaticAsset::ForwardToEngine;
    }
    let mime = mime_for(&real, &bytes[..bytes.len().min(512)]);
    StaticAsset::Served { bytes, mime }
}

/// The path of `target` (a path with its query and fragment) as the engine reads it: percent escapes decoded once,
/// whatever bytes they make.
fn decoded_path(target: &str) -> Vec<u8> {
    let path = target.split(['?', '#']).next().unwrap_or_default();
    crate::engine::percent_decode_bytes(path.as_bytes())
}

/// Whether a page may load `target`. A page is given the library's files, never the engine's own routes: those are
/// the window's to call, and one of them (setup's state) goes online. So this names what is allowed, by the path the
/// engine will see, and refuses the rest: an escaped `/%61pi/` is `/api/` to the engine, and no escape elsewhere in
/// the address (a query of bytes that are not UTF-8) makes it anything else.
fn for_pages(target: &str) -> bool {
    let path = decoded_path(target);
    PAGE_FILES.iter().any(|f| path == f.as_bytes()) || PAGE_PREFIXES.iter().any(|p| path.starts_with(p.as_bytes()))
}

/// Where a clicked link to another address of the library leads.
#[derive(Debug, PartialEq)]
enum Linked {
    Open(Route),
    /// A file the web view cannot show and no reader of the window's can be given: why, in English, translated where
    /// it is shown.
    Not(&'static str),
}

const VIDEO_SUFFIXES: &[&str] = &[".mp4", ".m4v", ".webm", ".mkv", ".mov"];

/// The route for a link to `target` (the address after the origin). An encyclopedia article and a web page open
/// here. A PDF or a video would be a blank page in a web view with no JavaScript and no network, so it opens in its
/// own reader, found by its path in the catalog (`lookup` resolves a file path to `(id, kind)` and is asked only for those).
fn linked_by(target: &str, lookup: impl FnOnce(&str) -> Option<(String, String)>) -> Linked {
    if let Some(article) = target.strip_prefix("/zim/") {
        return Linked::Open(Route::Wiki { path: article.to_owned() });
    }
    let file = String::from_utf8_lossy(&decoded_path(target)).trim_start_matches('/').to_owned();
    let lower = file.to_lowercase();
    let (pdf, video) = (lower.ends_with(".pdf"), VIDEO_SUFFIXES.iter().any(|s| lower.ends_with(s)));
    if !pdf && !video {
        return Linked::Open(Route::Web { path: target.to_owned(), meta: String::new() });   // another file: not this one's source
    }
    match lookup(&file).as_ref().map(|(id, kind)| (id.as_str(), kind.as_str())) {
        Some((id, "pdf")) => {
            // A link may name its page, as browsers read it: file.pdf#page=12.
            let page = target.split_once('#').and_then(|(_, f)| f.split('&').find_map(|p| p.strip_prefix("page="))).and_then(|n| n.parse().ok());
            Linked::Open(Route::Read { doc: id.to_owned(), page: page.unwrap_or(1) })
        }
        Some((id, "video")) => Linked::Open(Route::Watch { video: id.to_owned(), t: -1.0 }),
        _ if pdf => Linked::Not(n_!("That link is to a PDF this library does not list, so it cannot be opened here.")),
        _ => Linked::Not(n_!("That link is to a video this library does not list, so it cannot be played here.")),
    }
}

#[cfg(test)]
fn linked(target: &str, catalog: impl FnOnce() -> Option<Value>) -> Linked {
    linked_by(target, |file| {
        let catalog = catalog()?;
        let r = catalog.as_array()?.iter().find(|r| r["path"].as_str() == Some(file))?;
        Some((r["id"].as_str()?.to_owned(), r["kind"].as_str()?.to_owned()))
    })
}

/// The user style sheet for a page, if it gets one. An encyclopedia article (`themed`) is recoloured to the theme.
/// A saved web page gets none: it was written for a browser's white page and dark text, and is readable only as
/// that. Its own background, if it sets one, fills the view as in a browser; a theme background put under it would
/// leave its dark text on the dark themes' near-black.
fn page_css(themed: bool, t: &Tokens) -> Option<String> {
    themed.then(|| {
        format!(
            "html, body, .mw-page-container, .mw-body, #content, .mw-content-container {{ background: {bg} !important; color: {text} !important; }}\n\
             body {{ max-width: 52em; margin: 0 auto !important; padding: 1.5em 2em !important; line-height: 1.55; }}\n\
             a, a:visited {{ color: {accent} !important; }}\n\
             table, th, td, .infobox, .navbox, .wikitable, .thumbinner, figure, .toc {{ background: {surface} !important; color: {text} !important; border-color: {border} !important; }}\n\
             h1, h2, h3, h4 {{ color: {text} !important; border-color: {border} !important; font-family: 'JetBrains Mono', monospace; }}\n\
             .mw-header, .vector-header-container, .mw-footer, .zim-footer, .mw-editsection, .vector-page-toolbar, #siteSub {{ display: none !important; }}\n\
             img {{ background: {paper}; }}\n\
             ::selection {{ background: {accent}55; }}\n",
            bg = t.background,
            text = t.text,
            accent = t.accent,
            surface = t.surface,
            border = t.border,
            // An article's diagrams are drawn for a white page, often in black lines on nothing: they keep a white
            // page under them in every theme, as the reader's paper does, or they vanish on a dark one.
            paper = PAPER,
        )
    })
}

fn register_scheme(engine: Arc<Engine>) {
    let ctx = webkit6::WebContext::default().expect("WebKit's default context");
    ctx.register_uri_scheme("lastbook", move |req| {
        let uri = req.uri().map(|u| u.to_string()).unwrap_or_default();
        let path = uri.strip_prefix(ORIGIN).unwrap_or("/").to_owned();
        if !for_pages(&path) {
            let mut e = glib::Error::new(gio::IOErrorEnum::PermissionDenied, "not for pages");
            return req.finish_error(&mut e);
        }
        let engine = engine.clone();
        let req = req.clone();
        glib::spawn_future_local(async move {
            let library = engine.ready.library.clone();
            let path_for_fs = path.clone();
            let local = gio::spawn_blocking(move || load_static_asset(&library, &path_for_fs)).await.unwrap_or(StaticAsset::ForwardToEngine);
            match local {
                StaticAsset::Served { bytes, mime } => {
                    let len = bytes.len() as i64;
                    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
                    req.finish(&stream, len, (!mime.is_empty()).then_some(mime.as_str()));
                    return;
                }
                StaticAsset::Refused(why) => {
                    let mut e = glib::Error::new(gio::IOErrorEnum::PermissionDenied, &format!("{path}: {why}"));
                    req.finish_error(&mut e);
                    return;
                }
                StaticAsset::NotFound => {
                    let mut e = glib::Error::new(gio::IOErrorEnum::NotFound, &format!("{path}: 404"));
                    req.finish_error(&mut e);
                    return;
                }
                StaticAsset::ForwardToEngine => {}
            }
            let (status, ctype, body) = engine.fetch(&path).await;
            if status == 200 || status == 206 {
                let len = body.len() as i64;
                let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(body));
                let ctype = ctype.split(';').next().unwrap_or("").trim().to_owned();
                req.finish(&stream, len, (!ctype.is_empty()).then_some(ctype.as_str()));
            } else {
                let mut e = glib::Error::new(gio::IOErrorEnum::NotFound, &format!("{path}: {status}"));
                req.finish_error(&mut e);
            }
        });
    });
    // lastbook: pages may load one another (an article's images, links between articles), and are no secure context.
    if let Some(sec) = ctx.security_manager() {
        sec.register_uri_scheme_as_local("lastbook");
        sec.register_uri_scheme_as_cors_enabled("lastbook");
    }
}

impl WebPage {
    pub fn build(app: &Weak<App>, engine: Arc<Engine>, theme: Rc<Theme>) -> Rc<Self> {
        register_scheme(engine);
        let session = webkit6::NetworkSession::new_ephemeral();
        let manager = webkit6::UserContentManager::new();
        let view = webkit6::WebView::builder().network_session(&session).user_content_manager(&manager).build();
        if let Some(s) = webkit6::prelude::WebViewExt::settings(&view) {
            s.set_enable_javascript(false);
            s.set_enable_javascript_markup(false);
            s.set_enable_developer_extras(false);
            s.set_enable_back_forward_navigation_gestures(false);
            s.set_default_font_family("sans-serif");
        }
        view.set_vexpand(true);
        view.set_hexpand(true);
        // JavaScript is disabled, so Ctrl+A / Ctrl+C never belong to page scripts. Dispatching WebKit's editing
        // commands directly avoids WebKit's async DidNotHandleKeyEvent round-trip, which drops Copy if focus leaves
        // the WebView (e.g. pressing Ctrl+C then Ctrl+F) before the web process replies.
        let web_keys = gtk::EventControllerKey::new();
        web_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let view_for_keys = view.clone();
        web_keys.connect_key_pressed(move |_, key, _, mods| {
            let masked = mods & gtk::accelerator_get_default_mod_mask();
            if masked == gdk::ModifierType::CONTROL_MASK {
                let cmd = match key {
                    gdk::Key::a | gdk::Key::A => Some("SelectAll"),
                    gdk::Key::c | gdk::Key::C => Some("Copy"),
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    view_for_keys.execute_editing_command(cmd);
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        view.add_controller(web_keys);
        let store_dir = glib::user_cache_dir().join("Lastbook").join("content-filters");
        let store = webkit6::UserContentFilterStore::new(&store_dir.to_string_lossy());
        // No page loads before the filter that blocks the network is in place, and none at all if it cannot be.
        let (filtered, waiting) = (Rc::new(Cell::new(false)), Rc::new(RefCell::new(None::<String>)));
        let blocked = gtk::Label::new(None);
        omui::i18n::bind_label(&blocked, "Pages cannot be shown: Lastbook could not block them from reaching the internet.");
        blocked.add_css_class("error");
        blocked.set_wrap(true);
        blocked.set_visible(false);
        let apply_filter = {
            let (m, f2, w2, v2) = (manager.clone(), filtered.clone(), waiting.clone(), view.clone());
            move |filter: webkit6::UserContentFilter| {
                m.add_filter(&filter);
                f2.set(true);
                if let Some(uri) = w2.take() {
                    v2.load_uri(&uri);
                }
            }
        };
        let (b2, store2) = (blocked.clone(), store.clone());
        // Reuse the compiled filter already cached on disk; compile and save only on first start or cache miss.
        store.load("lastbook-no-network", gio::Cancellable::NONE, move |loaded| match loaded {
            Ok(filter) => apply_filter(filter),
            Err(_) => {
                store2.save("lastbook-no-network", &glib::Bytes::from_static(NO_NETWORK.as_bytes()), gio::Cancellable::NONE, move |f| match f {
                    Ok(filter) => apply_filter(filter),
                    Err(e) => {
                        eprintln!("content filter: {e}");
                        b2.set_visible(true);
                    }
                });
            }
        });

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("reader-bar");
        let meta = bar_meta();
        let related = Related::new(app);
        let find_button = omui::icon_button(omui::icons::name::SEARCH, "");
        omui::i18n::bind_tooltip(&find_button, "Find in this page (Ctrl+F)");
        bar.append(&meta);
        bar.append(&related.button);
        bar.append(&find_button);
        let find = FindBar::new(n_!("Find in this page"));
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let note = status_note();
        root.append(&bar);
        root.append(&find.bar);
        root.append(&blocked);
        root.append(&note);
        root.append(&view);
        let page = Rc::new(Self {
            root: root.upcast(),
            app: app.clone(),
            view,
            meta,
            note,
            manager,
            theme,
            themed: Cell::new(false),
            style_applied: Cell::new(false),
            catalog_index: RefCell::new(None),
            filtered,
            waiting,
            find,
            at: Cell::new(0),
            related,
        });
        on_click(&find_button, &page, |p| {
            p.find();
        });
        let look = weak(&page, |p| p.look());
        page.find.entry.connect_search_changed(move |_| look());
        let p = Rc::downgrade(&page);
        page.find.on_step(move |way| {
            if let Some(p) = p.upgrade()
                && let Some(fc) = p.view.find_controller()
                && fc.search_text().is_some()
            {
                p.at.set(p.at.get() + i64::from(way));
                if way < 0 { fc.search_previous() } else { fc.search_next() }
            }
        });
        if let Some(fc) = page.view.find_controller() {
            let p = Rc::downgrade(&page);
            fc.connect_found_text(move |_, count| {
                if let Some(p) = p.upgrade() {
                    let n = count.min(MAX_MATCHES) as usize;
                    p.find.say(p.at.get().rem_euclid(n.max(1) as i64) as usize, n);
                }
            });
            let p = Rc::downgrade(&page);
            fc.connect_failed_to_find_text(move |_| {
                if let Some(p) = p.upgrade() {
                    p.find.say(0, 0);
                }
            });
        }
        // Closed (Escape, its button): WebKit's marks go, and the keyboard is the page's again.
        let p = Rc::downgrade(&page);
        page.find.bar.connect_search_mode_enabled_notify(move |bar| {
            if let Some(p) = p.upgrade()
                && !bar.is_search_mode()
            {
                if let Some(fc) = p.view.find_controller() {
                    fc.search_finish();
                }
                p.view.grab_focus();
            }
        });
        // The page on screen follows a theme switch.
        let p = Rc::downgrade(&page);
        page.theme.on_change(&page.view, move |_| {
            if let Some(p) = p.upgrade() {
                p.apply_style(p.themed.get());
            }
        });
        // Navigation stays on lastbook:; a link to the web goes nowhere (this is an offline library). A link to another
        // page of the library is a step in the window's own history, so the title, the star and Back know of it.
        let p = Rc::downgrade(&page);
        page.view.connect_decide_policy(move |v, decision, kind| {
            if kind != webkit6::PolicyDecisionType::NavigationAction {
                return false;
            }
            let Some(action) = decision.downcast_ref::<webkit6::NavigationPolicyDecision>().and_then(|n| n.navigation_action()) else { return false };
            let Some(uri) = action.request().and_then(|r| r.uri()) else { return false };
            let Some(path) = uri.strip_prefix(ORIGIN) else {
                decision.ignore();
                return true;
            };
            let page_of = |u: &str| u.split('#').next().unwrap_or(u).to_owned();
            if action.navigation_type() == webkit6::NavigationType::LinkClicked
                && v.uri().is_some_and(|now| page_of(&now) != page_of(&uri))   // not a jump within the page
                && let Some(p) = p.upgrade()
                && let Some(app) = p.app.upgrade()
            {
                decision.ignore();
                let library = app.engine.ready.library.clone();
                match linked_by(path, |file| p.lookup_catalog(&library, file)) {
                    Linked::Open(route) => {
                        glib::idle_add_local_once(move || app.navigate(route));
                    }
                    Linked::Not(why) => {
                        p.note.set_text(&omui::i18n::translate(why));
                        p.note.set_visible(true);
                    }
                }
                return true;
            }
            false
        });
        let p = Rc::downgrade(&page);
        page.view.connect_title_notify(move |v| {
            if let Some(p) = p.upgrade()
                && let Some(t) = v.title().filter(|t| !t.is_empty())
                && let Some(app) = p.app.upgrade()
            {
                app.report_title("web", &t);
            }
        });
        // If Find in this page was opened before the page finished loading (e.g. while the network-blocking content
        // filter was still compiling on first load), re-run the search once the document is ready.
        let p = Rc::downgrade(&page);
        page.view.connect_load_changed(move |_, event| {
            if event == webkit6::LoadEvent::Finished
                && let Some(p) = p.upgrade()
                && p.find.bar.is_search_mode()
                && !p.find.entry.text().trim().is_empty()
            {
                p.look();
            }
        });
        page
    }

    /// Opens the find bar, with the keyboard in it (ui.rs: Ctrl+F on this screen).
    pub fn find(&self) -> bool {
        self.find.open();
        self.look();
        true
    }

    /// Finds what the field holds in the page, from its top; an empty field takes WebKit's marks away.
    fn look(&self) {
        let Some(fc) = self.view.find_controller() else { return };
        let q = self.find.entry.text();
        self.at.set(0);
        if q.trim().is_empty() {
            fc.search_finish();
            self.find.say(0, 0);
        } else {
            let how = webkit6::FindOptions::CASE_INSENSITIVE | webkit6::FindOptions::WRAP_AROUND;
            // WebKit looks from what is selected, which is the match it showed last: with nothing selected, from the top.
            self.view.execute_editing_command("Unselect");
            fc.search(q.trim(), how.bits(), MAX_MATCHES);
        }
    }

    fn lookup_catalog(&self, library: &std::path::Path, file: &str) -> Option<(String, String)> {
        let cat_path = library.join("catalog.json");
        let stamp = std::fs::metadata(&cat_path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut cache = self.catalog_index.borrow_mut();
        let fresh = cache.as_ref().is_some_and(|(s, _)| *s == stamp);
        if !fresh {
            let mut map = HashMap::new();
            if let Ok(bytes) = std::fs::read(&cat_path)
                && let Ok(Value::Array(recs)) = serde_json::from_slice::<Value>(&bytes)
            {
                for r in recs {
                    if let (Some(p), Some(id), Some(kind)) = (r["path"].as_str(), r["id"].as_str(), r["kind"].as_str()) {
                        map.entry(p.to_owned()).or_insert_with(|| (id.to_owned(), kind.to_owned()));
                    }
                }
            }
            *cache = Some((stamp, map));
        }
        cache.as_ref()?.1.get(file).cloned()
    }

    fn apply_style(&self, themed: bool) {
        self.manager.remove_all_style_sheets();
        if let Some(css) = page_css(themed, &self.theme.tokens()) {
            let sheet = webkit6::UserStyleSheet::new(&css, webkit6::UserContentInjectedFrames::AllFrames, webkit6::UserStyleLevel::User, &[], &[]);
            self.manager.add_style_sheet(&sheet);
        }
        self.style_applied.set(true);
    }

    /// Loads `path` (served by the engine, e.g. /zim/<file>/<article> or /pages/...). `themed`: recolour it to the theme
    /// (encyclopedia articles); a saved web page keeps its own look, on a browser's white page.
    pub fn open(&self, path: &str, meta: &str, themed: bool) {
        if !self.style_applied.get() || self.themed.get() != themed {
            self.themed.set(themed);
            self.apply_style(themed);
        }
        self.meta.set_text(meta);
        self.note.set_visible(false);
        self.find.bar.set_search_mode(false);
        self.related.show_for("path", path);
        let uri = format!("{ORIGIN}{}", if path.starts_with('/') { path.to_owned() } else { format!("/{path}") });
        if !self.filtered.get() {
            self.waiting.replace(Some(uri));   // loaded once the filter is in place
        } else if self.view.uri().as_deref() != Some(uri.as_str()) {
            self.view.load_uri(&uri);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn pages_are_given_library_files() {
        for ok in [
            "/zim/mdwiki.zim/Water_purification",
            "/pages/rope.html",
            "/pages/rope.html?pdf-page=2#top",
            "/documents/safe%20water.pdf",
            "/reader.css",
            "/assets/a.png",
            "/metadata/videos/x.jpg",
        ] {
            assert!(for_pages(ok), "{ok}");
        }
    }

    #[test]
    fn pages_never_reach_the_engines_routes() {
        for no in [
            "/api/setup/state",
            "/api/",
            "/%61pi/setup/state",
            "/%61pi/setup/state?%ff",   // an escape that is not UTF-8 no longer hides the path
            "/%61pi/setup/state?x=%E9",
            "/%61%70%69/find?q=a",
            "/api%2Fsetup/state",
            "/%2Fapi/setup/state",
            "/%ffapi/setup/state",
            "/API/setup/state",
            "/",
            "",
            "/reader.css/../api/setup/state",
            "/search.sqlite",
            "/catalog.json",
            "//api/setup/state",
            "api/setup/state",
            "/%2561pi/setup/state",   // escaped twice: the engine decodes once, and serves no such folder
        ] {
            assert!(!for_pages(no), "{no}");
        }
    }

    fn catalog() -> Option<Value> {
        Some(json!([
            {"id": "nwss", "kind": "pdf", "path": "documents/field survival/nwss.pdf"},
            {"id": "video-1", "kind": "video", "path": "videos/water/boil [abc].mp4"},
            {"id": "rope", "kind": "html", "path": "pages/rope.html"},
        ]))
    }

    #[test]
    fn a_link_to_a_pdf_opens_the_reader() {
        assert_eq!(linked("/documents/field%20survival/nwss.pdf", catalog), Linked::Open(Route::Read { doc: "nwss".into(), page: 1 }));
        assert_eq!(linked("/documents/field%20survival/nwss.pdf#page=12", catalog), Linked::Open(Route::Read { doc: "nwss".into(), page: 12 }));
        assert_eq!(linked("/videos/water/boil%20%5Babc%5D.mp4", catalog), Linked::Open(Route::Watch { video: "video-1".into(), t: -1.0 }));
        assert!(matches!(linked("/documents/unlisted.PDF", catalog), Linked::Not(_)));
        assert!(matches!(linked("/documents/unlisted.pdf", || None), Linked::Not(_)));
    }

    #[test]
    fn other_links_open_as_pages_without_reading_the_catalog() {
        let unread = || -> Option<Value> { panic!("the catalog is read for a PDF or a video alone") };
        assert_eq!(linked("/pages/rope.html#knots", unread), Linked::Open(Route::Web { path: "/pages/rope.html#knots".into(), meta: String::new() }));
        assert_eq!(linked("/zim/mdwiki.zim/Rope", unread), Linked::Open(Route::Wiki { path: "mdwiki.zim/Rope".into() }));
    }

    fn tokens(background: &str, text: &str, light: bool) -> Tokens {
        Tokens {
            name: "test".into(),
            background: background.into(),
            surface: "#222222".into(),
            text: text.into(),
            accent: "#7aa2f7".into(),
            danger: "#f7768e".into(),
            success: "#9ece6a".into(),
            warning: "#e0af68".into(),
            muted: "#414868".into(),
            highlight: "#292e42".into(),
            border: "#414868".into(),
            dim_text: "#888888".into(),
            light,
        }
    }

    #[test]
    fn a_saved_page_is_never_put_on_the_theme_background() {
        // Dark or light, a saved page gets no rule of the window's: its dark text stays on a browser's white page.
        assert_eq!(page_css(false, &tokens("#1a1b26", "#a9b1d6", false)), None);
        assert_eq!(page_css(false, &tokens("#eff1f5", "#4c4f69", true)), None);
    }

    #[test]
    fn an_article_takes_background_and_text_together() {
        let css = page_css(true, &tokens("#1a1b26", "#a9b1d6", false)).unwrap();
        assert!(css.contains("background: #1a1b26 !important; color: #a9b1d6 !important;"));
    }

    #[test]
    fn static_assets_serve_directly_with_strict_confinement() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("lastbook-static-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let lib = root.join("library-data");
        let outside = root.join("outside");
        let ext_vids = root.join("external-videos");
        std::fs::create_dir_all(lib.join("assets")).unwrap();
        std::fs::create_dir_all(lib.join("pages/sub")).unwrap();
        std::fs::create_dir_all(lib.join("documents")).unwrap();
        std::fs::create_dir_all(lib.join("courses/c1/tools")).unwrap();
        std::fs::create_dir_all(lib.join("tools")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&ext_vids).unwrap();

        std::fs::write(lib.join("reader.css"), b"body{color:#111}").unwrap();
        std::fs::write(lib.join("catalog.json"), b"[]").unwrap();
        std::fs::write(lib.join("assets/logo.png"), b"\x89PNG\r\n\x1a\nDATA").unwrap();
        std::fs::write(lib.join("pages/sub/style.css"), b"p{}").unwrap();
        std::fs::write(lib.join("pages/sub/page.html"), b"<html></html>").unwrap();
        std::fs::write(lib.join("documents/manual.pdf"), b"%PDF-1.4\n...").unwrap();
        std::fs::write(lib.join("documents/disguised.bin"), b"%PDF-1.7\n...").unwrap();
        std::fs::write(lib.join("documents/plain.txt"), b"hello").unwrap();
        std::fs::write(lib.join("documents/x.info.json"), b"{}").unwrap();
        std::fs::write(lib.join("documents/video-auth-copy.json"), b"{}").unwrap();
        std::fs::write(lib.join("documents/.hidden"), b"secret").unwrap();
        std::fs::write(lib.join("documents/my_cookie.txt"), b"secret").unwrap();
        std::fs::write(lib.join("courses/c1/tools/app.js"), b"/* ok inside served folder */").unwrap();
        std::fs::write(lib.join("tools/secret.txt"), b"CANARY").unwrap();
        std::fs::write(outside.join("escape.txt"), b"CANARY").unwrap();
        std::fs::write(ext_vids.join("clip.mp4"), vec![0xAB; (VIDEO_PIECE as usize) + 1024]).unwrap();

        // Symlink out of library, symlink from served folder to library/tools, hard link, and allowed videos-external link.
        symlink(outside.join("escape.txt"), lib.join("documents/out.txt")).unwrap();
        symlink(lib.join("tools"), lib.join("courses/c1/tools-link")).unwrap();
        std::fs::hard_link(outside.join("escape.txt"), lib.join("documents/hl.txt")).unwrap();
        symlink(&ext_vids, lib.join("videos-external")).unwrap();

        // Served directly from disk.
        assert_eq!(load_static_asset(&lib, "/reader.css"), StaticAsset::Served { bytes: b"body{color:#111}".to_vec(), mime: "text/css".into() });
        assert_eq!(load_static_asset(&lib, "/assets/logo.png"), StaticAsset::Served { bytes: b"\x89PNG\r\n\x1a\nDATA".to_vec(), mime: "image/png".into() });
        assert_eq!(load_static_asset(&lib, "/pages/sub/style.css"), StaticAsset::Served { bytes: b"p{}".to_vec(), mime: "text/css".into() });
        assert_eq!(
            load_static_asset(&lib, "/courses/c1/tools/app.js"),
            StaticAsset::Served { bytes: b"/* ok inside served folder */".to_vec(), mime: "text/javascript".into() }
        );
        // Video served directly and capped to VIDEO_PIECE.
        match load_static_asset(&lib, "/videos-external/clip.mp4") {
            StaticAsset::Served { bytes, mime } => {
                assert_eq!(bytes.len() as u64, VIDEO_PIECE);
                assert_eq!(mime, "video/mp4");
            }
            other => panic!("expected served video piece, got {other:?}"),
        }

        // Forwarded to Python (HTML rewrite, ZIM, PDFs including magic-byte PDFs, directories).
        for fwd in ["/pages/sub/page.html", "/pages/sub/", "/pages/sub", "/zim/mdwiki.zim/Water", "/documents/manual.pdf", "/documents/manual.pdf?pdf-page=1", "/documents/disguised.bin"] {
            assert_eq!(load_static_asset(&lib, fwd), StaticAsset::ForwardToEngine, "{fwd}");
        }

        // Refused (traversal, symlinks outside, symlinks to tools/, hard links, hidden/cookie/video-auth/.info.json, root files).
        for bad in [
            "/catalog.json",
            "/documents/../catalog.json",
            "/documents/%2e%2e/catalog.json",
            "/documents/out.txt",
            "/documents/hl.txt",
            "/courses/c1/tools-link/secret.txt",
            "/tools/secret.txt",
            "/documents/x.info.json",
            "/documents/video-auth-copy.json",
            "/documents/.hidden",
            "/documents/my_cookie.txt",
            "/api/topics",
            "/%61pi/topics",
            "/documents/plain.txt%00.png",
        ] {
            assert!(matches!(load_static_asset(&lib, bad), StaticAsset::Refused(_)), "{bad}");
        }
        assert_eq!(load_static_asset(&lib, "/documents/missing.png"), StaticAsset::NotFound);

        let _ = std::fs::remove_dir_all(&root);
    }
}
