// SPDX-License-Identifier: MIT
//! Search: the library's most relevant passages (keyword and meaning search fused, encyclopedias included: /api/retrieve)
//! above the matching documents (/api/find). PDF pages show as thumbnails drawn with PDFium.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use gtk::{gdk, glib, prelude::*};
use omui::{clear, tr};
use serde_json::Value;

use crate::{
    cards::{self, activate, card, mark_markup, plain_markup, route_of, section, some_then_all, source_meta},
    engine::query,
    pdf,
    ui::{App, Route},
};

/// The kinds a search can be narrowed to: (kind, label), the label in English and translated where it is shown.
const KINDS: &[(&str, &str)] = &[("any", n_!("Everything")), ("manual", n_!("Manuals and pages")), ("video", n_!("Videos")), ("encyclopedia", n_!("Encyclopedias"))];
const THUMB_W: i32 = 64;
const THUMB_H: i32 = 84;   // the box a page is fitted into: 64 wide for a letter or A4 page
/// How long the line on how search finds things is kept before the engine is asked again: asking costs Recall a
/// small embedding, which waits behind the indexer's.
const ASK_AGAIN: Duration = Duration::from_secs(30);
/// Where Recall for Omarchy says how to install it: that project's own page, since its installer's version and SHA-256
/// are its to keep current (tests/install_test.sh holds this, README.md and install.sh to the one address). The window
/// shows the address and runs nothing.
const RECALL_INSTALL: &str = "https://github.com/ferdousbhai/recall-for-omarchy#install";

/// The line that says how search finds things (the engine's /api/search-status, what `lastbook status` reports as
/// meaning_search), and whether to say what Recall is and how to add it.
fn meaning_line(m: &Value) -> (String, bool) {
    let percent = omui::i18n::format_int((m["coverage"].as_f64().unwrap_or(0.0) * 100.0).floor() as i64);
    if m["ready"].as_bool() == Some(true) {
        return (if m["complete"].as_bool() == Some(true) { tr("Searching by words and by meaning.") } else { tr!("Searching by words, and by meaning in {}% of the library so far.", percent) }, false);
    }
    if m["recall"]["installed"].as_bool() == Some(false) {
        return (tr("Searching by words only: Recall for Omarchy is not installed."), true);
    }
    if m["recall"]["running"].as_bool() == Some(false) {
        return (tr("Searching by words only: Recall for Omarchy is not running."), false);
    }
    (tr!("Searching by words only: meaning search is still being prepared ({}%).", percent), false)
}

pub struct SearchPage {
    pub root: gtk::Widget,
    app: Weak<App>,
    entry: gtk::SearchEntry,
    chips: Vec<(String, gtk::ToggleButton)>,
    status: gtk::Label,
    /// How search finds things now (`meaning_line`), and what Recall is when it is not installed.
    meaning: gtk::Label,
    recall: gtk::Label,
    asked: Cell<Option<Instant>>,
    results: gtk::Box,
    shown: RefCell<(String, String)>,
    generation: Cell<u64>,
    docs: RefCell<HashMap<String, Value>>,
    thumbs: RefCell<VecDeque<(String, i32, gtk::Image)>>,
    thumb_cache: RefCell<HashMap<(String, i32, i32), gdk::MemoryTexture>>,
    thumb_order: RefCell<VecDeque<(String, i32, i32)>>,
    thumbing: Cell<bool>,
}

const THUMB_CACHE_MAX: usize = 128;

