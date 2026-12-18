Lastbook for Omarchy v1.6.0 moves engine IPC to length-prefixed binary frames, adds direct Rust static asset serving, async Cairo map rendering, a Rust read-only CLI fast-path, pooled resumable downloads, and leaner panel and assistant handling.

- Binary engine pipe and direct static assets: the GTK window and Python engine now exchange length-prefixed binary frames with zero Base64 overhead, and Rust serves static reader assets directly.
- Async `TileWorker` map rendering: moves Cairo map tile rasterization off the UI thread with a 64 MiB byte-budgeted LRU cache and worker-side decoded MVT cache.
- Rust read-only CLI fast-path: common read-only `lastbook` commands (`search`, `read`, `page`, `place`, `status`, `guides`, `guide`, `open`) run natively in Rust without spawning Python, falling back to Python when ZIM, Recall, or setup flows are needed.
- Pooled, resumable downloads: reuses keep-alive TLS/HTTP connections across requests, keeps up to `LEAVES_KEPT=256` PMTiles leaf directories in memory across `measure()` and `run()`, enables gzip on non-binary JSON/text payloads, and hardens `.part` resumes (including HTTP 416 recovery).
- Leaner shell panel and chat: the Omarchy QML panel starts a single `lastbook search --serve` process (reading library counts from its ready line), idle chat runs zero redraw timers, cancelling an assistant turn aborts active sockets and reaps agent process-group descendants immediately, and local-AI holds use direct shared `flock` locks.
- Removed arbitrary limits and silent truncations across the engine, CLI, UI, and shell plugin, and fixed direct WebView `Ctrl+A`/`Ctrl+C` copy dispatch.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.10/install.sh &&
  echo "bd63308dc4f7cc1cb9697a303014a2af61789424ca078a2f9a088a9f9c7e985a  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
