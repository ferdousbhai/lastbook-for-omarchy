Lastbook for Omarchy v1.5.1 fixes Find in a page, and installs on older Omarchy rings.

- Find in a web page shows the number of the match that is highlighted. Two quick presses of Enter could leave the count at 1 while the page showed the next match, and so could changing the words after stepping.
- PDFs are drawn with the PDFium the package already ships. Poppler is no longer needed, and its library is named differently from one Omarchy ring to the next.
- The x86_64 window of 1.5.0 needed glibc 2.44, which older rings lack. The package now refuses, as it is built, any program that would not load there.

Install or update (x86_64 and aarch64, including Apple silicon through Asahi):

```sh
curl -fsSLO https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v1.5.1/install.sh
echo "c428ecb20ce61ff7dd4a4034733c4533a38b1b90138d183431562a6e26bb635f  install.sh" | sha256sum -c && sudo bash install.sh
```

Installed copies update through `omarchy update`.

Based on Lastbook (MIT); the window follows Strata (MIT). Map data © OpenStreetMap contributors (ODbL), via Protomaps; place names from GeoNames (CC BY 4.0); encyclopedias from Kiwix. Full notices in THIRD_PARTY_NOTICES.md.
