# Offline map architecture

All map files are built on-device during setup; upstream Lastbook's US-only map files are ignored and dropped ([SETUP-API.md](SETUP-API.md#where-things-go)). Network rules match the rest of the app ([Privacy and network use](../README.md#privacy-and-network-use)): the window never touches the network and setup fetches only on explicit user action.

## Map files (`derived/geo/`)

Preserved across pack upgrades (`maps.ours`; not tied to any pack):

| File | Contents | Builder |
|---|---|---|
| `world.mbtiles` | OSM vector tiles (Protomaps basemap schema), zoom 0-8 (~0.6 GB) | `engine/setup/maps.py` |
| `regions-<id>.mbtiles` | Street-level OSM vector tiles, zoom 9-15, per chosen region | `engine/setup/maps.py` |
| `world-places.sqlite` | GeoNames gazetteer: countries, admin1, places >= 500 pop + local seats (~240k rows; 15k+ with alternate names; ~40 MB) | `engine/setup/maps.py` |

Older installs with 15k-only gazetteers have SQLite `user_version = 0` (`maps.PLACES_VERSION = 2`); `maps.places_current()` flags them as missing so *Library and downloads* offers a ~55 MB rebuild (never fetched automatically).

## Window rendering and UI (`native/src/map.rs`, `mvt.rs`)

- Opens every `regions-*.mbtiles` (finest wins) then `world.mbtiles`, upscaling coarser tiles when needed. Hand-decodes MVT v2 (`mvt.rs`) and draws via Cairo in the active Omarchy theme's palette.
- First open frames the most recently created `regions-*.mbtiles` (`bounds`). `Route::MapAt` (`map:LAT,LON`) opens at the requested coordinate.
- **Help points**: read from the `pois` layer starting at zoom 13. `HELP` in `map.rs` defines icons, legend, and nearest-help groups: Medical help `H` (`hospital`, `clinic`, `doctors`), Pharmacy `+`, Fire `F`, Police `P`, Drinking water `W`, Shelter `S`, Public toilet `T`, Food shop/market `M`. Adding a kind takes one entry in `map.rs::HELP` and `server.py::MAP_HELP`.
- **Nearest help** (`/api/near?lat=&lon=[&to=LAT,LON]`, `server.py::near_help()`): calls the same `near()` lookup as CLI `--nearby` (up to 5/kind; panel shows `PER_GROUP = 4`). Below zoom 11 (`PLACE_ZOOM`, > ~50 km view), center lookup asks for a town and lists installed regions instead of pinning. When uncovered, returns zero POIs (never shows distant maps) and lists up to 3 smallest covering regions (`maps.covering()`) with inline download buttons (standard `/api/setup/start` jobs; ocean points show none).
- **Covering-box disambiguation**: regions only have bounding boxes that overlap neighbors (e.g., Paris inside Picardie/Centre). A region is offered if the point lies >= 15% inside its box from every edge or matches the nearest town's admin1/country; once a country is identified, foreign regions are excluded.
- **Place search** (`/api/places`, `server.py::places()`): searches `world-places.sqlite` or parses decimal `LAT,LON`. Returns `match` (`exact`, `alternate name`, `partial`, `coordinates`) and `onMap` (bool). Ranked by match quality (large-city alternate names like "Bombay" beat small exact villages), then `rank` (0 country; 1 admin1/capital/>1M; 2 >100k; 3 >15k; 4 >1k; 5 rest). Unlisted hamlets (<500 pop, no seat) require coordinates.

## Cutting maps in setup (`engine/setup/maps.py`)

