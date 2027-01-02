// SPDX-License-Identifier: MIT
//! Rust read-only CLI fast-path: answers `search` (and `search --serve`), `place` (including `--nearby`), `status`,
//! `guide`, `read`, `page`, and `open` directly over `search.sqlite`, `world-places.sqlite`, `regions-*.mbtiles`,
//! `catalog.json`, and PDFium — lazily booting Python (`app/cli.py`) only for ZIM encyclopedias, Recall semantic search,
//! Setup staged switches, map offers, `transcript`, and `index`.

use std::{
    collections::{HashMap, HashSet},
    ffi::{c_int, c_ulong},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::symlink,
        io::AsRawFd,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};

use crate::{
    engine::engine_script,
    map::{haversine, lonlat_to_world, world_to_lonlat},
    mvt::{self, Geom},
    pdf,
};

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 0x0001;
const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
const LOCK_UN: c_int = 8;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn flock(fd: c_int, operation: c_int) -> c_int;
    fn getuid() -> u32;
    fn setsid() -> c_int;
}

const DATA_NAME: &str = "LastbookData";
const READ_FIRST: usize = 4;
const SERVE_LINE: usize = 65536;
const PAGE_WIDTH_MIN: i32 = 160;
const PAGE_WIDTH_MAX: i32 = 4096;
const PLACES_VERSION: u32 = 2;
const SOURCES_MOST: usize = 50;
const SOURCES_TEXT: usize = 300;
const FULL_KM: f64 = 35.0;
const NEAR_KM: f64 = FULL_KM * 4.0;
const EARTH_KM: f64 = 6371.0;

const ROUTES: &[&str] = &["read", "wiki", "watch", "guide", "web", "search", "shelf", "map", "section", "manage", "chat"];
const TOPIC_ORDER: &[&str] = &[
    "hurt", "disaster", "water", "shelter", "food", "power", "sanitation", "comms", "health", "grow", "preserve", "repair", "energy", "land",
];

const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "can", "do", "does", "for", "from", "get", "got", "have", "help", "how", "i", "if",
    "in", "into", "is", "it", "its", "me", "my", "need", "no", "not", "of", "on", "or", "our", "please", "should", "so", "some", "that", "the",
    "their", "them", "then", "there", "these", "they", "this", "to", "up", "us", "was", "we", "what", "when", "where", "which", "who", "why",
    "will", "with", "without", "you", "your",
];

const HELP_KINDS: &[(&str, &str)] = &[
    ("beach", "Beach"),
    ("bicycle_shop", "Bicycle shop"),
    ("camp_site", "Campsite"),
    ("car_repair", "Car repair"),
    ("chemist", "Drugstore / toiletries shop (may not sell medicines)"),
    ("clinic", "Clinic"),
    ("college", "College"),
    ("community_centre", "Community centre"),
    ("convenience", "Convenience store"),
    ("courthouse", "Courthouse"),
    ("dentist", "Dentist"),
    ("doctors", "Doctor"),
    ("doityourself", "Hardware / DIY store"),
    ("drinking_water", "Drinking water tap"),
    ("fire_station", "Fire station"),
    ("fountain", "Fountain (not necessarily drinkable)"),
    ("fuel", "Fuel station"),
    ("garden_centre", "Garden centre"),
    ("hardware", "Hardware store"),
    ("hospital", "Hospital"),
    ("kindergarten", "Kindergarten"),
    ("library", "Library"),
    ("nursing_home", "Care home"),
    ("park", "Park"),
    ("pharmacy", "Pharmacy"),
    ("police", "Police"),
    ("post_office", "Post office"),
    ("school", "School"),
    ("shelter", "Roofed shelter (a bus or rain shelter, hut or post: not an emergency shelter)"),
    ("spring", "Spring (untested)"),
    ("supermarket", "Supermarket"),
    ("toilet", "Public toilet"),
    ("town_hall", "Town hall"),
    ("university", "University"),
    ("veterinary", "Vet"),
];

fn help_label(cls: &str) -> Option<&'static str> {
    HELP_KINDS.iter().find(|(k, _)| *k == cls).map(|(_, v)| *v)
}

fn tile_kinds(cls: &str) -> &'static [&'static str] {
    match cls {
        "drinking_water" => &["drinking_water", "water_point"],
        "toilet" => &["toilets"],
        "town_hall" => &["townhall"],
        "bicycle_shop" => &["bicycle"],
        _ => &[],
    }
}

fn syn_for(w: &str) -> &'static [&'static str] {
    match w {
        "cut" => &["wound", "wounds", "laceration", "bleeding"],
        "cuts" => &["wound", "wounds", "laceration"],
        "bleed" => &["bleeding", "haemorrhage", "hemorrhage"],
        "bleeding" => &["haemorrhage", "hemorrhage", "blood loss"],
        "blood" => &["bleeding"],
        "burn" => &["burns", "scald"],
        "burned" | "burnt" => &["burns"],
        "broken" => &["fracture", "fractures"],
        "bone" => &["fracture", "bones"],
        "sprain" => &["sprains", "strain", "twisted"],
        "poop" => &["faeces", "feces", "excreta", "latrine"],
        "pee" => &["urine"],
        "toilet" => &["latrine", "toilets", "sanitation", "excreta"],
        "sewage" => &["sewer", "wastewater", "excreta"],
        "trash" => &["garbage", "refuse", "waste", "rubbish"],
        "garbage" => &["refuse", "waste", "rubbish"],
        "purify" => &["purification", "disinfect", "disinfection", "treatment"],
        "clean" => &["disinfect", "safe"],
        "drinking" => &["potable", "drinking"],
        "filter" => &["filtration", "filters"],
        "bleach" => &["chlorine", "hypochlorite"],
        "blackout" => &["outage", "power outage"],
        "outage" => &["blackout"],
        "electricity" => &["electric", "power"],
        "power" => &["electricity", "outage"],
        "light" => &["lighting", "flashlight", "lantern"],
        "flashlight" => &["torch", "lantern"],
        "generator" => &["generators"],
        "solar" => &["photovoltaic", "pv"],
        "battery" => &["batteries"],
        "cook" => &["cooking", "stove"],
        "cooking" => &["stove", "cook"],
        "stove" => &["stoves", "cooking"],
        "fridge" => &["refrigerator", "refrigerated"],
        "spoiled" => &["spoilage", "unsafe food"],
        "rotten" => &["spoilage", "spoiled"],
        "canning" => &["canned", "canner"],
        "pickle" => &["pickling", "pickled"],
        "cold" => &["hypothermia", "cold weather", "winter"],
        "freezing" => &["hypothermia", "frostbite"],
        "hot" => &["heat"],
        "heat" => &["heat stroke", "heat exhaustion", "hyperthermia", "extreme heat"],
        "heatstroke" => &["heat stroke"],
        "smoke" => &["air quality", "wildfire smoke"],
        "quake" => &["earthquake"],
        "earthquake" => &["earthquakes", "seismic"],
        "flood" => &["flooding", "floods"],
        "tsunami" => &["tsunamis"],
        "fire" => &["fires", "wildfire"],
        "wildfire" => &["wildfires", "fire"],
        "baby" => &["newborn", "infant", "babies"],
        "pregnant" => &["pregnancy"],
        "birth" => &["childbirth", "labor", "delivery"],
        "kid" => &["child", "children"],
        "kids" => &["children", "child"],
        "old" => &["elderly", "older"],
        "fever" => &["temperature", "fevers"],
        "diarrhea" => &["diarrhoea", "dehydration"],
        "diarrhoea" => &["diarrhea"],
        "vomit" | "puke" => &["vomiting"],
        "sick" => &["illness", "disease"],
        "medicine" => &["medicines", "drugs", "medication"],
        "pills" => &["medicines", "tablets", "medication"],
        "painkiller" => &["analgesic", "paracetamol", "pain"],
        "heart" => &["cardiac", "heart attack"],
        "cpr" => &["resuscitation", "chest compressions"],
        "choking" => &["choke", "airway"],
        "unconscious" => &["unresponsive", "recovery position"],
        "bite" => &["bites"],
        "snake" => &["snakebite", "snakes"],
        "sting" => &["stings"],
        "allergic" => &["allergy", "anaphylaxis"],
        "infection" => &["infected", "infections"],
        "teeth" => &["tooth", "dental"],
        "tooth" => &["teeth", "dental"],
        "stress" => &["anxiety", "mental health"],
        "depressed" => &["depression"],
        "grow" => &["growing", "planting", "garden"],
        "garden" => &["gardening", "vegetable"],
        "seeds" => &["seed", "seed saving"],
        "plant" => &["planting", "sowing"],
        "soil" => &["compost", "soils"],
        "potato" => &["potatoes"],
        "potatoes" => &["potato"],
        "chickens" => &["poultry", "hens"],
        "chicken" => &["poultry"],
        "goat" => &["goats"],
        "bees" => &["beekeeping", "honey bee"],
        "radio" => &["radios", "amateur radio", "ham"],
        "ham" => &["amateur radio"],
        "phone" => &["telephone", "cell phone", "mobile"],
        "map" => &["maps", "navigation"],
        "compass" => &["navigation", "bearing"],
        "lost" => &["navigation", "lost"],
        "shelter" => &["shelters", "sheltering"],
        "tent" => &["tents", "tarp", "shelter"],
        "warm" => &["warmth", "heating", "insulation"],
        "fix" => &["repair", "repairs"],
        "repair" => &["repairs", "maintenance"],
        "engine" => &["engines", "small engine"],
        "weld" => &["welding"],
        "wood" => &["woodworking", "timber", "lumber"],
        "knife" => &["knives", "sharpening"],
        "sharpen" => &["sharpening"],
        "knot" => &["knots"],
        "rope" => &["ropes", "knots"],
        "pump" => &["pumps"],
        "well" => &["wells", "borehole"],
        "rain" => &["rainwater"],
        "gas" => &["natural gas", "propane", "gas leak"],
        "leak" => &["leaks", "leaking"],
        "carbon" => &["monoxide"],
        "co" => &["carbon monoxide"],
        "mold" => &["mould"],
        "rats" => &["rodents", "rodent"],
        "mosquito" => &["mosquitoes"],
        _ => &[],
    }
}

enum FastResult {
    Exit(i32),
    /// Hand off to Python `app/cli.py`.
    Fallback,
}

/// Attempts to answer a CLI invocation directly in Rust. Returns `Some(exit_code)` when handled, or `None` to fall back
/// to Python `app/cli.py` (ZIM, Recall semantic search, Setup staged switch, map offers, `index`, `transcript`,
/// or argument parse errors).
pub fn try_run(args: &[String]) -> Option<i32> {
    if std::env::var_os("LASTBOOK_NO_FAST_CLI").is_some() {
        return None;
    }
    match run_inner(args) {
        FastResult::Exit(code) => Some(code),
        FastResult::Fallback => None,
    }
}

fn fail(msg: &str) -> FastResult {
    eprintln!("lastbook: {msg}");
    FastResult::Exit(1)
}

// --------------------------------------------------------------------------------------------------- paths & library --
fn app_root() -> PathBuf {
    let script = engine_script();
    // `<root>/app/engine_pipe.py` -> `<root>`
    script.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/usr/lib/lastbook-for-omarchy"))
}

fn version_string() -> String {
    fs::read_to_string(app_root().join("VERSION")).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn app_folders() -> (PathBuf, PathBuf) {
    let home = home_dir();
    let cfg = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".config")).join("Lastbook");
    let data = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".local/share")).join("Lastbook");
    (cfg, data)
}

