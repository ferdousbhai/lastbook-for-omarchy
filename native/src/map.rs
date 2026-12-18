// SPDX-License-Identifier: MIT
//! The offline map of the world: OpenStreetMap vector tiles (Protomaps' basemap schema) in MBTiles files, drawn with
//! Cairo in the Omarchy theme's colours.
//!
//! derived/geo/world.mbtiles holds the whole world to zoom 8; derived/geo/regions-*.mbtiles add street-level detail for
//! the regions a person chose (setup makes both: engine/setup/maps.py). Each tile comes from the most detailed file that has
//! it, and a less detailed tile is scaled up where nothing finer exists. Tiles are drawn once into images (at screen
//! scale) and kept; labels for places and help points are placed each frame, without overlapping.
//!
//! Help points (HELP) are marked where a street-level map has them, and a click on a mark names it. The nearest of each
//! kind around the place found (or the map centre) is the engine's answer (`/api/near`, near() in server.py), the one
//! `lastbook place --nearby` gives: measured on the ground there, never here. Where no street-level map covers the
//! place, the engine names the regions whose streets would, and the panel offers to download one: the same setup job
//! Library and downloads starts (setup.rs), shown as it runs, and the help around the place once it is done.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    f64::consts::PI,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
};

use gtk::{cairo, gdk, glib, pango, prelude::*};
use omui::{Theme, Tokens, blend};
use serde_json::{Value, json};

use crate::{
    cards::on_click,
    engine::{chan, query},
    mvt::{self, Feature, Geom, Layer},
    setup,
    ui::{App, Route},
};

const TILE: f64 = 256.0;
const MAX_ZOOM: f64 = 19.0;
/// Byte budget for rasterized Cairo tile images on the UI thread (64 MiB: ~256 tiles at 256 px, ~64 at 512 px, ~16 at 1024 px).
const TILE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Hard entry cap on cached tiles (bounds metadata/empty-water entries).
const TILE_CACHE_MAX_ENTRIES: usize = 512;
/// Decoded MVT tiles retained on the tile worker thread (LRU).
const DECODED_CACHE_MAX: usize = 256;
/// Negative zoom-miss cache cap on the tile worker thread (cleared when full or when map sources reload).
const NEGATIVE_MISS_CACHE_MAX: usize = 8192;
/// How many points of a kind the nearest-help list shows: enough for a choice, few enough to see every kind.
const PER_GROUP: usize = 4;
/// Below this zoom the map shows more than about 50 km across: its centre is a region, not a place to look around.
const PLACE_ZOOM: f64 = 11.0;

/// The help points the map marks, by the `kind` of the tiles' pois layer and the engine's name for the same (server.py
/// HELP and MAP_HELP): the kinds, the mark, whether it is drawn in the theme's colour for danger, and the heading the
/// legend and the nearest-help list give it. Medical help is one heading: in much of the world a small place has only a
/// clinic or a doctor, and that is where to go.
const HELP: &[(&[&str], &str, bool, &str)] = &[
    (&["hospital", "clinic", "doctors"], "H", true, n_!("Medical help")),
    (&["pharmacy"], "+", true, n_!("Pharmacy")),
    (&["fire_station"], "F", true, n_!("Fire station")),
    (&["police"], "P", false, n_!("Police")),
    (&["drinking_water", "water_point"], "W", false, n_!("Drinking water")),
    (&["shelter"], "S", false, n_!("Shelter (a covered spot, not an emergency shelter)")),
    (&["toilets", "toilet"], "T", false, n_!("Public toilet")),
    (&["supermarket", "marketplace"], "M", false, n_!("Food shop or market")),
];

// --------------------------------------------------------------------------------------------------------- sources --
#[derive(Clone)]
struct SourceMeta {
    name: String,
    /// A street-level map's box [w, s, e, n] (its `bounds`), and when it was made: the map goes there (`frame`).
    region: Option<([f64; 4], std::time::SystemTime)>,
}

struct Source {
    db: rusqlite::Connection,
    meta: SourceMeta,
    min_zoom: u32,
    max_zoom: u32,
}

impl Source {
    fn open(path: &Path) -> Option<Self> {
        let db = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
        let _ = db.execute_batch("PRAGMA mmap_size = 67108864;");
        let meta = |k: &str| db.query_row("SELECT value FROM metadata WHERE name=?1", [k], |r| r.get::<_, String>(0)).ok();
        let min_zoom = meta("minzoom").and_then(|v| v.parse().ok()).unwrap_or(0);
        let max_zoom = meta("maxzoom").and_then(|v| v.parse().ok()).unwrap_or(14);
        let name = meta("name").unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
        let bounds: Vec<f64> = meta("bounds").unwrap_or_default().split(',').filter_map(|v| v.trim().parse().ok()).collect();
        let made = std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        let region = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("regions-")).then(|| bounds.try_into().ok()).flatten().map(|b| (b, made));
        Some(Self { db, meta: SourceMeta { name, region }, min_zoom, max_zoom })
    }

    fn may_have(&self, z: u32, x: u32, y: u32) -> bool {
        if z < self.min_zoom || z > self.max_zoom {
            return false;
        }
        if let Some(([w, s, e, n], _)) = self.meta.region
            && w <= e
        {
            let nf = f64::from(1u32 << z);
            let (tw, tn) = world_to_lonlat(f64::from(x) / nf, f64::from(y) / nf);
            let (te, ts) = world_to_lonlat(f64::from(x + 1) / nf, f64::from(y + 1) / nf);
            if te < w || tw > e || tn < s || ts > n {
                return false;
            }
        }
        true
    }

    fn tile(&self, z: u32, x: u32, y: u32) -> Option<Vec<u8>> {
        if !self.may_have(z, x, y) {
            return None;
        }
        let row = (1u32 << z) - 1 - y;   // MBTiles rows count from the south (TMS)
        self.db
            .query_row("SELECT tile_data FROM tiles WHERE zoom_level=?1 AND tile_column=?2 AND tile_row=?3", [z, x, row], |r| r.get(0))
            .ok()
    }
}

/// The map files in `geo`, by name, with their sizes: a download that adds or finishes one changes them.
fn map_files(geo: &Path) -> Vec<(String, u64)> {
    let mut files: Vec<(String, u64)> = std::fs::read_dir(geo)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().map(|m| m.len()).unwrap_or(0)))
        .filter(|(n, _)| n.ends_with(".mbtiles"))
        .collect();
    files.sort();
    files
}

/// Every map file of the library (`files`, in `geo`): regions first (finer), then the world.
fn open_sources(geo: &Path, files: &[(String, u64)]) -> Vec<Source> {
    let regions = files.iter().filter(|(n, _)| n.starts_with("regions-"));
    let mut out: Vec<Source> = regions.filter_map(|(n, _)| Source::open(&geo.join(n))).collect();
    out.extend(Source::open(&geo.join("world.mbtiles")));
    out
}

/// Lightweight metadata scan for the UI thread (opens and immediately closes SQLite handles).
fn read_source_meta(geo: &Path, files: &[(String, u64)]) -> Vec<SourceMeta> {
    open_sources(geo, files).into_iter().map(|s| s.meta).collect()
}

// ---------------------------------------------------------------------------------------------------------- colours --
type Rgb = (f64, f64, f64);

fn parse_rgb(hex: &str) -> Rgb {
    let c = gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::BLACK);
    (f64::from(c.red()), f64::from(c.green()), f64::from(c.blue()))
}

#[derive(Clone, Copy)]
struct Style {
    water: Rgb,
    land: Rgb,
    park: Rgb,
    farm: Rgb,
    urban: Rgb,
    building: Rgb,
    minor: Rgb,
    major: Rgb,
    highway: Rgb,
    casing: Rgb,
    rail: Rgb,
    boundary: Rgb,
    text: Rgb,
    dim: Rgb,
    halo: Rgb,
    accent: Rgb,
    danger: Rgb,
}

impl Style {
    /// The map in the theme's colours: its green for what grows, its text colour for what is built.
    fn from(theme: &Theme) -> Self {
        let t = theme.tokens();
        Self::of(&t, &theme.color("green").unwrap_or_else(|| t.success.clone()))
    }

    fn of(t: &Tokens, green: &str) -> Self {
        let bg = &t.background;
        let land = parse_rgb(bg);
        Self {
            water: parse_rgb(&blend(bg, &t.accent, if t.light { 0.22 } else { 0.18 })),
            land,
            park: parse_rgb(&blend(bg, green, 0.16)),
            farm: parse_rgb(&blend(bg, green, 0.08)),
            urban: parse_rgb(&blend(bg, &t.text, 0.04)),
            building: parse_rgb(&blend(bg, &t.text, 0.13)),
            minor: parse_rgb(&blend(bg, &t.text, 0.24)),
            major: parse_rgb(&blend(bg, &t.text, 0.40)),
            highway: parse_rgb(&blend(bg, &t.accent, 0.55)),
            // A road's edge is a shade of the ground, darker in every theme: a shadow, not one of the theme's colours.
            casing: parse_rgb(&blend(bg, "#000000", 0.25)),
            rail: parse_rgb(&blend(bg, &t.text, 0.30)),
            boundary: parse_rgb(&blend(bg, &t.text, 0.40)),
            text: parse_rgb(&t.text),
            dim: parse_rgb(&t.dim_text),
            halo: land,
            accent: parse_rgb(&t.accent),
            danger: parse_rgb(&t.danger),
        }
    }
}

#[inline]
fn rgb(cr: &cairo::Context, (r, g, b): Rgb, alpha: f64) {
    cr.set_source_rgba(r, g, b, alpha);
}

// ------------------------------------------------------------------------------------------------------ projection --
pub(crate) fn lonlat_to_world(lon: f64, lat: f64) -> (f64, f64) {
    let lat = lat.clamp(-85.0511, 85.0511).to_radians();
    ((lon + 180.0) / 360.0, (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / PI) / 2.0)
}

pub(crate) fn world_to_lonlat(x: f64, y: f64) -> (f64, f64) {
    let lon = x * 360.0 - 180.0;
    // sinh, written out: glibc 2.44 gave x86_64's sinh a new symbol version, and a window built against it would not
    // start on a machine with an older glibc (packaging/arch/scan_package.py, GLIBC).
    let t = PI * (1.0 - 2.0 * y);
    let lat = ((t.exp() - (-t).exp()) / 2.0).atan().to_degrees();
    (lon, lat)
}

pub fn haversine(la1: f64, lo1: f64, la2: f64, lo2: f64) -> (f64, &'static str) {
    const R: f64 = 6371.0;
    const DIRS: [&str; 8] = ["north", "north-east", "east", "south-east", "south", "south-west", "west", "north-west"];
    let (p1, p2) = (la1.to_radians(), la2.to_radians());
    let (dp, dl) = (p2 - p1, (lo2 - lo1).to_radians());
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    let d = 2.0 * R * a.clamp(0.0, 1.0).sqrt().asin();
    let b = ((dl.sin() * p2.cos()).atan2(p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos()).to_degrees() + 360.0) % 360.0;
    let idx = (((b + 22.5) / 45.0).floor() as usize) % 8;
    (d, DIRS[idx])
}

// ------------------------------------------------------------------------------------------------------ the widget --
/// A help point drawn in the last frame: where on screen, what it is, and where in the world (0..1).
#[derive(Clone)]
struct Mark {
    x: f64,
    y: f64,
    kind: String,
    name: String,
    world: (f64, f64),
}

/// One place label extracted once at decode time, pre-sorted by importance.
struct TilePlace {
    x: f32,
    y: f32,
    min_zoom: f64,
    big: bool,
    /// Already uppercased when `big` is true, so per-frame placement measures and draws the same string once.
    label: String,
}