impl SearchPage {
    pub fn build(app: &Weak<App>) -> Rc<Self> {
        let (scroll, column) = cards::column(14);
        let title = gtk::Label::new(None);
        omui::i18n::bind_label(&title, "Search the library");
        title.add_css_class("page-title");
        title.set_xalign(0.0);
        let entry = gtk::SearchEntry::new();
        entry.add_css_class("search-large");
        omui::i18n::bind(&entry, |e| e.set_placeholder_text(Some(&tr("What do you need? A word, a question, a model number…"))));
        entry.set_hexpand(true);
        let chips_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let mut chips = Vec::new();
        for (kind, label) in KINDS {
            let b = gtk::ToggleButton::new();
            omui::i18n::bind(&b, |b| b.set_label(&omui::i18n::translate(label)));
            b.add_css_class("chip");
            chips_box.append(&b);
            chips.push((kind.to_string(), b));
        }
        let status = gtk::Label::new(None);
        status.add_css_class("meta");
        status.set_xalign(0.0);
        let meaning = omui::label("", "meta");
        let recall = omui::label("", "meta");
        recall.set_selectable(true);   // the command, to copy into a terminal
        recall.set_visible(false);
        let results = gtk::Box::new(gtk::Orientation::Vertical, 8);
        column.append(&title);
        column.append(&entry);
        column.append(&chips_box);
        column.append(&meaning);
        column.append(&recall);
        column.append(&status);
        column.append(&results);

        let page = Rc::new(Self {
            root: scroll.upcast(),
            app: app.clone(),
            entry,
            chips,
            status,
            meaning,
            recall,
            asked: Cell::new(None),
            results,
            shown: RefCell::new((String::from("\u{0}"), String::new())),
            generation: Cell::new(0),
            docs: RefCell::new(HashMap::new()),
            thumbs: RefCell::new(VecDeque::new()),
            thumb_cache: RefCell::new(HashMap::new()),
            thumb_order: RefCell::new(VecDeque::new()),
            thumbing: Cell::new(false),
        });
        let p = Rc::downgrade(&page);
        page.entry.connect_activate(move |e| {
            if let Some(p) = p.upgrade() {
                p.go(e.text().as_str(), &p.current().1);
            }
        });
        for (kind, chip) in &page.chips {
            let p = Rc::downgrade(&page);
            let kind = kind.clone();
            chip.connect_clicked(move |b| {
                if let Some(p) = p.upgrade() {
                    if !b.is_active() && p.current().1 == kind {
                        b.set_active(true);   // a chosen chip stays chosen; another replaces it
                        return;
                    }
                    p.go(p.entry.text().as_str(), &kind);
                }
            });
        }
        page
    }

    /// After a language switch: the results on show are drawn again, in the new language, when ui.rs shows the
    /// search again.
    pub fn retranslate(&self) {
        self.shown.replace((String::from("\u{0}"), String::new()));
    }

    pub fn current(&self) -> (String, String) {
        let kind = self.chips.iter().find(|(_, b)| b.is_active()).map(|(k, _)| k.clone()).unwrap_or_else(|| "any".into());
        (self.entry.text().to_string(), kind)
    }

    pub fn focus(&self) {
        self.entry.grab_focus();
    }

    fn go(&self, q: &str, kind: &str) {
        if let Some(app) = self.app.upgrade() {
            app.navigate(Route::Search { q: q.trim().to_owned(), kind: kind.to_owned() });
        }
    }

