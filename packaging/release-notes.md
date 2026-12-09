Lastbook for Omarchy v1.5.3 lets Ghost show what a `lastbook` command found as cards under its answer.

- A command says what it showed, where it is asked. Where the `GHOST_SOURCES` environment variable names a file, `lastbook search`, `read`, `page`, `transcript`, `place`, `guides` and `guide` add a line to that file for each page, article, video, place or guide they showed (the first 50 of an answer): its title, where it is from, its first words, and an ID that `lastbook open` takes. Ghost draws these as cards under its answer.
- Nothing is written where the variable is not set, and what a command prints is the same either way.
- Nothing else changes in the window, the engine or the shell plugin. The installer is the same file as in v1.5.2, so the install command still names that release.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
curl -fsSLO https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.2/install.sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT && cp install.sh "$f" && echo "72011c36b6f3fe719d550412bf0a32c1d7253831ad1ca3de33dcb9a9e4074fcc  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