fn cache_dir() -> PathBuf {
    let home = home_dir();
    std::env::var_os("XDG_CACHE_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".cache")).join("Lastbook")
}

fn remembered_library(cfg: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(cfg.join("settings.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("library")?.as_str().map(PathBuf::from)
}

fn writable(folder: &Path) -> bool {
    let probe = folder.join(format!(".lastbook-probe-{}.tmp", std::process::id()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn folder_label(folder: &Path) -> String {
    folder.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| folder.display().to_string())
}

fn check_library(folder: &Path) -> Result<PathBuf, String> {
    for cand in [folder.to_path_buf(), folder.join(DATA_NAME)] {
        if cand.join("library-data").join("catalog.json").is_file() {
            if writable(&cand) {
                return Ok(cand);
            }
            return Err(format!(
                "Lastbook cannot save in “{}”. Move the LastbookData folder somewhere you can save to, then choose it there. Try: lastbook --data /path/to/LastbookData status",
                folder_label(&cand)
            ));
        }
    }
    Err(format!(
        "“{}” is not a Lastbook library. Choose the folder called LastbookData, inside the library you unzipped. Try: lastbook --data /path/to/LastbookData status",
        folder_label(folder)
    ))
}

fn link_library(data_root: &Path, library_data_dir: &Path) {
    let (_, app_data) = app_folders();
    let link = app_data.join("library");
    if let Ok(m) = fs::symlink_metadata(&link) {
        if !m.file_type().is_symlink() {
            return;
        }
        if fs::read_link(&link).is_ok_and(|t| t == library_data_dir) {
            return;
        }
    }
    let _ = fs::create_dir_all(&app_data);
    let tmp = app_data.join(format!(".library.{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    if symlink(library_data_dir, &tmp).is_ok() {
        let _ = fs::rename(&tmp, &link);
    }
    let _ = data_root;
}

enum ResolvedLibrary {
    Ok(PathBuf),
    Failed(String),
    Fallback,
}

/// The library chosen, or the app's own when none was: one that is away is never replaced by another.
fn own_library(chosen: Option<&Path>, app_data: &Path) -> Result<PathBuf, String> {
    check_library(&chosen.map_or_else(|| app_data.join(DATA_NAME), Path::to_path_buf))
}

fn resolve_library(given: Option<&str>) -> ResolvedLibrary {
    let (cfg, app_data) = app_folders();
    let env_data = std::env::var("LASTBOOK_DATA").ok().filter(|s| !s.is_empty());
    let named = given.map(str::to_owned).or(env_data);
    if let Some(ref d) = named {
        return match check_library(Path::new(d)) {
            Ok(found) => ResolvedLibrary::Ok(fs::canonicalize(&found).unwrap_or(found)),
            Err(why) => ResolvedLibrary::Failed(why),
        };
    }
    let rem = remembered_library(&cfg);
    let checked = own_library(rem.as_deref(), &app_data);
    if let Ok(found) = &checked {
        let resolved = fs::canonicalize(found).unwrap_or_else(|_| found.clone());
        link_library(&resolved, &resolved.join("library-data"));
        return ResolvedLibrary::Ok(resolved);
    }
    // Staged setup switch waiting: let Python `first_library` apply it.
    if cfg.join("pending.json").exists() {
        return ResolvedLibrary::Fallback;
    }
    if let (Some(r), Err(why)) = (rem, checked) {
        if r.exists() {
            return ResolvedLibrary::Failed(why);
        }
        return ResolvedLibrary::Failed(format!(
            "The library folder {} is not there (is its disk disconnected?). Connect it, or run `lastbook` to choose another. Try: lastbook --data /path/to/LastbookData status",
            r.display()
        ));
    }
    ResolvedLibrary::Failed("No library yet: run `lastbook` to set one up. Try: lastbook --data /path/to/LastbookData status".into())
}

fn recall_socket() -> PathBuf {
    if let Ok(p) = std::env::var("LASTBOOK_RECALL_SOCKET")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    let run = std::env::var("XDG_RUNTIME_DIR").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("/run/user/{}", unsafe { getuid() }));
    PathBuf::from(run).join("recall-for-omarchy.sock")
}

fn recall_installed_in(path: Option<&std::ffi::OsStr>, home: &Path, cfg: &Path, socket: &Path) -> bool {
    if socket.exists() {
        return true;
    }
    if let Some(path) = path {
        for dir in std::env::split_paths(path) {
            if dir.join("recall").is_file() {
                return true;
            }
        }
    }
    home.join(".local/bin/recall").is_file()
        || cfg.join("systemd/user/recall-for-omarchy.service").exists()
        || Path::new("/usr/lib/recall-for-omarchy").exists()
        || Path::new("/usr/lib/systemd/user/recall-for-omarchy.service").exists()
}

fn recall_installed() -> bool {
    let home = home_dir();
    let cfg = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let path = std::env::var_os("PATH");
    recall_installed_in(path.as_deref(), &home, &cfg, &recall_socket())
}

fn weather_place() -> Option<(f64, f64)> {
    let path = home_dir().join(".local/state/omarchy/settings/weather.json");
    let text = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    let lat = val.get("latitude")?.as_f64()?;
    let lon = val.get("longitude")?.as_f64()?;
    if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Some((lat, lon))
    } else {
        None
    }
}

fn map_offer_may_fire(geo: &Path) -> bool {
    match std::env::var("LASTBOOK_MAP_OFFER").ok().as_deref() {
        Some("0") => return false,
        Some("1") => return true,
        _ if cfg!(test) => return false, // Tests stay hermetic to host routes/settings, matching cli.rs.
        _ => {}
    }
    let (cfg, _) = app_folders();
    if let Ok(text) = fs::read_to_string(cfg.join("setup.json"))
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text)
        && map.get("map_offer") == Some(&Value::Bool(false))
    {
        return false;
    }
    if let Some((lat, lon)) = weather_place()
        && Regions::open(geo).covers(lat, lon)
    {
        return false;
    }
    // Offline check matching engine/setup/here.py::online() (kernel route tables only, zero network).
    if let Ok(v4) = fs::read_to_string("/proc/net/route") {
        for line in v4.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() > 3
                && cols[1] == "00000000"
                && u32::from_str_radix(cols[3], 16).is_ok_and(|flags| flags & 1 != 0)
            {
                return true;
            }
        }
    }
    if let Ok(v6) = fs::read_to_string("/proc/net/ipv6_route") {
        for line in v6.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() > 9 && cols[0] == "00000000000000000000000000000000" && cols[1] == "00" && cols[9] != "lo" {
                return true;
            }
        }
    }
    false
}

fn zim_names(lib: &Path) -> Vec<String> {
    let dir = lib.join("collections");
    let Ok(rd) = fs::read_dir(&dir) else { return Vec::new() };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".zim") && !name.starts_with('.') && e.path().is_file() {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------------------------------------- catalog --
struct Catalog {
    mtime: Option<(SystemTime, u64)>,
    excl_mtime: Option<(SystemTime, u64)>,
    by_id: HashMap<String, Value>,
    by_path: HashMap<String, String>, // path -> id
    thumbs: HashMap<String, String>,  // video_path -> thumbnail_path
    video_tx: HashMap<String, String>,
    excluded: HashSet<String>,
}

impl Catalog {
    fn load(lib: &Path) -> Result<Self, String> {
        let excl_path = lib.join("video-exclusions.json");
        let excl_mtime = fs::metadata(&excl_path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut excluded = HashSet::new();
        if let Ok(text) = fs::read_to_string(&excl_path)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
            && let Some(obj) = v.get("videos").and_then(Value::as_object)
        {
            for id in obj.keys() {
                excluded.insert(id.clone());
                excluded.insert(format!("metadata-{id}"));
                if let Some(rest) = id.strip_prefix("video-") {
                    excluded.insert(format!("transcript-{rest}"));
                } else {
                    excluded.insert(id.clone());
                }
            }
        }
        let cat_path = lib.join("catalog.json");
        let mtime = fs::metadata(&cat_path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let text = fs::read_to_string(&cat_path).map_err(|_| "The library catalog (library-data/catalog.json) cannot be read: it is damaged or incomplete.".to_owned())?;
        let recs: Vec<Value> = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| match v {
                Value::Array(arr) if arr.iter().all(Value::is_object) => Some(arr),
                _ => None,
            })
            .ok_or_else(|| "The library catalog (library-data/catalog.json) cannot be read: it is damaged or incomplete.".to_owned())?;

        let bad_paths: HashSet<String> = if excluded.is_empty() {
            HashSet::new()
        } else {
            recs.iter()
                .filter(|r| r["id"].as_str().is_some_and(|id| excluded.contains(id)))
                .filter_map(|r| r["path"].as_str().map(str::to_owned))
                .collect()
        };

        let mut by_id = HashMap::with_capacity(recs.len());
        let mut by_path = HashMap::with_capacity(recs.len());
        let mut thumbs = HashMap::new();
        let mut video_tx = HashMap::new();
        for r in recs {
            let Some(id) = r["id"].as_str().map(str::to_owned) else { continue };
            let Some(path) = r["path"].as_str().map(str::to_owned) else { continue };
            if !excluded.is_empty()
                && (excluded.contains(&id)
                    || r["video_id"].as_str().is_some_and(|v| excluded.contains(v))
                    || r["video_path"].as_str().is_some_and(|vp| bad_paths.contains(vp)))
            {
                continue;
            }
            let kind = r["kind"].as_str().unwrap_or_default();
            if kind == "transcript"
                && let Some(vp) = r["video_path"].as_str()
            {
                video_tx.insert(vp.to_owned(), id.clone());
            }
            if kind == "metadata"
                && let (Some(vp), Some(tp)) = (r["video_path"].as_str(), r["thumbnail_path"].as_str())
            {
                thumbs.insert(vp.to_owned(), tp.to_owned());
            }
            by_path.insert(path, id.clone());
            by_id.insert(id, r);
        }
        Ok(Self { mtime, excl_mtime, by_id, by_path, thumbs, video_tx, excluded })
    }

    fn reload_if_changed(&mut self, lib: &Path) {
        let m = fs::metadata(lib.join("catalog.json")).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let em = fs::metadata(lib.join("video-exclusions.json")).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if (m != self.mtime || em != self.excl_mtime)
            && let Ok(fresh) = Self::load(lib)
        {
            *self = fresh;
        }
    }
}

fn contains_word_end(hay: &str, needle: &str) -> bool {
    let bytes = hay.as_bytes();
    let mut start = 0;
    while let Some(pos) = hay[start..].find(needle) {
        let end = start + pos + needle.len();
        let at_end = end >= bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if at_end {
            return true;
        }
        start += pos + 1;
    }
    false
}

fn trust(r: &Value) -> (&'static str, f64) {
    let s = format!("{} {} {}", r["publisher"].as_str().unwrap_or(""), r["collection"].as_str().unwrap_or(""), r["category"].as_str().unwrap_or(""));
    const T0: &[&str] = &[
        "World Health", "ICRC", "IFRC", "Red Cross", "Red Crescent", "Médecins", "Medecins", "MSF", "UNICEF", "UNHCR", "United Nations", "PAHO",
        "Sphere", "St John Ambulance", "CAWST",
    ];
    if T0.iter().any(|p| s.contains(p)) || contains_word_end(&s, "WHO") || contains_word_end(&s, "FAO") {
        return ("International health & humanitarian guidance", 1.5);
    }
    const T1: &[&str] = &["Hesperian", "Where There Is No", "Where Women", "Book for Midwives", "Community Guide to Environmental", "Health Actions", "Workers' Guide"];
    if T1.iter().any(|p| s.contains(p)) {
        return ("Hesperian community health guide", 1.45);
    }
    const T2: &[&str] = &[
        "FEMA", "Ready.gov", "CDC", "Centers for Disease", "EPA", "Environmental Protection", "NOAA", "National Weather", "USDA", "Food Safety",
        "National Park", "USGS", "Department", "Agency", "U.S.", "US Army", "Army", "Navy", "Census", "NIOSH", "OSHA", "NASA", "FAA", "Cal OES",
        "County of", "City of", "Government", "Ministry", "Minister", "Ministèr", "Directorate", "Bureau of", "Civil Protection", "Public Health",
        "Health Service", "Federal",
    ];
    if T2.iter().any(|p| s.contains(p)) || contains_word_end(&s, "NHS") {
        return ("Government guidance", 1.4);
    }
    const T3: &[&str] = &["National Center for Home Food Preservation", "Extension", "University", "UC ", "College", "Agricultural", "Food Hero", "UWyo"];
    if T3.iter().any(|p| s.contains(p)) {
        return ("University / extension service", 1.35);
    }
    if ["MIT", "OpenStax", "OpenCourseWare", "NIST"].iter().any(|p| s.contains(p)) {
        return ("Course or textbook", 1.1);
    }
    if ["Kiwix", "Wikipedia", "Wikibooks", "Appropedia", "MDWiki"].iter().any(|p| s.contains(p)) {
        return ("Community-written encyclopedia", 1.0);
    }
    if ["Coalcracker", "Corporals Corner", "Canterbury", "Primitive Technology", "creator-"].iter().any(|p| s.contains(p)) {
        return ("Hobbyist demonstration video", 0.8);
    }
    if !r["equipment_class"].is_null() && r["equipment_class"] != "" || (!r["model"].is_null() && r["model"] != "") {
        return ("Manufacturer manual (model-specific)", 1.05);
    }
    ("Reference", 1.0)
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "pdf" => "PDF",
        "html" => "Saved web page",
        "video" => "Video",
        "transcript" => "Transcript",
        "pptx" => "Slides",
        "zim" => "Encyclopedia",
        "metadata" => "Video details",
        other => other,
    }
}

fn clean_title(raw: &str) -> String {
    let mut s = raw;
    // Strip leading ^(\d{3}(\s\d+)?)\s+
    let bytes = s.as_bytes();
    if bytes.len() >= 4 && bytes[0].is_ascii_digit() && bytes[1].is_ascii_digit() && bytes[2].is_ascii_digit() {
        let mut i = 3;
        if i < bytes.len() && bytes[i].is_ascii_whitespace() {
            let ws1 = i;
            i += 1;
            let num_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i > num_start && i < bytes.len() && bytes[i].is_ascii_whitespace() {
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                s = &s[i..];
            } else {
                let mut j = ws1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                s = &s[j..];
            }
        }
    }
    if s.len() >= 4 && s[s.len() - 4..].eq_ignore_ascii_case(".pdf") {
        s = &s[..s.len() - 4];
    }
    if s.contains('_') && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
        s.replace('_', " ")
    } else {
        s.to_owned()
    }
}

fn find_year_any(s: &str) -> Option<String> {
    let b = s.as_bytes();
    for i in 0..b.len().saturating_sub(3) {
        if ((b[i] == b'1' && b[i + 1] == b'9') || (b[i] == b'2' && b[i + 1] == b'0')) && b[i + 2].is_ascii_digit() && b[i + 3].is_ascii_digit() {
            return Some(s[i..i + 4].to_owned());
        }
    }
    None
}

fn find_year_title(s: &str) -> Option<String> {
    let b = s.as_bytes();
    for i in 0..b.len().saturating_sub(3) {
        let ok_left = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let ok_right = i + 4 == b.len() || !(b[i + 4].is_ascii_alphanumeric() || b[i + 4] == b'_');
        if ok_left && ok_right && b[i + 3].is_ascii_digit() {
            let is_1950_1999 = b[i] == b'1' && b[i + 1] == b'9' && (b'5'..=b'9').contains(&b[i + 2]);
            let is_2000_2029 = b[i] == b'2' && b[i + 1] == b'0' && (b'0'..=b'2').contains(&b[i + 2]);
            if is_1950_1999 || is_2000_2029 {
                return Some(s[i..i + 4].to_owned());
            }
        }
    }
    None
}

fn year_of(r: &Value) -> Option<String> {
    for k in ["edition", "publication_date", "upload_date"] {
        let v = match &r[k] {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if let Some(y) = find_year_any(&v) {
            return Some(y);
        }
    }
    find_year_title(r["title"].as_str().unwrap_or(""))
}

fn public_record(r: &Value, cat: &Catalog, lib: &Path) -> Value {
    let (t, _) = trust(r);
    let kind = r["kind"].as_str().unwrap_or_default();
    let pages = if !r["pages"].is_null() && r["pages"] != 0 { r["pages"].clone() } else { r["slides"].clone() };
    let mut m = Map::new();
    m.insert("id".into(), r["id"].clone());
    m.insert("title".into(), Value::String(clean_title(r["title"].as_str().unwrap_or(""))));
    m.insert("kind".into(), Value::String(kind.to_owned()));
    m.insert("kindLabel".into(), Value::String(kind_label(kind).to_owned()));
    m.insert("publisher".into(), r["publisher"].clone());
    m.insert("path".into(), r["path"].clone());
    m.insert("pages".into(), pages);
    m.insert("duration".into(), r["duration"].clone());
    m.insert("year".into(), year_of(r).map(Value::String).unwrap_or(Value::Null));
    m.insert("trust".into(), Value::String(t.to_owned()));
    if kind == "video" {
        let vpath = r["path"].as_str().unwrap_or("");
        let thumb = cat.thumbs.get(vpath).filter(|th| lib.join(th).is_file()).cloned();
        m.insert("thumb".into(), thumb.map(Value::String).unwrap_or(Value::Null));
    }
    Value::Object(m)
}

fn head_record(r: &Value, cat: &Catalog, lib: &Path) -> Map<String, Value> {
    let pub_r = public_record(r, cat, lib);
    let mut out = Map::new();
    out.insert("doc_id".into(), r["id"].clone());
    out.insert("title".into(), pub_r["title"].clone());
    out.insert("publisher".into(), pub_r["publisher"].clone());
    out.insert("year".into(), pub_r["year"].clone());
    out.insert("kind".into(), r["kind"].clone());
    out.insert("trust".into(), pub_r["trust"].clone());
    if let Some(enc) = r.get("encyclopedia").filter(|v| !v.is_null() && *v != "") {
        out.insert("encyclopedia".into(), enc.clone());
    }
    if let Some(notes) = r.get("notes").filter(|v| !v.is_null() && *v != "") {
        out.insert("notes".into(), notes.clone());
    }
    out
}

fn library_counts(lib: &Path, cat: &Catalog, zims: &[String]) -> Value {
    let summary: Value = fs::read_to_string(lib.join("summary.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({}));
    let docs = summary.get("resources").cloned().filter(|v| !v.is_null()).unwrap_or_else(|| json!(cat.by_id.len()));
    json!({
        "documents": docs,
        "pdfs": summary.get("pdfs").cloned().unwrap_or(Value::Null),
        "pages": summary.get("pdf_pages").cloned().unwrap_or(Value::Null),
        "web_pages": summary.get("web_pages").cloned().unwrap_or(Value::Null),
        "videos": summary.get("videos").cloned().unwrap_or(Value::Null),
        "encyclopedias": zims.len(),
    })
}

fn safe_cache_stem(raw: &str) -> String {
    let mut s: String = raw.chars().map(|c| if c.is_alphanumeric() || matches!(c, '_' | '.' | '-') { c } else { '_' }).collect();
    while s.contains("..") {
        s = s.replace("..", "__");
    }
    let trimmed = s.trim_start_matches('.');
    if trimmed.is_empty() { "doc".into() } else { trimmed.to_owned() }
}

fn page_texts(lib: &Path, r: &Value) -> Vec<String> {
    let rel = r["text_path"].as_str().map(str::to_owned).unwrap_or_else(|| format!("text/{}.txt", r["id"].as_str().unwrap_or("")));
    let Some(path) = crate::reader::library_text_file(lib, &rel) else { return Vec::new() };
    let Ok(bytes) = fs::read(path) else { return Vec::new() };
    let text = String::from_utf8_lossy(&bytes);
    if text.contains("\n\x0c\n") {
        text.split("\n\x0c\n").map(str::to_owned).collect()
    } else {
        text.split('\x0c').map(str::to_owned).collect()
    }
}

fn collapse_hspaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ' ' || c == '\t' {
            let mut count = 1;
            while matches!(chars.peek(), Some(' ' | '\t')) {
                chars.next();
                count += 1;
            }
            if count >= 2 {
                out.push(' ');
            } else {
                out.push(c);
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_owned()
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    out
}

// ----------------------------------------------------------------------------------------------------- query_groups --
fn is_clinical(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    ["surg", "clinical", "district hospital", "essential drugs", "tuberculosis", "obstetric", "cholera epidemic", "measles epidemic", "anaesth", "war surgery"]
        .iter()
        .any(|p| low.contains(p))
}

fn for_clinicians(r: &Value) -> bool {
    let col = r["collection"].as_str().unwrap_or("");
    let title = r["title"].as_str().unwrap_or("");
    let extra = if col.eq_ignore_ascii_case("low-resource clinical care") { "" } else { col };
    is_clinical(&format!("{title} {extra}"))
}

fn strip_phrase_list(q: &mut String, pats: &[&str]) -> bool {
    let mut matched = false;
    for pat in pats {
        if q.contains(pat) {
            *q = q.replace(pat, " ");
            matched = true;
        }
    }
    matched
}

fn query_groups(raw_q: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let mut q = raw_q.to_lowercase().replace('\u{2019}', "'");
    let mut phrase_groups: Vec<Vec<String>> = Vec::new();
    let add = |pg: &mut Vec<Vec<String>>, gs: &[&[&str]]| {
        for g in gs {
            pg.push(g.iter().map(|s| (*s).to_owned()).collect());
        }
    };
    if strip_phrase_list(
        &mut q,
        &["power cut", "power outage", "power failure", "no power", "no electricity", "lights are out", "light are out", "lights out", "light out", "blackout"],
    ) {
        add(&mut phrase_groups, &[&["outage", "blackout", "power outage"]]);
    }
    if strip_phrase_list(
        &mut q,
        &[
            "phone is dead", "phone was dead", "phone dead", "phone is flat", "phone was flat", "phone flat", "phone is out of battery", "phone was out of battery", "phone out of battery",
            "cell is dead", "cell was dead", "cell dead", "cell is flat", "cell was flat", "cell flat", "cell is out of battery", "cell was out of battery", "cell out of battery",
            "mobile is dead", "mobile was dead", "mobile dead", "mobile is flat", "mobile was flat", "mobile flat", "mobile is out of battery", "mobile was out of battery", "mobile out of battery",
            "dead phone", "flat phone", "dead battery", "flat battery",
        ],
    ) {
        add(&mut phrase_groups, &[&["phone", "phones", "cell phone"], &["charge", "charging", "charger", "power bank"]]);
    }
    if strip_phrase_list(
        &mut q,
        &["water is off", "water off", "water is not working", "water not working", "water is stopped", "water stopped", "tap is off", "tap off", "tap is not working", "tap not working", "tap is stopped", "tap stopped", "no running water", "no water"],
    ) {
        add(&mut phrase_groups, &[&["water"]]);
    }
    if strip_phrase_list(
        &mut q,
        &["toilet is not working", "toilet not working", "toilet is won't flush", "toilet won't flush", "toilet wont flush", "toilet is broken", "toilet broken", "can't flush", "cant flush"],
    ) {
        add(&mut phrase_groups, &[&["latrine", "toilet", "excreta"]]);
    }
    if strip_phrase_list(&mut q, &["heart attack"]) {
        add(&mut phrase_groups, &[&["heart attack", "chest pain"]]);
    }
    if strip_phrase_list(&mut q, &["passed out", "blacked out", "fainted"]) {
        add(&mut phrase_groups, &[&["unconscious", "fainting", "unresponsive"]]);
    }
    if strip_phrase_list(&mut q, &["food went bad", "food gone bad", "food is bad", "spoiled food"]) {
        add(&mut phrase_groups, &[&["spoilage", "food safety"]]);
    }
    if strip_phrase_list(&mut q, &["can't breathe", "cant breathe", "not breathing", "stopped breathing"]) {
        add(&mut phrase_groups, &[&["breathing", "resuscitation", "airway"]]);
    }

    // Tokenize [\w'-]+
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in q.chars() {
        if c.is_alphanumeric() || c == '_' || c == '\'' || c == '-' {
            cur.push(c);
        } else if !cur.is_empty() {
            let trimmed = cur.trim_matches('\'');
            if !trimmed.is_empty() {
                words.push(trimmed.to_owned());
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        let trimmed = cur.trim_matches('\'');
        if !trimmed.is_empty() {
            words.push(trimmed.to_owned());
        }
    }
    let non_stop: Vec<String> = words.iter().filter(|w| !STOP.contains(&w.as_str())).cloned().collect();
    let content_tail = if !non_stop.is_empty() {
        non_stop
    } else if phrase_groups.is_empty() {
        words
    } else {
        Vec::new()
    };
    let mut groups: Vec<Vec<String>> = phrase_groups.clone();
    for w in &content_tail {
        let mut g = vec![w.clone()];
        for &s in syn_for(w) {
            g.push(s.to_owned());
        }
        if w.ends_with('s') && w.chars().count() > 4 {
            let stem = &w[..w.len() - 1];
            if !g.iter().any(|x| x == stem) {
                g.push(stem.to_owned());
            }
        }
        groups.push(g);
    }
    let mut content: Vec<String> = phrase_groups.iter().map(|g| g[0].clone()).collect();
    content.extend(content_tail);
    (content, groups)
}

fn match_expr(groups: &[Vec<String>]) -> String {
    let quote = |t: &str| format!("\"{}\"", t.replace('"', "\"\""));
    groups
        .iter()
        .map(|g| format!("({})", g.iter().map(|t| quote(t)).collect::<Vec<_>>().join(" OR ")))
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn is_fts_syntax_error(msg: &str) -> bool {
    msg.contains("fts5: syntax error") || msg.contains("unterminated string") || msg.contains("no such column") || msg.contains("unknown special query")
}

// ----------------------------------------------------------------------------------------------------- search engine --
fn doc_allowed(cat: &Catalog, kind_filter: &str, doc_id: &str) -> bool {
    let Some(r) = cat.by_id.get(doc_id) else { return false };
    let k = r["kind"].as_str().unwrap_or("");
    if k == "metadata" || k == "zim" {
        return false;
    }
    match kind_filter {
        "any" | "library" => true,
        "manual" => matches!(k, "pdf" | "html" | "pptx"),
        "video" => matches!(k, "video" | "transcript"),
        _ => false,
    }
}

fn resolve_fts_doc<'a>(cat: &'a Catalog, doc_id: &'a str, page: Option<i64>, kind_filter: &str) -> Option<(&'a str, Option<i64>)> {
    let r = cat.by_id.get(doc_id)?;
    let (eff_id, eff_page) = if r["kind"].as_str() == Some("transcript") {
        let vp = r["video_path"].as_str()?;
        let vid = cat.by_path.get(vp)?;
        (vid.as_str(), None)
    } else {
        let p = if r["kind"].as_str() == Some("pdf") { page } else { None };
        (doc_id, p)
    };
    doc_allowed(cat, kind_filter, eff_id).then_some((eff_id, eff_page))
}

struct FtsHit {
    rowid: i64,
    doc_id: String,
    page: Option<i64>,
    expr: String,
}

fn fts_rank_filtered(con: &Connection, cat: &Catalog, groups: &[Vec<String>], limit: usize, kind_filter: &str) -> Result<Vec<FtsHit>, String> {
    let expr = match_expr(groups);
    let mut hits = run_fts_expr(con, cat, &expr, limit, kind_filter)?;
    if hits.len() < 10 && groups.len() > 1 {
        let relaxed = groups.iter().map(|g| format!("({})", match_expr(std::slice::from_ref(g)))).collect::<Vec<_>>().join(" OR ");
        hits.extend(run_fts_expr(con, cat, &relaxed, limit, kind_filter)?);
    }
    Ok(hits)
}

fn run_fts_expr(con: &Connection, cat: &Catalog, expr: &str, limit: usize, kind_filter: &str) -> Result<Vec<FtsHit>, String> {
    let unfiltered = kind_filter == "any" && cat.excluded.is_empty();
    let mut fetch_cap = if unfiltered { limit } else { limit.saturating_mul(4).max(limit) };
    loop {
        let sql = "SELECT rowid, doc_id, page FROM pages WHERE pages MATCH ?1 ORDER BY bm25(pages,0,6,1,1,0,0,1) LIMIT ?2";
        let mut stmt = match con.prepare(sql) {
            Ok(s) => s,
            Err(e) => {
                let msg = e.to_string();
                return if is_fts_syntax_error(&msg) {
                    Ok(Vec::new())
                } else {
                    Err(format!("The keyword index (library-data/search.sqlite) cannot be searched: {msg}."))
                };
            }
        };
        let mut rows = match stmt.query(rusqlite::params![expr, fetch_cap as i64]) {
            Ok(r) => r,
            Err(e) => {
                let msg = e.to_string();
                return if is_fts_syntax_error(&msg) {
                    Ok(Vec::new())
                } else {
                    Err(format!("The keyword index (library-data/search.sqlite) cannot be searched: {msg}."))
                };
            }
        };
        let mut raw_count = 0usize;
        let mut out = Vec::with_capacity(limit.min(256));
        while let Some(row) = rows.next().map_err(|e| format!("The keyword index (library-data/search.sqlite) cannot be read: {e}."))? {
            raw_count += 1;
            let rowid: i64 = row.get(0).unwrap_or(0);
            let doc_id: String = row.get(1).unwrap_or_default();
            let page: Option<i64> = row.get(2).ok();
            if let Some((eff_id, eff_page)) = resolve_fts_doc(cat, &doc_id, page, kind_filter) {
                out.push(FtsHit { rowid, doc_id: eff_id.to_owned(), page: eff_page, expr: expr.to_owned() });
                if out.len() >= limit {
                    return Ok(out);
                }
            }
        }
        if raw_count < fetch_cap || fetch_cap >= 100_000 {
            return Ok(out);
        }
        fetch_cap = fetch_cap.saturating_mul(4).min(100_000);
    }
}

fn fts_snippet(con: &Connection, rowid: i64, expr: &str) -> String {
    con.query_row("SELECT snippet(pages,6,'','',' … ',40) FROM pages WHERE pages MATCH ?1 AND rowid=?2", rusqlite::params![expr, rowid], |r| {
        r.get::<_, String>(0)
    })
    .unwrap_or_default()
}

fn extract_ascii_tokens(s: &str, min_len: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for b in s.bytes() {
        if b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' {
            cur.push(b as char);
        } else if !cur.is_empty() {
            if cur.len() >= min_len {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= min_len {
        out.push(cur);
    }
    out
}

fn round_dp(x: f64, places: u32) -> f64 {
    let f = 10f64.powi(places as i32);
    (x * f).round() / f
}

#[allow(clippy::too_many_arguments)]
fn search_keyword(
    con: &Connection,
    lib: &Path,
    cat: &Catalog,
    q: &str,
    limit: usize,
    kind: &str,
    read_pages: bool,
    scores: bool,
) -> Result<Value, String> {
    let (_content, groups) = query_groups(q);
    let fts_limit = (limit * 4).max(120);
    let kw = if groups.is_empty() { Vec::new() } else { fts_rank_filtered(con, cat, &groups, fts_limit, kind)? };

    // Deduplicate keyword list into RRF ranks (preserving first-seen order).
    let mut rank_order: Vec<(String, Option<i64>)> = Vec::new();
    let mut rank_map: HashMap<(String, Option<i64>), usize> = HashMap::new();
    let mut info_map: HashMap<(String, Option<i64>), (i64, String)> = HashMap::new();
    for hit in kw {
        let key = (hit.doc_id, hit.page);
        if !rank_map.contains_key(&key) {
            let r = rank_order.len() + 1;
            rank_map.insert(key.clone(), r);
            info_map.insert(key.clone(), (hit.rowid, hit.expr));
            rank_order.push(key);
        }
    }

    let ql = q.to_lowercase();
    let qwords: Vec<String> = extract_ascii_tokens(&ql, 3).into_iter().filter(|w| !STOP.contains(&w.as_str())).collect();
    let models: Vec<String> = extract_ascii_tokens(&ql, 3)
        .into_iter()
        .filter(|w| w.bytes().any(|b| b.is_ascii_digit()) && w.bytes().any(|b| b.is_ascii_lowercase()))
        .collect();
    let q_clinical = is_clinical(q);

    type ScoredDoc = (f64, usize, (String, Option<i64>), usize);
    let mut scored: Vec<ScoredDoc> = Vec::with_capacity(rank_order.len());
    for (idx, key) in rank_order.into_iter().enumerate() {
        let Some(r) = cat.by_id.get(&key.0) else { continue };
        let rank = rank_map[&key];
        let rrf_score = 1.0 / (60.0 + rank as f64);
        let (_, weight) = trust(r);
        let mut score = rrf_score * (0.75 + 0.25 * weight);
        if for_clinicians(r) && !q_clinical {
            score *= 0.55;
        }
        let title_model = format!("{} {}", r["title"].as_str().unwrap_or(""), r["model"].as_str().unwrap_or("")).to_lowercase();
        if !models.is_empty() && models.iter().any(|m| title_model.contains(m.as_str())) {
            score *= 3.0;
        } else if !qwords.is_empty() && qwords.iter().filter(|w| title_model.contains(w.as_str())).count() >= (qwords.len() / 2).max(2) {
            score *= 1.3;
        }
        scored.push((score, idx, key, rank));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut per_doc: HashMap<String, usize> = HashMap::new();
    let mut results: Vec<Map<String, Value>> = Vec::with_capacity(limit.min(scored.len()));
    for (score, _, key, rank) in scored {
        if results.len() >= limit {
            break;
        }
        let count = per_doc.entry(key.0.clone()).or_insert(0);
        if *count >= 2 {
            continue;
        }
        *count += 1;
        let r = &cat.by_id[&key.0];
        let pub_r = public_record(r, cat, lib);
        let (rowid, ref expr) = info_map[&key];
        let raw_excerpt = fts_snippet(con, rowid, expr);
        let excerpt: String = collapse_ws(&raw_excerpt).chars().take(900).collect();

        let mut item = Map::new();
        item.insert("doc_id".into(), r["id"].clone());
        item.insert("title".into(), pub_r["title"].clone());
        item.insert("publisher".into(), pub_r["publisher"].clone());
        item.insert("year".into(), pub_r["year"].clone());
        item.insert("kind".into(), r["kind"].clone());
        item.insert("trust".into(), pub_r["trust"].clone());
        item.insert("page".into(), key.1.map(|p| json!(p)).unwrap_or(Value::Null));
        item.insert("excerpt".into(), Value::String(excerpt.clone()));
        item.insert("notes".into(), r["notes"].clone());
        if r["kind"].as_str() == Some("video") {
            item.insert("duration".into(), pub_r["duration"].clone());
            item.insert("thumb".into(), pub_r["thumb"].clone());
        }
        if scores {
            item.insert("found_by".into(), json!({"keyword": rank}));
            item.insert("score".into(), json!(round_dp(score * 1000.0, 2)));
            if !groups.is_empty() {
                let hay = format!("{} {}", r["title"].as_str().unwrap_or(""), excerpt).to_lowercase();
                let matched = groups.iter().filter(|g| g.iter().any(|w| hay.contains(w.as_str()))).count();
                item.insert("word_coverage".into(), json!(round_dp(matched as f64 / groups.len() as f64, 3)));
            }
        }
        results.push(item);
    }

    if read_pages {
        for hit in results.iter_mut().take(READ_FIRST) {
            if hit.get("kind").and_then(Value::as_str) == Some("pdf")
                && let Some(page) = hit.get("page").and_then(Value::as_i64)
                && page >= 1
                && let Some(doc_id) = hit.get("doc_id").and_then(Value::as_str)
                && let Some(rec) = cat.by_id.get(doc_id)
            {
                let texts = page_texts(lib, rec);
                if let Some(raw_page) = texts.get((page - 1) as usize) {
                    let clean = collapse_hspaces(raw_page);
                    if !clean.is_empty() {
                        hit.insert("text".into(), Value::String(clean));
                        hit.remove("excerpt");
                    }
                }
            }
        }
    }

    // Strip None/"" values matching app/cli.py:207.
    let cleaned: Vec<Value> = results
        .into_iter()
        .map(|m| Value::Object(m.into_iter().filter(|(_, v)| !v.is_null() && v != "").collect()))
        .collect();

    let mut out = Map::new();
    out.insert("query".into(), Value::String(q.to_owned()));
    let hit_count = cleaned.len();
    out.insert("results".into(), Value::Array(cleaned));
    if scores {
        out.insert("meaning".into(), Value::Bool(false));
    }
    out.insert("note".into(), Value::String("Matched by words only (search by meaning is not available): use the words a manual would use.".into()));
    if !scores {
        if hit_count == 0 {
            let hint = if kind != "any" {
                format!("No matches (0) for kind={kind}. Retry with manual terminology, drop --kind, or check: lastbook guide")
            } else {
                "No matches (0). Retry with manual terminology (e.g. \"hemorrhage\" for \"bleeding\"), split sub-questions, or check: lastbook guide".into()
            };
            out.insert("hint".into(), Value::String(hint));
        } else if hit_count >= limit {
            out.insert(
                "hint".into(),
                Value::String(format!("Showing {hit_count} results (limit reached); raise --limit N or filter with --kind manual|video|encyclopedia")),
            );
        }
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------------------------------- places & near --
struct RegionDb {
    con: Connection,
    min_zoom: u32,
    max_zoom: u32,
    bounds: Option<[f64; 4]>,
}

struct Regions {
    files: Vec<RegionDb>,
}

impl Regions {
    fn open(geo: &Path) -> Self {
        let mut paths: Vec<PathBuf> = fs::read_dir(geo)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("regions-") && n.ends_with(".mbtiles")))
            .collect();
        paths.sort();
        let mut files = Vec::new();
        for p in paths {
            let Ok(con) = Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) else { continue };
            let _ = con.execute_batch("PRAGMA mmap_size = 67108864;");
            let meta = |k: &str| con.query_row("SELECT value FROM metadata WHERE name=?1", [k], |r| r.get::<_, String>(0)).ok();
            let min_zoom = meta("minzoom").and_then(|v| v.parse().ok()).unwrap_or(9);
            let max_zoom = meta("maxzoom").and_then(|v| v.parse().ok()).unwrap_or(15);
            let bounds = meta("bounds").and_then(|b| {
                let xs: Vec<f64> = b.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                xs.try_into().ok()
            });
            files.push(RegionDb { con, min_zoom, max_zoom, bounds });
        }
        Self { files }
    }

    fn covers(&self, lat: f64, lon: f64) -> bool {
        for f in &self.files {
            if let Some([w, s, e, n]) = f.bounds
                && w <= e
                && !(s - 0.5 <= lat && lat <= n + 0.5 && w - 0.5 <= lon && lon <= e + 0.5)
            {
                continue;
            }
            let (x, y) = tile_xy(lat, lon, f.max_zoom);
            let tms = (1u32 << f.max_zoom) - 1 - y;
            if f.con
                .query_row("SELECT 1 FROM tiles WHERE zoom_level=?1 AND tile_column=?2 AND tile_row=?3", [f.max_zoom, x, tms], |_| Ok(()))
                .is_ok()
            {
                return true;
            }
        }
        false
    }
}

fn tile_xy(lat: f64, lon: f64, zoom: u32) -> (u32, u32) {
    let n = f64::from(1u32 << zoom);
    let (wx, wy) = lonlat_to_world(lon, lat);
    let max_i = (1u32 << zoom) - 1;
    (((wx * n).floor() as i64).clamp(0, i64::from(max_i)) as u32, ((wy * n).floor() as i64).clamp(0, i64::from(max_i)) as u32)
}

fn wrap_lon(d: f64) -> f64 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}

fn geo_span(lat: f64, km: f64) -> (f64, f64) {
    let a = km / EARTH_KM;
    let s = a.sin() / lat.to_radians().cos().max(1e-9);
    let dlon = if a >= std::f64::consts::FRAC_PI_2 || s >= 1.0 { 180.0 } else { s.asin().to_degrees() };
    (a.to_degrees(), dlon)
}

fn near_pois(regions: &Regions, lat: f64, lon: f64, classes: &[String], limit: usize) -> Vec<Value> {
    let limit = limit.clamp(1, 50);
    if regions.files.is_empty() {
        return Vec::new();
    }
    let deepest = regions.files.iter().map(|f| f.max_zoom).max().unwrap_or(15);
    let shallowest = regions.files.iter().map(|f| f.min_zoom).min().unwrap_or(9);

    let mut wanted_tile_kinds: HashSet<String> = HashSet::new();
    for cls in classes {
        let mapped = tile_kinds(cls);
        if mapped.is_empty() {
            wanted_tile_kinds.insert(cls.clone());
        } else {
            for &k in mapped {
                wanted_tile_kinds.insert(k.to_owned());
            }
        }
    }
    type TilePois = Vec<(String, String, f64, f64)>;
    let mut tile_cache: HashMap<(u32, u32, u32), TilePois> = HashMap::new();

    #[derive(Clone)]
    struct Poi {
        cls: String,
        label: String,
        name: String,
        lat: f64,
        lon: f64,
        km: f64,
        dir: &'static str,
    }

    let dedupe = |rows: Vec<Poi>| -> Vec<Poi> {
        let mut kept: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
        let mut out = Vec::new();
        for r in rows {
            if !r.name.is_empty() {
                let entry = kept.entry(r.name.to_lowercase()).or_default();
                if entry.iter().any(|&(y, x)| (r.lat - y).abs() < 0.0007 && (r.lon - x).abs() < 0.0009) {
                    continue;
                }
                entry.push((r.lat, r.lon));
            }
            out.push(r);
        }
        out
    };

    let mut all_out: Vec<Poi> = Vec::new();
    for cls in classes {
        let mapped = tile_kinds(cls);
        let match_kind = |k: &str| if mapped.is_empty() { k == cls } else { mapped.contains(&k) };
        let mut found: HashMap<(String, i64, i64), Poi> = HashMap::new();
        let mut km = NEAR_KM / 64.0;
        let mut read_km = 0.0f64;
        loop {
            let step_drop = ((km / FULL_KM).log2() - 1e-9).ceil().max(0.0) as u32;
            let zoom = shallowest.max(deepest.saturating_sub(step_drop));
            let n = 1u32 << zoom;
            let nf = f64::from(n);
            let (dlat, dlon) = geo_span(lat, km);
            let (ilat, ilon) = if read_km > 0.0 { geo_span(lat, read_km) } else { (-1.0, -1.0) };
            let cols: Vec<u32> = if dlon >= 180.0 {
                (0..n).collect()
            } else {
                let x0 = ((lon - dlon + 180.0) / 360.0 * nf).floor() as i64;
                let x1 = ((lon + dlon + 180.0) / 360.0 * nf).floor() as i64;
                if x1 - x0 + 1 >= i64::from(n) {
                    (0..n).collect()
                } else {
                    (x0..=x1).map(|x| x.rem_euclid(i64::from(n)) as u32).collect()
                }
            };
            let (_, y0) = tile_xy(lat + dlat, lon, zoom);
            let (_, y1) = tile_xy(lat - dlat, lon, zoom);
            let tile_w = 360.0 / nf;

            let mut ring_tiles: Vec<(u32, u32)> = Vec::new();
            let mut missing: Vec<(u32, u32)> = Vec::new();
            for &x in &cols {
                let west = wrap_lon(f64::from(x) / nf * 360.0 - 180.0 - lon);
                let x_in = read_km > 0.0 && -ilon <= west && west + tile_w <= ilon;
                for y in y0..=y1 {
                    let (_, tile_s) = world_to_lonlat(0.0, f64::from(y + 1) / nf);
                    let (_, tile_n) = world_to_lonlat(0.0, f64::from(y) / nf);
                    let y_in = read_km > 0.0 && lat - ilat <= tile_s && tile_n <= lat + ilat;
                    if x_in && y_in {
                        continue;
                    }
                    ring_tiles.push((x, y));
                    if !tile_cache.contains_key(&(zoom, x, y)) {
                        missing.push((x, y));
                    }
                }
            }
            if !missing.is_empty() {
                let mut need_set: HashSet<(u32, u32)> = missing.iter().copied().collect();
                let mut xs: Vec<u32> = missing.iter().map(|&(x, _)| x).collect();
                xs.sort_unstable();
                xs.dedup();
                let mut spans: Vec<(u32, u32)> = Vec::new();
                for x in xs {
                    if let Some(last) = spans.last_mut()
                        && x == last.1 + 1
                    {
                        last.1 = x;
                    } else {
                        spans.push((x, x));
                    }
                }
                let y_min = missing.iter().map(|&(_, y)| y).min().unwrap_or(0);
                let y_max = missing.iter().map(|&(_, y)| y).max().unwrap_or(0);
                let tms_lo = n - 1 - y_max;
                let tms_hi = n - 1 - y_min;
                let (_, lat_south) = world_to_lonlat(0.0, f64::from(y_max + 1) / nf);
                let (_, lat_north) = world_to_lonlat(0.0, f64::from(y_min) / nf);
                for f in &regions.files {
                    if zoom < f.min_zoom || zoom > f.max_zoom || need_set.is_empty() {
                        continue;
                    }
                    if let Some([w, s, e, nb]) = f.bounds
                        && w <= e
                    {
                        if lat_north < s || lat_south > nb {
                            continue;
                        }
                        if !spans.iter().any(|&(c0, c1)| {
                            let east_c = f64::from(c1 + 1) / nf * 360.0 - 180.0;
                            let west_c = f64::from(c0) / nf * 360.0 - 180.0;
                            east_c >= w && west_c <= e
                        }) {
                            continue;
                        }
                    }
                    for &(c0, c1) in &spans {
                        if let Ok(mut stmt) = f.con.prepare(
                            "SELECT tile_column, tile_row, tile_data FROM tiles WHERE zoom_level=?1 AND tile_column BETWEEN ?2 AND ?3 AND tile_row BETWEEN ?4 AND ?5",
                        ) && let Ok(mut rows) = stmt.query([zoom, c0, c1, tms_lo, tms_hi])
                        {
                            while let Ok(Some(row)) = rows.next() {
                                let (Ok(col), Ok(tms_row), Ok(blob)) = (row.get::<_, u32>(0), row.get::<_, u32>(1), row.get::<_, Vec<u8>>(2)) else {
                                    continue;
                                };
                                let xy = (col, n - 1 - tms_row);
                                if !need_set.remove(&xy) {
                                    continue;
                                }
                                let mut decoded_pts = Vec::new();
                                for layer in mvt::decode(&blob).into_iter().filter(|l| l.name == "pois") {
                                    let ext = f64::from(layer.extent);
                                    let ki_kind = layer.key_index("kind");
                                    let ki_name = layer.key_index("name");
                                    for feat in &layer.features {
                                        if feat.geom != Geom::Point {
                                            continue;
                                        }
                                        let Some(kind) = layer.str_at(feat, ki_kind) else { continue };
                                        if !wanted_tile_kinds.contains(kind) {
                                            continue;
                                        }
                                        let Some((px, py)) = layer.first_point(feat) else { continue };
                                        let (nx, ny) = (f64::from(px) / ext, f64::from(py) / ext);
                                        if !(0.0..1.0).contains(&nx) || !(0.0..1.0).contains(&ny) {
                                            continue;
                                        }
                                        let (plon, plat) = world_to_lonlat((f64::from(xy.0) + nx) / nf, (f64::from(xy.1) + ny) / nf);
                                        let name = layer.str_at(feat, ki_name).unwrap_or("").to_owned();
                                        decoded_pts.push((kind.to_owned(), name, round_dp(plon, 6), round_dp(plat, 6)));
                                    }
                                }
                                tile_cache.insert((zoom, xy.0, xy.1), decoded_pts);
                            }
                        }
                    }
                }
                for xy in need_set {
                    tile_cache.insert((zoom, xy.0, xy.1), Vec::new());
                }
            }

            for (x, y) in ring_tiles {
                if let Some(pts) = tile_cache.get(&(zoom, x, y)) {
                    for (kind, name, px, py) in pts {
                        if match_kind(kind) {
                            let dx = wrap_lon(*px - lon).abs();
                            let dy = (*py - lat).abs();
                            if dx <= dlon && dy <= dlat && !(dx <= ilon && dy <= ilat) {
                                let (dist, dir) = haversine(lat, lon, *py, *px);
                                let key = (name.clone(), (*px * 1e5).round() as i64, (*py * 1e5).round() as i64);
                                found.insert(
                                    key,
                                    Poi {
                                        cls: cls.clone(),
                                        label: help_label(cls).unwrap_or(cls).to_owned(),
                                        name: name.clone(),
                                        lat: *py,
                                        lon: *px,
                                        km: dist,
                                        dir,
                                    },
                                );
                            }
                        }
                    }
                }
            }
            let mut within: Vec<Poi> = found.values().filter(|p| p.km <= km).cloned().collect();
            within.sort_by(|a, b| a.km.total_cmp(&b.km));
            within = dedupe(within);
            if within.len() >= limit || km >= NEAR_KM {
                all_out.extend(within);
                break;
            }
            read_km = km;
            km *= 2.0;
        }
    }
    all_out.sort_by(|a, b| a.km.total_cmp(&b.km));
    all_out = dedupe(all_out);
    let mut per: HashMap<String, usize> = HashMap::new();
    let mut res = Vec::new();
    for p in all_out {
        let c = per.entry(p.cls.clone()).or_insert(0);
        if *c < limit {
            *c += 1;
            res.push(json!({
                "cls": p.cls,
                "label": p.label,
                "name": p.name,
                "lat": p.lat,
                "lon": p.lon,
                "km": round_dp(p.km, 2),
                "dir": p.dir,
            }));
        }
    }
    res
}

fn scan_decimal(s: &str) -> Option<(f64, &str)> {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let digits_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return None;
        }
    }
    let val = s[..i].parse::<f64>().ok()?;
    Some((val, &s[i..]))
}

fn parse_point(q: &str) -> Result<Option<(f64, f64)>, &'static str> {
    const ERR: &str = "a point is LAT,LON in decimal degrees: latitude -90 to 90, longitude -180 to 180 (e.g. -8.5069,115.2625). Try: lastbook place \"-8.5069,115.2625\" --nearby hospital";
    let has_letter = q.chars().any(char::is_alphabetic);
    let has_digit = q.chars().any(|c| c.is_ascii_digit());
    if has_letter || !has_digit {
        return Ok(None);
    }
    let s = q.trim();
    let Some((lat, rest)) = scan_decimal(s) else { return Err(ERR) };
    let rest_ws = rest.trim_start();
    let sep_len = rest.len() - rest_ws.len();
    let rest_after_sep = if let Some(r) = rest_ws.strip_prefix(',').or_else(|| rest_ws.strip_prefix(';')) {
        r.trim_start()
    } else if sep_len > 0 {
        rest_ws
    } else {
        return Err(ERR);
    };
    let Some((lon, tail)) = scan_decimal(rest_after_sep) else { return Err(ERR) };
    if !tail.trim().is_empty() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(ERR);
    }
    Ok(Some((lat, lon)))
}

fn fold_ascii(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    for c in t.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == ' ' {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().map(|w| if w == "saint" { "st" } else { w }).collect::<Vec<_>>().join(" ")
}

fn places_current(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else { return false };
    let mut head = [0u8; 64];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    &head[..16] == b"SQLite format 3\0" && u32::from_be_bytes(head[60..64].try_into().unwrap()) >= PLACES_VERSION
}

fn nearest_town(db: &Connection, lat: f64, lon: f64) -> Option<(String, String, f64)> {
    let d = 0.5;
    let wide = lat.to_radians().cos().max(0.05);
    let mut stmt = db
        .prepare("SELECT name, detail, lat, lon FROM place WHERE kind IN ('city','town') AND lat BETWEEN ?1 AND ?2 AND lon BETWEEN ?3 AND ?4")
        .ok()?;
    let rows = stmt
        .query_map([lat - d, lat + d, lon - d / wide, lon + d / wide], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?))
        })
        .ok()?;
    let mut best: Option<(f64, String, String)> = None;
    for row in rows.flatten() {
        let km = (row.2 - lat).hypot((row.3 - lon) * wide) * 111.2;
        if best.as_ref().is_none_or(|b| km < b.0) {
            best = Some((km, row.0, row.1));
        }
    }
    best.filter(|b| b.0 <= 50.0).map(|(km, name, detail)| (name, detail, km))
}

fn format_coord(v: f64) -> String {
    let s = format!("{v:.6}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_owned()
}

fn region_names_map() -> HashMap<String, (String, String)> {
    let root = app_root();
    let candidates = [root.join("setup/map-regions.json"), root.join("packaging/arch/map-regions.json")];
    let mut map = HashMap::new();
    for p in candidates {
        if let Ok(text) = fs::read_to_string(&p)
            && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&text)
        {
            for r in arr {
                if let (Some(id), Some(name)) = (r["id"].as_str(), r["name"].as_str()) {
                    map.insert(id.replace('/', "-"), (id.to_owned(), name.to_owned()));
                }
            }
            break;
        }
    }
    map
}

fn installed_maps(geo: &Path) -> Value {
    let world = geo.join("world.mbtiles").is_file();
    let places = places_current(&geo.join("world-places.sqlite"));
    let by_file = region_names_map();
    let mut paths: Vec<PathBuf> = fs::read_dir(geo)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("regions-") && n.ends_with(".mbtiles")))
        .collect();
    paths.sort();
    let mut regs = Vec::new();
    for p in paths {
        let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let fid = &fname["regions-".len()..fname.len() - ".mbtiles".len()];
        let (id, name) = by_file.get(fid).cloned().unwrap_or_else(|| (fid.to_owned(), fid.to_owned()));
        let bytes = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        regs.push(json!({"id": id, "name": name, "bytes": bytes}));
    }
    json!({"world": world, "places": places, "regions": regs})
}