All requests go through `engine/setup/download.py`:
- Fetches the latest Protomaps daily PMTiles archive (`build-metadata.protomaps.dev`, `build.protomaps.com`) via HTTPS range requests: zoom 0-8 globally for `world.mbtiles`, bbox zoom 9-15 for regions.
- Builds `world-places.sqlite` from GeoNames (`download.geonames.org`: `cities500.zip` ~14 MB, `countryInfo.txt`, `admin1CodesASCII.txt`).
- Writes `<name>.part` and renames on completion. Pause or network failure resumes from `.part` while the same daily build stays newest; Cancel deletes `.part`; crash remnants clear on next map job. Daily cuts have no published checksum; tile directories and gazetteer are validated before swap.
- Region catalog: `packaging/arch/map-regions.json` (554 Geofabrik boxes, 541 with `offered: true`, built by `tools/make_region_list.py`; continents and giant countries omitted in favor of sub-regions). Antimeridian regions (Alaska, Fiji, New Zealand, Russian Far East) have `w > e` and split `bboxes` unioned during extraction.

Credits: map data © OpenStreetMap contributors (ODbL), tiles by Protomaps; place names from GeoNames (CC BY 4.0).

## The map offer

When online and located outside all installed street maps, `engine/setup/here.py` offers covering regions with zero network requests:

1. **Online check**: inspects `/proc/net/route` and `/proc/net/ipv6_route` for a default route.
2. **Location priority**:
   - Omarchy weather location (`~/.local/state/omarchy/settings/weather.json` with coords): exact (`maps.covering` + `pick`).
   - User-entered town in `setup.json` `places` (keyed by timezone so travel remembers prior towns and never deletes maps): exact.
   - System timezone (`/etc/localtime` -> `zone1970.tab` main city; UTC = no offer): offers up to 6 regions (`NEAREST`); suppressed if any street map is installed within 400 km (`QUIET_KM`).
3. **Surfacing and opt-out**: shown in setup, startup dialog (allows offline town entry when only timezone is known), and as `map_offer` in `lastbook place` / `lastbook status`. Suppressed during active/resumable downloads, when `map_offer: false` in `setup.json`, or with `LASTBOOK_MAP_OFFER=0`.

## CLI nearby help (`lastbook place --nearby`)

`server.py::near()` uses `engine/map_pois.py` to scan `regions-*.mbtiles` directly: gzip-decompresses tiles (64 MiB cap `MAX_TILE`, LRU cache) and hand-decodes only the MVT v2 `pois` layer (no protobuf dependency).

- Runs only when the top place is `exact`, `alternate name`, or `coordinates` and `covered: true`. Otherwise `nearby: []` with `nearby_note` (plus `regions_installed` if uncovered).
- Expanding search rings start at ~2 km (`NEAR_KM / 64`) and double up to 140 km (`NEAR_KM = FULL_KM * 4`), stopping once 5 points/kind fall within the scanned radius. Uses great-circle distance, latitude-adjusted longitude spans, and antimeridian wrap.
- **Zoom step-down**: zoom 15 out to 35 km (`FULL_KM`, every POI), then zoom 14 and 13 beyond (major hospitals only; pharmacies/clinics >35 km away will not appear).
- Same-name POIs within ~80 m deduplicate into one entry (node + building).
- **Kind mapping**: allowed values are `server.HELP`; aliases in `map_pois.KINDS`: `drinking_water` -> `drinking_water|water_point`, `toilet` -> `toilets`, `town_hall` -> `townhall`, `bicycle_shop` -> `bicycle`. Gotchas: OSM `shelter` is any covered spot (bus/rain shelter, hut), not an evacuation shelter; `chemist` may not sell medicines.

## Testing map changes

- `app/tests/test_maps.py` (PMTiles math/directories, upgrade preservation, POI decoding across antimeridian/60 N/damaged tiles), `test_cli.py` (`place --nearby`), `test_map_near.py` (`/api/near`, region suggestions).
- QA scripts in `native/dev/qa/`: `map.jsonl` (Mapton covered vs Testville uncovered from `native/dev/seed.py`), `offer.jsonl`, `offer-town.jsonl`, `map-download.jsonl`.
- Rendering changes require light and dark screenshots (`native/dev/preview.sh`).
