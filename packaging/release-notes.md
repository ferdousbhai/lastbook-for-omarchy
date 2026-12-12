Lastbook for Omarchy v1.5.4 speeds up the desktop app, search engine, and map rendering, updates core packaging dependencies, and polishes the bar plugin.

- Faster window and map: flat MVT tile buffers, cached ancestor tiles during zoom (no blank-water flashes), async video thumbnails with a bounded texture cache, speculative next-page PDF prefetching, off-thread text folding, cached catalog/shelf/WebKit state, and typed engine IPC.
- Faster search and encyclopedias: deferred FTS5 snippets, overlapped Recall embedding with FTS5 and encyclopedia lead prep, blocked float16 semantic scoring, streaming encyclopedia HTML parsing, faster map POI and region lookups, and lazy Python imports.
- Shell plugin: shows an open book on the bar matching the app icon, tightens search debounce, and flushes pending queries immediately on Enter. Update the plugin with `omarchy plugin update ferdousbhai.lastbook`.
- Fixes and packaging: logic, safety, and concurrency bug fixes with regression tests; updated to `libzim` 4.1.0, `pypdfium2` 5.15.2, and `omui` 0.7.1; dropped the Python 3.14-only version pin so the package stays compatible across Python upgrades; trimmed Rust dependencies, docs, and agent skill. The installer is the same file as in v1.5.2, so the install command still names that release.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
curl -fsSLO https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.2/install.sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT && cp install.sh "$f" && echo "72011c36b6f3fe719d550412bf0a32c1d7253831ad1ca3de33dcb9a9e4074fcc  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
