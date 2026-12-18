// SPDX-License-Identifier: MIT
//! Ask / Chat: questions answered offline by a local OpenAI-compatible model server over the library, streamed
//! live with clickable [S#] / [M#] citations opening the exact document page, article, video moment, guide, or map point.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
    time::Duration,
};

use gtk::{gdk, glib, prelude::*};
use omui::{clear, icon_button, icons::name, tr};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    cards::{activate, card, plain_markup, route_of, section, source_meta, wrap_button},
    engine::{Piece, percent_encode, query},
    md,
    ui::{App, Route},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Backend {
    #[default]
    Auto,
    Local,
    Cloud,
}

impl Backend {
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Local => "local",
            Self::Cloud => "cloud",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct AssistantPrefs {
    #[serde(default)]
    backend: Backend,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Msg {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub sources: Vec<Value>,
    #[serde(default)]
    pub cited: Vec<String>,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub quiet: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub updated: i64,
    #[serde(default)]
    pub about: Option<String>,
    pub messages: Vec<Msg>,
}

/// One answer on screen: the steps taken, the answer's body, a quiet status/note line, and its source cards.
struct Answer {
    frame: gtk::Box,
    steps: gtk::Box,
    body: gtk::Box,
    note: gtk::Label,
    sources: gtk::Box,
}

struct Live {
    request: u64,
    chat: String,
    shown: Answer,
    text: String,
    dirty: bool,
}

pub struct ChatPage {
    pub root: gtk::Widget,
    app: Weak<App>,
    list_pane: gtk::Box,
    list: gtk::ListBox,
    new_btn: gtk::Button,
    convo: gtk::Box,
    scroll: gtk::ScrolledWindow,
    input: gtk::TextView,
    send: gtk::Button,
    status: gtk::Label,
    backend_btns: [gtk::Button; 3],
    about_bar: gtk::Box,
    about_label: gtk::Label,
    chats: RefCell<Vec<Conversation>>,
    current: RefCell<Option<String>>,
    pending_about: RefCell<Option<String>>,
    backend: Cell<Backend>,
    /// Latest `/api/assistant/status` response, used for quiet empty-state guidance.
    server_status: RefCell<Option<Value>>,
    live: RefCell<Option<Live>>,
    redraw_timer: RefCell<Option<glib::SourceId>>,
}

fn store_path() -> PathBuf {
    glib::user_data_dir().join("Lastbook").join("chats.json")
}

fn prefs_path() -> PathBuf {
    glib::user_data_dir().join("Lastbook").join("assistant.json")
}

fn now() -> i64 {
    glib::real_time() / 1_000_000
}

impl ChatPage {
    pub fn build(app: &Weak<App>) -> Rc<Self> {
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        let new_btn = gtk::Button::new();
        omui::i18n::bind_label(&new_btn, "New chat");
        new_btn.add_css_class("suggested-action");
        new_btn.set_margin_start(3);
        new_btn.set_margin_end(3);
        new_btn.set_margin_top(3);
        new_btn.set_margin_bottom(6);

        let list_pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list_pane.add_css_class("chat-history");
        list_pane.set_size_request(180, -1);
        list_pane.append(&new_btn);
        list_pane.append(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build());

        let convo = gtk::Box::new(gtk::Orientation::Vertical, 18);
        convo.set_margin_top(24);
        convo.set_margin_bottom(24);
        convo.set_margin_start(24);
        convo.set_margin_end(24);
        let scroll = gtk::ScrolledWindow::builder().child(&convo).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();

        let about_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        about_bar.add_css_class("about-bar");
        let about_label = gtk::Label::new(None);
        about_label.set_xalign(0.0);
        about_label.set_hexpand(true);
        about_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let about_x = icon_button(name::CLOSE, "");
        omui::i18n::bind_tooltip(&about_x, "Don't use this page as context");
        about_bar.append(&omui::icon(name::DOCUMENT));
        about_bar.append(&about_label);
        about_bar.append(&about_x);
        about_bar.set_visible(false);

        let input = gtk::TextView::new();
        input.set_wrap_mode(gtk::WrapMode::WordChar);
        input.set_top_margin(8);
        input.set_bottom_margin(8);
        input.set_left_margin(10);
        input.set_right_margin(10);
        input.set_accepts_tab(false);
        omui::i18n::bind(&input, |v| v.update_property(&[gtk::accessible::Property::Label(&tr("Your question"))]));
        let input_scroll = gtk::ScrolledWindow::builder()
            .child(&input)
            .hexpand(true)
            .max_content_height(160)
            .propagate_natural_height(true)
            .build();
        input_scroll.add_css_class("composer-frame");
        let send = gtk::Button::with_label(&tr("Ask"));
        send.add_css_class("suggested-action");
        send.set_valign(gtk::Align::End);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&input_scroll);
        row.append(&send);
        let status = gtk::Label::new(None);
        status.add_css_class("meta");
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_wrap(true);

        let backend_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        backend_box.add_css_class("backend-tabs");
        backend_box.set_valign(gtk::Align::Center);
        let btn_auto = gtk::Button::new();
        btn_auto.add_css_class("flat");
        omui::i18n::bind_label(&btn_auto, "Auto");
        omui::i18n::bind_tooltip(&btn_auto, "Use local model when running, else default Omarchy agent");
        let btn_local = gtk::Button::new();
        btn_local.add_css_class("flat");
        omui::i18n::bind_label(&btn_local, "Local");
        omui::i18n::bind_tooltip(&btn_local, "Use local model only");
        let btn_cloud = gtk::Button::new();
        btn_cloud.add_css_class("flat");
        omui::i18n::bind_label(&btn_cloud, "Cloud");
        omui::i18n::bind_tooltip(&btn_cloud, "Use default Omarchy cloud agent");
        backend_box.append(&btn_auto);
        backend_box.append(&btn_local);
        backend_box.append(&btn_cloud);
        let backend_btns = [btn_auto, btn_local, btn_cloud];

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.append(&status);
        footer.append(&backend_box);

        let composer = gtk::Box::new(gtk::Orientation::Vertical, 6);
        composer.add_css_class("composer-bar");
        composer.append(&about_bar);
        composer.append(&row);
        composer.append(&footer);

        let right = gtk::Box::new(gtk::Orientation::Vertical, 0);
        right.set_hexpand(true);
        right.append(&scroll);
        right.append(&composer);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&list_pane);
        root.append(&right);

        let chats: Vec<Conversation> = crate::engine::load_json(&store_path());
        let prefs: AssistantPrefs = crate::engine::load_json(&prefs_path());
        let page = Rc::new(Self {
            root: root.upcast(),
            app: app.clone(),
            list_pane,
            list,
            new_btn,
            convo,
            scroll,
            input,
            send,
            status,
            backend_btns,
            about_bar,
            about_label,
            chats: RefCell::new(chats),
            current: RefCell::new(None),
            pending_about: RefCell::new(None),
            backend: Cell::new(prefs.backend),
            server_status: RefCell::new(None),
            live: RefCell::new(None),
            redraw_timer: RefCell::new(None),
        });
        page.sync_backend_tabs();
        for (idx, target) in [Backend::Auto, Backend::Local, Backend::Cloud].into_iter().enumerate() {
            let p = Rc::downgrade(&page);
            page.backend_btns[idx].connect_clicked(move |_| {
                if let Some(p) = p.upgrade() {
                    p.set_backend(target);
                }
            });
        }

        let p = Rc::downgrade(&page);
        page.new_btn.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                p.go(None, None);
            }
        });
        let p = Rc::downgrade(&page);
        page.send.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                if p.live.borrow().is_some() { p.stop() } else { p.ask() }
            }
        });
        let p = Rc::downgrade(&page);
        about_x.connect_clicked(move |_| {
            if let Some(p) = p.upgrade() {
                p.pending_about.replace(None);
                p.about_bar.set_visible(false);
                let current = p.current.borrow().clone();
                if let Some(c) = p.chats.borrow_mut().iter_mut().find(|c| Some(&c.id) == current.as_ref()) {
                    c.about = None;
                }
                p.save();
            }
        });

        let keys = gtk::EventControllerKey::new();
        let p = Rc::downgrade(&page);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(p) = p.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter if !state.contains(gdk::ModifierType::SHIFT_MASK) => {
                    if p.live.borrow().is_none() {
                        p.ask();
                    }
                    glib::Propagation::Stop
                }
                gdk::Key::Escape if p.live.borrow().is_some() => {
                    p.stop();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        page.input.add_controller(keys);

        let p = Rc::downgrade(&page);
        page.list.connect_row_activated(move |_, row| {
            if let Some(p) = p.upgrade() {
                p.go(Some(row.widget_name().to_string()), None);
            }
        });

        page.fill_list();
        page
    }

    pub fn retranslate(self: &Rc<Self>) {
        self.send.set_label(&if self.live.borrow().is_some() { tr("Stop") } else { tr("Ask") });
        self.fill_list();
        self.draw();
    }

    fn go(&self, id: Option<String>, about: Option<String>) {
        if let Some(app) = self.app.upgrade() {
            app.navigate(Route::Chat { id, about });
        }
    }

    /// Shows chat `id` (None: a new one), with optional `about` context (`doc:<id>:<page>`, `guide:<id>`).
    pub fn show(self: &Rc<Self>, id: Option<&str>, about: Option<&str>) {
        let exists = id.is_some_and(|id| self.chats.borrow().iter().any(|c| c.id == id));
        self.current.replace(if exists { id.map(str::to_owned) } else { None });
        self.pending_about.replace(about.map(str::to_owned));
        let current = self.current.borrow().clone();
        let active_about = about.map(str::to_owned).or_else(|| {
            self.chats.borrow().iter().find(|c| Some(&c.id) == current.as_ref()).and_then(|c| c.about.clone())
        });
        self.about_bar.set_visible(active_about.is_some());
        if let Some(a) = &active_about {
            self.describe_about(a);
        }
        self.fill_list();
        self.draw();
        self.refresh_status();
        let (input, app) = (self.input.clone(), self.app.clone());
        glib::idle_add_local_once(move || {
            if !app.upgrade().is_some_and(|a| a.sidebar_has_focus()) {
                input.grab_focus();
            }
        });
    }

    fn describe_about(self: &Rc<Self>, about: &str) {
        let (kind, rest) = about.split_once(':').unwrap_or(("", ""));
        self.about_label.set_text(&if matches!(kind, "topic" | "guide") {
            tr("Asking about the guide you were reading")
        } else {
            tr("Asking about the page you were reading")
        });
        let Some(app) = self.app.upgrade() else { return };
        if kind != "doc" {
            return;
        }
        let (doc, page) = rest.rsplit_once(':').unwrap_or((rest, "1"));
        let (engine, label, doc, page) = (app.engine.clone(), self.about_label.clone(), doc.to_owned(), page.to_owned());
        glib::spawn_future_local(async move {
            if let Ok(d) = engine.get(&format!("/api/doc/{}", percent_encode(&doc))).await {
                let title = d["title"].as_str().unwrap_or_default();
                label.set_text(&tr!("Asking about: {} · page {}", title, page));
            }
        });
    }

    fn sync_backend_tabs(&self) {
        let active = self.backend.get();
        for (idx, kind) in [Backend::Auto, Backend::Local, Backend::Cloud].into_iter().enumerate() {
            omui::set_class(&self.backend_btns[idx], "active-tab", active == kind);
        }
    }

    fn set_backend(self: &Rc<Self>, target: Backend) {
        if self.backend.get() == target {
            return;
        }
        self.backend.set(target);
        let _ = crate::engine::store_json(&prefs_path(), &AssistantPrefs { backend: target });
        self.sync_backend_tabs();
        self.refresh_status();
    }

    fn refresh_status(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let engine = app.engine.clone();
        let requested = self.backend.get();
        let endpoint = match requested {
            Backend::Auto => "/api/assistant/status".to_owned(),
            _ => format!("/api/assistant/status?backend={}", requested.as_str()),
        };
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(s) = engine.get(&endpoint).await else { return };
            let Some(me) = me.upgrade() else { return };
            if me.backend.get() != requested {
                return;
            }
            me.server_status.replace(Some(s));
            me.update_status_line();
            if me.current.borrow().is_none() && me.live.borrow().is_none() {
                me.draw();
            }
        });
    }

    fn update_status_line(&self) {
        let st = self.server_status.borrow();
        let Some(s) = st.as_ref() else {
            self.status.set_text("");
            return;
        };
        if s["available"].as_bool().unwrap_or(false) {
            let model = s["model"].as_str().unwrap_or("local model");
            if s["backend"].as_str() == Some("omarchy_agent") {
                self.status.set_text(&tr!("Default agent: {}", model));
            } else {
                self.status.set_text(&tr!("Local model: {}", model));
            }
        } else if self.current.borrow().is_some() {
            let text = if self.backend.get() == Backend::Cloud {
                tr("No default Omarchy agent is configured.")
            } else {
                tr("No local model server is running: questions show matching library pages instead.")
            };
            self.status.set_text(&text);
        } else {
            self.status.set_text("");
        }
    }

    fn fill_list(&self) {
        clear(&self.list);
        let mut chats = self.chats.borrow().clone();
        chats.sort_by_key(|c| std::cmp::Reverse(c.updated));
        self.list_pane.set_visible(!chats.is_empty());
        for c in &chats {
            let row = gtk::ListBoxRow::new();
            row.add_css_class("sidebar-row");
            row.set_widget_name(&c.id);
            row.update_property(&[gtk::accessible::Property::Label(&c.title)]);
            let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let t = gtk::Label::new(Some(&c.title));
            t.set_xalign(0.0);
            t.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let n = c.messages.iter().filter(|m| m.role == "user").count();
            let d = glib::DateTime::from_unix_local(c.updated)
                .ok()
                .and_then(|d| d.format("%b %e").ok())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let count = omui::trn!("{n} questions", n);
            let m = gtk::Label::new(Some(&format!("{d} · {count}")));
            m.add_css_class("meta");
            m.set_xalign(0.0);
            b.append(&t);
            b.append(&m);
            row.set_child(Some(&b));
            self.list.append(&row);
            if self.current.borrow().as_deref() == Some(&c.id) {
                self.list.select_row(Some(&row));
            }
        }
    }

    fn save(&self) {
        let _ = crate::engine::store_json(&store_path(), &*self.chats.borrow());
    }

    fn draw(self: &Rc<Self>) {
        self.update_status_line();
        clear(&self.convo);
        let id = self.current.borrow().clone();
        let chat = id.and_then(|id| self.chats.borrow().iter().find(|c| c.id == id).cloned());
        let Some(chat) = chat else {
            let hello = gtk::Box::new(gtk::Orientation::Vertical, 10);
            hello.set_margin_top(28);
            let t = gtk::Label::new(Some(&tr("Ask the library")));
            t.add_css_class("page-title");
            t.set_xalign(0.0);
            hello.append(&t);

            if let Some(s) = self.server_status.borrow().as_ref()
                && !s["available"].as_bool().unwrap_or(false)
            {
                let text = if self.backend.get() == Backend::Cloud {
                    tr("No default Omarchy agent is configured.")
                } else {
                    tr("No local model server is reachable right now. Start an OpenAI-compatible server on this computer for grounded answers, or ask below to see matching pages.")
                };
                let note = gtk::Label::new(Some(&text));
                note.add_css_class("dim-label");
                note.set_xalign(0.0);
                note.set_wrap(true);
                hello.append(&note);
            }

            for q in [
                "How do I make water safe to drink?",
                "Someone is bleeding badly from a leg wound",
                "How do I treat a second-degree burn?",
                "What should I do during an earthquake?",
            ] {
                let b = wrap_button(q, "chip");
                b.set_halign(gtk::Align::Start);
                let me = Rc::downgrade(self);
                let q = q.to_owned();
                b.connect_clicked(move |_| {
                    if let Some(me) = me.upgrade() {
                        me.input.buffer().set_text(&q);
                        me.ask();
                    }
                });
                hello.append(&b);
            }
            self.convo.append(&hello);
            self.send.set_label(&if self.live.borrow().is_some() { tr("Stop") } else { tr("Ask") });
            return;
        };
        for m in &chat.messages {
            if m.role == "user" {
                self.convo.append(&user_bubble(&m.content));
            } else {
                let w = answer_widget();
                self.fill_answer(&w, m);
                self.convo.append(&w.frame);
            }
        }
        if let Some(l) = self.live.borrow().as_ref().filter(|l| l.chat == chat.id) {
            self.convo.append(&l.shown.frame);
        }
        self.send.set_label(&if self.live.borrow().is_some() { tr("Stop") } else { tr("Ask") });
        self.scroll_to_end();
    }

    fn fill_answer(&self, w: &Answer, m: &Msg) {
        for s in &m.steps {
            w.steps.append(&step_label(s));
        }
        if !m.content.is_empty() {
            md::render(&w.body, &m.content, &|k| m.cited.iter().any(|c| c == k), self.citation_opener(m.sources.clone()));
        }
        if let Some(e) = &m.error {
            w.note.set_text(e);
            if !m.quiet {
                w.note.add_css_class("error");
            }
        }
        self.draw_sources(&w.sources, &m.sources, &m.cited);
    }

    fn citation_opener(&self, sources: Vec<Value>) -> impl Fn(&str) + Clone + 'static {
        let app = self.app.clone();
        move |uri: &str| {
            let key = uri.trim_start_matches("cite:");
            if let (Some(app), Some(s)) = (app.upgrade(), sources.iter().find(|s| s["key"] == key))
                && let Some(r) = route_of(s)
            {
                app.navigate(r);
            }
        }
    }

    fn draw_sources(&self, into: &gtk::Box, sources: &[Value], cited: &[String]) {
        clear(into);
        let shown: Vec<&Value> = if cited.is_empty() {
            sources.iter().collect()
        } else {
            cited.iter().filter_map(|k| sources.iter().find(|s| s["key"] == k.as_str())).collect()
        };
        if shown.is_empty() {
            return;
        }
        into.append(&section(&if cited.is_empty() { tr("Matching pages") } else { tr("Sources") }));
        for s in shown {
            let key = if cited.is_empty() {
                String::new()
            } else {
                s["key"].as_str().unwrap_or_default().trim_start_matches('S').to_owned()
            };
            let raw_title = s["title"].as_str().unwrap_or_default();
            let title = if key.is_empty() { raw_title.to_owned() } else { format!("{key}  {raw_title}") };
            let c = card(&title, &plain_markup(s["excerpt"].as_str().unwrap_or_default(), 220), &source_meta(s), s["trust"].as_str());
            c.add_css_class("source-card");
            if let Some(r) = route_of(s) {
                activate(&c, self.app.clone(), Some(r));
            }
            into.append(&c);
        }
    }

    /// Asks `text` in the current chat (`lastbook open chat:<question>`).
    pub fn ask_text(self: &Rc<Self>, text: &str) {
        self.input.buffer().set_text(text);
        self.ask();
    }

    fn ask(self: &Rc<Self>) {
        let buf = self.input.buffer();
        let text = buf.text(&buf.start_iter(), &buf.end_iter(), false).trim().to_owned();
        if text.is_empty() || self.live.borrow().is_some() {
            return;
        }
        buf.set_text("");
        let Some(app) = self.app.upgrade() else { return };
        let current = self.current.borrow().clone();
        let id = match current {
            Some(id) => id,
            None => {
                let id = format!("c{}", glib::real_time());
                let title: String = text.chars().take(80).collect();
                self.chats.borrow_mut().push(Conversation {
                    id: id.clone(),
                    title,
                    updated: now(),
                    about: self.pending_about.borrow().clone(),
                    messages: vec![],
                });
                self.current.replace(Some(id.clone()));
                app.replace_route(Route::Chat { id: Some(id.clone()), about: None }, false);
                self.draw();
                id
            }
        };
        let (history, about) = {
            let mut chats = self.chats.borrow_mut();
            let c = chats.iter_mut().find(|c| c.id == id).expect("current chat");
            c.messages.push(Msg { role: "user".into(), content: text.clone(), ..Default::default() });
            c.updated = now();
            let history: Vec<Value> = c
                .messages
                .iter()
                .filter(|m| m.error.is_none() || m.role == "user")
                .map(|m| json!({"role": m.role, "content": m.content}))
                .collect();
            (history, c.about.clone())
        };
        self.fill_list();
        self.convo.append(&user_bubble(&text));
        let shown = answer_widget();
        self.convo.append(&shown.frame);
        let thinking = step_label(&tr("Searching the library…"));
        shown.steps.append(&thinking);
        self.scroll_to_end();
        self.send.set_label(&tr("Stop"));

        let backend = self.backend.get().as_str();
        let (request, rx) = app.engine.request("POST", "/api/chat", Some(&json!({"messages": history, "about": about, "backend": backend})));
        self.live.replace(Some(Live { request, chat: id, shown, text: String::new(), dirty: false }));

        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut raw_buf: Vec<u8> = Vec::new();
            let mut msg = Msg { role: "assistant".into(), ..Default::default() };
            let (mut status, mut ended) = (0u16, false);
            while let Ok(piece) = rx.recv().await {
                let Some(me) = me.upgrade() else { return };
                match piece {
                    Piece::Head(s, _) => status = s,
                    Piece::Bytes(b) => {
                        raw_buf.extend_from_slice(&b);
                        while let Some(pos) = raw_buf.windows(2).position(|w| w == b"\n\n") {
                            let event_bytes: Vec<u8> = raw_buf.drain(..pos + 2).collect();
                            let event = String::from_utf8_lossy(&event_bytes);
                            for line in event.lines() {
                                if let Some(data) = line.strip_prefix("data: ")
                                    && let Ok(ev) = serde_json::from_str::<Value>(data)
                                {
                                    ended |= matches!(ev["type"].as_str(), Some("done" | "error"))
                                        || (ev["type"] == "status" && ev["status"] == "stopped");
                                    me.on_event(&ev, &mut msg, &thinking);
                                }
                            }
                        }
                    }
                    Piece::End(_) => break,
                }
            }
            let Some(me) = me.upgrade() else { return };
            if status != 200 && msg.error.is_none() && msg.content.is_empty() {
                msg.error = Some(tr!("The engine refused the question ({}).", status));
            }
            if !ended && msg.error.is_none() {
                msg.error = Some(tr("Stopped."));
                msg.quiet = true;
                if msg.content.is_empty() {
                    msg.content = me.live.borrow().as_ref().map(|l| l.text.clone()).unwrap_or_default();
                }
            }
            me.finish(msg).await;
        });
    }

    fn on_event(self: &Rc<Self>, ev: &Value, msg: &mut Msg, thinking: &gtk::Label) {
        let live = self.live.borrow();
        let Some(l) = live.as_ref() else { return };
        match ev["type"].as_str().unwrap_or_default() {
            "status" => match ev["status"].as_str().unwrap_or_default() {
                "found" => {
                    let count = ev["count"].as_u64().unwrap_or(0) as usize;
                    thinking.set_text(&omui::trn!("Matched {n} passages for your question", count));
                }
                "searching" => l.shown.note.set_text(&tr("Searching…")),
                "thinking" => l.shown.note.set_text(&tr("Thinking…")),
                "reading" => l.shown.note.set_text(&tr("Reading the sources…")),
                "writing" => l.shown.note.set_text(&tr("Writing…")),
                "stopped" => {
                    msg.error = Some(tr("Stopped."));
                    msg.quiet = true;
                }
                _ => {}
            },
            "sources" => msg.sources = ev["sources"].as_array().cloned().unwrap_or_default(),
            "tool" if ev["phase"] == "done" => {
                let s = step_text(ev);
                l.shown.steps.append(&step_label(&s));
                msg.steps.push(s);
            }
            "delta" => {
                let reset = ev["reset"].as_bool().unwrap_or(false);
                let text = ev["text"].as_str().unwrap_or_default().to_owned();
                drop(live);
                let mut armed = false;
                if let Some(l) = self.live.borrow_mut().as_mut() {
                    if reset {
                        l.text.clear();
                    } else {
                        l.text.push_str(&text);
                    }
                    l.dirty = true;
                    armed = true;
                }
                if armed {
                    self.schedule_redraw();
                }
            }
            "done" => {
                msg.content = ev["answer"].as_str().unwrap_or_default().to_owned();
                let cited: Vec<Value> = ev["sources"].as_array().cloned().unwrap_or_default();
                msg.cited = cited.iter().filter_map(|s| s["key"].as_str().map(str::to_owned)).collect();
                let mut all = cited;
                all.extend(ev["consulted"].as_array().cloned().unwrap_or_default());
                if !all.is_empty() {
                    msg.sources = all;
                }
                if let Some(t) = ev["latency"]["total_s"].as_f64() {
                    msg.steps.push(tr!("Answered in {} s", format!("{t:.1}")));
                }
            }
            "error" => {
                let kind = ev["error"].as_str().unwrap_or_default();
                if let Some(s) = ev["sources"].as_array()
                    && !s.is_empty()
                {
                    msg.sources = s.clone();
                }
                if kind == "model_unavailable" {
                    msg.quiet = true;
                    msg.steps.push(tr("No local model server answered: here are the matching pages."));
                } else {
                    msg.error = Some(ev["text"].as_str().map(str::to_owned).unwrap_or_else(|| tr("The assistant stopped.")));
                }
            }
            _ => {}
        }
    }

    fn schedule_redraw(self: &Rc<Self>) {
        if self.redraw_timer.borrow().is_some() {
            return;
        }
        let p = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(60), move || {
            if let Some(p) = p.upgrade() {
                p.redraw_timer.borrow_mut().take();
                p.redraw_live();
            }
        });
        *self.redraw_timer.borrow_mut() = Some(id);
    }

    fn cancel_redraw_timer(&self) {
        if let Some(id) = self.redraw_timer.borrow_mut().take() {
            id.remove();
        }
    }

    fn redraw_live(self: &Rc<Self>) {
        let (text, body) = {
            let mut live = self.live.borrow_mut();
            let Some(l) = live.as_mut() else { return };
            if !l.dirty {
                return;
            }
            l.dirty = false;
            (l.text.clone(), l.shown.body.clone())
        };
        md::render(&body, &text, &|_| false, |_| {});
        self.scroll_to_end();
    }

    async fn finish(self: &Rc<Self>, mut msg: Msg) {
        self.cancel_redraw_timer();
        let Some(chat) = self.live.borrow().as_ref().map(|l| l.chat.clone()) else { return };
        if msg.content.is_empty()
            && msg.sources.is_empty()
            && let Some(app) = self.app.upgrade()
        {
            let q = self
                .chats
                .borrow()
                .iter()
                .find(|c| c.id == chat)
                .and_then(|c| c.messages.iter().rev().find(|m| m.role == "user").map(|m| m.content.clone()))
                .unwrap_or_default();
            if let Ok(r) = app.engine.get(&query("/api/retrieve", &[("q", &q), ("k", "6")])).await {
                msg.sources = r["results"].as_array().cloned().unwrap_or_default();
            }
        }
        let Some(l) = self.live.take() else { return };
        clear(&l.shown.steps);
        l.shown.note.set_text("");
        self.fill_answer(&l.shown, &msg);
        {
            let mut chats = self.chats.borrow_mut();
            if let Some(c) = chats.iter_mut().find(|c| c.id == l.chat) {
                c.messages.push(msg);
                c.updated = now();
            }
        }
        self.save();
        self.fill_list();
        self.send.set_label(&tr("Ask"));
        self.refresh_status();
    }

    fn stop(&self) {
        if let (Some(app), Some(l)) = (self.app.upgrade(), self.live.borrow().as_ref()) {
            app.engine.cancel(l.request);
        }
    }

    fn scroll_to_end(&self) {
        let adj = self.scroll.vadjustment();
        glib::idle_add_local_once(move || adj.set_value(adj.upper()));
    }
}

