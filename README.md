# Lastbook for Omarchy

An offline survival library for [Omarchy](https://omarchy.org): manuals, how-to videos, encyclopedias, short guides for
urgent needs and a map of the world, all on your own computer. After setup it needs no internet. Read it in its window,
or ask the AI agent you already use: Lastbook gives the agent a command line and a skill, and has no AI of its own.

![The Guides screen: the sidebar of screens, and the guides for urgent needs](docs/screenshot.png)

It is a hard fork of [Lastbook](https://github.com/Immortal-Protocols/lastbook) (<https://lastbook.org>), rebuilt as one
native Omarchy app ([what changed](#how-it-differs-from-lastbook)). MIT licensed, as upstream.

## Install

On Omarchy (x86_64, or aarch64 Apple silicon through Asahi):

```bash
curl -fsSLO https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.2/install.sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT && cp install.sh "$f" && echo "72011c36b6f3fe719d550412bf0a32c1d7253831ad1ca3de33dcb9a9e4074fcc  $f" | sha256sum -c && bash "$f"'
```

The second line has root copy the installer to a file only root can write, check that copy against the SHA-256 this
page was written for, and run that same copy, so nothing unchecked runs as root. It adds Lastbook's signed package repository and installs `lastbook-for-omarchy`, bringing a
copy that is already installed up to the newest version, and installs the agent skill for you
([below](#ask-your-own-ai-agent)); running it again is safe. Updates then come with the rest of the system
(`omarchy update`). The installer works on plain Arch Linux too.

Open Lastbook from the application menu. First-run setup offers three libraries (Small, about 8 GB; Medium, about 67 GB;
All, about 388 GB) and the map: the whole world to city level (about 0.6 GB) plus street-level detail for the regions
you pick. It downloads and checks them, and can be paused and resumed. A library already on the computer (a folder or a
pack zip) can be used instead.

[Recall for Omarchy](https://github.com/ferdousbhai/recall-for-omarchy) adds search by meaning. It is optional and
installed on its own: without it everything works, and search matches words. Lastbook's installer does not install
it; to add it, before or after, follow [Recall's own install instructions](https://github.com/ferdousbhai/recall-for-omarchy#install).

To build the package from a checkout instead (needs Rust): `cd packaging/arch && makepkg -si`. To remove Lastbook:
`sudo pacman -Rns lastbook-for-omarchy`; your library and settings stay in your home folder (`~/.local/share/Lastbook`,
`~/.config/Lastbook`, `~/.cache/Lastbook`) until you delete them.

## What you get

- **Guides for urgent needs.** Fourteen short guides (someone is hurt, safe water, the power is out, …), each pointing
  at real pages of the library's sources, with what the sources warn about and what the curators could not find.
- **The library.** Manuals and saved web pages, videos with transcripts, and offline encyclopedias (ZIM files, such as
  MDWiki and Appropedia; Wikipedia in the largest pack), in a reader with find, zoom and saved pages.
- **Search across all of it.** One search over manuals, video moments and encyclopedia articles, by words and, with
  Recall, by meaning. Each result opens at its page, moment or section.
- **An offline map.** OpenStreetMap drawn in your theme's colours. Find any country, region, or town of 500 people or
  more; where you have street-level detail, *Nearest help* lists the closest hospitals, clinics, pharmacies, police,
  fire stations and drinking water. You pick the areas. When no street map covers where the computer is, Lastbook
  offers one as it opens, one press to download (it reads Omarchy's weather location or time zone, or asks your
  town, and sends nothing to find you).
  [docs/MAPS.md](docs/MAPS.md) has the details.
- **An Omarchy app.** One native GTK 4 window that follows your theme and language, driven from the keyboard
  ([Keyboard](#keyboard)).
- **Your agent can use it.** See below.

## Ask your own AI agent

Lastbook runs no model and has no chat. The agent already on your computer (Claude Code, Codex, or any other, with a
local model too, through Omarchy's `omarchy-local-ai`, say) answers from the library instead. Ask it in plain words:

> My kid burned her hand on the stove. What do I do? Use Lastbook.

The agent searches the library, reads the pages behind the best results, and answers with the document and page beside
each claim, saying so when the library does not cover something. Two things make that work:

**The skill** (`skills/lastbook/SKILL.md`) tells an agent when to reach for the library and how to search, read and
cite. Lastbook installs it for you at `~/.agents/skills/lastbook`, linked from `~/.claude/skills` and `~/.codex/skills`,
and keeps it current. `lastbook skill` prints it, for an agent that looks elsewhere; `lastbook skill uninstall` removes
it and keeps it removed; `lastbook skill install` puts it back.

**The command line** answers from the same library as the window, as JSON on standard output, with no window:

```bash
lastbook search "treat a burn" --read             # ranked passages (doc_id, title, page, excerpt, trust), the best four with their whole page
lastbook search --serve                           # stays: a question a line on standard input, a line of the same JSON for each
lastbook read med-443ae5cfaa6ecc68 --pages 37,38  # the text of PDF pages, an encyclopedia article (zim:…) or a saved page
lastbook page med-443ae5cfaa6ecc68 38             # one PDF page as a PNG (in ~/.cache/Lastbook/pages, or --out FILE)
lastbook transcript VIDEO_ID --query "tinder"     # a video's timed lines
lastbook place "Denpasar" --nearby hospital       # a town or "LAT,LON", and the help points near it
lastbook guides; lastbook guide hurt              # the guides, and the pages one points to
lastbook status                                   # library folder and counts, meaning search, map files
lastbook open med-443ae5cfaa6ecc68 38             # a window at that page; also routes: guide:hurt, search:burns
```

`lastbook --help` lists every command. A command exits 0 on success (no matches too) and 1 on any failure, with one line
on standard error saying what. `--data FOLDER` names another library. Commands run beside an open window, read only the
library, and write nothing but the engine's caches. `lastbook place --nearby` answers for the street-level regions
installed, and says plainly when none covers a place; `place` and `status` also tell the agent when no street map
covers where the computer is, for it to pass on (no command downloads anything). The library's files are also at one stable path,
`~/.local/share/Lastbook/library`, for an agent's `grep` and `jq`.

Every command starts the engine and loads the library's indexes, about a quarter of a second to a second on a large
library. For many questions in a row, `lastbook search --serve` (with `--kind`, `--limit` and `--read` as for
`search`) does that once: it prints one line saying it is ready (`{"serving": "search", …}`), then reads a question a
line on standard input and answers each, in order, with one line of the JSON `lastbook search` prints for it. The
whole line is the question; nothing in it is read as an option. A question that fails is answered
`{"query": …, "error": …}` and the next is still read. It ends, with exit 0, when its input closes or when no
question has come for `--idle SECONDS` (600 unless given), so one that is forgotten does not stay. It answers from
the library as it is: a library changed while it runs is seen at the next question.

Search by meaning needs an index of the library, which the `lastbook-index` user service builds in the background
through Recall (an hour or more for a new library; `lastbook status` shows how far it is, and `lastbook index` builds it
in the foreground). To switch it off: `systemctl --user mask lastbook-index.service lastbook-index.path`.

## Search from the Omarchy shell

An Omarchy shell plugin (`manifest.json`, `plugin/`) puts the library one key away, without opening the window: a
panel where you type a question and the best eight passages appear as you type, each with its title, where it comes
from (the publisher or encyclopedia, with the page, the moment in a video or the section) and a line of the passage.
Up and Down move, Enter opens that page in Lastbook, Esc closes.

![The Lastbook search panel, with the results for a question](preview.png)

```bash
omarchy plugin add https://github.com/ferdousbhai/lastbook-for-omarchy.git --enable   # add it, with its icon on the bar
omarchy plugin update ferdousbhai.lastbook                                           # update it
omarchy plugin remove ferdousbhai.lastbook                                           # remove it
```

After an update the bar may keep running the previous version: the Omarchy shell (up to at least 4.6.0rc2) re-creates an updated plugin from code it loaded earlier ([omacom/omarchy#21053](https://github.com/omacom/omarchy/issues/21053)). If it looks or behaves unchanged, run `omarchy restart shell` once; turning the plugin off and on is not enough.

It needs Lastbook itself, the `lastbook-for-omarchy` package ([Install](#install)), with a library set up; without
them the panel says which is missing, and Enter opens Lastbook where a library is still to be set up or downloaded.

Open the panel with the book icon the plugin adds to the bar, or with a key: in `~/.config/hypr/bindings.lua`,

```lua
o.bind("SUPER + CTRL + L", "Lastbook search", { panel = "ferdousbhai.lastbook" })
```

(any free key; from a script, `omarchy-shell shell toggle ferdousbhai.lastbook`).

The plugin runs the `lastbook` command and nothing else: `lastbook status` once as the panel opens, then one
`lastbook search --serve --limit 8` kept while the panel is open, which loads the library once and is given each
question as a line on its standard input a quarter of a second after you stop typing (one at a time; of what you type
while one is being answered, only the last is asked), and `lastbook open -- DOC_ID [PAGE]` for Enter. An answer then
takes the search's own time, a few hundredths of a second to a fifth of a second on a large library, not the engine's
start as well. Closing the panel stops that process. With Lastbook 1.5.1 or older, which has no `--serve`, and if that
process dies or says anything that is not an answer, each question is its own `lastbook search --limit 8 -- QUESTION`
instead, about a second each on a large library, until the panel is next opened. The plugin makes no network request,
downloads nothing, and runs nothing while the panel is closed: the bar icon has no timer behind it. Titles and
passages are other people's text: they are shown as plain text, cut to length, and never become part of a command;
what you type is one argument or one line, never part of a command line either.

## How it differs from Lastbook

| | Lastbook (upstream) | Lastbook for Omarchy |
|---|---|---|
| Runs on | macOS, Windows, iPad, and in a browser | Omarchy and Arch Linux, as one native window |
| Questions | A built-in assistant on a local model | Your own agent, through the `lastbook` command line and skill |
| Search by meaning | Its own embedding model | Recall for Omarchy's, if installed; nothing bundled |
| Search | Manuals and videos | Encyclopedia articles too |
| Map | US map files shipped in the packs | The world, cut on your computer from OpenStreetMap, any of 554 regions at street level |
| Install and updates | Installers and an update checker | A signed pacman repository; `omarchy update` |

The library packs are upstream's own, pre-built, from `downloads.lastbook.org`. Upstream's websites and pack-building
tools are not in this fork. The app opens no network port, and reaches the network only for the downloads you start in
setup (below).

## Privacy and network use

- **No listening port.** The desktop app opens no network port. The window (`native/`) and the engine talk in JSON lines over
  the engine's standard input and output (`app/engine_pipe.py`, through the in-memory bridge `app/bridge.py`). Meaning-based search asks Recall for Omarchy's
  EmbeddingGemma over a local Unix socket in the user's runtime folder; nothing of it leaves the computer.
- **One use of the network, started by the person.** Setup's downloader (`engine/setup/`), when the person starts or
  resumes a download, or presses *Check for newer libraries* (one request for the published list). Opening setup reaches nothing. It goes through `engine/setup/download.py`, the only module that opens a connection: HTTPS on port
  443 only, to allow-listed hosts only (`downloads.lastbook.org` for upstream's packs and the manifest; Protomaps' build hosts for the map; `download.geonames.org` for place names), no proxy
  from the system, and a redirect is followed only to another allowed host.
- **Pinned trust.** The downloader trusts only the root certificates in `engine/setup/roots.pem` (6 roots from Mozilla's
  bundle), never the system's trust store. `python3 -I -B packaging/check_tls_roots.py` checks that those roots
  still cover the allowed hosts; it needs the network, so `bin/release` runs it and `bin/check` does not.
- **Checked files.** Every download is checked against the SHA-256 in the manifest before it is used. Zips are checked
  for unsafe paths, links and sizes before anything is written.
- **Where you are, without asking anyone.** To offer a street map you lack, Lastbook reads the weather location you
  set in Omarchy, or else the town you gave it or the system's time zone, and the kernel's routing table to see whether you are online
  (`engine/setup/here.py`). Nothing is sent, nothing is downloaded until you start it, and the switch under Map in
  Library and downloads turns the offer off.
- **Nothing else.** The window blocks all web loads, there is no telemetry, no account, and nothing runs on a timer or at
  startup that reaches the network.
- **A working library is never broken.** New data is unpacked beside the old one, checked, and then switched in with a
  single rename. A failure at any step leaves the old library as it was.

The setup contract, with what each file of `engine/setup/` does, is in [docs/SETUP-API.md](docs/SETUP-API.md).

## Keyboard

| Keys | Where | Does |
|---|---|---|
| ?, F1 | Everywhere (`?` not while typing in a field) | Shows or hides every shortcut |
| Ctrl+K | Everywhere | Goes to Search, with the keyboard in its field |
| Ctrl+F | The reader, a web page or article | Finds in it, with the keyboard in the find bar |
| Ctrl+F | Any other screen | Goes to Search, as Ctrl+K does |
| Enter, Shift+Enter (also Ctrl+G, Ctrl+Shift+G) | Find in a document or page | The next match, the match before |
| Escape | Find in a document or page | Closes the find bar, and the page has the keyboard again |
| Ctrl+C | A web page or article | Copies the text selected in it |
| Ctrl+B | Everywhere | Shows or hides the sidebar |
| Alt+Left, Alt+Right | Everywhere | Back and forward through the screens visited |
| Ctrl+D | A page, article, video or guide | Saves it, or removes it from Saved (the note that appears offers Undo) |
| Ctrl+W, Ctrl+Q | Everywhere | Closes the window and quits (Lastbook has one window); while a download runs, asks first |
| Escape | A question | Answers with the choice that loses nothing |
| Up, Down | The sidebar | Moves to the screen above or below |
| Enter, Space | A card | Opens it |
| Left, Right | The reader | The page before, the page after |
| Home, End | The reader | The first page, the last page |
| Up, Down, K, J | The reader | Scrolls within the page |
| Space, Page Down | The reader | Down a screenful, and on to the next page from the foot of this one |
| Shift+Space, Backspace, Page Up | The reader | Up a screenful, and back to the page before from the top of this one |
| +, - (also with Ctrl) | The reader | Zooms in, zooms out |
| 0 | The reader | Fits the page to the window's width |
| +, - | The map | Zooms in, zooms out |
| Left, Right, Up, Down | The map | Moves the map |

The reader's and the map's single keys (K, J, 0, +, -, Space) are letters typed while a text field has the keyboard.

## Language

The window follows the language picked in Omarchy (Setup > Region > Language) as it runs, and reads right to left in
the languages that do. Its own words are in `native/src/i18n/en.json`, the list translators work from; English is the
only catalog so far. The library itself (manuals, videos, encyclopedias, and the curated guides, which cite English
sources page by page) stays in the language it was written in. The command line answers in English, for scripts.

## What's where

| Path | What it is |
|---|---|
| `native/` | The desktop window: a Rust crate (binary `lastbook`, which is also its app id, desktop entry and icon name) on GTK 4 and WebKitGTK 6, drawing PDF pages with the PDFium the engine uses. It starts the engine as a child process. |
| `app/` | The engine's side of the app: the pipe the window talks to (`engine_pipe.py`), the command line (`cli.py`), library lookup and setup hooks (`main.py`), the no-port bridge (`bridge.py`), and tests (`app/tests/`). |
| `engine/` | Paths, the request handler's base and file rules (`library.py`), saved pages, the help points of `place --nearby` read from the street-level maps (`map_pois.py`) and setup (`engine/setup/`, which also makes the map). |
| `server.py`, `retrieval.py`, `encyclopedia.py` | The engine: request handler and the fused search (`server.hybrid`), meaning-based search (through Recall), and encyclopedia articles as passages. |
| `skills/` | The agent skill (`lastbook/SKILL.md`), built into the program (`lastbook skill`). |
| `content/` | The curated guides (`topics/*.json`) and what curators looked for and did not find (`gaps.json`). Format: `content/SCHEMA.md`. |
| `packaging/` | The Arch package (`arch/`: PKGBUILD, the manifest and map region list it ships, the package scan), the desktop entry (`linux/`), the icon (`icon/`), the TLS roots tools. |
| `tools/` | Curator helper (`validate_topics.py`), the map area list's maker (`make_region_list.py`), and the retrieval check (`eval/`). |
| `manifest.json`, `plugin/` | The Omarchy shell plugin: a search panel (`SearchPanel.qml`, `PanelCard.qml`), the `lastbook` commands it runs (`Backend.qml`), its bar icon (`Widget.qml`) and its words (`i18n/`). Not part of the package: Omarchy installs it from this repository ([Search from the Omarchy shell](#search-from-the-omarchy-shell)). |
| `docs/` | How the window and the engine talk (`ENGINE.md`), the setup contract (`SETUP-API.md`) and how the offline map is put together (`MAPS.md`). |

## Run from source

You need Arch's Python 3.14 (the pinned libzim and pypdfium2 wheels are built for it), `python-numpy` from
pacman, Rust, the GTK 4 and WebKitGTK 6 development files (the Arch packages in the
PKGBUILD's `depends`), and a **data folder**. A data folder holds `library-data/catalog.json` (the library) and gets a
`derived/` folder for the map, indexes, caches and logs. Get one by running the app once and letting setup download a
pack, or by unzipping a pack from lastbook.org.

```bash
cargo build --manifest-path native/Cargo.toml
LASTBOOK_DEV=1 PYTHONPATH=$(bin/test-deps) native/target/debug/lastbook --data /path/to/LastbookData
```

`bin/test-deps` unpacks the two wheels the PKGBUILD pins and prints their folder. `LASTBOOK_DEV=1` lets the engine
(`/usr/bin/python3 app/engine_pipe.py`, started by the window) take its dependencies from `PYTHONPATH`, and the window
load pypdfium2's `libpdfium.so` from there to draw PDF pages. Without `--data`, the engine checks `LASTBOOK_DATA`, the folder chosen last time, and its own data folder.
Existing libraries elsewhere are accessed when the person chooses them. If no library is available, it opens setup.
The full order is in `app/main.py`.

## How search finds passages

The window's Search and `lastbook search` both go through `server.hybrid()`, which fuses keyword search (the library's
FTS5 index), meaning-based search (through Recall for Omarchy, when it runs) and the encyclopedias into one list of
passages, each with its document and page, video moment or article section. How each part works is in
[docs/ENGINE.md](docs/ENGINE.md#search); `tools/eval/run.py` measures hits@8, MRR and timing on `tools/eval/questions.json`
against a real data folder.

## Build

`packaging/arch/PKGBUILD` builds the package from the committed source (`git archive HEAD`): the window
(`cargo build --release --locked --manifest-path native/Cargo.toml`, installed as `/usr/bin/lastbook`) and the two Python packages Arch does not carry (libzim and pypdfium2, pinned wheels). Everything else comes from Arch. Check a
built package with `python3 packaging/arch/scan_package.py <package>`. Releases: `bin/release <version>` (with
`packaging/release-notes.md` written first) tags, builds both architectures natively in CI (`.github/workflows/packages.yml`,
`bin/build-packages`), signs the packages and repository databases locally and publishes them with `install.sh`.
Release day, in order: if `install.sh` changed since the last release, point the install commands in this page and
the release notes at the new version and the file's new SHA-256 (`tests/install_test.sh` says which pages;
`bin/release` refuses a release whose README names an `install.sh` that is not its own); commit the release notes on
main; publish this commit's `install.sh` at `https://ferdousbhai.com/lastbook/install.sh` (verification compares the
two); run `bin/release <version>` (a run
stopped part way is resumed by running it again); `verify-release.yml` then installs the release on both
architectures.

## What is not in this repository, and why

- **The library** (`library-data/`): hundreds of gigabytes of third-party manuals, videos and encyclopedias, each under
  its own terms. It is distributed as packs, with a Sources and permissions page in each pack.
- **Maps**: large, and built from public data. Setup makes the map on the person's computer.
- **Generated data** (`derived/`, builds): indexes, caches and logs the engine makes as it runs, and build output.
- **Release and signing material**: signing keys, deploy settings and the release folders.
- **Private data**: a household's own home area, machine and user names, keys and internal security-audit notes. The
  guides here are in general wording and ship as they are. Contributors must not commit personal details; the package
  scan checks for home-folder paths.

## Tests

```bash
bin/test
```

It runs the window's tests (`cargo test`, then its screens driven offscreen by the scripts in `native/dev/qa`, where any
GLib warning fails the run; a script with a stand-in engine beside it shows what the window does while the engine is slow,
when it fails, and while a download runs) and the engine's (`python3 -m unittest`, with libzim and pypdfium2 from the
PKGBUILD's pinned wheels, `bin/test-deps`). `test_bridge` builds its own made-up library, which `test_cli` runs the commands against; `test_semantic` runs a stand-in
Recall; the others run without a library. `bin/test window` or `bin/test engine` runs one of the two alone. `bin/check`
adds the installer test and the shell plugin's (`tests/plugin_test.sh`: the real panel driven offscreen in a Quickshell of
its own, against a stand-in `lastbook` with a made-up library; `--look DIR` saves pictures of its views, and
`preview.png`, the picture the plugin marketplace shows, is its `list.png` made with `QT_SCALE_FACTOR=2`), and is what a
release must pass.

`bin/check --changed [BASE]` runs only the groups of tests that what changed since BASE (by default, since the branch
left `main`) can affect, by the table in `bin/check-changed.rules`, and names them first with those it skips; `--list`
only names them. Anything it cannot place runs everything, and `CHECK_ALL=1` asks for that. GitHub tests a push to
`main` so; everything still runs for a pull request, in `bin/release`, and on `main` every night.

## Contributing and licence

See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Lastbook’s original code and
documentation use the [MIT License](LICENSE), permitting commercial use, modification and redistribution with the
copyright and license notice. Third-party software, media and library content retain their own licenses,
listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and each library pack. Distributed packages include
GPL-covered components such as python-libzim and libzim and must also meet those components’ license obligations.

