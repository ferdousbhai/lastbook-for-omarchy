Lastbook for Omarchy v1.7.0 simplifies the CLI, hardens file and loopback confinement, fixes a setup offer race, and updates dependencies and packaging.

- CLI cleanup and agent ergonomics: folded `guides` into `lastbook guide [ID]` (with a `Try: lastbook guide` hint in both Rust and Python CLIs), improved CLI errors and pagination/empty hints, and tightened the bundled `SKILL.md`.
- Security and setup reliability: hardened file and loopback confinement, fixed a setup offer race, and tightened UI and plugin copy.
- Dependencies and packaging: enforced a `native/Cargo.lock` external-crate budget, upgraded `omui` (0.8.0), `gtk4` (0.11.5), `rusqlite` (0.44.0), and `pypdfium2` (5.16.1), and switched Arch dependencies from `gcc-libs` to `libgcc` and `libstdc++`.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.10/install.sh &&
  echo "bd63308dc4f7cc1cb9697a303014a2af61789424ca078a2f9a088a9f9c7e985a  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