fn query_places(geo: &Path, q: &str, limit: usize) -> Option<Vec<Value>> {
    let at = parse_point(q).ok()?;
    let db_path = geo.join("world-places.sqlite");
    let db = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok();
    if let Some(ref con) = db {
        let _ = con.execute_batch("PRAGMA mmap_size = 67108864;");
    }
    let mut out: Vec<Map<String, Value>> = if let Some((lat, lon)) = at {
        let detail = db
            .as_ref()
            .and_then(|con| nearest_town(con, lat, lon))
            .map(|(n, d, km)| format!("{km:.0} km from {n}, {d}"))
            .unwrap_or_else(|| "A point given by its coordinates".into());
        let mut m = Map::new();
        m.insert("name".into(), Value::String(format!("{},{}", format_coord(lat), format_coord(lon))));
        m.insert("kind".into(), Value::String("point".into()));
        m.insert("detail".into(), Value::String(detail));
        m.insert("lat".into(), json!(lat));
        m.insert("lon".into(), json!(lon));
        m.insert("source".into(), Value::String("coordinates".into()));
        m.insert("match".into(), Value::String("coordinates".into()));
        vec![m]
    } else if !q.is_ascii() {
        return None; // Non-ASCII NFKD folding -> fall back to Python for exact Unicode parity.
    } else if let Some(ref con) = db {
        search_places_db(con, q, limit)?
    } else {
        Vec::new()
    };
    let regions = Regions::open(geo);
    for p in &mut out {
        let (lat, lon) = (p["lat"].as_f64().unwrap_or(0.0), p["lon"].as_f64().unwrap_or(0.0));
        p.insert("onMap".into(), Value::Bool(regions.covers(lat, lon)));
    }
    Some(out.into_iter().map(Value::Object).collect())
}

