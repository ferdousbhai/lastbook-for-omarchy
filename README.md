# Lastbook for Omarchy

Offline survival library for [Omarchy](https://omarchy.org) and Arch Linux: medical and repair manuals, Wikipedia and ZIM encyclopedias, how-to videos, 14 urgent-need guides, and offline OpenStreetMap vector maps with nearest-hospital lookup across 541 street-level regions. One native GTK4 desktop app with keyword and local semantic search, a JSON CLI, and an agent skill; after setup it runs fully offline with no open ports.

![The Guides screen: the sidebar of screens, and the guides for urgent needs](docs/screenshot.png)

Hard fork of [Lastbook](https://github.com/Immortal-Protocols/lastbook) (`https://lastbook.org`), rebuilt as one native GTK4 app ([what changed](#how-it-differs-from-lastbook)). MIT licensed.

## Install

On Omarchy or plain Arch Linux (`x86_64`, or `aarch64` Apple Silicon via Asahi):

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.10/install.sh &&
  echo "bd63308dc4f7cc1cb9697a303014a2af61789424ca078a2f9a088a9f9c7e985a  $f" | sha256sum -c && bash "$f"'
```

Root downloads `install.sh` to a temp file of its own, verifies its SHA-256, and executes that same file. It trusts the package-signing key (pinned fingerprint `52130299581DAD685226900CA89CA1A6A1E74251`), adds the signed pacman repository, installs or upgrades `lastbook-for-omarchy` from this release, and switches the repo to signed latest releases for `omarchy update` (pass `--pin-release` to stay on this release). Coding-agent skill registration is opt-in (`--with-skill` or `lastbook skill install`). Safe to re-run; updates come via `omarchy update`.

Launch Lastbook from the app menu. First-run setup offers three upstream packs (Small ~8 GB, Medium ~67 GB, All ~388 GB) plus the offline map (world to zoom 8, ~0.6 GB, and chosen street-level regions to zoom 15), or an existing `LastbookData` folder / pack zip. Downloads are checksummed, pausable, and resumable.

[Recall for Omarchy](https://github.com/ferdousbhai/recall-for-omarchy) adds local search by meaning (optional; keyword search works without it). Lastbook's installer never installs Recall; follow [Recall's install instructions](https://github.com/ferdousbhai/recall-for-omarchy#install).

Build from checkout (needs Rust): `cd packaging/arch && makepkg -si`. Uninstall: `sudo pacman -Rns lastbook-for-omarchy` (keeps `~/.local/share/Lastbook`, `~/.config/Lastbook`, `~/.cache/Lastbook`).

## CLI and agent skill

Query the same offline library from the terminal or any coding agent (Claude Code, Codex, local models via `omarchy-local-ai`) via JSON stdout with no window:

```bash
lastbook search "treat a burn" --read             # ranked passages; --read adds full page text for top 4 PDF hits
lastbook search --serve                           # persistent mode: 1 query/line on stdin -> 1 JSON line/answer
lastbook read med-443ae5cfaa6ecc68 --pages 37,38  # text of PDF pages, ZIM article (zim:...), or saved page
lastbook page med-443ae5cfaa6ecc68 38             # render 1 PDF page to PNG (~/.cache/Lastbook/pages or --out)
lastbook transcript VIDEO_ID --query "tinder"     # timed transcript cues
lastbook place "Denpasar" --nearby hospital       # town or "LAT,LON" + nearest help from installed street maps
lastbook guide [hurt]                             # list situation guides, or inspect one guide's cited pages
lastbook ask "how long to boil water"             # grounded answer via local model (or --json)
lastbook status                                   # library counts, meaning-search state, installed maps
lastbook open med-443ae5cfaa6ecc68 38             # open window at doc/page or route (guide:hurt, search:burns)
```

`lastbook --help` lists all flags. Exit codes: `0` on success (including no matches), `1` on any error (one line on stderr). `--data FOLDER` selects another library. Commands run safely beside an open window, never modify `library-data/`, and never touch the network. `~/.local/share/Lastbook/library` stays symlinked to the active `library-data/` for `grep`/`jq`. See [docs/ENGINE.md](docs/ENGINE.md#cli-and-agent-skill) for the `search --serve` protocol.

The embedded agent skill (`skills/lastbook/SKILL.md`) is opt-in via `lastbook skill install` or `install.sh --with-skill`. Once installed into `~/.agents/skills/lastbook` (symlinked from `~/.claude/skills` and `~/.codex/skills`), it stays updated on subsequent runs while leaving third-party skills untouched. Manage it with `lastbook skill` (print), `lastbook skill install`, and `lastbook skill uninstall`.

The `lastbook-index` systemd user service builds the meaning-search index in the background via Recall (1+ hours for a new library; foreground: `lastbook index`). Disable it with `systemctl --user mask lastbook-index.service lastbook-index.path`.

## Omarchy shell plugin

The shell plugin (`manifest.json`, `plugin/`) provides a quick-search panel showing the top 8 passages (Up/Down navigate, Enter opens in Lastbook, Esc closes):

![The Lastbook search panel, with the results for a question](preview.png)

```bash
omarchy plugin add https://github.com/ferdousbhai/lastbook-for-omarchy.git --enable
omarchy plugin update ferdousbhai.lastbook
omarchy plugin remove ferdousbhai.lastbook
```

If an update appears unchanged, run `omarchy restart shell` once ([omacom/omarchy#21053](https://github.com/omacom/omarchy/issues/21053)). Bind a key in `~/.config/hypr/bindings.lua`:

```lua
o.bind("SUPER + CTRL + L", "Lastbook search", { panel = "ferdousbhai.lastbook" })
```

Or toggle from a script: `omarchy-shell shell toggle ferdousbhai.lastbook`. The plugin only runs one persistent `lastbook search --serve --limit 8` while open (which emits library counts in its ready line; older binaries fall back to `lastbook status` + per-query `lastbook search --limit 8 -- QUESTION`), and `lastbook open -- DOC_ID [PAGE]` on Enter. Zero network use, zero polling while closed, bounded plain-text rendering only.

## How it differs from Lastbook

| | Lastbook (upstream) | Lastbook for Omarchy |
|---|---|---|
| Platform | macOS, Windows, iPad, browser | Native GTK 4 window on Omarchy and Arch Linux |
| AI queries | Built-in local assistant | Local model first, else default Omarchy agent, or `lastbook` CLI + skill |
| Meaning search | Bundled embedding model | Optional Recall for Omarchy (nothing bundled) |
| Search scope | Manuals and videos | Manuals, videos, and ZIM encyclopedias |
| Offline map | US maps bundled in packs | Worldwide OSM cut on-device (541 street-level regions) |
| Packaging | Standalone installers + updater | Signed pacman repo; updates via `omarchy update` |

Library packs are upstream's pre-built archives from `downloads.lastbook.org`. Upstream web UIs and pack builders are excluded.

## Privacy and network use

- **No open ports**: window (`native/`) and Python engine (`app/engine_pipe.py`) talk in length-prefixed binary frames over stdin/stdout (`app/bridge.py`). Meaning search uses Recall's local Unix socket; nothing leaves the machine.
- **Single outbound module**: only `engine/setup/download.py` opens connections, and only on explicit user action (start/resume download or *Check for newer libraries*). HTTPS on port 443 only, `ALLOWED_HOSTS` only (`downloads.lastbook.org`, `build-metadata.protomaps.dev`, `build.protomaps.com`, `download.geonames.org`), redirects restricted to `ALLOWED_HOSTS`, system proxies ignored.
- **Pinned TLS roots**: trusts only the 6 Mozilla roots in `engine/setup/roots.pem`, never the system store. Verified before release by `python3 -I -B packaging/check_tls_roots.py`.
- **Integrity and atomic switch**: packs verified against manifest SHA-256; zips checked for zip-slip, links, and size limits before extraction; unpacked beside the active library and swapped by single rename.
- **Local-only map offer**: `engine/setup/here.py` reads Omarchy's weather location, a user-entered town, or `/etc/localtime`, plus `/proc/net/{route,ipv6_route}` for online status; transmits nothing and downloads nothing without user confirmation ([docs/MAPS.md](docs/MAPS.md#the-map-offer)).
- **Sandboxed HTML**: WebKitGTK runs with JavaScript off, ephemeral storage, and all non-`lastbook:` URLs blocked (`native/src/web.rs`). No telemetry, accounts, or startup network calls.

Full setup contract: [docs/SETUP-API.md](docs/SETUP-API.md).

## Keyboard

Matches the in-app overlay (`?`, `F1`, defined in `native/src/ui.rs`). Single-letter keys (`K`, `J`, `0`, `+`, `-`, `Space`) type normally when a text field has focus.

| Keys | Scope | Action |
|---|---|---|
| `?`, `F1` | Everywhere (`?` outside inputs) | Show or hide shortcuts |
| `Ctrl+K` | Everywhere | Go to Search and focus input |
| `Ctrl+F` | Reader, web page, or article | Open in-page find bar (else go to Search) |
| `Enter`, `Shift+Enter` (`Ctrl+G`, `Ctrl+Shift+G`) | Find bar | Next / previous match |
| `Escape` | Find bar / dialog | Close find bar / answer dialog without losing state |
| `Ctrl+C` | Web page or article | Copy selected text |
| `Ctrl+B` | Everywhere | Toggle sidebar |
| `Alt+Left`, `Alt+Right` | Everywhere | History back / forward |
| `Ctrl+D` | Page, article, video, or guide | Toggle Saved (toast offers Undo) |
| `Ctrl+W`, `Ctrl+Q` | Everywhere | Close and quit (confirms if a download is active) |
| `Up`, `Down` | Sidebar | Move between screens |
| `Enter`, `Space` | Card | Open card |
| `Left`, `Right` | PDF reader | Previous / next page |
| `Home`, `End` | PDF reader | First / last page |
| `Up`, `Down`, `K`, `J` | PDF reader | Scroll within page |
| `Space`, `Page Down` | PDF reader | Page down, advancing to next page at bottom |
| `Shift+Space`, `Backspace`, `Page Up` | PDF reader | Page up, returning to previous page at top |
| `+`, `-` (or with `Ctrl`) | PDF reader | Zoom in / out |
| `0` | PDF reader | Fit page width |
| `+`, `-` / `Left`, `Right`, `Up`, `Down` | Map | Zoom / pan |

## What's where

| Path | Ownership |
|---|---|
| `native/src/` | Rust + GTK 4 + WebKitGTK 6 binary (`lastbook`, also app ID/desktop/icon): window chrome (`ui.rs`, `cards.rs`), pipe client (`engine.rs`), CLI/skill dispatcher (`cli.rs`), screens (`search.rs`, `guides.rs`, `library.rs`, `videos.rs`, `setup.rs`), PDFium renderer (`pdf.rs`, `reader.rs`), sandboxed web view (`web.rs`), Cairo vector map (`map.rs`, `mvt.rs`), UI strings (`i18n/en.json`). |
| `app/` | Engine entry points: pipe daemon (`engine_pipe.py`), CLI (`cli.py`), data-folder resolution & logging (`main.py`), no-port bridge (`bridge.py`), unit/integration tests (`tests/`). |
| `engine/` | Path resolution (`paths.py`), file security & ZIM handler (`library.py`), HTML sanitizer (`saved_pages.py`), MVT POI decoder (`map_pois.py`), downloader/installer/map builder (`setup/`). |
| `server.py`, `retrieval.py`, `encyclopedia.py` | HTTP handler + RRF hybrid search (`server.hybrid`), Recall semantic indexer/querying, ZIM passage extraction/reranking. |
| `skills/lastbook/SKILL.md` | Agent skill compiled into `native/src/cli.rs` (`lastbook skill`). |
| `content/` | 14 curated guides (`topics/*.json`) and coverage gaps (`gaps.json`); format in [content/SCHEMA.md](content/SCHEMA.md). |
| `packaging/` | Arch `PKGBUILD`, bundled `manifest-v1.json` + `map-regions.json`, `scan_package.py`, `.desktop`, icon, `lastbook-index` systemd units, TLS root tools (`setup_roots.py`, `check_tls_roots.py`). |
| `tools/` | Guide validator (`validate_topics.py`), region list builder (`make_region_list.py`), search eval (`eval/run.py`, hits@8/MRR on `eval/questions.json`). |
| `manifest.json`, `plugin/` | Omarchy shell search panel (`SearchPanel.qml`, `PanelCard.qml`, `Backend.qml`, `Widget.qml`, `i18n/`). Installed directly from git, not via pacman. |
| `docs/` | Pipe/API/search spec ([ENGINE.md](docs/ENGINE.md)), setup contract ([SETUP-API.md](docs/SETUP-API.md)), offline map design ([MAPS.md](docs/MAPS.md)). |

The window tracks Omarchy's region language live (including RTL) from `native/src/i18n/en.json`; library sources and curated guides stay in their source language, and CLI output is English.

Git excludes `library-data/` (large third-party packs), generated maps and `derived/`, signing and release artifacts, and personal data (`scan_package.py` rejects home-folder paths).

## Development, build, and tests

Run from source with Arch Python >= 3.14, `python-numpy`, Rust, and the PKGBUILD `depends`:

```bash
cargo build --manifest-path native/Cargo.toml
LASTBOOK_DEV=1 PYTHONPATH=$(bin/test-deps) native/target/debug/lastbook --data /path/to/LastbookData
```

`bin/test-deps` unpacks the PKGBUILD's pinned `libzim` and `pypdfium2` wheels and prints their path. `LASTBOOK_DEV=1` lets both Python and `native/src/pdf.rs` (`libpdfium.so`) load from `PYTHONPATH`. Without `--data`, lookup checks `LASTBOOK_DATA`, `settings.json`, then `~/.local/share/Lastbook/LastbookData`, opening setup if none exists (`app/main.py`).

All test suites run fully offline without a real library:

```bash
bin/test                         # window (cargo test + Broadway QA in native/dev/qa) + engine (unittest)
bin/test window                  # or `bin/test engine`
bin/check                        # bin/test + install_test.sh + release_test.sh + plugin_test.sh (release gate)
bin/check --changed [BASE]       # scoped by bin/check-changed.rules (--list prints groups; CHECK_ALL=1 runs all)
```

Broadway QA fails on any GLib warning. `tests/plugin_test.sh` runs the real QML panel offscreen in Quickshell against a fake `lastbook`; `QT_SCALE_FACTOR=2 tests/plugin_test.sh --look DIR` regenerates `preview.png` (`list.png`). Search quality benchmarks run against a real data folder via `tools/eval/run.py` ([docs/ENGINE.md](docs/ENGINE.md#search)).

### Packaging and releases

`packaging/arch/PKGBUILD` builds from `git archive HEAD` (`cargo build --release --locked` + pinned `libzim`/`pypdfium2` wheels). Inspect a built package with `python3 packaging/arch/scan_package.py <pkg.tar.zst>`. Release order:

1. Write `packaging/release-notes.md` for `v<version>`.
2. If `install.sh` changed, update the version and SHA-256 in `README.md` (and release notes); `tests/install_test.sh` and `bin/release` enforce this.
3. Commit on `main` and publish `install.sh` to `https://ferdousbhai.com/lastbook/install.sh` (`verify-release.yml` checks parity).
4. Run `bin/release <version>` (checks TLS roots, bumps `VERSION`/`Cargo.toml`, runs `bin/check`, tags, builds both arches in CI via `packages.yml`, signs locally, publishes). Re-running resumes an interrupted release.

## Contributing and license

See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Original code and docs are [MIT licensed](LICENSE). Third-party software and library packs retain their own licenses ([THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)); distributed packages include GPL-covered components (`python-libzim`, `libzim`).

## More Linux & Omarchy apps

All native Linux and Omarchy apps live at [ferdousbhai.com](https://ferdousbhai.com):

- [iCloud for Omarchy](https://github.com/ferdousbhai/icloud-for-omarchy): native GTK4 apps and CLI for Apple Notes, Photos, Find My, Reminders, Mail, Calendar, Contacts, and iCloud Drive.
- [Omacloud](https://omacloud.computer/) ([GitHub](https://github.com/ferdousbhai/omacloud)): encrypted iCloud alternative, backup, sync, and machine migration for Omarchy files, dotfiles, settings, and keys.
- [Messages](https://github.com/ferdousbhai/messages-for-omarchy): WhatsApp, Telegram, and Signal in one GTK4 app with a Screener, local plaintext folders, and CLIs.
- [Recall](https://github.com/ferdousbhai/recall-for-omarchy): offline Spotlight and semantic search for photos, screenshots, PDFs, audio, video, and code.
- [Cloudmail](https://github.com/ferdousbhai/cloudmail): private custom-domain email with a Screener, native desktop app, web PWA, and CLI on Cloudflare.
- [Ghost](https://ferdousbhai.com/ghost) ([GitHub](https://github.com/ferdousbhai/ghost)): local-first personal AI assistant for Omarchy, Linux, and Apple Silicon macOS over your mail, chats, calendar, notes, photos, and files, running on local models or your existing AI subscriptions.
- [For you](https://ferdousbhai.com/for-you) ([GitHub](https://github.com/ferdousbhai/for-you)): local AI chief of staff for Omarchy, Linux, and Apple Silicon macOS across mail, chats, calendar, and GitHub; mutes the noise, queues 1-click actions with undo, and wakes your coding agents when real events hit.