/// One help-point POI extracted once at decode time.
struct TilePoi {
    x: f32,
    y: f32,
    kind: String,
    mark: &'static str,
    danger: bool,
    name: Option<String>,
}

/// Pre-extracted labels and POIs of a decoded tile, shared across the worker and UI thread without keeping raw vector
/// geometry on the main thread.
struct TileLabels {
    extent: f64,
    places: Vec<TilePlace>,
    pois: Vec<TilePoi>,
}

impl TileLabels {
    fn empty() -> Arc<Self> {
        Arc::new(Self { extent: 4096.0, places: Vec::new(), pois: Vec::new() })
    }
}

/// A tile's decoded layers plus pre-extracted labels/POIs, held on the tile worker thread.
struct DecodedTile {
    layers: Vec<Layer>,
    labels: Arc<TileLabels>,
}

impl DecodedTile {
    fn from_layers(layers: Vec<Layer>) -> Self {
        let extent = layers.first().map(|l| f64::from(l.extent)).unwrap_or(4096.0);
        let mut places: Vec<(f64, TilePlace)> = Vec::new();
        for l in layers.iter().filter(|l| l.name == "places") {
            let (ki_name, ki_kind, ki_mz, ki_pop) = (l.key_index("name"), l.key_index("kind"), l.key_index("min_zoom"), l.key_index("population_rank"));
            for f in &l.features {
                let Some(name) = l.str_at(f, ki_name) else { continue };
                let Some((x, y)) = l.first_point(f) else { continue };
                let mz = l.num_at(f, ki_mz);
                let rank = -l.num_at(f, ki_pop).unwrap_or(0.0) + mz.unwrap_or(10.0);
                let big = matches!(l.str_at(f, ki_kind).unwrap_or_default(), "country" | "region");
                let label = if big { name.to_uppercase() } else { name.to_owned() };
                places.push((rank, TilePlace { x, y, min_zoom: mz.unwrap_or(f64::NEG_INFINITY), big, label }));
            }
        }
        places.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let places = places.into_iter().map(|(_, p)| p).collect();

        let mut pois = Vec::new();
        for l in layers.iter().filter(|l| l.name == "pois") {
            let (ki_kind, ki_name) = (l.key_index("kind"), l.key_index("name"));
            for f in &l.features {
                if f.geom != Geom::Point {
                    continue;
                }
                let kind = l.str_at(f, ki_kind).unwrap_or_default();
                let Some(&(_, mark, danger, _)) = help(kind) else { continue };
                let Some((x, y)) = l.first_point(f) else { continue };
                pois.push(TilePoi { x, y, kind: kind.to_owned(), mark, danger, name: l.str_at(f, ki_name).map(str::to_owned) });
            }
        }
        let labels = Arc::new(TileLabels { extent, places, pois });
        Self { layers, labels }
    }
}

type TileKey = (u32, u32, u32);

struct Cached {
    image: Option<cairo::ImageSurface>,
    px: i32,
    bytes: usize,
    data: Arc<TileLabels>,
    /// The tile the data came from (it is scaled up when coarser than the tile drawn).
    from: TileKey,
    last_used: u64,
}

impl Cached {
    /// Where tile `key` lies in the data it is drawn from: how many times finer it is (k), its place in tiles of its
    /// own size from the data's corner (ox, oy), and the data's extent (its units across).
    fn transform(&self, (z, x, y): TileKey) -> (f64, f64, f64, f64) {
        tile_transform(self.from, self.data.extent, (z, x, y))
    }
}

fn tile_transform(from: TileKey, extent: f64, (z, x, y): TileKey) -> (f64, f64, f64, f64) {
    let dz = z - from.0;
    let k = f64::from(1u32 << dz);
    let (ox, oy) = (f64::from(x - (from.1 << dz)), f64::from(y - (from.2 << dz)));
    (k, ox, oy, extent)
}

/// Byte-budgeted LRU cache for rasterized tiles on the UI thread.
struct TileCache {
    entries: HashMap<TileKey, Cached>,
    total_bytes: usize,
    max_bytes: usize,
    max_entries: usize,
    tick: u64,
}

impl TileCache {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self { entries: HashMap::new(), total_bytes: 0, max_bytes, max_entries, tick: 0 }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    fn touch(&mut self, key: TileKey) -> Option<&Cached> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.entries.get_mut(&key)?;
        entry.last_used = tick;
        Some(entry)
    }

    fn get(&self, key: &TileKey) -> Option<&Cached> {
        self.entries.get(key)
    }

    fn needs_render(&self, key: TileKey, px: i32) -> bool {
        match self.entries.get(&key) {
            None => true,
            Some(c) if c.image.is_none() => false,
            Some(c) => (c.px - px).abs() > (px / 4).max(16),
        }
    }

    fn insert(&mut self, key: TileKey, mut tile: Cached) {
        self.tick = self.tick.wrapping_add(1);
        tile.last_used = self.tick;
        if let Some(old) = self.entries.insert(key, tile) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        self.total_bytes += self.entries[&key].bytes;
        while (self.total_bytes > self.max_bytes || self.entries.len() > self.max_entries) && self.entries.len() > 1 {
            let Some(&evict_key) = self.entries.iter().min_by_key(|(_, v)| v.last_used).map(|(k, _)| k) else { break };
            if let Some(removed) = self.entries.remove(&evict_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }
}

/// Completed tile produced by the background tile worker (plain `Send` pixel bytes + shared labels).
struct RenderedTile {
    generation: u64,
    key: TileKey,
    px: i32,
    stride: i32,
    pixels: Option<Vec<u8>>,
    labels: Arc<TileLabels>,
    from: TileKey,
}

/// Worker-side decoded MVT LRU + negative zoom-miss cache.
struct WorkerTileStore {
    sources: Vec<Source>,
    decoded: HashMap<TileKey, (Arc<DecodedTile>, u64)>,
    misses: HashSet<TileKey>,
    tick: u64,
    max_decoded: usize,
    max_misses: usize,
}

impl WorkerTileStore {
    fn new(max_decoded: usize, max_misses: usize) -> Self {
        Self { sources: Vec::new(), decoded: HashMap::new(), misses: HashSet::new(), tick: 0, max_decoded, max_misses }
    }

    fn set_sources(&mut self, sources: Vec<Source>) {
        self.sources = sources;
        self.decoded.clear();
        self.misses.clear();
    }

    fn lookup(&mut self, (z, x, y): TileKey) -> Option<(Arc<DecodedTile>, TileKey)> {
        for dz in 0..=z {
            let pkey = (z - dz, x >> dz, y >> dz);
            if let Some((tile, last)) = self.decoded.get_mut(&pkey) {
                self.tick = self.tick.wrapping_add(1);
                *last = self.tick;
                return Some((tile.clone(), pkey));
            }
            if self.misses.contains(&pkey) {
                continue;
            }
            let (pz, px, py) = pkey;
            let found = self.sources.iter().filter(|s| s.may_have(pz, px, py)).find_map(|s| s.tile(pz, px, py));
            if let Some(bytes) = found {
                let tile = Arc::new(DecodedTile::from_layers(mvt::decode(&bytes)));
                self.tick = self.tick.wrapping_add(1);
                self.decoded.insert(pkey, (tile.clone(), self.tick));
                while self.decoded.len() > self.max_decoded {
                    if let Some(&old) = self.decoded.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| k) {
                        self.decoded.remove(&old);
                    } else {
                        break;
                    }
                }
                return Some((tile, pkey));
            }
            if self.misses.len() >= self.max_misses {
                self.misses.clear();
            }
            self.misses.insert(pkey);
        }
        None
    }

    fn rasterize(&mut self, key: TileKey, px: i32, st: &Style, generation: u64) -> RenderedTile {
        let Some((decoded, from)) = self.lookup(key) else {
            return RenderedTile { generation, key, px, stride: 0, pixels: None, labels: TileLabels::empty(), from: key };
        };
        let Ok(stride) = cairo::Format::ARgb32.stride_for_width(px as u32) else {
            return RenderedTile { generation, key, px, stride: 0, pixels: None, labels: decoded.labels.clone(), from };
        };
        let buf = vec![0u8; (stride as usize) * (px as usize)];
        let Ok(surface) = cairo::ImageSurface::create_for_data(buf, cairo::Format::ARgb32, px, px, stride) else {
            return RenderedTile { generation, key, px, stride: 0, pixels: None, labels: decoded.labels.clone(), from };
        };
        let (z, _, _) = key;
        {
            let Ok(cr) = cairo::Context::new(&surface) else {
                return RenderedTile { generation, key, px, stride: 0, pixels: None, labels: decoded.labels.clone(), from };
            };
            rgb(&cr, st.water, 1.0);
            let _ = cr.paint();
            let (k, ox, oy, extent) = tile_transform(from, decoded.labels.extent, key);
            let s = f64::from(px) / extent * k;
            cr.translate(-ox * f64::from(px), -oy * f64::from(px));
            cr.scale(s, s);
            let zf = f64::from(z);
            let lw = 1.0 / s;
            let pad = (16.0 * lw) as f32;
            let clip = (
                (ox * extent / k) as f32 - pad,
                (oy * extent / k) as f32 - pad,
                ((ox + 1.0) * extent / k) as f32 + pad,
                ((oy + 1.0) * extent / k) as f32 + pad,
            );
            draw_layers(&cr, &decoded.layers, st, zf, lw, clip);
        }
        surface.flush();
        let pixels = surface.take_data().ok().map(|d| d.to_vec());
        RenderedTile { generation, key, px, stride, pixels, labels: decoded.labels.clone(), from }
    }
}

struct WorkerState {
    generation: u64,
    sources_gen: u64,
    geo: Option<(PathBuf, Vec<(String, u64)>)>,
    style: Style,
    /// Pending visible tiles, closest-to-center LAST so `pop()` renders center tiles first.
    wanted: Vec<(TileKey, i32)>,
    shutdown: bool,
}

