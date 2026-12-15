Lastbook for Omarchy v1.5.9 adds an Auto/Local/Cloud assistant backend switcher, replaces the Encyclopedias hub with grouped sidebar entries, and polishes library setup and page find/focus behavior.

- Assistant backend switcher: choose Auto, Local AI, or your default Omarchy cloud agent (`omarchy default agent`) directly from the chat panel or CLI.
- Grouped Encyclopedias sidebar and smoother setup: lists installed encyclopedias directly as grouped sidebar entries instead of a separate hub page, pre-selects the installed library pack in setup, and trims redundant setup chrome.
- Find and focus fixes: re-runs active page find once WebKit finishes loading, keeps idle search focus from stealing focus while typing, and eliminates a WebKit copy race in QA.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.6/install.sh &&
  echo "25abaf38189fc7a5261a76923664df0c35e5d5a2734d5384c4c69be8fd4c57b9  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