    /// Shows the results for (q, kind), unless they are already on screen.
    pub fn run(self: &Rc<Self>, q: &str, kind: &str) {
        self.ask_meaning();
        for (k, chip) in &self.chips {
            chip.set_active(k == kind);
        }
        if self.entry.text() != q {
            self.entry.set_text(q);
        }
        // An empty search takes the keyboard (unless the person is arrowing through the sidebar). Later, from idle: a click
        // on the sidebar row moves the focus back to that row after this runs.
        if q.is_empty() {
            let (entry, app) = (self.entry.clone(), self.app.clone());
            glib::idle_add_local_once(move || {
                if entry.text().is_empty() && app.upgrade().is_some_and(|a| a.showing("search") && !a.sidebar_has_focus()) {
                    entry.grab_focus();
                }
            });
        }
        if *self.shown.borrow() == (q.to_owned(), kind.to_owned()) {
            return;
        }
        self.shown.replace((q.to_owned(), kind.to_owned()));
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        clear(&self.results);
        self.thumbs.borrow_mut().clear();
        if q.is_empty() {
            self.status.set_text("");
            return;
        }
        self.status.set_text(&tr("Searching…"));
        let Some(app) = self.app.upgrade() else { return };
        let engine = app.engine.clone();
        let (q, kind) = (q.to_owned(), kind.to_owned());
        let page = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let find_kind = match kind.as_str() {
                "manual" => "read",
                "video" => "video",
                _ => "all",
            };
            // "Everything" asks for the library and the encyclopedias separately: the library answers at once, and the
            // articles (ranked by reading them, about a second for a new topic) are added under it when they arrive.
            let split = kind == "any";
            let articles = split.then(|| {
                let (e, p, page) = (engine.clone(), query("/api/retrieve", &[("q", &q), ("k", "3"), ("kind", "encyclopedia")]), page.clone());
                glib::spawn_future_local(async move {
                    let found = e.get(&p).await.ok();
                    (found, page)
                })
            });
            let (e1, e2) = (engine.clone(), engine.clone());
            let (p1, p2) = (
                query("/api/retrieve", &[("q", &q), ("k", "8"), ("kind", if split { "library" } else { &kind })]),
                query("/api/find", &[("q", &q), ("kind", find_kind)]),
            );
            let by_title = kind != "encyclopedia";   // articles have no place in the catalog's titles
            // Both at once, on the main loop.
            let relevant = glib::spawn_future_local(async move { e1.get(&p1).await });
            let docs = glib::spawn_future_local(async move { if by_title { e2.get(&p2).await.ok() } else { None } });
            let (relevant, docs) = (relevant.await.expect("task"), docs.await.expect("task"));
            let Some(page) = page.upgrade() else { return };
            if page.generation.get() != generation {
                return;   // a newer search replaced this one
            }
            if relevant.is_err() {
                // The engine did not answer: say so, and let the same words be searched again.
                page.shown.replace(Default::default());
                page.status.set_text(&tr("The library did not answer. Try again."));
                return;
            }
            let slot = page.show_results(relevant.ok(), docs);
            drop(page);
            if let Some(articles) = articles
                && let Ok((found, page)) = articles.await
                && let Some(page) = page.upgrade()
                && page.generation.get() == generation
            {
                page.show_articles(&slot, found);
            }
        });
    }

    /// Asks the engine how search finds things as the screen is shown or searched from, at most every ASK_AGAIN:
    /// Recall may have started, or the meaning index grown, since. Until the first answer the line is empty.
    fn ask_meaning(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        if self.asked.get().is_some_and(|at| at.elapsed() < ASK_AGAIN) {
            return;
        }
        self.asked.set(Some(Instant::now()));
        let (engine, page) = (app.engine.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let m = engine.get("/api/search-status").await;
            let Some(page) = page.upgrade() else { return };
            let Ok(m) = m else { return };
            let (line, offer) = meaning_line(&m);
            page.meaning.set_text(&line);
            if offer {
                page.recall.set_text(&tr!("Recall for Omarchy is optional: with it, search also finds pages by what they mean, not only by the words in them. How to install it: {}", RECALL_INSTALL));
            }
            page.recall.set_visible(offer);
        });
    }

    /// Encyclopedia articles for an "Everything" search, put in the place kept for them under the library's passages.
    fn show_articles(self: &Rc<Self>, slot: &gtk::Box, found: Option<Value>) {
        let rel: Vec<Value> = found.as_ref().and_then(|v| v["results"].as_array().cloned()).unwrap_or_default();
        if rel.is_empty() {
            if self.results.first_child().is_some_and(|c| c == *slot) && slot.next_sibling().is_none() {
                self.status.set_text(&tr("Nothing in the library matched. Try other words for the same thing."));
            }
            return;
        }
        self.status.set_text("");
        slot.append(&section(&tr("From the encyclopedias")));
        for r in &rel {
            slot.append(&self.passage_card(r));
        }
    }

    /// Draws the results and returns the (empty) place kept for encyclopedia articles.
    fn show_results(self: &Rc<Self>, relevant: Option<Value>, docs: Option<Value>) -> gtk::Box {
        let rel: Vec<Value> = relevant.as_ref().and_then(|v| v["results"].as_array().cloned()).unwrap_or_default();
        let found: Vec<Value> = docs.as_ref().and_then(|v| v["results"].as_array().cloned()).unwrap_or_default();
        let waiting_for_articles = self.shown.borrow().1 == "any";
        self.status.set_text(&if rel.is_empty() && found.is_empty() && !waiting_for_articles {
            tr("Nothing in the library matched. Try other words for the same thing.")
        } else if rel.is_empty() && found.is_empty() {
            tr("Searching…")
        } else {
            String::new()
        });
        // Record document metadata from /api/find first so PDF passage cards reuse known paths without extra /api/doc calls.
        {
            let mut docs_map = self.docs.borrow_mut();
            for d in &found {
                if let Some(id) = d["id"].as_str() {
                    docs_map.insert(id.to_owned(), d.clone());
                }
            }
        }
        if !rel.is_empty() {
            self.results.append(&section(&tr("Most relevant pages")));
            for r in &rel {
                self.results.append(&self.passage_card(r));
            }
        }
        let slot = gtk::Box::new(gtk::Orientation::Vertical, 8);
        self.results.append(&slot);
        if !found.is_empty() {
            self.results.append(&section(&omui::trn!("Documents ({n})", found.len())));
            let me = Rc::downgrade(self);
            some_then_all(&self.results, &found, 30, move |docs| {
                if let Some(me) = me.upgrade() {
                    for d in docs {
                        me.results.append(&me.document_card(d));
                    }
                    me.pump_thumbs();
                }
            });
        }
        self.pump_thumbs();
        slot
    }

    fn passage_card(self: &Rc<Self>, r: &Value) -> gtk::Widget {
        let doc = r["doc_id"].as_str().unwrap_or_default().to_owned();
        let kind = r["kind"].as_str().unwrap_or_default();
        let page = r["page"].as_i64().map(|p| p as i32);
        let title = r["title"].as_str().unwrap_or_default();
        let card = card(title, &plain_markup(r["excerpt"].as_str().unwrap_or_default(), 320), &source_meta(r), r["trust"].as_str());
        self.thumb_slot(&card, kind, &doc, page.unwrap_or(1));
        activate(&card, self.app.clone(), route_of(r));
        card.upcast()
    }

    fn document_card(self: &Rc<Self>, d: &Value) -> gtk::Widget {
        let id = d["id"].as_str().unwrap_or_default().to_owned();
        let kind = d["kind"].as_str().unwrap_or_default();
        let hits = d["hits"].as_array().cloned().unwrap_or_default();
        let first_page = hits.iter().find_map(|h| h["page"].as_i64()).unwrap_or(1) as i32;
        let snippet = hits.first().and_then(|h| h["snippet"].as_str()).map(mark_markup).unwrap_or_default();
        let mut meta = vec![cards::kind_label(kind), d["publisher"].as_str().unwrap_or_default().to_owned()];
        if let Some(y) = d["year"].as_str() {
            meta.push(y.to_owned());
        }
        let pages: Vec<String> = hits.iter().filter_map(|h| h["page"].as_i64()).map(omui::i18n::format_int).collect();
        if !pages.is_empty() {
            meta.push(omui::trnf("pages {}", pages.len() as i64, &[&pages.join(", ")]));
        }
        let card = card(d["title"].as_str().unwrap_or_default(), &snippet, &meta.join(" · "), d["trust"].as_str());
        if kind == "pdf" {
            self.queue_thumb(&card, d["path"].as_str().unwrap_or_default(), first_page);
        }
        let target = if kind == "pdf" { Some(Route::Read { doc: id, page: first_page }) } else { route_of(d) };
        activate(&card, self.app.clone(), target);
        card.upcast()
    }

    /// A passage only names its document: its file comes from /api/doc (once per document).
    fn thumb_slot(self: &Rc<Self>, card: &gtk::Box, kind: &str, doc: &str, page: i32) {
        if kind != "pdf" {
            return;
        }
        if let Some(path) = self.docs.borrow().get(doc).and_then(|d| d["path"].as_str().map(str::to_owned)) {
            self.queue_thumb(card, &path, page);
            return;
        }
        let Some(app) = self.app.upgrade() else { return };
        let engine = app.engine.clone();
        let generation = self.generation.get();
        let (card, doc, page_ref) = (card.clone(), doc.to_owned(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            if let Ok(d) = engine.get(&format!("/api/doc/{}", crate::engine::percent_encode(&doc))).await
                && let Some(p) = page_ref.upgrade()
            {
                let path = d["path"].as_str().unwrap_or_default().to_owned();
                p.docs.borrow_mut().insert(doc, d);
                if p.generation.get() == generation {
                    p.queue_thumb(&card, &path, page);
                    p.pump_thumbs();
                }
            }
        });
    }

    fn queue_thumb(&self, card: &gtk::Box, path: &str, page: i32) {
        // An image of fixed size: a picture would grow to the card's height and come out a different width each time.
        let pic = gtk::Image::new();
        pic.add_css_class("thumb");
        pic.set_pixel_size(THUMB_H);
        pic.set_valign(gtk::Align::Start);
        card.prepend(&pic);
        let key = (path.to_owned(), page, THUMB_W * pic.scale_factor());
        if let Some(tex) = self.thumb_cache.borrow().get(&key).cloned() {
            pic.set_paintable(Some(&tex));
            return;
        }
        self.thumbs.borrow_mut().push_back((path.to_owned(), page, pic));
    }

    /// Has the queued thumbnails drawn off the main thread, one after another, so a long result list never holds up
    /// typing or scrolling. A new search empties the queue: only the thumbnail being drawn then is drawn for nothing.
    fn pump_thumbs(self: &Rc<Self>) {
        if self.thumbing.replace(true) {
            return;
        }
        let page = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let Some(p) = page.upgrade() else { return };
                let Some((path, n, pic)) = p.thumbs.borrow_mut().pop_front() else {
                    p.thumbing.set(false);
                    return;
                };
                let width = THUMB_W * pic.scale_factor();
                let key = (path.clone(), n, width);
                if let Some(tex) = p.thumb_cache.borrow().get(&key).cloned() {
                    pic.set_paintable(Some(&tex));
                    continue;
                }
                let Some(file) = p.app.upgrade().and_then(|app| crate::reader::library_file(&app.engine.ready.library, &path)) else { continue };
                drop(p);   // not kept alive by a thumbnail on its way
                if let Ok(Some(drawn)) = pdf::thumb_later(&file, n - 1, width).recv().await {
                    let tex = drawn.texture();
                    pic.set_paintable(Some(&tex));
                    if let Some(p) = page.upgrade() {
                        let mut cache = p.thumb_cache.borrow_mut();
                        if !cache.contains_key(&key) {
                            cache.insert(key.clone(), tex);
                            let mut order = p.thumb_order.borrow_mut();
                            order.push_back(key);
                            while order.len() > THUMB_CACHE_MAX {
                                if let Some(old) = order.pop_front() {
                                    cache.remove(&old);
                                }
                            }
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_line_says_how_search_finds_things() {
        let line = |m: Value| meaning_line(&m);
        assert_eq!(line(json!({"ready": true, "complete": true, "coverage": 1.0})), ("Searching by words and by meaning.".into(), false));
        assert_eq!(line(json!({"ready": true, "complete": false, "coverage": 0.625})).0, "Searching by words, and by meaning in 62% of the library so far.");
        let no_recall = json!({"ready": false, "complete": false, "coverage": 0.0, "recall": {"installed": false, "running": false}});
        assert_eq!(line(no_recall), ("Searching by words only: Recall for Omarchy is not installed.".into(), true));
        let stopped = json!({"ready": false, "complete": true, "coverage": 1.0, "recall": {"installed": true, "running": false}});
        assert_eq!(line(stopped).0, "Searching by words only: Recall for Omarchy is not running.");
        let indexing = json!({"ready": false, "complete": false, "coverage": 0.623, "recall": {"installed": true, "running": true}});
        assert_eq!(line(indexing), ("Searching by words only: meaning search is still being prepared (62%).".into(), false));
    }
}