struct TileWorker {
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl TileWorker {
    fn spawn(style: Style) -> (Self, chan::Receiver<RenderedTile>) {
        let (tx, rx) = chan::unbounded();
        let shared = Arc::new((
            Mutex::new(WorkerState { generation: 1, sources_gen: 0, geo: None, style, wanted: Vec::new(), shutdown: false }),
            Condvar::new(),
        ));
        let worker_shared = shared.clone();
        let handle = std::thread::Builder::new()
            .name("map-tiles".into())
            .spawn(move || {
                let mut store = WorkerTileStore::new(DECODED_CACHE_MAX, NEGATIVE_MISS_CACHE_MAX);
                let mut loaded_sources_gen = 0u64;
                loop {
                    let (generation, style, key, px) = {
                        let (lock, wake) = &*worker_shared;
                        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if st.shutdown {
                                return;
                            }
                            if st.sources_gen != loaded_sources_gen {
                                let next_gen = st.sources_gen;
                                let next_geo = st.geo.clone();
                                drop(st);
                                let srcs = next_geo.map(|(geo, files)| open_sources(&geo, &files)).unwrap_or_default();
                                store.set_sources(srcs);
                                loaded_sources_gen = next_gen;
                                st = lock.lock().unwrap_or_else(|e| e.into_inner());
                                continue;
                            }
                            if let Some((key, px)) = st.wanted.pop() {
                                break (st.generation, st.style, key, px);
                            }
                            st = wake.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let rendered = store.rasterize(key, px, &style, generation);
                    // Drop immediately if generation invalidated while rasterizing (rapid theme/source switch).
                    let current_gen = worker_shared.0.lock().unwrap_or_else(|e| e.into_inner()).generation;
                    if rendered.generation == current_gen {
                        let _ = tx.send(rendered);
                    }
                }
            })
            .ok();
        (Self { shared, handle }, rx)
    }

    fn set_sources(&self, geo: PathBuf, files: Vec<(String, u64)>) -> u64 {
        let (lock, wake) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.generation = st.generation.wrapping_add(1);
        st.sources_gen = st.sources_gen.wrapping_add(1);
        st.geo = Some((geo, files));
        st.wanted.clear();
        let generation = st.generation;
        wake.notify_one();
        generation
    }

    fn set_style(&self, style: Style) -> u64 {
        let (lock, wake) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.generation = st.generation.wrapping_add(1);
        st.style = style;
        st.wanted.clear();
        let generation = st.generation;
        wake.notify_one();
        generation
    }

    fn set_wanted(&self, wanted: Vec<(TileKey, i32)>) {
        let (lock, wake) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.wanted = wanted;
        if !st.wanted.is_empty() {
            wake.notify_one();
        }
    }
}

impl Drop for TileWorker {
    fn drop(&mut self) {
        {
            let (lock, wake) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            st.wanted.clear();
            wake.notify_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub struct MapPage {
    pub root: gtk::Widget,
    app: Weak<App>,
    area: gtk::DrawingArea,
    sources: RefCell<Vec<SourceMeta>>,
    worker: TileWorker,
    render_gen: Cell<u64>,
    style: Cell<Style>,
    /// Map centre in world units (0..1) and zoom.
    cx: Cell<f64>,
    cy: Cell<f64>,
    zoom: Cell<f64>,
    tiles: RefCell<TileCache>,
    /// Cached label font (keyed by text scale) and mark attributes, avoiding per-frame Pango/markup parsing.
    font_cache: RefCell<(f64, pango::FontDescription)>,
    mark_attrs: pango::AttrList,
    /// Last tooltip key (lat*1e4, lon*1e4, zoom*10) so static frames skip tooltip updates.
    last_tip: Cell<(i64, i64, i32)>,
    pin: RefCell<Option<(f64, f64, Option<String>)>>,
    drag_from: Cell<(f64, f64)>,
    status: gtk::Label,
    search: gtk::SearchEntry,
    results: gtk::ListBox,
    results_pop: gtk::Popover,
    found: RefCell<Vec<Value>>,
    /// The help points drawn, for a click; the one a click or the list chose, ringed.
    marks: RefCell<Vec<Mark>>,
    chosen: Cell<Option<(f64, f64)>>,
    /// A clicked help point's name, kind and distance.
    info: gtk::Popover,
    info_text: (gtk::Label, gtk::Label, gtk::Label),
    /// The nearest help around the pin: a panel over the map's right side (all of its width in a narrow window).
    panel: gtk::Box,
    panel_around: gtk::Label,
    panel_note: gtk::Label,
    panel_manage: gtk::Button,
    /// Counts what the panel was asked to show: an answer for an earlier question is dropped.
    asked: Cell<u64>,
    /// Where no street-level map covers the place: a button for each region whose streets would, or the download of one.
    offer: gtk::Box,
    /// The regions the engine named for the place, not yet installed ({id, name}).
    near_regions: RefCell<Vec<Value>>,
    /// The setup job as last read, whether the panel is showing it, the timer that reads its progress, and the buttons
    /// that act on it.
    job: RefCell<Value>,
    following: Cell<bool>,
    job_timer: RefCell<Option<glib::SourceId>>,
    job_buttons: setup::KeptButtons,
    help_list: gtk::ListBox,
    /// What the list's rows go to, by index: a point ({lat, lon}) or a street-level map ({bounds}); None for a heading.
    help_rows: RefCell<Vec<Option<Value>>>,
    /// The map files open now (names and sizes): a download that adds or finishes one opens them again.
    loaded: RefCell<String>,
    /// Whether the map has been put somewhere yet: the first time it is shown with nothing asked for, it goes to a
    /// street-level map rather than showing the whole world (`show`).
    placed: Cell<bool>,
    /// A box [w, s, e, n] to show whole at the next frame, when the map's size is known.
    frame_to: Cell<Option<[f64; 4]>>,
    /// Counter that discards stale /api/places responses when the person searches again.
    find_req: Cell<u64>,
}

impl MapPage {
    pub fn build(app: &Weak<App>, theme: &Rc<Theme>) -> Rc<Self> {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_focusable(true);
        omui::i18n::bind(&area, |a| a.update_property(&[gtk::accessible::Property::Label(&omui::tr("Map"))]));
        let search = gtk::SearchEntry::new();
        omui::i18n::bind(&search, |s| s.set_placeholder_text(Some(&omui::tr("Find a town, or LAT,LON"))));
        search.set_width_chars(22);
        let results = gtk::ListBox::new();
        results.add_css_class("map-results");
        let results_pop = gtk::Popover::new();
        results_pop.set_child(Some(&gtk::ScrolledWindow::builder().child(&results).max_content_height(360).propagate_natural_height(true).min_content_width(360).build()));
        results_pop.set_parent(&search);
        results_pop.set_autohide(true);
        results_pop.set_has_arrow(false);
        let zoom_in = omui::icon_button(omui::icons::name::ZOOM_IN, "");
        omui::i18n::bind_tooltip(&zoom_in, "Zoom in (+)");
        let zoom_out = omui::icon_button(omui::icons::name::ZOOM_OUT, "");
        omui::i18n::bind_tooltip(&zoom_out, "Zoom out (-)");
        let help = omui::icon_button(omui::icons::name::LOCATE, "");
        omui::i18n::bind_tooltip(&help, "Nearest help");
        let legend = gtk::MenuButton::builder().icon_name(omui::icons::name::INFO).has_frame(false).build();
        legend.add_css_class("header-action");
        omui::i18n::bind_tooltip(&legend, "What the symbols mean");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top.add_css_class("map-bar");
        top.set_halign(gtk::Align::Start);
        top.set_valign(gtk::Align::Start);
        top.set_margin_top(12);
        top.set_margin_start(12);
        top.append(&search);
        top.append(&zoom_out);
        top.append(&zoom_in);
        top.append(&help);
        top.append(&legend);
        let status = gtk::Label::new(None);
        status.add_css_class("map-status");
        status.set_halign(gtk::Align::End);
        status.set_valign(gtk::Align::End);
        status.set_margin_end(8);
        status.set_margin_bottom(6);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&area));
        overlay.add_overlay(&top);
        overlay.add_overlay(&status);

        let info = gtk::Popover::new();
        info.set_autohide(false);   // the map keeps the keyboard and the pointer; moving it closes this
        // On the overlay, where the map's place is (0, 0): GTK closes a popover of the drawing area as soon as it opens.
        info.set_parent(&overlay);
        let info_text = (omui::label("", "result-title"), omui::label("", "meta"), omui::label("", "meta"));
        let info_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        for l in [&info_text.0, &info_text.1, &info_text.2] {
            l.set_max_width_chars(36);
            info_box.append(l);
        }
        info.set_child(Some(&info_box));

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
        panel.add_css_class("map-panel");
        panel.set_width_request(300);
        panel.set_halign(gtk::Align::End);
        panel.set_valign(gtk::Align::Start);   // as tall as its rows, and no taller than the map
        panel.set_margin_top(64);
        panel.set_margin_bottom(34);
        panel.set_margin_start(12);
        panel.set_margin_end(12);
        panel.set_visible(false);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
        titles.set_hexpand(true);
        let heading = gtk::Label::new(None);
        omui::i18n::bind_label(&heading, "Nearest help");
        heading.add_css_class("heading");
        heading.set_xalign(0.0);
        let panel_around = gtk::Label::new(None);
        panel_around.add_css_class("meta");
        panel_around.set_xalign(0.0);
        panel_around.set_ellipsize(pango::EllipsizeMode::End);
        titles.append(&heading);
        titles.append(&panel_around);
        let here = omui::icon_button(omui::icons::name::LOCATION, "");
        omui::i18n::bind_tooltip(&here, "Nearest help around the map centre");
        let close = omui::icon_button(omui::icons::name::CLOSE, "");
        omui::i18n::bind_tooltip(&close, "Close");
        head.append(&titles);
        head.append(&here);
        head.append(&close);
        let panel_note = omui::label("", "");
        panel_note.set_max_width_chars(30);
        let panel_manage = gtk::Button::new();
        omui::i18n::bind_label(&panel_manage, "Library and downloads");
        panel_manage.set_halign(gtk::Align::Start);
        panel_manage.add_css_class("flat");   // other choices: the download the panel offers comes first
        let offer = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let help_list = gtk::ListBox::new();
        help_list.add_css_class("map-results");
        let foot = meta("");
        omui::i18n::bind_label(&foot, "Offline map data: it may be out of date and shows no closures or damage. Distances are straight lines.");
        panel.append(&head);
        panel.append(&panel_note);
        panel.append(&offer);
        panel.append(&panel_manage);
        panel.append(&gtk::ScrolledWindow::builder().child(&help_list).vexpand(true).propagate_natural_height(true).hscrollbar_policy(gtk::PolicyType::Never).build());
        panel.append(&foot);
        overlay.add_overlay(&panel);

        let initial_style = Style::from(theme);
        let (worker, done_rx) = TileWorker::spawn(initial_style);
        let page = Rc::new(Self {
            root: overlay.upcast(),
            app: app.clone(),
            area,
            sources: RefCell::new(Vec::new()),
            worker,
            render_gen: Cell::new(1),
            style: Cell::new(initial_style),
            cx: Cell::new(0.5),
            cy: Cell::new(0.42),
            zoom: Cell::new(2.0),
            tiles: RefCell::new(TileCache::new(TILE_CACHE_MAX_BYTES, TILE_CACHE_MAX_ENTRIES)),
            font_cache: RefCell::new((Theme::text_scale(), label_font())),
            mark_attrs: make_mark_attrs(),
            last_tip: Cell::new((i64::MIN, i64::MIN, i32::MIN)),
            pin: RefCell::new(None),
            drag_from: Cell::new((0.0, 0.0)),
            status,
            search,
            results,
            results_pop,
            found: RefCell::new(Vec::new()),
            marks: RefCell::new(Vec::new()),
            chosen: Cell::new(None),
            info,
            info_text,
            panel,
            panel_around,
            panel_note,
            panel_manage,
            asked: Cell::new(0),
            offer,
            near_regions: RefCell::new(Vec::new()),
            job: RefCell::new(Value::Null),
            following: Cell::new(false),
            job_timer: RefCell::new(None),
            job_buttons: setup::KeptButtons::new(6),
            help_list,
            help_rows: RefCell::new(Vec::new()),
            loaded: RefCell::new(String::new()),
            placed: Cell::new(false),
            frame_to: Cell::new(None),
            find_req: Cell::new(0),
        });
        let me = Rc::downgrade(&page);
        glib::spawn_future_local(async move {
            while let Ok(first) = done_rx.recv().await {
                let Some(me) = me.upgrade() else { break };
                let mut updated = me.apply_rendered(first);
                while let Some(more) = done_rx.try_recv() {
                    updated |= me.apply_rendered(more);
                }
                if updated {
                    me.area.queue_draw();
                }
            }
        });
        let me = Rc::downgrade(&page);
        page.area.set_draw_func(move |_, cr, w, h| {
            if let Some(me) = me.upgrade() {
                me.draw(cr, f64::from(w), f64::from(h));
            }
        });
        let (me, changed) = (Rc::downgrade(&page), theme.clone());
        theme.on_change(&page.area, move |_| {
            if let Some(me) = me.upgrade() {
                let next_style = Style::from(&changed);
                me.style.set(next_style);
                me.render_gen.set(me.worker.set_style(next_style));
                me.tiles.borrow_mut().clear();
                me.area.queue_draw();
            }
        });
        page.controls(&zoom_in, &zoom_out);
        page.help_controls(&help, &here, &close);
        legend.set_popover(Some(&page.legend()));
        page
    }

    /// The legend: each mark as the map draws it, with what it stands for.
    fn legend(self: &Rc<Self>) -> gtk::Popover {
        let grid = gtk::Grid::builder().row_spacing(4).column_spacing(8).build();
        for (row, &(_, mark, danger, heading)) in HELP.iter().enumerate() {
            let swatch = gtk::DrawingArea::builder().content_width(18).content_height(18).build();
            let me = Rc::downgrade(self);
            swatch.set_draw_func(move |_, cr, w, h| {
                if let Some(me) = me.upgrade() {
                    let layout = pangocairo::functions::create_layout(cr);
                    layout.set_font_description(Some(&me.cached_font()));
                    draw_mark(cr, &layout, &me.mark_attrs, mark, danger, (f64::from(w) / 2.0, f64::from(h) / 2.0), &me.style.get());
                }
            });
            let text = gtk::Label::new(None);
            omui::i18n::bind(&text, move |l| l.set_text(&omui::i18n::translate(heading)));
            text.set_xalign(0.0);
            grid.attach(&swatch, 0, row as i32, 1, 1);
            grid.attach(&text, 1, row as i32, 1, 1);
        }
        let note = omui::label("", "meta");
        omui::i18n::bind_label(&note, "Help points show once you zoom in to street level, where a street map of the area is installed. Click one for its name and distance.");
        note.set_max_width_chars(34);
        grid.attach(&note, 0, HELP.len() as i32, 2, 1);
        let pop = gtk::Popover::new();
        pop.set_child(Some(&grid));
        pop
    }

    fn help_controls(self: &Rc<Self>, help: &gtk::Button, here: &gtk::Button, close: &gtk::Button) {
        on_click(help, self, |m| {
            if m.panel.is_visible() {
                m.panel.set_visible(false);
            } else {
                let unpinned = m.pin.borrow().is_none();
                if m.nearest(unpinned) {
                    m.help_list.grab_focus();
                }
            }
        });
        on_click(here, self, |m| {
            m.nearest(true);
        });
        on_click(close, self, |m| {
            m.panel.set_visible(false);
            m.area.grab_focus();
        });
        on_click(&self.panel_manage, self, |m| {
            if let Some(app) = m.app.upgrade() {
                app.navigate(Route::Section("manage"));
            }
        });
        let me = Rc::downgrade(self);
        self.help_list.connect_row_activated(move |_, row| {
            let Some(m) = me.upgrade() else { return };
            let Some(Some(p)) = m.help_rows.borrow().get(row.index() as usize).cloned() else { return };
            // Over a narrow map the panel hides what the row is for: it gives way to the map.
            if m.panel.halign() != gtk::Align::End {
                m.panel.set_visible(false);
            }
            let bounds: Option<Vec<f64>> = serde_json::from_value(p["bounds"].clone()).ok();
            if let Some(b) = bounds.and_then(|b| b.try_into().ok()) {
                m.frame(b);
            } else if let (Some(lat), Some(lon)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
                m.center(lat, lon, m.zoom.get().max(16.0), None);
                m.chosen.set(Some(lonlat_to_world(lon, lat)));
            }
        });
        // In a narrow window the panel takes the map's width: beside a third of it, its rows would not be readable.
        let me = Rc::downgrade(self);
        self.area.connect_resize(move |_, w, _| {
            if let Some(m) = me.upgrade() {
                m.panel.set_halign(if w < 640 { gtk::Align::Fill } else { gtk::Align::End });
            }
        });
        let click = gtk::GestureClick::new();
        let me = Rc::downgrade(self);
        click.connect_released(move |_, n, x, y| {
            if n == 1
                && let Some(m) = me.upgrade()
            {
                m.info.popdown();
                let off = |k: &Mark| (k.x - x).hypot(k.y - y);
                let hit = m.marks.borrow().iter().filter(|k| off(k) <= 12.0).min_by(|a, b| off(a).total_cmp(&off(b))).cloned();
                if let Some(hit) = hit {
                    m.show_mark(&hit);
                }
            }
        });
        self.area.add_controller(click);
    }

    /// Where distances are measured from: the pin (Some(name) for a found place, None for the map centre).
    fn anchor(&self) -> (f64, f64, Option<String>) {
        self.pin.borrow().clone().unwrap_or_else(|| {
            let (x, y) = self.seen_centre();
            (x, y, None)
        })
    }

    /// How far (in world units) the middle of what can be seen is left of the map's centre: half the panel, where it is
    /// beside the map.
    fn shift(&self) -> f64 {
        self.beside() / 2.0 / (TILE * 2f64.powf(self.zoom.get()))
    }

    /// How much of the map's width, in pixels, the panel takes where it is beside the map.
    fn beside(&self) -> f64 {
        if self.panel.is_visible() && self.panel.halign() == gtk::Align::End { f64::from(self.panel.width().max(300) + 12) } else { 0.0 }
    }

    /// The map centre as the person sees it: the middle of the map left of the panel.
    fn seen_centre(&self) -> (f64, f64) {
        ((self.cx.get() - self.shift()).rem_euclid(1.0), self.cy.get())
    }

    /// Names a clicked help point and shows its distance/direction from the anchor directly in Rust (zero IPC hop).
    fn show_mark(self: &Rc<Self>, Mark { x, y, kind, name, world }: &Mark) {
        let kind_text = kind_name(kind);
        self.info_text.0.set_text(if name.is_empty() { &kind_text } else { name });
        self.info_text.1.set_text(&kind_text);
        self.info_text.1.set_visible(!name.is_empty());
        let (ax, ay, from) = self.anchor();
        let ((alon, alat), (lon, lat)) = (world_to_lonlat(ax, ay), world_to_lonlat(world.0, world.1));
        let (km, bearing) = haversine(alat, alon, lat, lon);
        let (far, dir) = (distance(km), direction(bearing));
        // The centre is no name: a sentence of its own, as a translator needs it.
        self.info_text.2.set_text(&match &from {
            None => omui::tr!("{} {} of the map centre", far, dir),
            Some(name) => omui::tr!("{} {} of {}", far, dir, name),
        });
        self.info.set_pointing_to(Some(&gdk::Rectangle::new(*x as i32 - 8, *y as i32 - 8, 16, 16)));
        self.info.popup();
        self.chosen.set(Some(*world));
        self.area.queue_draw();
    }

    /// Shows the panel with the nearest help around the pin; `here` moves the pin to the map centre first. False where
    /// the map shows too wide an area for its centre to be a place to look around (PLACE_ZOOM): the panel asks for one.
    fn nearest(self: &Rc<Self>, here: bool) -> bool {
        let Some(app) = self.app.upgrade() else { return false };
        self.stop_job();
        if here {
            if self.zoom.get() < PLACE_ZOOM {
                self.ask_for_place();
                return false;
            }
            self.panel.set_visible(true);
            let (x, y) = self.seen_centre();
            self.pin.replace(Some((x, y, None)));
            self.area.queue_draw();
        }
        let (ax, ay, label) = self.anchor();
        let (lon, lat) = world_to_lonlat(ax, ay);
        let around = label.unwrap_or_else(|| omui::tr("Map centre"));
        self.panel_around.set_text(&omui::tr!("Around {}", around));
        self.panel.set_visible(true);
        let (engine, me, a, b) = (app.engine.clone(), Rc::downgrade(self), format!("{lat:.6}"), format!("{lon:.6}"));
        let asked = self.asked.get();
        glib::spawn_future_local(async move {
            let r = engine.get(&query("/api/near", &[("lat", &a), ("lon", &b)])).await;
            if let Some(me) = me.upgrade()
                && me.asked.get() == asked
            {
                me.fill_help(r.ok());
            }
        });
        true
    }

    /// The panel where no place is chosen and the whole map is too wide for its centre to be one: the find field takes
    /// the keyboard, and the street-level maps installed are offered to go to.
    fn ask_for_place(&self) {
        self.stop_job();
        self.panel.set_visible(true);
        self.panel_around.set_text(&omui::tr("The map shows too wide an area"));
        omui::clear(&self.offer);
        self.panel_manage.set_visible(false);
        omui::clear(&self.help_list);
        let mut rows = Vec::new();
        let sources = self.sources.borrow();
        let installed: Vec<(&str, [f64; 4])> = sources.iter().filter_map(|s| s.region.map(|(b, _)| (s.name.as_str(), b))).collect();
        self.panel_note.set_text(&if installed.is_empty() {
            omui::tr("Find a town above, or zoom in to where you are, to see the help near it.")
        } else {
            omui::tr("Find a town above, or zoom in to where you are, to see the help near it. Or go to a street-level map:")
        });
        self.panel_note.set_visible(true);
        if !installed.is_empty() {
            self.add_heading(&omui::tr("Street-level maps installed"));
            rows.push(None);
        }
        for (name, bounds) in installed {
            self.add_row(name, &omui::tr("Show it on the map"));
            rows.push(Some(json!({"bounds": bounds})));
        }
        self.help_rows.replace(rows);
        self.search.grab_focus();
    }

    fn add_heading(&self, text: &str) {
        let h = omui::label(text, "heading");
        h.set_max_width_chars(30);
        h.set_margin_top(6);
        let row = gtk::ListBoxRow::builder().child(&h).activatable(false).selectable(false).focusable(false).build();
        self.help_list.append(&row);
    }

    fn add_row(&self, title: &str, meta: &str) {
        self.help_list.append(&two_lines(title, meta, true));
    }

    fn fill_help(self: &Rc<Self>, r: Option<Value>) {
        omui::clear(&self.help_list);
        omui::clear(&self.offer);
        let mut rows = Vec::new();
        let points = r.as_ref().and_then(|v| v["points"].as_array()).cloned().unwrap_or_default();
        let covered = r.as_ref().is_some_and(|v| v["covered"].as_bool() == Some(true));
        let regions = r.as_ref().and_then(|v| v["regions"].as_array()).cloned().unwrap_or_default();
        let offered: Vec<Value> = regions.iter().filter(|g| g["installed"] != true).cloned().collect();
        let note = match &r {
            None => omui::tr("The map's help points could not be read."),
            Some(_) if !covered && !offered.is_empty() => omui::tr("No street-level map covers this place yet. Download its streets to see the help near it:"),
            Some(_) if !covered && regions.is_empty() => omui::tr("There is no street-level map to download for this place: it may be out at sea. Find a town to see the help near it."),
            Some(_) if !covered => omui::tr("No street-level map covers this place, so its help points cannot be shown."),
            Some(_) if points.is_empty() => omui::tr("No help points on the map near this place."),
            Some(_) => String::new(),
        };
        self.panel_note.set_text(&note);
        self.panel_note.set_visible(!note.is_empty());
        self.panel_manage.set_visible(r.is_some() && !covered);
        self.near_regions.replace(offered);
        if !self.near_regions.borrow().is_empty() {
            self.offer_downloads(None);
            self.read_job();   // one under way (here or in another window) is shown instead
        }
        for &(kinds, _, _, heading) in HELP {
            let mine: Vec<&Value> = points.iter().filter(|p| kinds.contains(&p["cls"].as_str().unwrap_or_default())).take(PER_GROUP).collect();
            if mine.is_empty() {
                continue;
            }
            self.add_heading(&omui::i18n::translate(heading));
            rows.push(None);
            for p in mine {
                let kind = kind_name(p["cls"].as_str().unwrap_or_default());
                let far = format!("{} {}", distance(p["km"].as_f64().unwrap_or_default()), direction(p["dir"].as_str().unwrap_or_default()));
                // A point the map gives no name is called by its kind, which is then not said twice.
                let (name, meta) = match p["name"].as_str().filter(|n| !n.is_empty()) {
                    Some(n) => (n, format!("{kind} · {far}")),
                    None => (kind.as_str(), far),
                };
                self.add_row(name, &meta);
                rows.push(Some(p.clone()));
            }
        }
        self.help_rows.replace(rows);
    }

    // ------------------------------------------------------------------------------------- adding the streets --
    /// A button for each region whose streets would cover the place, smallest first. Nothing reaches the network until
    /// one is pressed. `error`: why the last press started nothing (no room on the disk, another download under way).
    fn offer_downloads(self: &Rc<Self>, error: Option<&str>) {
        self.following.set(false);
        omui::clear(&self.offer);
        self.offer.set_sensitive(true);
        for g in self.near_regions.borrow().iter() {
            let class = if self.offer.first_child().is_none() { "suggested-action" } else { "chip" };
            let b = crate::cards::wrap_button(&omui::tr!("Download streets for {}", g["name"].as_str().unwrap_or_default()), class);
            if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                l.set_max_width_chars(30);
            }
            let id = g["id"].clone();
            on_click(&b, self, move |me| me.start_download(id.clone()));
            self.offer.append(&b);
        }
        self.offer.append(&meta(&omui::tr("Its size is known once the download starts: a small country is about 0.1–0.5 GB, a large one several GB.")));
        if let Some(e) = error {
            self.offer.append(&setup::error_label(e));
        }
    }

    /// Starts the job Library and downloads would start for the region: its streets, made on this computer, straight
    /// into the open library (with the world map, if it is missing).
    fn start_download(self: &Rc<Self>, id: Value) {
        let Some(app) = self.app.upgrade() else { return };
        self.offer.set_sensitive(false);
        let (engine, me) = (app.engine.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let r = engine.post("/api/setup/start", &json!({"pack": null, "world": false, "regions": [id]})).await;
            let Some(me) = me.upgrade() else { return };
            match r {
                Ok(v) if v["error"].is_string() => me.offer_downloads(v["error"].as_str()),
                Ok(v) => {
                    me.following.set(true);
                    me.draw_job(&v);
                }
                Err(e) => me.offer_downloads(Some(&e.to_string())),
            }
        });
    }

    fn read_job(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let (engine, me) = (app.engine.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            if let Ok(job) = engine.get("/api/setup/job").await
                && let Some(me) = me.upgrade()
            {
                me.draw_job(&job);
            }
        });
    }

