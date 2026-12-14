Lastbook for Omarchy v1.5.6 hardens the package installer and makes coding-agent skill registration opt-in.

- Release-bound initial package installation: `install.sh` now fetches the signing key and initial package from `v1.5.6` before switching `/etc/pacman.d/lastbook-for-omarchy*.conf` to signed latest releases for ongoing `omarchy update` (pass `--pin-release` to stay on `v1.5.6`), using the unified atomic `add_signed_repo` implementation shared across the Omarchy app suite.
- Single-step checked install command: root downloads `install.sh` directly to its own `mktemp` file, verifies its SHA-256, and executes that same file.
- Opt-in coding-agent skill registration: `install.sh` and first launch no longer write `~/.agents/skills/lastbook` by default. Pass `--with-skill` to `install.sh` or run `lastbook skill install`; already-installed Lastbook skills still refresh automatically when Lastbook updates.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.6/install.sh &&
  echo "25abaf38189fc7a5261a76923664df0c35e5d5a2734d5384c4c69be8fd4c57b9  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