fn search_places_db(db: &Connection, q: &str, limit: usize) -> Option<Vec<Map<String, Value>>> {
    let words: Vec<String> = q
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        return Some(Vec::new());
    }
    type PlaceRow = (i64, String, String, String, f64, f64, i64, String);
    let find = |mexpr: &str| -> Vec<PlaceRow> {
        let Ok(mut stmt) = db.prepare(
            "SELECT p.id,p.name,p.kind,p.detail,p.lat,p.lon,p.rank,p.source FROM place_fts f JOIN place p ON p.id=f.rowid \
             WHERE place_fts MATCH ?1 ORDER BY p.rank, bm25(place_fts) LIMIT 200",
        ) else {
            return Vec::new();
        };
        stmt.query_map([mexpr], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
        })
        .ok()
        .map(|it| it.flatten().collect())
        .unwrap_or_default()
    };
    let phrase = format!("\"{}\"", words.iter().map(|w| w.replace('"', "")).collect::<Vec<_>>().join(" "));
    let mut rows: Vec<(PlaceRow, bool)> = find(&format!("name : {phrase}")).into_iter().map(|r| (r, false)).collect();
    let mut full = false;
    let mut word_sets: Vec<Vec<&str>> = vec![words.iter().map(String::as_str).collect()];
    if words.len() > 1 {
        for i in 0..words.len() {
            word_sets.push(words.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, w)| w.as_str()).collect());
        }
    }
    for ws in word_sets {
        if full && ws.len() < words.len() {
            break;
        }
        let m = ws.iter().map(|w| format!("\"{}\"*", w.replace('"', ""))).collect::<Vec<_>>().join(" ");
        let found = find(&m);
        let loosened = ws.len() < words.len();
        if !loosened {
            full = !found.is_empty();
        }
        rows.extend(found.into_iter().map(|r| (r, loosened)));
    }
    if rows.iter().any(|(r, _)| !r.1.is_ascii() || !r.3.is_ascii()) {
        return None; // Non-ASCII candidate names -> let Python do full Unicode NFKD folding.
    }

    let ql = fold_ascii(q);
    let ql_list: Vec<String> = ql.split_whitespace().map(str::to_owned).collect();
    let ql_words: HashSet<&str> = ql_list.iter().map(String::as_str).collect();

    let mut big_ids = Vec::new();
    let mut big_seen = HashSet::new();
    for (r, _) in &rows {
        if r.6 <= 1 && big_seen.insert(r.0) {
            big_ids.push(r.0.to_string());
        }
    }
    let mut known: HashSet<i64> = HashSet::new();
    if !big_ids.is_empty() {
        let sql = format!("SELECT rowid FROM place_fts WHERE place_fts MATCH ?1 AND rowid IN ({})", big_ids.join(","));
        if let Ok(mut stmt) = db.prepare(&sql)
            && let Ok(iter) = stmt.query_map([&phrase], |r| r.get::<_, i64>(0))
        {
            known.extend(iter.flatten());
        }
    }

    let mut folded_name: HashMap<String, String> = HashMap::new();
    rows.sort_by_key(|(r, loosened)| {
        let n = folded_name.entry(r.1.clone()).or_insert_with(|| fold_ascii(&r.1)).clone();
        let detail_folded = fold_ascii(&r.3);
        let mut combined: HashSet<&str> = n.split_whitespace().collect();
        combined.extend(detail_folded.split_whitespace());
        let known_as = known.contains(&r.0) && !ql_words.is_subset(&combined);
        let exact_prefix = ql == n || ql.starts_with(&format!("{n} ")) || known_as;
        (*loosened, !exact_prefix, r.6, !n.starts_with(&ql), r.0)
    });

    let mut seen: HashSet<(String, i64, i64)> = HashSet::new();
    let mut out: Vec<Map<String, Value>> = Vec::new();
    let mut check_alt: Vec<(i64, usize)> = Vec::new();
    for ((row_id, name, kind, detail, lat, lon, _rank, src), loosened) in rows {
        let key = (name.to_lowercase(), (lat * 100.0).round() as i64, (lon * 100.0).round() as i64);
        if !seen.insert(key) {
            continue;
        }
        let mut match_kind = "partial";
        if !loosened {
            let own: Vec<String> = folded_name.get(&name).cloned().unwrap_or_else(|| fold_ascii(&name)).split_whitespace().map(str::to_owned).collect();
            let around_str = fold_ascii(&detail);
            let around: HashSet<&str> = around_str.split_whitespace().collect();
            if ql_list.len() >= own.len()
                && ql_list[..own.len()] == own[..]
                && ql_list[own.len()..].iter().all(|w| around.contains(w.as_str()))
            {
                match_kind = "exact";
            } else if !ql_words.is_subset(&around) {
                check_alt.push((row_id, out.len()));
            }
        }
        let mut item = Map::new();
        item.insert("name".into(), Value::String(name));
        item.insert("kind".into(), Value::String(kind));
        item.insert("detail".into(), Value::String(detail));
        item.insert("lat".into(), json!(lat));
        item.insert("lon".into(), json!(lon));
        item.insert("source".into(), Value::String(src));
        item.insert("match".into(), Value::String(match_kind.into()));
        out.push(item);
        if out.len() >= limit {
            break;
        }
    }
    if !check_alt.is_empty() {
        let ids: Vec<String> = check_alt.iter().map(|(rid, _)| rid.to_string()).collect();
        let sql = format!("SELECT rowid FROM place_fts WHERE place_fts MATCH ?1 AND rowid IN ({})", ids.join(","));
        let expr = format!("detail : \"{}\"", ql_list.join(" "));
        if let Ok(mut stmt) = db.prepare(&sql)
            && let Ok(iter) = stmt.query_map([&expr], |r| r.get::<_, i64>(0))
        {
            let alts: HashSet<i64> = iter.flatten().collect();
            for (rid, idx) in check_alt {
                if alts.contains(&rid) {
                    out[idx].insert("match".into(), Value::String("alternate name".into()));
                }
            }
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------------- GHOST_SOURCES --
fn clip_words(v: &str, most: usize) -> String {
    let collapsed = v.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(most).collect::<String>().trim_end().to_owned()
}

fn source_item(how: &str, id: &str, title: &str, where_: Option<&str>, text: Option<&str>) -> Value {
    let mut m = Map::new();
    m.insert("app".into(), Value::String("lastbook".into()));
    m.insert("id".into(), Value::String(id.to_owned()));
    m.insert("how".into(), Value::String(how.to_owned()));
    m.insert("title".into(), Value::String(clip_words(title, 200)));
    if let Some(w) = where_ {
        let cw = clip_words(w, 120);
        if !cw.is_empty() {
            m.insert("from".into(), Value::String(cw));
        }
    }
    if let Some(t) = text {
        let ct = clip_words(t, SOURCES_TEXT);
        if !ct.is_empty() {
            m.insert("text".into(), Value::String(ct));
        }
    }
    Value::Object(m)
}

fn say_shown(command: &str, out: &Value) {
    let Ok(file) = std::env::var("GHOST_SOURCES") else { return };
    if file.is_empty() {
        return;
    }
    let mut items = Vec::new();
    match command {
        "search" => {
            if let Some(arr) = out["results"].as_array() {
                for hit in arr {
                    let Some(doc_id) = hit["doc_id"].as_str() else { continue };
                    let title = hit["title"].as_str().unwrap_or("");
                    let (id, t) = if hit["kind"].as_str() == Some("pdf")
                        && let Some(p) = hit["page"].as_i64()
                    {
                        (format!("read:{doc_id}:{p}"), format!("{title}, p. {p}"))
                    } else if let Some(sec) = hit["t"].as_f64() {
                        let s = sec as i64;
                        (format!("watch:{doc_id}:{s}"), format!("{title} ({}:{:02})", s / 60, s % 60))
                    } else {
                        (doc_id.to_owned(), title.to_owned())
                    };
                    let from = hit["encyclopedia"].as_str().filter(|s| !s.is_empty()).or_else(|| hit["publisher"].as_str());
                    let text = hit["text"].as_str().filter(|s| !s.is_empty()).or_else(|| hit["excerpt"].as_str());
                    items.push(source_item("listed", &id, &t, from, text));
                }
            }
        }
        "read" => {
            let from = out["encyclopedia"].as_str().filter(|s| !s.is_empty()).or_else(|| out["publisher"].as_str());
            let doc_id = out["doc_id"].as_str().unwrap_or("");
            let title = out["title"].as_str().unwrap_or("");
            let is_pdf = out["kind"].as_str() == Some("pdf");
            if let Some(arr) = out["texts"].as_array() {
                for t in arr {
                    let (id, label) = if is_pdf
                        && let Some(p) = t["page"].as_i64()
                    {
                        (format!("read:{doc_id}:{p}"), format!("{title}, p. {p}"))
                    } else {
                        (doc_id.to_owned(), title.to_owned())
                    };
                    items.push(source_item("read", &id, &label, from, t["text"].as_str()));
                }
            }
        }
        "page" => {
            let doc_id = out["doc_id"].as_str().unwrap_or("");
            let title = out["title"].as_str().unwrap_or("");
            let p = out["page"].as_i64().unwrap_or(1);
            items.push(source_item("read", &format!("read:{doc_id}:{p}"), &format!("{title}, p. {p}"), None, None));
        }
        "place" => {
            if let Some(arr) = out["places"].as_array() {
                for p in arr {
                    let name = p["name"].as_str().unwrap_or("");
                    let id = format!("map:{},{},{}", p["lat"], p["lon"], name);
                    let meta: Vec<&str> = [p["kind"].as_str(), p["detail"].as_str()].into_iter().flatten().filter(|s| !s.is_empty()).collect();
                    items.push(source_item("listed", &id, name, Some("Map"), Some(&meta.join(" · "))));
                }
            }
            let nearby_of = out["nearby_of"].as_str().unwrap_or("");
            if let Some(arr) = out["nearby"].as_array() {
                for p in arr {
                    let cls = p["cls"].as_str().unwrap_or("");
                    let label = p["label"].as_str().filter(|s| !s.is_empty()).unwrap_or(cls);
                    let name = p["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(label);
                    let id = format!("map:{},{},{}", p["lat"], p["lon"], name);
                    let text = format!("{label} · {} km {} of {nearby_of}", p["km"], p["dir"].as_str().unwrap_or(""));
                    items.push(source_item("listed", &id, name, Some("Map"), Some(&text)));
                }
            }
        }
        "guide" => {
            if let Some(arr) = out["guides"].as_array() {
                for g in arr {
                    let id = format!("guide:{}", g["id"].as_str().unwrap_or(""));
                    items.push(source_item("listed", &id, g["title"].as_str().unwrap_or(""), Some("Guides"), g["short"].as_str()));
                }
            } else {
                let id = format!("guide:{}", out["id"].as_str().unwrap_or(""));
                let text = out["short"].as_str().filter(|s| !s.is_empty()).or_else(|| out["intro"].as_str());
                items.push(source_item("read", &id, out["title"].as_str().unwrap_or(""), Some("Guides"), text));
            }
        }
        _ => {}
    }
    let kept: Vec<Value> = items.into_iter().filter(|i| i["title"].as_str().is_some_and(|t| !t.is_empty())).take(SOURCES_MOST).collect();
    if kept.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file) {
        let mut buf = String::new();
        for item in kept {
            if let Ok(line) = serde_json::to_string(&item) {
                buf.push_str(&line);
                buf.push('\n');
            }
        }
        let _ = f.write_all(buf.as_bytes());
    }
}

// ---------------------------------------------------------------------------------------------------- command runner --
fn print_json(v: &Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let s = serde_json::to_string(v).unwrap_or_default();
    out.write_all(s.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

fn load_topics() -> Vec<Value> {
    let dir = app_root().join("content").join("topics");
    let Ok(rd) = fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json")).collect();
    let rank = |p: &Path| {
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        (TOPIC_ORDER.iter().position(|&n| n == stem).unwrap_or(TOPIC_ORDER.len()), stem.to_owned())
    };
    files.sort_by_key(|p| rank(p));
    let mut out = Vec::new();
    for f in files {
        let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_owned();
        match fs::read_to_string(&f).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            Some(v) => out.push(v),
            None => out.push(json!({"id": stem, "error": "invalid json"})),
        }
    }
    out
}

fn item_here(i: &Value, zims: &HashSet<String>, cat: &Catalog) -> bool {
    if let Some(zim) = i["zim"].as_str() {
        let mut parts = zim.split('/');
        let _ = parts.next();
        return parts.next().is_some_and(|name| zims.contains(name));
    }
    match i["doc"].as_str() {
        Some(doc) if !doc.is_empty() => cat.by_id.contains_key(doc),
        _ => true,
    }
}

fn guide_item_for_cli(i: &Value, cat: &Catalog, lib: &Path) -> Value {
    let mut out = Map::new();
    for k in ["label", "text", "note", "page", "t"] {
        if let Some(v) = i.get(k)
            && !v.is_null()
        {
            out.insert(k.into(), v.clone());
        }
    }
    if let Some(doc) = i["doc"].as_str().filter(|s| !s.is_empty()) {
        out.insert("doc_id".into(), Value::String(doc.to_owned()));
        if let Some(rec) = cat.by_id.get(doc) {
            let p = public_record(rec, cat, lib);
            out.insert("title".into(), p["title"].clone());
            out.insert("kind".into(), p["kind"].clone());
        }
    }
    if let Some(zim) = i["zim"].as_str().filter(|s| !s.is_empty()) {
        let trimmed = zim.trim_matches('/');
        let stripped = trimmed.strip_prefix("zim/").unwrap_or(trimmed);
        out.insert("doc_id".into(), Value::String(format!("zim:{stripped}")));
    }
    Value::Object(out)
}

fn indexing_now(data: &Path) -> bool {
    let lock_path = data.join("derived/index/indexer.lock");
    let Ok(f) = File::open(&lock_path) else { return false };
    let fd = f.as_raw_fd();
    let rc = unsafe { flock(fd, LOCK_EX | LOCK_NB) };
    if rc != 0 {
        return true;
    }
    unsafe { flock(fd, LOCK_UN) };
    false
}

fn parse_page_specs(spec: &str) -> Option<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        let p = part.trim();
        let (a, b) = if let Some((l, r)) = p.split_once('-') {
            (l.trim(), r.trim())
        } else {
            (p, p)
        };
        if a.is_empty() || b.is_empty() || !a.bytes().all(|c| c.is_ascii_digit()) || !b.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let start: usize = a.parse().ok()?;
        let end: usize = b.parse().ok()?;
        if start < 1 || end < start {
            return None;
        }
        out.push((start, end));
    }
    (!out.is_empty()).then_some(out)
}

fn expand_user(p: &str) -> PathBuf {
    if p == "~" {
        home_dir()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(p)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_serve(data: &Path, lib: &Path, mut cat: Catalog, limit: usize, kind: &str, read_pages: bool, scores: bool, keyword_only: bool, idle_s: i32) -> FastResult {
    let db_path = lib.join("search.sqlite");
    let Ok(con) = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
        return FastResult::Fallback;
    };
    let _ = con.execute_batch("PRAGMA mmap_size = 268435456; PRAGMA temp_store = MEMORY;");
    let zims = zim_names(lib);
    let mut ready = Map::new();
    ready.insert("serving".into(), Value::String("search".into()));
    ready.insert("version".into(), Value::String(version_string()));
    ready.insert("limit".into(), json!(limit));
    ready.insert("kind".into(), Value::String(kind.to_owned()));
    ready.insert("idle".into(), json!(idle_s));
    ready.insert("counts".into(), library_counts(lib, &cat, &zims));
    if scores {
        ready.insert("scores".into(), Value::Bool(true));
    }
    if keyword_only {
        ready.insert("keyword_only".into(), Value::Bool(true));
    }
    if print_json(&Value::Object(ready)).is_err() {
        return FastResult::Exit(0);
    }

    let mut held: Vec<u8> = Vec::new();
    let mut too_long: Option<Vec<u8>> = None;
    let mut buf = [0u8; 65536];
    let mut stdin = io::stdin();
    let _ = data;

    let answer_line = |line: &[u8], cat: &mut Catalog| -> Value {
        cat.reload_if_changed(lib);
        let q = String::from_utf8_lossy(line).trim_end_matches('\r').to_owned();
        if q.trim().is_empty() {
            return json!({"query": q, "results": []});
        }
        match search_keyword(&con, lib, cat, &q, limit, kind, read_pages, scores) {
            Ok(v) => v,
            Err(e) => json!({"query": q, "error": e}),
        }
    };

    loop {
        let mut pfd = PollFd { fd: 0, events: POLLIN, revents: 0 };
        let rc = unsafe { poll(&mut pfd, 1, idle_s.saturating_mul(1000)) };
        if rc == 0 {
            return FastResult::Exit(0); // idle timeout
        }
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return FastResult::Exit(0);
        }
        let n = match stdin.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return FastResult::Exit(0),
        };
        let chunk = &buf[..n];
        held.extend_from_slice(chunk);
        let mut start = 0usize;
        while let Some(rel_nl) = held[start..].iter().position(|&b| b == b'\n') {
            let line = &held[start..start + rel_nl];
            start += rel_nl + 1;
            if too_long.is_some() || line.len() > SERVE_LINE {
                let src = too_long.as_deref().unwrap_or(line);
                let began = String::from_utf8_lossy(&src[..src.len().min(200)]).into_owned();
                too_long = None;
                if print_json(&json!({"query": began, "error": format!("a question is at most {SERVE_LINE} bytes")})).is_err() {
                    return FastResult::Exit(0);
                }
            } else {
                let ans = answer_line(line, &mut cat);
                if print_json(&ans).is_err() {
                    return FastResult::Exit(0);
                }
                say_shown("search", &ans);
            }
        }
        if start > 0 {
            held.drain(..start);
        }
        if n == 0 {
            if too_long.is_some() || held.len() > SERVE_LINE {
                let src = too_long.as_deref().unwrap_or(&held);
                let began = String::from_utf8_lossy(&src[..src.len().min(200)]).into_owned();
                let _ = print_json(&json!({"query": began, "error": format!("a question is at most {SERVE_LINE} bytes")}));
            } else if !held.is_empty() {
                let ans = answer_line(&held, &mut cat);
                let _ = print_json(&ans);
                say_shown("search", &ans);
            }
            return FastResult::Exit(0);
        }
        if too_long.is_none() && held.len() > SERVE_LINE {
            too_long = Some(std::mem::take(&mut held));
        } else if too_long.is_some() {
            held.clear();
        }
    }
}

