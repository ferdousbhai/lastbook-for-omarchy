# Setup contract (`native/src/setup.rs` <-> `engine/setup/`)

First run (no library found) opens setup; once installed, *Library and downloads* reuses the same screens and endpoints to upgrade, add maps, or repair. Setup follows the strict network and atomic-swap rules in [Privacy and network use](../README.md#privacy-and-network-use).

## Modules (`engine/setup/`)

| File | Responsibility and invariants |
|---|---|
| `download.py` | Only module allowed to open network connections (`scan_package.py` enforces). HTTPS:443 to `ALLOWED_HOSTS` only via `http.client` (never reads system proxy); redirects restricted to `ALLOWED_HOSTS` (max 5). Resumes via HTTP Range; validates ETag client-side on `206` because R2 ignores `If-Range`. Streaming SHA-256. Reconnects stalled streams (<1 KiB/s over 2 min) and fails dead lines (<512 KiB over 15 min). |
| `roots.pem` | 6 Mozilla root certs; downloader never uses the system trust store. Rebuild: `packaging/setup_roots.py <certifi cacert.pem>`. Verify: `packaging/check_tls_roots.py`. Required by `scan_package.py`. |
| `manifest.py` | Loads bundled `setup/manifest-v1.json`; fetches `https://downloads.lastbook.org/manifest-v1.json` only on explicit `POST /api/setup/check`. Accepts fetched copy only if `version == 1` and all URLs match `ALLOWED_HOSTS`. |
| `hardware.py` | Reads free/total space for app data dir and open library disk for recommendations and space checks. |
| `install.py` | Pre-write zip validation (zip-slip, absolute paths, symlinks/special files, case clashes, encryption, `installed_bytes` cap). Unpacks via `.partial` files (resumable), strips `DROPPED`, performs single-rename swap, rolls back on open failure. |
| `here.py` | Local-only location/online check for map offers ([MAPS.md](MAPS.md#the-map-offer)). |
| `maps.py` | Cuts `world.mbtiles` and `regions-*.mbtiles` from Protomaps PMTiles and builds `world-places.sqlite` from GeoNames via `download.py`. |
| `api.py` | Implements `/api/setup/*`, job runner (`job.json`, lock, pause/resume/cancel/retry), local file detection, recommendations, and setup-mode `SetupServer`. |

## Manifest and allow-list

- Bundled copy: `packaging/arch/manifest-v1.json` (installed as `setup/manifest-v1.json`; schema-tested in `app/tests/test_setup.py`). Lists upstream pre-built packs; multi-file packs download sequentially. `installed_bytes` is measured unpacked size minus `DROPPED`; `available: false` disables selection.
- `ALLOWED_HOSTS` (`download.py`): `downloads.lastbook.org`, `build-metadata.protomaps.dev`, `build.protomaps.com`, `download.geonames.org`.

## Where things go

- **Library**: `LastbookData` (`library-data/`, `derived/`), defaulting to `$XDG_DATA_HOME/Lastbook/LastbookData`, remembered in `$XDG_CONFIG_HOME/Lastbook/settings.json`.
- **Staging**: `<parent>/LastbookData.setup/{downloads,unpack}/` (`.part` + sidecar `.json` with URL, size, SHA-256, bytes done, ETag).
- **Trust boundary**: job state lives in `<settings>/setup/job.json` and staged switch in `<settings>/setup/pending.json`, never inside `LastbookData.setup/` (which may come from an untrusted copy or drive).
- **Dropped upstream US maps (`install.DROPPED`)**: `derived/geo/{national.sqlite,national-status.json,map.sqlite,places.sqlite,water.sqlite,terrain.sqlite,crops.sqlite,socal-cells.json,addresses}`, `library-data/geography/resources/atlas.sqlite`, `map-set.json` (plus SQLite `-wal`/`-shm`/`-journal` sidecars). Skipped on unpack (~1.7 GB saved on Small), ignored by repair, cleaned at startup by `install.drop_upstream_maps()`.
- **Upgrade preservation**: carries only on-device maps (`world.mbtiles`, `world-places.sqlite`, `regions-*.mbtiles`). If the old library holds unrecognized extra folders (e.g., upstream `models/`), it is kept and reported in the startup notice.
- **Disk space**: requires `download_bytes + installed_bytes + 2 GB` (`SPACE_MARGIN`) on the target disk. Zips are deleted after verified unpack.
- **Local reuse**: `found` / `use` detects `Lastbook-*.zip` (exact published filename) in app data dir, open library, or chosen path, plus existing `LastbookData` dirs. Files are used only after size + SHA-256 match the manifest.

## Endpoints (`/api/setup/*`)

Served over the JSON pipe (`SetupServer` in first-run mode; `server.py` delegates `/api/setup/` in manage mode). Errors return `{error, code}` with HTTP `400`, `409` (`busy`, `not_done`), or `507` (`no_space`).

| Request | Response |
|---|---|
| `GET /api/setup/state` | `{mode: "first-run"\|"manage", hardware, manifest: {source: "bundled"\|"fetched", published, packs}, current: {folder, pack, content_revision, osm}\|null, found, recommend: {pack, why, folder, need_bytes}, job, map_regions, world_bytes, here, map_offer}` |
| `POST /api/setup/start` `{pack?, folder?, world?, regions?}` | New `job` (or `507` `{error, need_bytes, free_bytes}`). With a pack, maps build into staging; without one, straight into open library |
| `POST /api/setup/start` `{repair: true}` | Manage mode: checks all files against `pack-manifest.tsv` (ignoring `DROPPED`); re-downloads and stages swap only if corrupt/missing, else `done` |
| `GET /api/setup/job` | Current `job` |
| `GET /api/setup/here` | `{here, map_offer, towns}` (`towns`: whether offline place search is available) |
| `POST /api/setup/place` `{name, detail, lat, lon}` | Saves user's town for current timezone; returns `here` response |
| `POST /api/setup/offer` `{ask}` | Sets `map_offer` flag; returns `{map_offer, here}` |
| `POST /api/setup/check` | Fetches remote manifest (10 s timeout), returns `state` (only endpoint that contacts network without starting a job) |
| `POST /api/setup/pause`, `/resume`, `/cancel`, `/retry` | Updated `job` |
| `POST /api/setup/use` `{path}` | Verifies local library folder or pack zip; returns `job` |
| `POST /api/setup/finish` | `{ok: true, folder}`; remembers folder and emits `{"restart": folder}` |

**Payload details**:
- `found`: `[{kind: "library"|"pack", path, name, id, size, size_ok}]`.
- `hardware`: `{disks: [{path, free_bytes, total_bytes}]}` (app data dir + open library disk only).
- `map_regions`: `[{id, name, parent, bbox: [w,s,e,n], bboxes?, offered}]` (`w > e` with split `bboxes` across antimeridian). `world_bytes` is the pre-count estimate (`~650 MB` world+places, or `~55 MB` places-only when `current.osm.places` is false due to old `PLACES_VERSION`).
- `current.osm`: `{world, places, regions: [{id, name, bytes}]}`.
- `here`: `null` or `{place, source: "weather location"|"town you gave"|"time zone", exact, area, pick, regions: [{id, name}], text}`.
- `job`: `{id, state, items: [{id, kind: "pack"|"osm", title, state, source: "found"|"download", bytes_done, bytes_total, rate_bps, eta_s, error, paused_from?}], error, started, folder}`.
  - For `kind: "osm"`, item `id` is `"world"`, `"places"`, or a region ID; a region's `bytes_total` is only known once its turn starts and tiles are counted. `bytes_done`/`bytes_total` track unpacked bytes of `installed_bytes` during `unpacking` and full file bytes for `source: "found"`.
  - Item states: `waiting` -> `downloading` | `paused` -> `verifying` -> `unpacking` -> `activating` -> `done` | `failed`.
  - Error codes: `no_space`, `network`, `disk` (local write error; never auto-retried), `checksum` (corrupt download auto-retries once before failing), `unpack`, `activate`, `cancelled`, `found_mismatch` (carries `file`; leaves local file untouched, stops offering it, `retry` switches `source` to `"download"`).
  - After restart, interrupted items resume as `paused` with `paused_from` (`downloading`|`verifying`|`unpacking`|`activating`), HTTP Range for packs, and `.part` resume for OSM cuts on the same daily build.

## Switch, rollback, and cleanup

- Every job save emits `{"job": state}` over the pipe (`on_job`). Closing the window during an active job prompts: background (hides window, reopens on stop), stop (pauses and exits), or keep open (`Escape`).
- Upgrades and new libraries stage their switch until `finish` triggers `{"restart": folder}`, so nothing renames while open. On restart, `api.startup()` moves old `LastbookData` to `LastbookData.old-<YYYYMMDD>` (or `-<n>`), swaps the new library in, and copies local maps.
- If the new library fails to open, `engine_pipe.py` rolls back to the old library once and surfaces the failure in `ready.notice`.
- Once open succeeds, `api.opened()` deletes the tracked `old` folder (persisted in `setup.json` so interrupted deletes finish at next start) on a background thread, strictly requiring a real sibling matching `<library>.old-<8 digits>(-<n>)?`.
