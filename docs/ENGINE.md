# Engine architecture and wire protocol

The GTK 4 window (`native/`) spawns Python (`app/engine_pipe.py`) as a child process and exchanges length-prefixed binary frames over stdin/stdout. Zero listening ports or sockets. The engine exits when stdin closes (draining in-flight requests up to 30 s).

## Pipe protocol and bridge lanes

Every message in both directions uses a 9-byte big-endian frame prefix `[magic: 0x01][header_len: u32][payload_len: u32]` followed by `header_len` UTF-8 JSON bytes and `payload_len` raw payload bytes (zero Base64 overhead).

1. **Request** (`native/src/engine.rs` -> `app/engine_pipe.py`): header `{"id": 7, "method": "GET", "path": "/api/find?q=water"}` (POST attaches raw request body bytes in the payload, max 256 KiB for setup in `app/bridge.py`, 64 MiB for `/api/chat`, 64 KiB in setup; cancellation sends `{"cancel": 7}`). Malformed frames or missing/bool `id` are ignored.
2. **Dispatch** (`app/bridge.py`): invokes `server.Handler` (subclass of `engine/library.py::Handler`) directly without HTTP/1.1 framing across isolated worker lanes (`LANES`):
   - `small` (48 workers): `/api/*`, `/reader.css` (high concurrency so slow searches do not block fast calls).
   - `render` (2 workers): `?pdf-page=N` (PDFium is lock-serialized anyway).
   - `large` (6 workers): files, ZIM entries, PDF viewer HTML.
3. **Response**: frames sharing `id`: one header `{"id", "head": status, "type": mime}`, zero or more `{"id", "data": true}` frames whose raw binary payload carries the body chunk (<= 1 MiB chunks), and one `{"id", "end": bool}`. `"end": false` means truncated; the window discards it. Bodies > 64 MiB (`BIG_BODY`) are rejected with `403` before transfer.
4. **Unsolicited events** (no `id`, empty payload):
   - Startup: `{"ready": {"setup": bool, "data": path|null, "library": path, "version": str, "notice"?: str}}` (or `{"error": str}` if the library fails to open). With no library, only `/api/setup/*` is served ([SETUP-API.md](SETUP-API.md)).
   - `{"restart": folder}` after setup `finish`; `{"job": state}` on every setup job state save (window polls progress only while the setup view is active).

