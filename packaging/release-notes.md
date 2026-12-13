Lastbook for Omarchy v1.5.5 adds federated search flags for callers like Recall for Omarchy and speeds up semantic and encyclopedia search.

- Federated search CLI: added `--scores` and `--keyword-only` to `lastbook search` and `lastbook search --serve` so integrated callers can read per-hit relevance fields (`score`, `found_by`, `cosine`, `z`, `word_coverage`, and top-level `meaning`) or run keyword-only without changing default JSON output.
- Faster encyclopedia search: skips deep HTML parsing and passage embedding for off-topic leads below `DEEP_FLOOR`, reuses the opening lead cosine when passage 0 matches the lead, stops `lead_only` HTML parsing once the first passage is full, caches `libzim` searchers and per-query candidate leads, and batches SQLite lead-cache lookups.
- Faster semantic search and IPC: replaces `np.median` with `np.partition` scoring, overlaps encyclopedia embedding with library semantic scoring when leads are prepared, and keeps a persistent Unix socket connection to Recall with automatic reconnect.
- The installer is the same file as in v1.5.2, so the install command still names that release.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
curl -fsSLO https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.2/install.sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT && cp install.sh "$f" && echo "72011c36b6f3fe719d550412bf0a32c1d7253831ad1ca3de33dcb9a9e4074fcc  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