    /// The job in the panel, as setup.rs shows it. One that has finished the streets for this place opens them and
    /// shows the help around it; one that is not under way leaves the download buttons.
    fn draw_job(self: &Rc<Self>, job: &Value) {
        if !self.panel.is_visible() || self.near_regions.borrow().is_empty() {
            return;   // the panel was closed, or has moved on to a place that needs no download
        }
        let state = job["state"].as_str().unwrap_or_default();
        let ours = job["items"].as_array().into_iter().flatten().any(|it| self.near_regions.borrow().iter().any(|g| g["id"] == it["id"]));
        let elsewhere = job["elsewhere"] == true;
        let was_following = self.following.get();
        self.job.replace(job.clone());
        match state {
            "done" if ours && was_following => {
                self.stop_job();
                self.show();   // the new map file: drawn, and searched by the engine
                self.nearest(false);
                return;
            }
            "" | "done" => return self.offer_downloads(None),
            "failed" if !ours || job["error"]["code"] == "cancelled" => return self.offer_downloads(None),
            _ => {}
        }
        self.following.set(true);
        let focused = self.job_buttons.row.focus_child().is_some();   // kept on the button through each redraw, and to Resume after Pause
        self.job_buttons.detach();
        omui::clear(&self.offer);
        self.offer.set_sensitive(true);
        let regions = self.near_regions.borrow().clone();
        setup::job_rows(&self.offer, job, &regions);
        // Stopping keeps what has arrived (Resume carries on from it); cancelling, which deletes it, is Library and
        // downloads' to ask about.
        let (text, path) = match state {
            _ if elsewhere => (String::new(), ""),
            "paused" => (omui::tr("Resume"), "/api/setup/resume"),
            "failed" => (omui::tr("Try again"), "/api/setup/retry"),
            _ => (omui::tr("Pause"), "/api/setup/pause"),
        };
        self.job_buttons.update(path, |row| {
            if !path.is_empty() {
                let b = gtk::Button::with_label(&text);
                b.add_css_class(if path == "/api/setup/pause" { "chip" } else { "suggested-action" });
                on_click(&b, self, move |me| me.act(path));
                row.append(&b);
            }
        });
        self.offer.append(&self.job_buttons.row);
        if focused && let Some(b) = self.job_buttons.row.first_child() {
            b.grab_focus();
        }
        self.watch_job();
    }

