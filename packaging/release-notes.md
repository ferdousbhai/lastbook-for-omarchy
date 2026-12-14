Lastbook for Omarchy v1.5.8 speeds up the built-in offline assistant with KV-cache prefix reuse, tighter tool schemas, context-window compaction, and `omarchy-local-ai` discovery.

- Multi-turn KV-cache reuse and compaction: keeps a single stable system prompt across turns, attaches page context and prefetched snippets to the latest user message, trims oversized tool outputs and older turns to fit model `n_ctx`, and skips weak tail prefetch expansions.
- Leaner tools and cleaner output: trims tool schemas, omits `lookup_place` when asking about the current page or when no offline maps exist, strips inline `<think>` blocks during streaming, and keeps the default Omarchy agent fallback strictly CLI-based.
- Faster local model discovery: probes local endpoints with a 150ms TCP check and integrates with `omarchy-local-ai` discovery, `start`, and `hold`.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.6/install.sh &&
  echo "25abaf38189fc7a5261a76923664df0c35e5d5a2734d5384c4c69be8fd4c57b9  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
