# Lastbook for Omarchy

Offline survival library for Omarchy and Arch Linux: Rust/GTK4/WebKitGTK6 window and fast-CLI (`native/`), Python engine (`app/`, `engine/`, `server.py`, `retrieval.py`, `encyclopedia.py`, `assistant.py`), Omarchy QML shell plugin (`plugin/`), and embedded agent skill (`skills/lastbook/SKILL.md`).

## Commands

- `bin/check` - full offline gate (`bin/test`, `bin/check-deps`, `bin/test-check-changed`, `tests/install_test.sh`, `tests/release_test.sh`, `tests/plugin_test.sh`).
- `bin/test [window|engine]` / `bin/check --changed` - run Rust + Broadway QA or Python suites, or scoped checks.
- `cargo clippy --locked --all-targets --features qa --manifest-path native/Cargo.toml -- -D warnings` - zero-warning Rust lint.
- `shellcheck -x -S warning bin/arch-run bin/build-packages bin/check bin/check-changed bin/check-deps bin/collect-packages bin/release bin/test bin/test-check-changed bin/test-deps bin/verify-release install.sh tests/*.sh native/dev/qa.sh` - zero-warning shell lint.

## Rules

- Offline and zero-open-port boundary: window and engine speak binary frames over stdin/stdout, only `engine/setup/download.py` opens HTTPS:443 with pinned `roots.pem`, Recall uses `AF_UNIX`, all disk readers confine paths under `library-data/`, and local AI keys stay loopback-only.
- Headless QA and live-state isolation: run GTK QA via private Broadway (`native/dev/qa.sh`) and QML via offscreen Quickshell (`tests/plugin_test.sh`) with zero desktop windows or sound; never modify `~/.local/share/Lastbook`, `~/.config/Lastbook`, `~/.local/share/lastbook`, `~/.config/lastbook`, live `lastbook-index` units, or run `bin/release` unasked.
- Subtractive UI and clean copy: cut redundant labels, duplicate CTAs on the same screen, and dead CSS/widgets across GTK4, QML, CLI, and docs; keep `native/src/i18n/en.json` and `plugin/i18n/en.json` in 1:1 parity, `slop-detector --max-warnings=0` clean, and `native/Cargo.lock` within `bin/check-deps`.
- Installer and CLI/skill parity: preserve `install.sh` SHA-256 and `tests/add_signed_repo.sha256` pins, and keep `native/src/cli.rs`, `native/src/fast_cli.rs`, `app/cli.py`, `skills/lastbook/SKILL.md`, and `README.md` commands aligned.
- Ship hygiene: commit finished work straight to `main`, push, watch triggered GitHub Actions CI green (`gh run watch`), and note if `/usr/bin/lastbook` lags `HEAD` without restarting services.