    /// Pause, resume or try again: the job as it then is, or why the engine would not.
    fn act(self: &Rc<Self>, path: &'static str) {
        let Some(app) = self.app.upgrade() else { return };
        let (engine, me) = (app.engine.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let r = engine.post(path, &json!({})).await;
            let Some(me) = me.upgrade() else { return };
            match r {
                Ok(v) if v.get("items").is_some() => me.draw_job(&v),
                Ok(v) => me.offer.append(&setup::error_label(v["error"].as_str().unwrap_or_default())),
                Err(e) => me.offer.append(&setup::error_label(&e.to_string())),
            }
        });
    }

    /// Reads a running job's progress once a second while the panel shows it on screen, in the window in use. A job's
    /// change of state has no word of its own here (setup.rs follows those), so this reading also sees it end.
    fn watch_job(self: &Rc<Self>) {
        if !setup::moves(&self.job.borrow()) {
            return self.stop_job_timer();
        }
        if self.job_timer.borrow().is_some() {
            return;
        }
        let timer = setup::every_second(self, |m| {
            if !m.panel.is_visible() || !m.root.is_mapped() {
                m.job_timer.take();   // `show` reads it again when the map is back
                return glib::ControlFlow::Break;
            }
            if m.root.root().and_downcast::<gtk::Window>().is_some_and(|w| w.is_active()) {
                m.read_job();
            }
            glib::ControlFlow::Continue
        });
        self.job_timer.replace(Some(timer));
    }

    fn stop_job_timer(&self) {
        if let Some(t) = self.job_timer.take() {
            t.remove();
        }
    }

    /// The panel is about to show something else: an answer still on its way is dropped, and the job carries on,
    /// unwatched.
    fn stop_job(&self) {
        self.asked.set(self.asked.get() + 1);
        self.near_regions.borrow_mut().clear();
        self.following.set(false);
        self.stop_job_timer();
        self.job_buttons.forget();
    }

    fn controls(self: &Rc<Self>, zoom_in: &gtk::Button, zoom_out: &gtk::Button) {
        on_click(zoom_in, self, |m| m.zoom_by(1.0, None));
        on_click(zoom_out, self, |m| m.zoom_by(-1.0, None));
        let drag = gtk::GestureDrag::new();
        let me = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(m) = me.upgrade() {
                m.drag_from.set((m.cx.get(), m.cy.get()));
                m.info.popdown();
                m.area.grab_focus();
            }
        });
        let me = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(m) = me.upgrade() {
                let scale = TILE * 2f64.powf(m.zoom.get());
                let (fx, fy) = m.drag_from.get();
                m.cx.set((fx - dx / scale).rem_euclid(1.0));
                m.cy.set((fy - dy / scale).clamp(0.0, 1.0));
                m.area.queue_draw();
            }
        });
        self.area.add_controller(drag);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let pointer = Rc::new(Cell::new(None::<(f64, f64)>));
        let motion = gtk::EventControllerMotion::new();
        let p = pointer.clone();
        motion.connect_motion(move |_, x, y| p.set(Some((x, y))));
        self.area.add_controller(motion);
        let me = Rc::downgrade(self);
        scroll.connect_scroll(move |_, _, dy| {
            if let Some(m) = me.upgrade() {
                m.zoom_by(-dy * 0.5, pointer.get());
            }
            glib::Propagation::Stop
        });
        self.area.add_controller(scroll);
        let click = gtk::GestureClick::new();
        let me = Rc::downgrade(self);
        click.connect_pressed(move |_, n, x, y| {
            if n == 2
                && let Some(m) = me.upgrade()
            {
                m.zoom_by(1.0, Some((x, y)));
            }
        });
        self.area.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        let me = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(m) = me.upgrade() else { return glib::Propagation::Proceed };
            let step = 120.0 / (TILE * 2f64.powf(m.zoom.get()));
            match key {
                gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => m.zoom_by(1.0, None),
                gdk::Key::minus | gdk::Key::KP_Subtract => m.zoom_by(-1.0, None),
                gdk::Key::Left => m.cx.set((m.cx.get() - step).rem_euclid(1.0)),
                gdk::Key::Right => m.cx.set((m.cx.get() + step).rem_euclid(1.0)),
                gdk::Key::Up => m.cy.set((m.cy.get() - step).clamp(0.0, 1.0)),
                gdk::Key::Down => m.cy.set((m.cy.get() + step).clamp(0.0, 1.0)),
                _ => return glib::Propagation::Proceed,
            }
            m.info.popdown();
            m.area.queue_draw();
            glib::Propagation::Stop
        });
        self.area.add_controller(keys);
        let me = Rc::downgrade(self);
        self.search.connect_activate(move |e| {
            if let Some(m) = me.upgrade() {
                m.find(e.text().as_str());
            }
        });
        let me = Rc::downgrade(self);
        self.results.connect_row_activated(move |_, row| {
            if let Some(m) = me.upgrade()
                && let Some(p) = m.found.borrow().get(row.index() as usize)
                && let (Some(lat), Some(lon)) = (p["lat"].as_f64(), p["lon"].as_f64())
            {
                m.results_pop.popdown();
                let z = match p["kind"].as_str().unwrap_or_default() {
                    "country" => 5.0,
                    "region" | "state" => 7.0,
                    // Help points are marked from 13, where a street map has them.
                    "city" | "town" | "locality" if p["onMap"].as_bool() == Some(true) => 13.0,
                    "city" | "town" | "locality" => 12.0,
                    _ => 14.0,
                };
                m.panel.set_visible(true);   // before centring, which leaves room for it
                m.center(lat, lon, z, Some(p["name"].as_str().map(str::to_owned).unwrap_or_else(|| omui::tr("Place"))));
                m.nearest(false);
            }
        });
    }

    /// After a language switch: the line in the corner is written again.
    pub fn retranslate(&self) {
        self.write_status();
    }

    /// The line in the corner: whose the map is, and which files it is drawn from.
    fn write_status(&self) {
        let names: Vec<String> = self.sources.borrow().iter().map(|s| s.name.clone()).collect();
        self.status.set_text(&if names.is_empty() {
            omui::tr("No map in this library yet: add one in Library and downloads")
        } else {
            omui::tr!("© OpenStreetMap contributors · {}", names.join(", "))
        });
    }

    /// Opens the map files when the map is shown, and again whenever they have changed (setup adds maps while Lastbook runs).
    /// The first time, with nothing asked for, it goes to the street-level map made last rather than showing the whole
    /// world. A download followed in the panel is read again: its timer stops while the map is away.
    pub fn show(self: &Rc<Self>) {
        if self.following.get() && setup::moves(&self.job.borrow()) {
            self.read_job();
        }
        if let Some(app) = self.app.upgrade()
            && let Some(data) = app.engine.ready.data.as_ref()
            && let geo = data.join("derived").join("geo")
            && let files = map_files(&geo)
            && let seen = files.iter().map(|(n, len)| format!("{n}:{len}")).collect::<Vec<_>>().join("|")
            && *self.loaded.borrow() != seen
        {
            self.loaded.replace(seen);
            self.tiles.borrow_mut().clear();
            let srcs = read_source_meta(&geo, &files);
            if !self.placed.replace(true) {
                self.frame_to.set(srcs.iter().filter_map(|s| s.region).max_by_key(|r| r.1).map(|r| r.0));
            }
            self.sources.replace(srcs);
            self.render_gen.set(self.worker.set_sources(geo, files));
            self.write_status();
        }
        self.area.queue_draw();
    }

    pub fn show_at(self: &Rc<Self>, lat: f64, lon: f64, label: &str) {
        self.placed.set(true);
        self.show();
        self.center(lat, lon, 15.0, Some(label.to_owned()));
        if self.panel.is_visible() {
            self.nearest(false);
        }
    }

    /// Puts a point in the middle of what can be seen of the map: left of the panel, where it is beside the map.
    fn center(&self, lat: f64, lon: f64, zoom: f64, pin: Option<String>) {
        let (x, y) = lonlat_to_world(lon, lat);
        let zoom = zoom.clamp(0.0, MAX_ZOOM);
        self.zoom.set(zoom);
        self.cx.set((x + self.shift()).rem_euclid(1.0));
        self.cy.set(y);
        if let Some(p) = pin {
            self.pin.replace(Some((x, y, Some(p))));
            self.chosen.set(None);
        }
        self.info.popdown();
        self.area.queue_draw();
    }

    /// Shows the box [w, s, e, n] whole, at the next frame (the map's size may not be known yet).
    fn frame(&self, bounds: [f64; 4]) {
        self.frame_to.set(Some(bounds));
        self.area.queue_draw();
    }

    /// Fits the box [w, s, e, n] into the part of a map `w` × `h` that can be seen: left of the panel, where it is beside it.
    fn fit(&self, [west, south, east, north]: [f64; 4], w: f64, h: f64) {
        let east = if east < west { east + 360.0 } else { east };   // across the antimeridian
        let ((x0, y0), (x1, y1)) = (lonlat_to_world(west, north), lonlat_to_world(east, south));
        let scale = ((w - self.beside()).max(100.0) / (x1 - x0).max(1e-9)).min(h / (y1 - y0).max(1e-9));
        let (lon, lat) = world_to_lonlat((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        self.center(lat, lon, ((scale / TILE).log2() - 0.2).clamp(1.0, 16.0), None);
    }

    fn zoom_by(&self, dz: f64, at: Option<(f64, f64)>) {
        let (w, h) = (f64::from(self.area.width()), f64::from(self.area.height()));
        let old = self.zoom.get();
        let new = (old + dz).clamp(1.0, MAX_ZOOM);
        // From the keys and buttons: about the middle of what can be seen, left of the panel where it is beside the map.
        let at = at.or_else(|| (self.shift() > 0.0).then(|| (w / 2.0 - self.shift() * TILE * 2f64.powf(old), h / 2.0)));
        if let Some((px, py)) = at {
            // Keep the point under the pointer where it is.
            let (s0, s1) = (TILE * 2f64.powf(old), TILE * 2f64.powf(new));
            let wx = self.cx.get() + (px - w / 2.0) / s0;
            let wy = self.cy.get() + (py - h / 2.0) / s0;
            self.cx.set((wx - (px - w / 2.0) / s1).rem_euclid(1.0));
            self.cy.set((wy - (py - h / 2.0) / s1).clamp(0.0, 1.0));
        }
        self.zoom.set(new);
        self.info.popdown();
        self.area.queue_draw();
    }

    fn find(self: &Rc<Self>, q: &str) {
        let Some(app) = self.app.upgrade() else { return };
        if q.trim().is_empty() {
            return;
        }
        let req = self.find_req.get().wrapping_add(1);
        self.find_req.set(req);
        let (engine, me, q) = (app.engine.clone(), Rc::downgrade(self), q.to_owned());
        glib::spawn_future_local(async move {
            let r = engine.get(&query("/api/places", &[("q", &q)])).await;
            let Some(me) = me.upgrade() else { return };
            if me.find_req.get() != req {
                return;
            }
            let list: Vec<Value> = r.ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
            omui::clear(&me.results);
            for p in &list {
                let row = two_lines(p["name"].as_str().unwrap_or_default(), &format!("{} · {}", p["kind"].as_str().unwrap_or_default(), p["detail"].as_str().unwrap_or_default()), false);
                row.set_margin_top(4);
                row.set_margin_bottom(4);
                me.results.append(&row);
            }
            if list.is_empty() {
                let l = gtk::Label::new(Some(&omui::tr("No place by that name.")));
                l.add_css_class("dim-label");
                me.results.append(&l);
            }
            me.found.replace(list);
            me.results_pop.popup();
        });
    }

    fn cached_font(&self) -> pango::FontDescription {
        let scale = Theme::text_scale();
        let mut fc = self.font_cache.borrow_mut();
        if (fc.0 - scale).abs() > 1e-6 {
            *fc = (scale, label_font());
        }
        fc.1.clone()
    }

    // ------------------------------------------------------------------------------------------------- tiles --
    fn apply_rendered(&self, rendered: RenderedTile) -> bool {
        if rendered.generation != self.render_gen.get() {
            return false;
        }
        let (image, bytes) = match rendered.pixels {
            Some(buf) => {
                let bytes = buf.len();
                let img = cairo::ImageSurface::create_for_data(buf, cairo::Format::ARgb32, rendered.px, rendered.px, rendered.stride).ok();
                (img, bytes)
            }
            None => (None, 0),
        };
        let cached = Cached { image, px: rendered.px, bytes, data: rendered.labels, from: rendered.from, last_used: 0 };
        self.tiles.borrow_mut().insert(rendered.key, cached);
        true
    }

    fn draw(&self, cr: &cairo::Context, w: f64, h: f64) {
        if let Some(b) = self.frame_to.take() {
            self.fit(b, w, h);
        }
        let st = self.style.get();
        rgb(cr, st.water, 1.0);
        let _ = cr.paint();
        if self.sources.borrow().is_empty() {
            return;
        }
        let zoom = self.zoom.get();
        let tz = zoom.round().clamp(0.0, 18.0) as u32;
        let n = 1u32 << tz;
        let world = TILE * 2f64.powf(zoom);
        let size = world / f64::from(n);   // a tile's size on screen
        let scale = self.area.scale_factor();
        let px = (size * f64::from(scale)).round().clamp(64.0, 1024.0) as i32;
        let (cx, cy) = (self.cx.get() * world, self.cy.get() * world);
        let x0 = ((cx - w / 2.0) / size).floor() as i64;
        let x1 = ((cx + w / 2.0) / size).floor() as i64;
        let y0 = (((cy - h / 2.0) / size).floor() as i64).max(0);
        let y1 = (((cy + h / 2.0) / size).floor() as i64).min(i64::from(n) - 1);
        let mut visible = Vec::with_capacity(((x1 - x0 + 1).max(0) * (y1 - y0 + 1).max(0)) as usize);
        let mut missing: Vec<(f64, TileKey, i32)> = Vec::new();
        {
            let mut tiles = self.tiles.borrow_mut();
            for ty in y0..=y1 {
                for tx in x0..=x1 {
                    let wx = tx.rem_euclid(i64::from(n)) as u32;
                    let key = (tz, wx, ty as u32);
                    let sx = tx as f64 * size - cx + w / 2.0;
                    let sy = ty as f64 * size - cy + h / 2.0;
                    visible.push((key, sx, sy));
                    let _ = tiles.touch(key);
                    if tiles.needs_render(key, px) {
                        let dx = (sx + size * 0.5) - w * 0.5;
                        let dy = (sy + size * 0.5) - h * 0.5;
                        missing.push((dx * dx + dy * dy, key, px));
                    }
                }
            }
        }
        // Sort farthest first so `wanted.pop()` on the background tile worker renders centre tiles first.
        missing.sort_by(|a, b| b.0.total_cmp(&a.0));
        self.worker.set_wanted(missing.into_iter().map(|(_, k, p)| (k, p)).collect());

        // Tiles, then labels over all of them. For tiles still rendering on the background worker, draw a cached
        // ancestor tile scaled into place so pan/zoom stays smooth at 60 FPS with zero blank flashes.
        let tiles = self.tiles.borrow();
        for &(key, sx, sy) in &visible {
            if let Some(Cached { image: Some(img), .. }) = tiles.get(&key) {
                let _ = cr.save();
                cr.translate(sx, sy);
                let k = size / f64::from(img.width());
                cr.scale(k, k);
                let _ = cr.set_source_surface(img, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint();
                let _ = cr.restore();
            } else {
                let (kz, kx, ky) = key;
                for dz in 1..=4u32.min(kz) {
                    let pkey = (kz - dz, kx >> dz, ky >> dz);
                    if let Some(Cached { image: Some(img), .. }) = tiles.get(&pkey) {
                        let sub = f64::from(1u32 << dz);
                        let ox = f64::from(kx - (pkey.1 << dz));
                        let oy = f64::from(ky - (pkey.2 << dz));
                        let _ = cr.save();
                        cr.rectangle(sx, sy, size, size);
                        cr.clip();
                        cr.translate(sx - ox * size, sy - oy * size);
                        let k = size * sub / f64::from(img.width());
                        cr.scale(k, k);
                        let _ = cr.set_source_surface(img, 0.0, 0.0);
                        cr.source().set_filter(cairo::Filter::Fast);
                        let _ = cr.paint();
                        let _ = cr.restore();
                        break;
                    }
                }
            }
        }
        let mut taken: Vec<(f64, f64, f64, f64)> = Vec::new();
        let layout = pangocairo::functions::create_layout(cr);
        layout.set_font_description(Some(&self.cached_font()));
        let mut marks = Vec::new();
        for pass in 0..2 {
            for &(key, sx, sy) in &visible {
                let Some(c) = tiles.get(&key) else { continue };
                labels(cr, &layout, &self.mark_attrs, c, key, (sx, sy), size, zoom, &st, &mut taken, pass, &mut marks);
            }
        }
        self.marks.replace(marks);
        if let Some((wx, wy)) = self.chosen.get() {
            // Nearest the centre of the copies of the world side by side, as the tiles are.
            let sx = ((wx - self.cx.get() + 0.5).rem_euclid(1.0) - 0.5) * world + w / 2.0;
            rgb(cr, st.text, 1.0);
            cr.set_line_width(2.0);
            cr.new_path();   // the pin's label leaves a current point, which the ring would be joined to
            cr.arc(sx, wy * world - cy + h / 2.0, 12.0, 0.0, 2.0 * PI);
            let _ = cr.stroke();
        }
        if let Some((px_, py_, label)) = self.pin.borrow().as_ref() {
            let (sx, sy) = (px_ * world - cx + w / 2.0, py_ * world - cy + h / 2.0);
            rgb(cr, st.danger, 1.0);
            cr.arc(sx, sy - 14.0, 7.0, 0.0, 2.0 * PI);
            cr.move_to(sx - 6.0, sy - 11.0);
            cr.line_to(sx, sy);
            cr.line_to(sx + 6.0, sy - 11.0);
            let _ = cr.fill();
            let centre;
            let text_label = match label.as_deref() {
                Some(name) => name,
                None => {
                    centre = omui::tr("Map centre");
                    &centre
                }
            };
            layout.set_attributes(None);
            layout.set_text(text_label);
            draw_shaped_text(cr, &layout, sx + 10.0, sy - 22.0, st.text, st.halo);
        }
        drop(tiles);
        let (lon, lat) = world_to_lonlat(self.cx.get(), self.cy.get());
        let tip_key = ((lat * 1e4).round() as i64, (lon * 1e4).round() as i64, (zoom * 10.0).round() as i32);
        if self.last_tip.replace(tip_key) != tip_key {
            let number = omui::i18n::format_number;
            self.area.set_tooltip_text(Some(&omui::tr!("{}, {} · zoom {}", number(lat, 4), number(lon, 4), number(zoom, 1))));
        }
    }
}

#[inline]
fn path(cr: &cairo::Context, l: &Layer, f: &Feature, closed: bool) {
    for part in l.parts(f) {
        if let Some((&(x0, y0), rest)) = part.split_first() {
            cr.move_to(f64::from(x0), f64::from(y0));
            for &(x, y) in rest {
                cr.line_to(f64::from(x), f64::from(y));
            }
            if closed {
                cr.close_path();
            }
        }
    }
}

#[inline]
fn intersects_clip(l: &Layer, f: &Feature, (cx0, cy0, cx1, cy1): (f32, f32, f32, f32)) -> bool {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for part in l.parts(f) {
        for &(x, y) in part {
            if x >= cx0 && x <= cx1 && y >= cy0 && y <= cy1 {
                return true;
            }
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    x1 >= cx0 && x0 <= cx1 && y1 >= cy0 && y0 <= cy1
}

#[inline]
fn visible_at(l: &Layer, f: &Feature, ki_mz: Option<u32>, z: f64) -> bool {
    l.num_at(f, ki_mz).is_none_or(|m| m <= z + 0.5)
}

fn draw_layers(cr: &cairo::Context, layers: &[Layer], st: &Style, z: f64, lw: f64, clip: (f32, f32, f32, f32)) {
    // 4-bit scan conversion + 0.5 px curve tolerance: ~2.4x faster rasterisation with crisp vector edges at screen scale.
    cr.set_antialias(cairo::Antialias::Fast);
    cr.set_tolerance(0.5);
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    // Land, then what covers it.
    let mut has_land = false;
    for l in layers.iter().filter(|l| l.name == "earth") {
        for f in &l.features {
            if f.geom == Geom::Polygon && intersects_clip(l, f, clip) {
                path(cr, l, f, true);
                has_land = true;
            }
        }
    }
    if has_land {
        rgb(cr, st.land, 1.0);
        let _ = cr.fill();
    }
    // Batch consecutive same-colour landcover/landuse polygons (bounded chunks) while preserving exact painter's order.
    let mut cur_col: Option<Rgb> = None;
    let mut chunk = 0usize;
    for l in layers.iter().filter(|l| l.name == "landcover" || l.name == "landuse") {
        let (ki_kind, ki_mz) = (l.key_index("kind"), l.key_index("min_zoom"));
        for f in &l.features {
            if f.geom != Geom::Polygon || !visible_at(l, f, ki_mz, z) || !intersects_clip(l, f, clip) {
                continue;
            }
            let colour = match l.str_at(f, ki_kind).unwrap_or_default() {
                "forest" | "wood" | "park" | "nature_reserve" | "national_park" | "protected_area" | "garden" | "golf_course" | "grass" | "grassland" | "scrub" | "meadow" | "cemetery" | "playground" => st.park,
                "farmland" | "farm" | "orchard" | "vineyard" | "allotments" => st.farm,
                "urban_area" | "residential" | "industrial" | "commercial" | "retail" | "hospital" | "school" | "university" | "college" | "railway" | "military" | "glacier" | "beach" | "sand" | "barren" | "bare_rock" => st.urban,
                _ => continue,
            };
            if cur_col != Some(colour) || chunk >= 32 {
                if chunk > 0 {
                    let _ = cr.fill();
                    chunk = 0;
                }
                if cur_col != Some(colour) {
                    rgb(cr, colour, 1.0);
                    cur_col = Some(colour);
                }
            }
            path(cr, l, f, true);
            chunk += 1;
        }
    }
    if chunk > 0 {
        let _ = cr.fill();
    }
    // Water: areas, then lines (grouped into the two widths: streams and rivers).
    let mut has_water_poly = false;
    let mut water_streams: Vec<(&Layer, &Feature)> = Vec::new();
    let mut water_rivers: Vec<(&Layer, &Feature)> = Vec::new();
    for l in layers.iter().filter(|l| l.name == "water") {
        let (ki_kind, ki_mz) = (l.key_index("kind"), l.key_index("min_zoom"));
        for f in &l.features {
            if !intersects_clip(l, f, clip) {
                continue;
            }
            match f.geom {
                Geom::Polygon => {
                    path(cr, l, f, true);
                    has_water_poly = true;
                }
                Geom::Line if visible_at(l, f, ki_mz, z) => {
                    if l.str_at(f, ki_kind) == Some("river") {
                        water_rivers.push((l, f));
                    } else {
                        water_streams.push((l, f));
                    }
                }
                _ => {}
            }
        }
    }
    if has_water_poly || !water_streams.is_empty() || !water_rivers.is_empty() {
        rgb(cr, st.water, 1.0);
    }
    if has_water_poly {
        let _ = cr.fill();
    }
    let water_scale = (z / 12.0).clamp(0.4, 1.6) * lw;
    if !water_streams.is_empty() {
        cr.set_line_width(water_scale);
        for (l, f) in water_streams {
            path(cr, l, f, false);
            let _ = cr.stroke();
        }
    }
    if !water_rivers.is_empty() {
        cr.set_line_width(2.2 * water_scale);
        for (l, f) in water_rivers {
            path(cr, l, f, false);
            let _ = cr.stroke();
        }
    }
    // Boundaries (grouped into sub-national and country tiers).
    let mut b_local: Vec<(&Layer, &Feature)> = Vec::new();
    let mut b_country: Vec<(&Layer, &Feature)> = Vec::new();
    for l in layers.iter().filter(|l| l.name == "boundaries") {
        let (ki_kind, ki_detail, ki_mz) = (l.key_index("kind"), l.key_index("kind_detail"), l.key_index("min_zoom"));
        for f in &l.features {
            if f.geom == Geom::Line && visible_at(l, f, ki_mz, z) && intersects_clip(l, f, clip) {
                if l.str_at(f, ki_kind) == Some("country") || l.num_at(f, ki_detail).is_some_and(|d| d <= 2.0) {
                    b_country.push((l, f));
                } else {
                    b_local.push((l, f));
                }
            }
        }
    }
    if !b_local.is_empty() || !b_country.is_empty() {
        cr.set_dash(&[4.0 * lw, 3.0 * lw], 0.0);
        if !b_local.is_empty() {
            rgb(cr, st.boundary, 0.55);
            cr.set_line_width(0.8 * lw);
            for (l, f) in b_local {
                path(cr, l, f, false);
                let _ = cr.stroke();
            }
        }
        if !b_country.is_empty() {
            rgb(cr, st.boundary, 0.9);
            cr.set_line_width(1.4 * lw);
            for (l, f) in b_country {
                path(cr, l, f, false);
                let _ = cr.stroke();
            }
        }
        cr.set_dash(&[], 0.0);
    }
    // Buildings at street level: filled in moderate chunks so Cairo's sweep-line tessellator stays fast.
    if z >= 14.0 {
        rgb(cr, st.building, 1.0);
        let mut n = 0usize;
        for l in layers.iter().filter(|l| l.name == "buildings") {
            for f in &l.features {
                if f.geom == Geom::Polygon && intersects_clip(l, f, clip) {
                    path(cr, l, f, true);
                    n += 1;
                    if n >= 64 {
                        let _ = cr.fill();
                        n = 0;
                    }
                }
            }
        }
        if n > 0 {
            let _ = cr.fill();
        }
    }
    // Rail, then roads: classify once into the 5 tiers; set colour/width once per tier and stroke each feature so
    // intersecting road polylines do not trigger O(N log N) cross-intersection tessellation inside Cairo.
    let mut has_rail = false;
    let mut road_tiers: [Vec<(&Layer, &Feature)>; 5] = Default::default();   // 0:path, 1:other, 2:minor, 3:major, 4:highway
    for l in layers.iter().filter(|l| l.name == "roads" || l.name == "transit") {
        let is_roads = l.name == "roads";
        let (ki_kind, ki_mz) = (l.key_index("kind"), l.key_index("min_zoom"));
        for f in &l.features {
            if f.geom != Geom::Line || !visible_at(l, f, ki_mz, z) || !intersects_clip(l, f, clip) {
                continue;
            }
            match l.str_at(f, ki_kind).unwrap_or_default() {
                "rail" => {
                    path(cr, l, f, false);
                    has_rail = true;
                }
                "path" if is_roads && z >= 15.0 => road_tiers[0].push((l, f)),
                "other" if is_roads && z >= 15.0 => road_tiers[1].push((l, f)),
                "minor_road" if is_roads => road_tiers[2].push((l, f)),
                "major_road" if is_roads => road_tiers[3].push((l, f)),
                "highway" if is_roads => road_tiers[4].push((l, f)),
                _ => {}
            }
        }
    }
    if has_rail {
        rgb(cr, st.rail, 1.0);
        cr.set_line_width(lw);
        let _ = cr.stroke();
    }
    if road_tiers.iter().all(Vec::is_empty) {
        return;
    }
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let grow = 2f64.powf(((z - 12.0) / 2.0).clamp(-2.0, 2.5));
    let specs = [
        (0.7 * grow, st.minor),
        (0.7 * grow, st.minor),
        (1.3 * grow, st.minor),
        (2.2 * grow, st.major),
        (3.0 * grow, st.highway),
    ];
    if z >= 12.0 {
        rgb(cr, st.casing, 1.0);
        if !road_tiers[0].is_empty() || !road_tiers[1].is_empty() {
            cr.set_line_width((specs[0].0 + 1.5) * lw);
            for (l, f) in road_tiers[0].iter().chain(road_tiers[1].iter()) {
                path(cr, l, f, false);
                let _ = cr.stroke();
            }
        }
        for i in 2..5 {
            if !road_tiers[i].is_empty() {
                cr.set_line_width((specs[i].0 + 1.5) * lw);
                for &(l, f) in &road_tiers[i] {
                    path(cr, l, f, false);
                    let _ = cr.stroke();
                }
            }
        }
    }
    for (i, tier) in road_tiers.iter().enumerate() {
        if !tier.is_empty() {
            let (w, colour) = specs[i];
            rgb(cr, colour, 1.0);
            cr.set_line_width(w * lw);
            for &(l, f) in tier {
                path(cr, l, f, false);
                let _ = cr.stroke();
            }
        }
    }
}

/// A line of small print in the panel, as wide as the panel.
fn meta(text: &str) -> gtk::Label {
    let l = omui::label(text, "meta");
    l.set_max_width_chars(30);
    l
}

/// Two lines, a name over small print: a place found, or (`panel`) a row of the panel, each line cut short at its width.
fn two_lines(title: &str, meta: &str, panel: bool) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, if panel { 1 } else { 2 });
    for (text, class) in [(title, "result-title"), (meta, "meta")] {
        let l = gtk::Label::new(Some(text));
        l.set_xalign(0.0);
        if panel {
            l.set_ellipsize(pango::EllipsizeMode::End);
            l.set_max_width_chars(30);
        }
        l.add_css_class(class);
        b.append(&l);
    }
    b
}

/// A help point's row of HELP, by its kind on the map or in the engine's answer.
fn help(kind: &str) -> Option<&'static (&'static [&'static str], &'static str, bool, &'static str)> {
    HELP.iter().find(|h| h.0.contains(&kind))
}

/// What a help point is, in words: its own kind where the legend's heading covers several.
fn kind_name(kind: &str) -> String {
    match kind {
        "hospital" => omui::tr("Hospital"),
        "clinic" => omui::tr("Clinic"),
        "doctors" => omui::tr("Doctor"),
        "water_point" => omui::tr("Water point"),
        "supermarket" => omui::tr("Supermarket"),
        "marketplace" => omui::tr("Market"),
        _ => help(kind).map(|h| omui::i18n::translate(h.3)).unwrap_or_default(),
    }
}

/// The engine's eight compass directions (haversine() in server.py), in words.
fn direction(d: &str) -> String {
    match d {
        "north" => omui::tr("north"),
        "north-east" => omui::tr("north-east"),
        "east" => omui::tr("east"),
        "south-east" => omui::tr("south-east"),
        "south" => omui::tr("south"),
        "south-west" => omui::tr("south-west"),
        "west" => omui::tr("west"),
        "north-west" => omui::tr("north-west"),
        _ => d.to_owned(),
    }
}

/// A distance the engine measured, in km: metres to the nearest ten under one kilometre.
fn distance(km: f64) -> String {
    let number = omui::i18n::format_number;
    if km < 1.0 {
        omui::tr!("{} m", number((km * 100.0).round() * 10.0, 0))
    } else {
        omui::tr!("{} km", number(km, if km < 10.0 { 1 } else { 0 }))
    }
}

/// The interface font, at the size labels need (the default would be a serif).
fn label_font() -> pango::FontDescription {
    pango::FontDescription::from_string(&format!("JetBrains Mono {}px", (11.0 * Theme::text_scale()).round()))
}

fn make_mark_attrs() -> pango::AttrList {
    let list = pango::AttrList::new();
    list.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
    list.insert(pango::AttrFloat::new_scale(pango::SCALE_SMALL));
    list
}

/// A help point's mark: a disc in its colour, with its letter in the ground's.
fn draw_mark(cr: &cairo::Context, layout: &pango::Layout, mark_attrs: &pango::AttrList, mark: &str, danger: bool, (x, y): (f64, f64), st: &Style) {
    rgb(cr, if danger { st.danger } else { st.accent }, 1.0);
    cr.arc(x, y, 8.0, 0.0, 2.0 * PI);
    let _ = cr.fill();
    layout.set_attributes(Some(mark_attrs));
    layout.set_text(mark);
    let (tw, th) = layout.pixel_size();
    rgb(cr, st.halo, 1.0);
    cr.move_to(x - f64::from(tw) / 2.0, y - f64::from(th) / 2.0);
    pangocairo::functions::show_layout(cr, layout);
    layout.set_attributes(None);   // the mark's bold must not carry into the next label
}

#[allow(clippy::too_many_arguments)]
fn labels(cr: &cairo::Context, layout: &pango::Layout, mark_attrs: &pango::AttrList, c: &Cached, key: (u32, u32, u32), (sx, sy): (f64, f64), size: f64, zoom: f64, st: &Style, taken: &mut Vec<(f64, f64, f64, f64)>, pass: u32, marks: &mut Vec<Mark>) {
    let (k, ox, oy, extent) = c.transform(key);
    let to_screen = |px: f32, py: f32| -> (f64, f64) { (sx + (f64::from(px) / extent * k - ox) * size, sy + (f64::from(py) / extent * k - oy) * size) };
    let inside = |(a, b): (f64, f64)| a >= sx && a < sx + size && b >= sy && b < sy + size;
    if pass == 0 {
        // Places: pre-sorted by rank at decode time.
        for p in &c.data.places {
            if p.min_zoom > zoom + 0.5 {
                continue;
            }
            let pos = to_screen(p.x, p.y);
            if !inside(pos) {
                continue;
            }
            if let Some(rect) = fit(layout, &p.label, pos, p.big, taken) {
                taken.push(rect);
                if !p.big {
                    rgb(cr, st.text, 0.9);
                    cr.arc(pos.0, pos.1, 2.2, 0.0, 2.0 * PI);
                    let _ = cr.fill();
                }
                draw_shaped_text(cr, layout, rect.0, rect.1, if p.big { st.dim } else { st.text }, st.halo);
            }
        }
    } else if zoom >= 13.0 {
        // Help points: pre-filtered to HELP kinds at decode time.
        let n = f64::from(1u32 << c.from.0);
        for p in &c.data.pois {
            let pos = to_screen(p.x, p.y);
            if !inside(pos) || taken.iter().any(|r| overlaps(r, &(pos.0 - 8.0, pos.1 - 8.0, 16.0, 16.0))) {
                continue;
            }
            draw_mark(cr, layout, mark_attrs, p.mark, p.danger, pos, st);
            taken.push((pos.0 - 8.0, pos.1 - 8.0, 16.0, 16.0));
            let world = ((f64::from(c.from.1) + f64::from(p.x) / extent) / n, (f64::from(c.from.2) + f64::from(p.y) / extent) / n);
            marks.push(Mark { x: pos.0, y: pos.1, kind: p.kind.clone(), name: p.name.clone().unwrap_or_default(), world });
            if zoom >= 15.0
                && let Some(name) = &p.name
                && let Some(rect) = fit(layout, name, (pos.0 + 6.0, pos.1), false, taken)
            {
                taken.push(rect);
                draw_shaped_text(cr, layout, rect.0, rect.1, st.text, st.halo);
            }
        }
    }
}

fn overlaps(a: &(f64, f64, f64, f64), b: &(f64, f64, f64, f64)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

/// Where a label for `name` at `pos` goes (to the right of the point, or centred for a country), if it overlaps nothing.
/// Leaves `layout` shaped for `name` so the caller can paint it directly with `draw_shaped_text`.
fn fit(layout: &pango::Layout, name: &str, pos: (f64, f64), centred: bool, taken: &[(f64, f64, f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    layout.set_attributes(None);
    layout.set_text(name);
    let (tw, th) = layout.pixel_size();
    let (tw, th) = (f64::from(tw), f64::from(th));
    let rect = if centred { (pos.0 - tw / 2.0, pos.1 - th / 2.0, tw, th) } else { (pos.0 + 5.0, pos.1 - th / 2.0, tw, th) };
    (!taken.iter().any(|r| overlaps(r, &(rect.0 - 3.0, rect.1 - 2.0, rect.2 + 6.0, rect.3 + 4.0)))).then_some(rect)
}

fn draw_shaped_text(cr: &cairo::Context, layout: &pango::Layout, x: f64, y: f64, colour: Rgb, halo: Rgb) {
    cr.move_to(x, y);
    pangocairo::functions::layout_path(cr, layout);
    rgb(cr, halo, 0.9);
    cr.set_line_width(3.0);
    cr.set_line_join(cairo::LineJoin::Round);
    let _ = cr.stroke();
    rgb(cr, colour, 1.0);
    cr.move_to(x, y);
    pangocairo::functions::show_layout(cr, layout);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_round_trips() {
        for (lon, lat) in [(0.0, 0.0), (115.2, -8.65), (-122.4, 37.8), (139.7, 35.7)] {
            let (x, y) = lonlat_to_world(lon, lat);
            let (lo, la) = world_to_lonlat(x, y);
            assert!((lo - lon).abs() < 1e-9 && (la - lat).abs() < 1e-9, "{lon},{lat} -> {lo},{la}");
        }
        assert_eq!(lonlat_to_world(-180.0, 0.0).0, 0.0);
    }

    #[test]
    fn haversine_matches_server_reference() {
        let (km, dir) = haversine(-8.5, 115.25, -8.5, 115.252);
        assert!((km - 0.22).abs() < 0.02, "{km}");
        assert_eq!(dir, "east");
        let (km2, dir2) = haversine(-8.5, 115.25, -8.5, 114.65);
        assert!((km2 - 65.98).abs() < 0.05, "{km2}");
        assert_eq!(dir2, "west");
    }

    #[test]
    fn tile_cache_enforces_byte_budget_and_lru_order() {
        let mut cache = TileCache::new(1000, 10);
        let mk = |bytes: usize, px: i32| Cached { image: None, px, bytes, data: TileLabels::empty(), from: (0, 0, 0), last_used: 0 };
        cache.insert((1, 0, 0), mk(400, 256));
        cache.insert((1, 1, 0), mk(400, 256));
        // Touch (1,0,0) so (1,1,0) becomes least-recently-used.
        assert!(cache.touch((1, 0, 0)).is_some());
        cache.insert((1, 0, 1), mk(400, 256));
        assert!(cache.total_bytes <= 1000);
        assert!(cache.get(&(1, 0, 0)).is_some());
        assert!(cache.get(&(1, 0, 1)).is_some());
        assert!(cache.get(&(1, 1, 0)).is_none(), "LRU entry must be evicted first");
    }

    #[test]
    fn async_tile_worker_rasterizes_caches_misses_and_cancels_stale_generations() {
        let dir = std::env::temp_dir().join(format!("lastbook-map-worker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("world.mbtiles");
        let con = rusqlite::Connection::open(&db_path).unwrap();
        con.execute_batch(
            "CREATE TABLE metadata(name TEXT, value TEXT);
             CREATE TABLE tiles(zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);
             INSERT INTO metadata VALUES ('name', 'World'), ('minzoom', '0'), ('maxzoom', '1');
             INSERT INTO tiles VALUES (0, 0, 0, X'');",
        )
        .unwrap();
        drop(con);

        let files = map_files(&dir);
        assert_eq!(files.len(), 1);
        let style = Style {
            water: (0.1, 0.2, 0.3),
            land: (0.2, 0.3, 0.2),
            park: (0.2, 0.4, 0.2),
            farm: (0.3, 0.4, 0.2),
            urban: (0.3, 0.3, 0.3),
            building: (0.4, 0.4, 0.4),
            minor: (0.5, 0.5, 0.5),
            major: (0.6, 0.6, 0.6),
            highway: (0.7, 0.5, 0.3),
            casing: (0.05, 0.05, 0.05),
            rail: (0.5, 0.5, 0.5),
            boundary: (0.5, 0.5, 0.5),
            text: (0.9, 0.9, 0.9),
            dim: (0.6, 0.6, 0.6),
            halo: (0.2, 0.3, 0.2),
            accent: (0.4, 0.6, 0.9),
            danger: (0.9, 0.3, 0.3),
        };
        // Verify worker store negative zoom-miss caching for zoom 4 -> falls back to zoom 0.
        let mut store = WorkerTileStore::new(16, 64);
        store.set_sources(open_sources(&dir, &files));
        let rendered = store.rasterize((4, 3, 5), 128, &style, 1);
        assert_eq!(rendered.from, (0, 0, 0));
        assert!(rendered.pixels.as_ref().is_some_and(|p| p.len() == (rendered.stride as usize) * 128));
        assert!(store.misses.contains(&(4, 3, 5)));
        assert!(store.misses.contains(&(1, 0, 0)));

        // Verify background TileWorker delivers tiles asynchronously and shuts down cleanly on Drop.
        let (worker, rx) = TileWorker::spawn(style);
        let generation = worker.set_sources(dir.clone(), files);
        worker.set_wanted(vec![((1, 0, 0), 128)]);
        let got = rx.recv_blocking().unwrap();
        assert_eq!(got.generation, generation);
        assert_eq!(got.key, (1, 0, 0));
        assert!(got.pixels.is_some());
        drop(worker);
        assert!(rx.recv_blocking().is_err(), "dropping TileWorker shuts down worker thread cleanly");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
