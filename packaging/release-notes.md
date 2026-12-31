Lastbook for Omarchy v1.8.0 says what it could not open, read or ask, instead of working around it.

- A chosen library whose disk is away is no longer replaced by the app's own copy: commands fail with the reason, and the window says so over setup.
- An encyclopedia article that failed to read is no longer remembered as empty. Damaged encyclopedia files are named in search results and stay in the window's list.
- The assistant drops reasoning effort, images or tools only when the model server's error names them. Any other refusal is shown.
- **Removed:** `lastbook ask`. Use `lastbook search --read`, which cites its sources.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.10/install.sh &&
  echo "bd63308dc4f7cc1cb9697a303014a2af61789424ca078a2f9a088a9f9c7e985a  $f" | sha256sum -c && bash "$f"'
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
