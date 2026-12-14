Lastbook for Omarchy v1.5.7 adds the built-in assistant with PDF vision, default Omarchy agent fallback, and a tonal UI refresh.

- Built-in assistant: answers questions over your local library using a local OpenAI-compatible server with three tools (`search`, `read`, `lookup_place`) and PDF page vision (`read_pages` and Ask about this page).
- Default Omarchy agent fallback: when no local model server is running, Lastbook falls back to your default Omarchy agent cleanly.
- UI polish on upgraded `omui`: tonal surfaces, flush 1px pane hairlines, calmer sidebar and toolbar rhythm, and cleaner assistant and reader typography.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.6/install.sh &&
  echo "25abaf38189fc7a5261a76923664df0c35e5d5a2734d5384c4c69be8fd4c57b9  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