fn answer_widget() -> Answer {
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 8);
    frame.add_css_class("answer");
    let steps = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let note = gtk::Label::new(None);
    note.add_css_class("meta");
    note.set_xalign(0.0);
    note.set_wrap(true);
    let sources = gtk::Box::new(gtk::Orientation::Vertical, 6);
    frame.append(&steps);
    frame.append(&body);
    frame.append(&note);
    frame.append(&sources);
    Answer { frame, steps, body, note, sources }
}

fn user_bubble(text: &str) -> gtk::Widget {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("question");
    l.set_wrap(true);
    l.set_xalign(0.0);
    l.set_selectable(true);
    l.set_halign(gtk::Align::End);
    l.set_max_width_chars(68);
    l.upcast()
}

fn step_label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("step");
    l.set_xalign(0.0);
    l.set_wrap(true);
    l
}

fn step_text(ev: &Value) -> String {
    let (a, r) = (&ev["args"], &ev["summary"]);
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let name = ev["name"].as_str().unwrap_or_default();
    match name {
        "search" | "search_library" => {
            let n = r["count"].as_u64().unwrap_or(0) as usize;
            tr!("Searched “{}” — {}", s(&a["query"]), omui::trn!("{n} passages", n))
        }
        "read" | "read_pages" | "read_article" | "get_timed_transcript" | "get_guide" if r["error"].is_null() => {
            let kind = r["kind"].as_str().unwrap_or_else(|| match name {
                "read_article" => "article",
                "get_timed_transcript" => "video",
                "get_guide" => "guide",
                _ => "pages",
            });
            match kind {
                "article" => tr!("Read the encyclopedia article “{}”", s(&r["title"])),
                "video" => tr!("Read the transcript of {}", s(&r["title"])),
                "guides" => tr("Listed the situation guides"),
                "guide" => {
                    let title = s(&r["title"]);
                    if title.is_empty() { tr("Listed the situation guides") } else { tr!("Read the guide “{}”", title) }
                }
                _ => {
                    let pages = (if r["pages"].is_array() { &r["pages"] } else { &a["pages"] })
                        .as_array()
                        .map(|p| p.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "))
                        .unwrap_or_default();
                    tr!("Read {}, page {}", s(&r["title"]), pages)
                }
            }
        }
        "lookup_place" => tr!("Looked up “{}” on the offline map", s(&a["query"])),
        _ => tr!("{} (nothing found)", name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_text_formats_unified_tools() {
        assert_eq!(
            step_text(&json!({"name": "search", "args": {"query": "boil water"}, "summary": {"count": 3}})),
            "Searched “boil water” — 3 passages",
        );
        assert_eq!(
            step_text(&json!({"name": "read", "args": {"id": "manual"}, "summary": {"kind": "pages", "title": "Water Manual", "pages": [1, 3]}})),
            "Read Water Manual, page 1, 3",
        );
        assert_eq!(
            step_text(&json!({"name": "read", "args": {"id": "zim:mdwiki/A/Hypothermia"}, "summary": {"kind": "article", "title": "Hypothermia"}})),
            "Read the encyclopedia article “Hypothermia”",
        );
        assert_eq!(
            step_text(&json!({"name": "read", "args": {"id": "video-a"}, "summary": {"kind": "video", "title": "Fire Starting"}})),
            "Read the transcript of Fire Starting",
        );
        assert_eq!(
            step_text(&json!({"name": "read", "args": {}, "summary": {"kind": "guides", "count": 14}})),
            "Listed the situation guides",
        );
        assert_eq!(
            step_text(&json!({"name": "read", "args": {"id": "guide:hurt"}, "summary": {"kind": "guide", "title": "Someone is hurt or sick"}})),
            "Read the guide “Someone is hurt or sick”",
        );
        assert_eq!(
            step_text(&json!({"name": "lookup_place", "args": {"query": "Mapton"}, "summary": {"count": 1}})),
            "Looked up “Mapton” on the offline map",
        );
        assert_eq!(
            step_text(&json!({"name": "read", "args": {"id": "missing"}, "summary": {"error": "unknown"}})),
            "read (nothing found)",
        );
    }
}