fn run_inner(raw_args: &[String]) -> FastResult {
    // Extract top-level or post-command `--data FOLDER` and split out command + remaining args.
    let mut data_arg: Option<String> = None;
    let mut cmd: Option<&str> = None;
    let mut rest: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < raw_args.len() {
        let a = raw_args[i].as_str();
        if a == "--data" {
            let Some(val) = raw_args.get(i + 1) else { return FastResult::Fallback };
            data_arg = Some(val.clone());
            i += 2;
            continue;
        }
        if cmd.is_none() {
            cmd = Some(a);
        } else {
            rest.push(a);
        }
        i += 1;
    }
    let Some(cmd) = cmd else { return FastResult::Fallback };

    // Commands that always belong to Python (or need Python runtime).
    if matches!(cmd, "index" | "transcript") {
        return FastResult::Fallback;
    }

    // Parse subcommand flags first; fall back to Python argparse for unrecognized/malformed flags so usage errors match 100%.
    match cmd {
        "search" => {
            let (mut query, mut kind, mut limit, mut read_pages, mut scores, mut keyword_only, mut serve, mut idle) =
                (None::<String>, "any", 8usize, false, false, false, false, 600i32);
            let mut j = 0;
            let mut end_opts = false;
            while j < rest.len() {
                let a = rest[j];
                if !end_opts && a == "--" {
                    end_opts = true;
                    j += 1;
                    continue;
                }
                if !end_opts && a.starts_with('-') {
                    match a {
                        "--kind" => {
                            let v = *rest.get(j + 1).ok_or(()).ok().unwrap_or(&"");
                            if !matches!(v, "any" | "manual" | "video" | "encyclopedia") {
                                return FastResult::Fallback;
                            }
                            kind = v;
                            j += 2;
                        }
                        "--limit" => {
                            let Some(v) = rest.get(j + 1).and_then(|s| s.parse::<usize>().ok()).filter(|&n| n >= 1) else {
                                return FastResult::Fallback;
                            };
                            limit = v;
                            j += 2;
                        }
                        "--idle" => {
                            let Some(v) = rest.get(j + 1).and_then(|s| s.parse::<i32>().ok()).filter(|&n| (1..=86400).contains(&n)) else {
                                return FastResult::Fallback;
                            };
                            idle = v;
                            j += 2;
                        }
                        "--read" => {
                            read_pages = true;
                            j += 1;
                        }
                        "--scores" => {
                            scores = true;
                            j += 1;
                        }
                        "--keyword-only" => {
                            keyword_only = true;
                            j += 1;
                        }
                        "--serve" => {
                            serve = true;
                            j += 1;
                        }
                        _ => return FastResult::Fallback,
                    }
                } else {
                    if query.is_some() {
                        return FastResult::Fallback;
                    }
                    query = Some(a.to_owned());
                    j += 1;
                }
            }
            if (serve && query.is_some()) || (!serve && query.is_none()) {
                return FastResult::Fallback;
            }
            if kind == "encyclopedia" {
                return FastResult::Fallback;
            }
            if !keyword_only && recall_socket().exists() {
                return FastResult::Fallback;
            }
            let data = match resolve_library(data_arg.as_deref()) {
                ResolvedLibrary::Ok(d) => d,
                ResolvedLibrary::Failed(e) => return fail(&e),
                ResolvedLibrary::Fallback => return FastResult::Fallback,
            };
            let lib = data.join("library-data");
            let zims = zim_names(&lib);
            if kind == "any" && !zims.is_empty() {
                return FastResult::Fallback;
            }
            let cat = match Catalog::load(&lib) {
                Ok(c) => c,
                Err(e) => return fail(&e),
            };
            if serve {
                return run_serve(&data, &lib, cat, limit, kind, read_pages, scores, keyword_only, idle);
            }
            let db_path = lib.join("search.sqlite");
            let Ok(con) = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
                return FastResult::Fallback;
            };
            let _ = con.execute_batch("PRAGMA mmap_size = 268435456; PRAGMA temp_store = MEMORY;");
            match search_keyword(&con, &lib, &cat, query.as_deref().unwrap_or(""), limit, kind, read_pages, scores) {
                Ok(val) => {
                    let _ = print_json(&val);
                    say_shown("search", &val);
                    FastResult::Exit(0)
                }
                Err(e) => fail(&e),
            }
        }
        "place" => {
            let (mut query, mut nearby, mut limit) = (None::<String>, None::<String>, None::<usize>);
            let mut j = 0;
            let mut end_opts = false;
            while j < rest.len() {
                let a = rest[j];
                if !end_opts && a == "--" {
                    end_opts = true;
                    j += 1;
                    continue;
                }
                if !end_opts && a.starts_with('-') {
                    match a {
                        "--nearby" => {
                            let Some(v) = rest.get(j + 1) else { return FastResult::Fallback };
                            nearby = Some((*v).to_owned());
                            j += 2;
                        }
                        "--limit" => {
                            let Some(v) = rest.get(j + 1).and_then(|s| s.parse::<usize>().ok()).filter(|&n| n >= 1) else {
                                return FastResult::Fallback;
                            };
                            limit = Some(v);
                            j += 2;
                        }
                        _ => {
                            // Negative latitude like `-8.5,115.25` starts with `-`!
                            if query.is_none() && a.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
                                query = Some(a.to_owned());
                                j += 1;
                            } else {
                                return FastResult::Fallback;
                            }
                        }
                    }
                } else {
                    if query.is_some() {
                        return FastResult::Fallback;
                    }
                    query = Some(a.to_owned());
                    j += 1;
                }
            }
            let Some(q) = query else { return FastResult::Fallback };
            let kinds: Vec<String> = nearby.unwrap_or_default().split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
            if let Some(bad) = kinds.iter().find(|k| help_label(k).is_none()) {
                let all: Vec<&str> = HELP_KINDS.iter().map(|(k, _)| *k).collect();
                return fail(&format!("--nearby takes {} (not {bad}). Try: lastbook place \"{q}\" --nearby hospital,clinic,doctors", all.join(", ")));
            }
            if let Err(e) = parse_point(&q) {
                return fail(e);
            }
            let data = match resolve_library(data_arg.as_deref()) {
                ResolvedLibrary::Ok(d) => d,
                ResolvedLibrary::Failed(e) => return fail(&e),
                ResolvedLibrary::Fallback => return FastResult::Fallback,
            };
            let geo = data.join("derived").join("geo");
            if map_offer_may_fire(&geo) {
                return FastResult::Fallback;
            }
            let Some(places) = query_places(&geo, &q, limit.unwrap_or(20)) else {
                return FastResult::Fallback;
            };
            let mut out = Map::new();
            out.insert("query".into(), Value::String(q));
            out.insert("places".into(), Value::Array(places.clone()));
            if !kinds.is_empty() {
                out.insert("nearby_of".into(), Value::Null);
                out.insert("covered".into(), Value::Null);
                out.insert("nearby".into(), Value::Array(Vec::new()));
                match places.first() {
                    None => {
                        let p_db = geo.join("world-places.sqlite");
                        let older = p_db.exists() && !places_current(&p_db);
                        let detail = if older {
                            "this library has the older one, of towns of 15,000+ only: ticking \"World map and place search\" in Lastbook's setup makes the one with villages"
                        } else {
                            "countries, regions, and places of 500 people or more"
                        };
                        out.insert(
                            "nearby_note".into(),
                            Value::String(format!("No place by that name in the offline gazetteer ({detail}). Try the nearest larger town, or coordinates: lastbook place \"LAT,LON\".")),
                        );
                    }
                    Some(first) if first["match"].as_str() == Some("partial") => {
                        out.insert(
                            "nearby_note".into(),
                            Value::String(format!(
                                "The best match, {} ({}), does not match every word of the query, so no help points are looked up around it. Try the nearest larger town, or coordinates: lastbook place \"LAT,LON\".",
                                first["name"].as_str().unwrap_or(""),
                                first["detail"].as_str().unwrap_or("")
                            )),
                        );
                    }
                    Some(first) => {
                        let name = first["name"].as_str().unwrap_or("").to_owned();
                        let on_map = first["onMap"].as_bool() == Some(true);
                        out.insert("nearby_of".into(), Value::String(name.clone()));
                        out.insert("covered".into(), Value::Bool(on_map));
                        if on_map {
                            let regions = Regions::open(&geo);
                            let near = near_pois(&regions, first["lat"].as_f64().unwrap_or(0.0), first["lon"].as_f64().unwrap_or(0.0), &kinds, limit.unwrap_or(8));
                            if near.is_empty() {
                                out.insert(
                                    "hint".into(),
                                    Value::String(format!(
                                        "No {} found on the installed street map near {name} (0). Try related kinds (e.g. hospital,clinic,doctors) or a nearby larger town.",
                                        kinds.join(", ")
                                    )),
                                );
                            }
                            out.insert("nearby".into(), Value::Array(near));
                        } else {
                            let inst = installed_maps(&geo);
                            let names: Vec<String> = inst["regions"].as_array().into_iter().flatten().filter_map(|r| r["name"].as_str().map(str::to_owned)).collect();
                            let list_str = if names.is_empty() {
                                "None is installed. ".to_owned()
                            } else {
                                format!("Installed: {}. ", names.join(", "))
                            };
                            out.insert("regions_installed".into(), Value::Array(names.into_iter().map(Value::String).collect()));
                            out.insert(
                                "nearby_note".into(),
                                Value::String(format!("No street-level map covers {name}, so help points cannot be looked up there. {list_str}Add the region's map in Lastbook's setup.")),
                            );
                        }
                    }
                }
            } else if places.is_empty() {
                out.insert(
                    "hint".into(),
                    Value::String("No places found (0). Add a region, try a nearby larger town, or pass coordinates: lastbook place \"LAT,LON\"".into()),
                );
            }
            out.insert("note".into(), Value::String("Offline map data: may be outdated, shows no closures or damage; distances are straight lines.".into()));
            let val = Value::Object(out);
            let _ = print_json(&val);
            say_shown("place", &val);
            FastResult::Exit(0)
        }
        "status" => {
            if !rest.is_empty() || recall_socket().exists() {
                return FastResult::Fallback;
            }
            let data = match resolve_library(data_arg.as_deref()) {
                ResolvedLibrary::Ok(d) => d,
                ResolvedLibrary::Failed(e) => return fail(&e),
                ResolvedLibrary::Fallback => return FastResult::Fallback,
            };
            let geo = data.join("derived").join("geo");
            if map_offer_may_fire(&geo) {
                return FastResult::Fallback;
            }
            let lib = data.join("library-data");
            let sem_db = data.join("derived/index/semantic.sqlite");
            if sem_db.exists() {
                // Semantic index exists: fall back to Python for exact docstate/VTT signature coverage.
                return FastResult::Fallback;
            }
            let cat = match Catalog::load(&lib) {
                Ok(c) => c,
                Err(e) => return fail(&e),
            };
            let zims = zim_names(&lib);
            // Count embeddable sources (paged docs + videos with captions/transcripts) matching retrieval.Index.sources().
            let mut total_sources = 0usize;
            for r in cat.by_id.values() {
                match r["kind"].as_str().unwrap_or("") {
                    "pdf" | "html" | "pptx" => total_sources += 1,
                    "video" => {
                        let has_vtt = r["captions"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|c| crate::reader::library_text_file(&lib, c).is_some())
                            || cat
                                .video_tx
                                .get(r["path"].as_str().unwrap_or(""))
                                .and_then(|tid| cat.by_id.get(tid))
                                .and_then(|tx| tx["path"].as_str())
                                .is_some_and(|p| crate::reader::library_text_file(&lib, p).is_some());
                        if has_vtt {
                            total_sources += 1;
                        }
                    }
                    _ => {}
                }
            }
            let installed = recall_installed();
            let indexing = indexing_now(&data);
            let state = if indexing {
                "indexing"
            } else if !installed {
                "Recall not installed"
            } else {
                "waiting for Recall"
            };
            let coverage = if total_sources == 0 { 1.0 } else { 0.0 };
            let meaning = json!({
                "ready": false,
                "complete": total_sources == 0,
                "coverage": coverage,
                "state": state,
                "recall": {"installed": installed, "running": false, "error": "not running"},
                "passages": 0,
                "documents": 0,
                "documents_total": total_sources,
                "pending": total_sources,
                "failed": 0,
                "no_text": 0,
            });
            let val = json!({
                "version": version_string(),
                "library": lib.to_string_lossy(),
                "data": data.to_string_lossy(),
                "counts": library_counts(&lib, &cat, &zims),
                "encyclopedias": zims,
                "meaning_search": meaning,
                "maps": installed_maps(&data.join("derived/geo")),
            });
            let _ = print_json(&val);
            FastResult::Exit(0)
        }
        "guide" => {
            let gid = match rest.as_slice() {
                [] => None,
                [id] if !id.starts_with('-') => Some(*id),
                _ => return FastResult::Fallback,
            };
            let data = match resolve_library(data_arg.as_deref()) {
                ResolvedLibrary::Ok(d) => d,
                ResolvedLibrary::Failed(e) => return fail(&e),
                ResolvedLibrary::Fallback => return FastResult::Fallback,
            };
            let Some(gid) = gid else {
                let guides: Vec<Value> = load_topics()
                    .into_iter()
                    .filter(|t| t.get("error").is_none())
                    .map(|t| {
                        json!({
                            "id": t["id"],
                            "title": t.get("title").cloned().unwrap_or(Value::Null),
                            "short": t.get("short").cloned().unwrap_or(Value::Null),
                            "mode": t.get("mode").cloned().unwrap_or(Value::Null),
                            "keywords": t.get("keywords").cloned().unwrap_or_else(|| json!([])),
                        })
                    })
                    .collect();
                let val = json!({"guides": guides});
                let _ = print_json(&val);
                say_shown("guide", &val);
                return FastResult::Exit(0);
            };
            let lib = data.join("library-data");
            let cat = match Catalog::load(&lib) {
                Ok(c) => c,
                Err(e) => return fail(&e),
            };
            let zims: HashSet<String> = zim_names(&lib).into_iter().collect();
            let Some(topic) = load_topics().into_iter().find(|t| t["id"].as_str() == Some(gid)) else {
                return fail(&format!("No guide with id '{gid}'. Try: lastbook guide"));
            };
            let here_items = |arr: Option<&Vec<Value>>| -> Vec<Value> {
                arr.into_iter()
                    .flatten()
                    .filter(|i| item_here(i, &zims, &cat))
                    .map(|i| guide_item_for_cli(i, &cat, &lib))
                    .collect()
            };
            let build_steps = |arr: Option<&Vec<Value>>| -> Vec<Value> {
                arr.into_iter()
                    .flatten()
                    .filter_map(|c| {
                        let obj = c.as_object()?;
                        let had = obj.get("read").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
                        let read = here_items(obj.get("read").and_then(Value::as_array));
                        let has_goto = obj.get("goto").is_some_and(|g| !g.is_null() && g != "");
                        if !has_goto && read.is_empty() && had {
                            return None;
                        }
                        let mut m = Map::new();
                        for (k, v) in obj {
                            if k != "read" {
                                m.insert(k.clone(), v.clone());
                            }
                        }
                        m.insert("read".into(), Value::Array(read));
                        Some(Value::Object(m))
                    })
                    .collect()
            };
            let limits: Vec<Value> = topic
                .get("limits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|i| {
                    if item_here(i, &zims, &cat) {
                        guide_item_for_cli(i, &cat, &lib)
                    } else {
                        let mut m = Map::new();
                        if let Some(t) = i.get("text").filter(|v| !v.is_null()) {
                            m.insert("text".into(), t.clone());
                        }
                        Value::Object(m)
                    }
                })
                .collect();
            let mut out = Map::new();
            for k in ["id", "title", "short", "mode", "intro"] {
                out.insert(k.into(), topic.get(k).cloned().unwrap_or(Value::Null));
            }
            out.insert("choices".into(), Value::Array(build_steps(topic.get("choices").and_then(Value::as_array))));
            if topic.get("route").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
                out.insert("route".into(), Value::Array(build_steps(topic.get("route").and_then(Value::as_array))));
            }
            out.insert("limits".into(), Value::Array(limits));
            out.insert("prepare".into(), Value::Array(here_items(topic.get("prepare").and_then(Value::as_array))));
            out.insert("learn".into(), Value::Array(here_items(topic.get("learn").and_then(Value::as_array))));
            out.insert("related".into(), topic.get("related").cloned().unwrap_or_else(|| json!([])));
            let val = Value::Object(out);
            let _ = print_json(&val);
            say_shown("guide", &val);
            FastResult::Exit(0)
        }
        "read" => {
            let (mut doc_id, mut pages_spec, mut section) = (None::<String>, None::<Vec<(usize, usize)>>, None::<String>);
            let mut j = 0;
            let mut end_opts = false;
            while j < rest.len() {
                let a = rest[j];
                if !end_opts && a == "--" {
                    end_opts = true;
                    j += 1;
                    continue;
                }
                if !end_opts && a.starts_with('-') {
                    match a {
                        "--pages" => {
                            let Some(v) = rest.get(j + 1).and_then(|s| parse_page_specs(s)) else {
                                return FastResult::Fallback;
                            };
                            pages_spec = Some(v);
                            j += 2;
                        }
                        "--section" => {
                            let Some(v) = rest.get(j + 1) else { return FastResult::Fallback };
                            section = Some((*v).to_owned());
                            j += 2;
                        }
                        "--offset" => {
                            let Some(_) = rest.get(j + 1).and_then(|s| s.parse::<usize>().ok()) else {
                                return FastResult::Fallback;
                            };
                            j += 2;
                        }
                        "--limit" => {
                            let Some(_) = rest.get(j + 1).and_then(|s| s.parse::<usize>().ok()).filter(|&n| n >= 1) else {
                                return FastResult::Fallback;
                            };
                            j += 2;
                        }
                        _ => return FastResult::Fallback,
                    }
                } else {
                    if doc_id.is_some() {
                        return FastResult::Fallback;
                    }
                    doc_id = Some(a.to_owned());
                    j += 1;
                }
            }
            let Some(doc_id) = doc_id else { return FastResult::Fallback };
            if doc_id.starts_with("zim:") || section.is_some() {
                return FastResult::Fallback;
            }
            let data = match resolve_library(data_arg.as_deref()) {
                ResolvedLibrary::Ok(d) => d,
                ResolvedLibrary::Failed(e) => return fail(&e),
                ResolvedLibrary::Fallback => return FastResult::Fallback,
            };
            let lib = data.join("library-data");
            let cat = match Catalog::load(&lib) {
                Ok(c) => c,
                Err(e) => return fail(&e),
            };
            let Some(r) = cat.by_id.get(&doc_id).filter(|r| r["kind"].as_str() != Some("metadata")) else {
                return fail(&format!("No document with id '{doc_id}' in the library. Try: lastbook search \"<topic>\" --limit 8"));
            };
            let kind = r["kind"].as_str().unwrap_or("");
            if kind == "video" {
                return fail(&format!("{doc_id} is a video, not readable pages. Try: lastbook transcript {doc_id}"));
            }
            if kind == "transcript" {
                let Some(path) = crate::reader::library_text_file(&lib, r["path"].as_str().unwrap_or("")) else {
                    return fail(&format!("{doc_id} has no readable file inside the library. Try: lastbook status"));
                };
                let text = fs::read(&path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                let mut out = head_record(r, &cat, &lib);
                out.insert("texts".into(), json!([{"text": text}]));
                let val = Value::Object(out);
                let _ = print_json(&val);
                say_shown("read", &val);
                return FastResult::Exit(0);
            }
            let texts = page_texts(&lib, r);
            if texts.is_empty() {
                let extra = if kind == "pdf" { format!(". Try: lastbook page {doc_id} 1") } else { String::new() };
                return fail(&format!("{doc_id} has no text the engine can read{extra}"));
            }
            let total = texts.len();
            let specs = pages_spec.unwrap_or_else(|| vec![(1, 1)]);
            let mut pages: Vec<usize> = Vec::new();
            for (s, e) in specs {
                if e > total {
                    let bad = if s > total { s } else { total + 1 };
                    let end_hint = total.min(2);
                    let range_hint = if end_hint > 1 { format!("1-{end_hint}") } else { "1".into() };
                    return fail(&format!("Page {bad} does not exist: the document has {total} pages. Try: lastbook read {doc_id} --pages {range_hint}"));
                }
                pages.extend(s..=e);
            }
            let mut out_pages: Vec<Map<String, Value>> = Vec::with_capacity(pages.len());
            for &p in &pages {
                let clean = collapse_hspaces(&texts[p - 1]);
                let mut m = Map::new();
                m.insert("page".into(), json!(p));
                m.insert("text".into(), Value::String(clean.clone()));
                if kind == "pdf" && clean.is_empty() {
                    m.insert("note".into(), Value::String(format!("Page {p} has no text the engine can read: lastbook page {doc_id} {p} shows it as a picture.")));
                }
                out_pages.push(m);
            }
            if kind == "pdf" && out_pages.iter().all(|m| m.contains_key("note")) {
                let msg = if out_pages.len() == 1 {
                    out_pages[0]["note"].as_str().unwrap_or("").to_owned()
                } else {
                    let plist = pages.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
                    format!("Pages {plist} have no text the engine can read: lastbook page {doc_id} N shows a page as a picture.")
                };
                return fail(&msg);
            }
            let mut out = head_record(r, &cat, &lib);
            out.insert("pages".into(), json!(total));
            out.insert("texts".into(), Value::Array(out_pages.into_iter().map(Value::Object).collect()));
            if kind == "pdf"
                && let Some(&max_p) = pages.iter().max()
                && max_p < total
            {
                let next_p = max_p + 1;
                let next_end = (next_p + 1).min(total);
                let next_rng = if next_end > next_p { format!("{next_p}-{next_end}") } else { next_p.to_string() };
                out.insert(
                    "hint".into(),
                    Value::String(format!("Showing {} of {total} pages; next: lastbook read {doc_id} --pages {next_rng}", pages.len())),
                );
            }
            let val = Value::Object(out);
            let _ = print_json(&val);
            say_shown("read", &val);
            FastResult::Exit(0)
        }
        "page" => {
            let (mut doc_id, mut page_num, mut out_arg, mut width) = (None::<String>, None::<i32>, None::<String>, 1200i32);
            let mut j = 0;
            let mut end_opts = false;
            while j < rest.len() {
                let a = rest[j];
                if !end_opts && a == "--" {
                    end_opts = true;
                    j += 1;
                    continue;
                }
                if !end_opts && a.starts_with('-') {
                    match a {
                        "--out" => {
                            let Some(v) = rest.get(j + 1) else { return FastResult::Fallback };
                            out_arg = Some((*v).to_owned());
                            j += 2;
                        }
                        "--width" => {
                            let Some(v) = rest.get(j + 1).and_then(|s| s.parse::<i32>().ok()).filter(|&n| (PAGE_WIDTH_MIN..=PAGE_WIDTH_MAX).contains(&n)) else {
                                return FastResult::Fallback;
                            };
                            width = v;
                            j += 2;
                        }
                        _ => return FastResult::Fallback,
                    }
                } else {
                    if doc_id.is_none() {
                        doc_id = Some(a.to_owned());
                    } else if page_num.is_none() {
                        let Some(n) = a.parse::<i32>().ok().filter(|&n| (1..=100_000).contains(&n)) else {
                            return FastResult::Fallback;
                        };
                        page_num = Some(n);
                    } else {
                        return FastResult::Fallback;
                    }
                    j += 1;
                }
            }
            let (Some(doc_id), Some(page_num)) = (doc_id, page_num) else { return FastResult::Fallback };
            if doc_id.starts_with("zim:") {
                return FastResult::Fallback;
            }
            let data = match resolve_library(data_arg.as_deref()) {
                ResolvedLibrary::Ok(d) => d,
                ResolvedLibrary::Failed(e) => return fail(&e),
                ResolvedLibrary::Fallback => return FastResult::Fallback,
            };
            let lib = data.join("library-data");
            let cat = match Catalog::load(&lib) {
                Ok(c) => c,
                Err(e) => return fail(&e),
            };
            let Some(r) = cat.by_id.get(&doc_id).filter(|r| r["kind"].as_str() != Some("metadata")) else {
                return fail(&format!("No document with id '{doc_id}' in the library. Try: lastbook search \"<topic>\" --limit 8"));
            };
            if r["kind"].as_str() != Some("pdf") {
                return fail(&format!("{doc_id} is not a PDF: only PDF pages can be drawn. Try: lastbook read {doc_id}"));
            }
            let max_pages = r["pages"].as_i64().unwrap_or(1).max(1) as i32;
            if page_num > max_pages {
                return fail(&format!("Page {page_num} does not exist: the document has {max_pages} pages. Try: lastbook page {doc_id} {max_pages}"));
            }
            let safe_id = safe_cache_stem(r["id"].as_str().unwrap_or(&doc_id));
            let cache_file = data.join("derived/cache").join(format!("{safe_id}-{page_num}-{width}.png"));
            let png = if let Ok(bytes) = fs::read(&cache_file) {
                bytes
            } else {
                if !pdf::available() {
                    return FastResult::Fallback;
                }
                let Some(pdf_path) = crate::reader::library_file(&lib, r["path"].as_str().unwrap_or("")) else {
                    return fail(&format!("Could not draw page {page_num} of {doc_id} (file not in library)"));
                };
                let Some(bytes) = pdf::render_png(&pdf_path, page_num, width) else {
                    return fail(&format!("Could not draw page {page_num} of {doc_id} (PdfiumError)"));
                };
                if let Some(parent) = cache_file.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = crate::engine::write_atomic(&cache_file, &bytes);
                bytes
            };
            let dest = if let Some(ref p) = out_arg {
                expand_user(p)
            } else {
                let pages_cache = cache_dir().join("pages");
                if let Err(e) = fs::create_dir_all(&pages_cache) {
                    return fail(&format!("Could not write {} ({e})", pages_cache.display()));
                }
                pages_cache.join(format!("{safe_id}-{page_num}-{width}.png"))
            };
            if let Err(e) = fs::write(&dest, &png) {
                return fail(&format!("Could not write {} ({e})", dest.display()));
            }
            let resolved = fs::canonicalize(&dest).unwrap_or(dest);
            let title = public_record(r, &cat, &lib)["title"].clone();
            let val = json!({
                "path": resolved.to_string_lossy(),
                "doc_id": r["id"],
                "title": title,
                "page": page_num,
                "width": width,
            });
            let _ = print_json(&val);
            say_shown("page", &val);
            FastResult::Exit(0)
        }
        "open" => {
            let (mut target, mut at, mut dry_run) = (None::<String>, None::<String>, false);
            let mut j = 0;
            let mut end_opts = false;
            while j < rest.len() {
                let a = rest[j];
                if !end_opts && a == "--" {
                    end_opts = true;
                } else if !end_opts && a == "--dry-run" {
                    dry_run = true;
                } else if !end_opts && a.starts_with('-') {
                    return FastResult::Fallback;
                } else if target.is_none() {
                    target = Some(a.to_owned());
                } else if at.is_none() {
                    at = Some(a.to_owned());
                } else {
                    return FastResult::Fallback;
                }
                j += 1;
            }
            let Some(target) = target else { return FastResult::Fallback };
            if target.starts_with("zim:") {
                return FastResult::Fallback;
            }
            let data = match resolve_library(data_arg.as_deref()) {
                ResolvedLibrary::Ok(d) => d,
                ResolvedLibrary::Failed(e) => return fail(&e),
                ResolvedLibrary::Fallback => return FastResult::Fallback,
            };
            let lib = data.join("library-data");
            let route = if let Some((prefix, _)) = target.split_once(':')
                && ROUTES.contains(&prefix)
            {
                match &at {
                    Some(a) => format!("{target}:{a}"),
                    None => target,
                }
            } else {
                let cat = match Catalog::load(&lib) {
                    Ok(c) => c,
                    Err(e) => return fail(&e),
                };
                let Some(r) = cat.by_id.get(&target).filter(|r| r["kind"].as_str() != Some("metadata")) else {
                    return fail(&format!("No document with id '{target}' in the library. Try: lastbook search \"<topic>\" --limit 8"));
                };
                if let Some(ref a) = at
                    && !(!a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()))
                {
                    return fail(&format!("open DOC_ID takes a page number (a video: seconds). Try: lastbook open {target} 1 --dry-run"));
                }
                let kind = r["kind"].as_str().unwrap_or("");
                let id = r["id"].as_str().unwrap_or(&target);
                if kind == "video" {
                    format!("watch:{id}:{}", at.as_deref().unwrap_or("0"))
                } else {
                    format!("read:{id}:{}", at.as_deref().unwrap_or("1"))
                }
            };
            let program = std::env::var("LASTBOOK_BIN")
                .ok()
                .filter(|s| !s.is_empty())
                .or_else(|| std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "/usr/bin/lastbook".into());
            let argv = vec![program.clone(), "--data".into(), data.to_string_lossy().into_owned()];
            if !dry_run {
                let mut cmd_proc = Command::new(&program);
                cmd_proc
                    .args(&argv[1..])
                    .env("LASTBOOK_OPEN", &route)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                // SAFETY: `setsid` is async-signal-safe and detaches the GUI child cleanly.
                unsafe {
                    cmd_proc.pre_exec(|| {
                        setsid();
                        Ok(())
                    });
                }
                if let Err(e) = cmd_proc.spawn() {
                    return fail(&format!("Could not start {program} ({e})"));
                }
            }
            let val = json!({"route": route, "opened": !dry_run, "command": argv});
            let _ = print_json(&val);
            FastResult::Exit(0)
        }
        _ => FastResult::Fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn a_chosen_library_that_is_away_is_not_replaced_by_the_apps_own() {
        let dir = std::env::temp_dir().join(format!("lastbook-own-library-{}", std::process::id()));
        let own = dir.join(DATA_NAME);
        fs::create_dir_all(own.join("library-data")).unwrap();
        fs::write(own.join("library-data/catalog.json"), "{}").unwrap();
        assert_eq!(own_library(None, &dir), Ok(own));
        assert!(own_library(Some(&dir.join("unplugged")), &dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn query_groups_matches_python_synonyms_and_phrases() {
        let (content, groups) = query_groups("power outage and cut");
        assert_eq!(content, vec!["outage", "cut"]);
        assert_eq!(groups[0], vec!["outage", "blackout", "power outage"]);
        assert!(groups[1].contains(&"wound".to_owned()));
        let (_, g2) = query_groups("burns");
        assert_eq!(g2, vec![vec!["burns".to_owned(), "burn".to_owned()]]);
        assert_eq!(match_expr(&g2), "(\"burns\" OR \"burn\")");
    }

    #[test]
    fn trust_clean_title_and_year_match_server_rules() {
        assert_eq!(clean_title("101 02 Safe_Water_Guide.PDF"), "Safe Water Guide");
        let rec = json!({"title": "Water Manual 2019", "publisher": "CDC"});
        assert_eq!(trust(&rec), ("Government guidance", 1.4));
        assert_eq!(year_of(&rec).as_deref(), Some("2019"));
    }

    #[test]
    fn parse_point_validates_bounds() {
        assert_eq!(parse_point("-8.5,115.25"), Ok(Some((-8.5, 115.25))));
        assert_eq!(parse_point(" 12.5 , 34.25 "), Ok(Some((12.5, 34.25))));
        assert_eq!(parse_point("-8.5; 115.25"), Ok(Some((-8.5, 115.25))));
        assert_eq!(parse_point("Mapton"), Ok(None));
        assert!(parse_point("91,10").is_err());
        assert!(parse_point("12").is_err());
    }

    #[test]
    fn parse_page_specs_handles_ranges_and_rejects_bad_input() {
        assert_eq!(parse_page_specs("2"), Some(vec![(2, 2)]));
        assert_eq!(parse_page_specs("1-2,5"), Some(vec![(1, 2), (5, 5)]));
        assert_eq!(parse_page_specs("0"), None);
        assert_eq!(parse_page_specs("4-2"), None);
        assert_eq!(parse_page_specs("abc"), None);
    }

    #[test]
    fn fast_cli_serves_read_only_commands_and_falls_back_when_required() {
        let dir = std::env::temp_dir().join(format!(
            "lastbook-fast-cli-test-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        let lib = dir.join("library-data");
        fs::create_dir_all(lib.join("text")).unwrap();
        fs::create_dir_all(lib.join("documents")).unwrap();
        fs::create_dir_all(dir.join("derived/geo")).unwrap();

        let catalog = json!([
            {
                "id": "manual",
                "title": "Water Manual 2019",
                "kind": "pdf",
                "path": "documents/manual.pdf",
                "publisher": "CDC",
                "pages": 2,
                "size": 100
            }
        ]);
        fs::write(lib.join("catalog.json"), serde_json::to_vec(&catalog).unwrap()).unwrap();
        fs::write(lib.join("text/manual.txt"), "Page one: filter.\x0cPage two: boil water for one minute.").unwrap();

        let db = Connection::open(lib.join("search.sqlite")).unwrap();
        db.execute_batch(
            "CREATE VIRTUAL TABLE pages USING fts5(doc_id UNINDEXED, title, topics, summary, kind UNINDEXED, page UNINDEXED, body, tokenize='porter unicode61');
             INSERT INTO pages VALUES ('manual', 'Water Manual 2019', '', '', 'pdf', 1, 'Page one: filter.');
             INSERT INTO pages VALUES ('manual', 'Water Manual 2019', '', '', 'pdf', 2, 'Page two: boil water for one minute.');",
        )
        .unwrap();
        drop(db);

        let places = Connection::open(dir.join("derived/geo/world-places.sqlite")).unwrap();
        places
            .execute_batch(
                "PRAGMA user_version = 2;
                 CREATE TABLE place (id INTEGER PRIMARY KEY, name TEXT, kind TEXT, detail TEXT, lat REAL, lon REAL, rank INTEGER, source TEXT);
                 INSERT INTO place VALUES (1, 'Mapton', 'city', 'Nowhere', -8.5, 115.25, 1, 'geonames');
                 CREATE VIRTUAL TABLE place_fts USING fts5(name, names, detail, tokenize='unicode61 remove_diacritics 2');
                 INSERT INTO place_fts(rowid, name, names, detail) VALUES (1, 'Mapton', 'Old Mapton', 'Nowhere');",
            )
            .unwrap();
        drop(places);

        let cat = Catalog::load(&lib).unwrap();
        let con = Connection::open_with_flags(lib.join("search.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let search_out = search_keyword(&con, &lib, &cat, "boil", 5, "any", true, false).unwrap();
        assert_eq!(search_out["results"].as_array().unwrap().len(), 1);
        assert_eq!(search_out["results"][0]["doc_id"], "manual");
        assert_eq!(search_out["results"][0]["page"], 2);
        assert_eq!(search_out["results"][0]["text"], "Page two: boil water for one minute.");
        // Empty search emits explicit `No matches (0)` hint; limit-reached search emits `Showing N` hint.
        let empty_out = search_keyword(&con, &lib, &cat, "zzz_no_such_term", 5, "any", false, false).unwrap();
        assert!(empty_out["results"].as_array().unwrap().is_empty());
        assert!(empty_out["hint"].as_str().unwrap().contains("No matches (0)"));
        let capped_out = search_keyword(&con, &lib, &cat, "boil", 1, "any", false, false).unwrap();
        assert!(capped_out["hint"].as_str().unwrap().contains("Showing 1 results"));

        let place_hits = query_places(&dir.join("derived/geo"), "Mapton", 5).unwrap();
        assert_eq!(place_hits.len(), 1);
        assert_eq!(place_hits[0]["name"], "Mapton");

        // End-to-end try_run handles search, place, read, open --dry-run directly in Rust.
        let s = dir.to_string_lossy().into_owned();
        let argv = |xs: &[&str]| xs.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(try_run(&argv(&["--data", &s, "search", "boil", "--keyword-only"])), Some(0));
        assert_eq!(try_run(&argv(&["--data", &s, "place", "Mapton"])), Some(0));
        assert_eq!(try_run(&argv(&["--data", &s, "guide"])), Some(0));
        assert_eq!(try_run(&argv(&["--data", &s, "guide", "hurt"])), Some(0));
        assert_eq!(try_run(&argv(&["--data", &s, "guide", "nope"])), Some(1));
        assert_eq!(try_run(&argv(&["--data", &s, "guides"])), None);
        assert_eq!(try_run(&argv(&["--data", &s, "read", "manual", "--pages", "1-2"])), Some(0));
        assert_eq!(try_run(&argv(&["--data", &s, "open", "manual", "2", "--dry-run"])), Some(0));
        assert_eq!(try_run(&argv(&["--data", &s, "open", "--dry-run", "--", "manual", "2"])), Some(0));
        assert_eq!(try_run(&argv(&["--data", &s, "read", "missing"])), Some(1));

        // HELP_KINDS stays sorted alphabetically (matching Python's sorted(S.HELP)).
        let keys: Vec<&str> = HELP_KINDS.iter().map(|(k, _)| *k).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(keys, sorted);

        // Confinement: page_texts refuses path traversal and escaping symlinks.
        let outside = dir.join("outside.txt");
        fs::write(&outside, "CANARY").unwrap();
        let esc = lib.join("text/escape.txt");
        symlink(&outside, &esc).unwrap();
        assert!(page_texts(&lib, &json!({"id": "x", "text_path": "../outside.txt"})).is_empty());
        assert!(page_texts(&lib, &json!({"id": "escape"})).is_empty());
        assert_eq!(safe_cache_stem("../../evil"), "______evil");

        // Non-fast commands and malformed flags fall back to Python.
        assert_eq!(try_run(&argv(&["--data", &s, "index"])), None);
        assert_eq!(try_run(&argv(&["--data", &s, "transcript", "video-a"])), None);
        assert_eq!(try_run(&argv(&["--data", &s, "search", "--bogus"])), None);

        // ZIM presence causes search/status to fall back to Python so ZIM search stays intact.
        fs::create_dir_all(lib.join("collections")).unwrap();
        fs::write(lib.join("collections/test.zim"), b"zim").unwrap();
        assert_eq!(try_run(&argv(&["--data", &s, "search", "boil", "--keyword-only"])), None);
        // Filtering to --kind manual still uses Rust fast-path even when ZIMs exist.
        assert_eq!(try_run(&argv(&["--data", &s, "search", "boil", "--kind", "manual", "--keyword-only"])), Some(0));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_installed_checks_user_local_bin_without_path_or_socket() {
        let dir = std::env::temp_dir().join(format!("lastbook-recall-installed-{}", std::process::id()));
        let home = dir.join("home");
        let cfg = home.join(".config");
        let sock = dir.join("missing.sock");
        fs::create_dir_all(home.join(".local/bin")).unwrap();
        let empty_path = dir.join("empty-bin");
        fs::create_dir_all(&empty_path).unwrap();

        fs::write(home.join(".local/bin/recall"), b"#!/bin/sh\n").unwrap();
        assert!(recall_installed_in(Some(empty_path.as_os_str()), &home, &cfg, &sock));
        fs::remove_dir_all(&dir).unwrap();
    }
}
