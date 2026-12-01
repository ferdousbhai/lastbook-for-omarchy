Lastbook for Omarchy v1.5.2 makes the shell panel's search answer as you type, and the installer brings an installed copy up to date.

- `lastbook search --serve` is new: it loads the library once, then reads a question a line on standard input and answers each with one line of the JSON `lastbook search` prints. It ends when its input closes, or after ten minutes without a question (`--idle SECONDS`). On a library of 314 documents an answer took 0.05 to 0.18 seconds from it, against 0.3 to 1.0 seconds for a `lastbook search` each.
- The Omarchy shell plugin's panel keeps one such search while it is open, and stops it when it closes. With an older Lastbook, or if that process fails, it asks as before, a command a question. Update the plugin with `omarchy plugin update ferdousbhai.lastbook`.
- Running the installer where Lastbook is already installed now brings it to the newest version, and says that the agent skill is installed.
- The installer no longer offers to install Recall for Omarchy, and runs no other project's installer. It, the README and the window's Search screen point to Recall's own install instructions instead.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
curl -fsSLO https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.2/install.sh
echo "72011c36b6f3fe719d550412bf0a32c1d7253831ad1ca3de33dcb9a9e4074fcc  install.sh" | sha256sum -c && sudo bash install.sh
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