The window serves non-HTML static library assets (`native/src/web.rs`, enforcing the same canonicalized `library-data/` confinement as `engine/library.py::file_ok`, forwarding HTML/ZIM/PDFs to Python), thumbnails, PDFs (`native/src/pdf.rs` via `dlopen` of pypdfium2's `libpdfium.so`), and videos (`native/src/videos.rs` via GStreamer) directly from disk using paths from `ready`. Map vector tiles (`native/src/map.rs`) are decoded and rasterized on a dedicated background worker thread backed by an LRU tile cache.

## Endpoints

| Path | Behavior |
|---|---|
| `/api/topics` | Resolved curated guides (`content/topics/` + `catalog.json`); items missing from this pack are omitted |
| `/api/find?q=&kind=` | Keyword search grouped by document with trusted-source ranking |
| `/api/retrieve?q=&k=&kind=` | Hybrid fused passages (FTS5 + Recall semantic + ZIM) with provenance |
| `/api/doc/<id>` | Single `catalog.json` record |
| `/api/text/<id>` | `{pages: [str, ...]}` split on `\f` (PDFs, saved pages, slides; 404 otherwise) for find/copy |
| `/api/related?doc=<id>` or `?path=<uri>` | `{results: [...]}` up to 5 related docs (same shape as `/api/retrieve` without page/time/excerpt; `path` is `/pages/...` or `/zim/...`); uses semantic centroid (`retrieval.Index.centroid`, no Recall needed) if indexed, else `server.hybrid` on title |
| `/api/search-status` | Meaning-search status (`ready`, `complete`, `coverage`, `state`, `recall`, counts; same schema as `lastbook status`) |
| `/api/transcript/<video_id>` | Timed transcript cues |
| `/api/videos`, `/api/videos/all?q=` | Video rails and full video search |
| `/api/shelves`, `/api/shelf/<id>` | Shelf catalog and shelf contents |
| `/api/places?q=` | GeoNames search or `LAT,LON` with `match` and `onMap` ([MAPS.md](MAPS.md)) |
| `/api/near?lat=&lon=[&to=LAT,LON]` | `{covered: true, points: [{cls, label, name, lat, lon, km, dir}]}` (up to 5/kind in `MAP_HELP`), or `{covered: false, points: [], regions: [{id, name, bytes, installed}]}` (up to 3 smallest covering regions; `bytes` null until installed); with `to`: `{km, dir}`; 400 on bad coords |
| `/api/encyclopedias` | ZIM inventory `{file, title, description, articles, main}` |
| `/api/encyclopedia/random?file=` | Random non-empty article (redirects followed) `{file, title, wiki, snippet}`; 404 if none |
| `/api/library` | Library summary and semantic index state |
| `/api/setup/*` | Setup and downloads ([SETUP-API.md](SETUP-API.md)) |
| `/zim/<file>/<article>` | ZIM article with scripts and external links stripped (`engine/saved_pages.py`) |
| `/documents/...`, `/pages/...`, `/videos/...`, etc. | Library files; saved HTML sanitized, PDFs replaced with script-free HTML + lazy `?pdf-page=N` PNGs (`bridge._answer_pdf`), videos capped at first 8 MiB (`VIDEO_PIECE`) |

### File confinement and web sandbox

`engine/library.py::file_ok` resolves symlinks via `realpath` and restricts reads to `SERVED_FOLDERS` (`documents`, `pages`, `videos`, `videos-external`, `transcripts`, `metadata/videos`, `courses`, `collections`, `assets`) plus root `reader.css`. It refuses hard links (`st_nlink > 1`), hidden paths, `*cookie*`, `video-auth*`, `*.info.json`, and `tools`/`logs`/`work`/`runtime`. `native/src/web.rs` renders HTML in an ephemeral WebKitGTK 6 view with JS disabled and all non-`lastbook:` URLs blocked.

## Search

`server.hybrid()` fuses three ranked lists via reciprocal-rank fusion (RRF), returning passages with provenance (doc ID, PDF file page, video timestamp, or ZIM section):

1. **Keyword** (`server.py`): read-only SQLite FTS5/BM25 over `library-data/search.sqlite`, with synonym expansion (`server.SYN`).
2. **Semantic** (`retrieval.py`): ~1,100-char chunks embedded via Recall for Omarchy's EmbeddingGemma over its owner-only Unix socket (`$XDG_RUNTIME_DIR/recall-for-omarchy.sock`). Stored in `derived/index/semantic.sqlite` (passages, per-doc signatures, model metadata) and append-only `vectors.f16` (memmapped by readers). Incremental re-check every 5 min; single writer via `derived/index/indexer.lock`; model or vector-width mismatch triggers rebuild. Without Recall this list is empty.
3. **Encyclopedias** (`encyclopedia.py`): ZIM Xapian full-text and title indexes find candidates in milliseconds (no pre-built disk vectors). With Recall, reranks candidate openings and top passages (<= ~26 short texts/query) and drops weak matches; without Recall, keeps FTS5 whole-word title matches. The best qualifying article reserves the final slot when `k >= 6`.

## CLI and agent skill

- **Dispatch**: `native/src/cli.rs` checks arguments; fast read-only commands (`search`, `search --serve`, `place`, `status`, `guides`, `guide`, `read`, `page`, `open`) run directly in Rust (`native/src/fast_cli.rs`, no GTK and no Python startup) and lazily `exec` `app/cli.py` only when ZIM, Recall semantic search, Setup, Assistant, or another Python-only command is needed. Both paths print identical JSON on stdout and exit `0` (including no matches) or `1` (one-line error on stderr).
- **`search --serve`** (`app/cli.py::serve`): loads library once, prints `{"serving": "search", "version", "limit", "kind", "idle", "counts"}` (plus `"scores": true` / `"keyword_only": true` when requested via `--scores` / `--keyword-only`), then reads one UTF-8 query per line on stdin (<= 65,536 bytes; oversized or failed queries return `{"query", "error"}`; empty lines return `results: []`) and outputs one `search` JSON line per query in order. Reloads changed library between queries; exits `0` on EOF, `--idle` timeout (default 600 s), or broken pipe. Pre-1.5.2 binaries reject `--serve` with exit 1, letting callers like `plugin/Backend.qml` fall back to `status` and per-query invocations. `--scores` retains `score`, `found_by`, `cosine`, `z`, `word_coverage`, and top-level `meaning` for federated callers such as Recall.
- **Background indexing**: `lastbook index [--wait S] [--pause S]` builds the semantic index in the foreground (progress JSONL on stderr); driven by `packaging/systemd/lastbook-index.{service,path}` (`PathChanged=%t/recall-for-omarchy.sock`, `Type=exec`, idle CPU/IO priority).
- **Agent skill**: `skills/lastbook/SKILL.md` is embedded via `include_str!` in `native/src/cli.rs` and installed only when opted in (`lastbook skill install` or `install.sh --with-skill`) to `~/.agents/skills/lastbook` (tracked by `.managed-by-lastbook` and `.opted-in-by-lastbook`, symlinked from `~/.claude/skills` and `~/.codex/skills`). Explicitly opted-in copies refresh on upgrades (except `index`). Preserves non-Lastbook skills, pre-opt-in copies, and symlinked paths, and honors `~/.config/Lastbook/skill-declined` (`lastbook skill uninstall`). `app/tests/test_cli.py` and `cli.rs` tests enforce command parity with `SKILL.md`.
- **Stable path & sources**: non-override runs maintain `~/.local/share/Lastbook/library` -> `<data>/library-data` (`app/main.py::link_library`). When `GHOST_SOURCES` is set, display commands append JSONL source items (`app/cli.py::shown`, max 50 items/call) with `id` accepted by `lastbook open`.

## Storage invariants

- `library-data/` is strictly read-only; `catalog.json` hot-reloads on mtime/size change.
- All engine-generated data lives under `<data>/derived/`: `index/`, `cache/`, `geo/`, and `logs/` (`lastbook.log` rotated at 5 MiB x 3 in installed builds).
- Guide edits must pass `tools/validate_topics.py`.
