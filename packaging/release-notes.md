Lastbook for Omarchy v1.5.10 hardens coding-agent skill refreshes and fixes a narrow-to-wide sidebar toggle race.

- Required an explicit `.opted-in-by-lastbook` consent marker written only by `lastbook skill install` (or `install.sh --with-skill`) before upgrades refresh `SKILL.md`, leaving pre-1.5.6 copies untouched until opted in.
- Refused symlinks and non-regular files at `~/.agents/skills/lastbook`, `SKILL.md`, and marker files during skill install, refresh, and uninstall.
- Fixed `toggle_sidebar` immediately after a narrow-to-wide resize so the sidebar does not collapse back on the next frame.
- Updated pinned installer `RELEASE_TAG` to `v1.5.10`.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.10/install.sh &&
  echo "bd63308dc4f7cc1cb9697a303014a2af61789424ca078a2f9a088a9f9c7e985a  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
