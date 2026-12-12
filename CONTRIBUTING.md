# Contributing to Lastbook

Lastbook is built for offline use when networks are unavailable. Priorities: offline reliability, citation accuracy, and zero unintended network traffic.

## Setup and layout

See [README.md](README.md#development-build-and-tests) for prerequisites and running from source, and [README.md](README.md#whats-where) for the codebase index.

## Testing

```bash
bin/test                    # window (cargo test + offscreen gtk4-broadwayd QA) and engine (unittest)
bin/check --changed         # scoped run via bin/check-changed.rules; bin/check runs everything
```

- If a window test reads an engine file (or vice versa), add both `window` and `engine` groups for that path in `bin/check-changed.rules`.
- UI flow changes may require updating scripts in `native/dev/qa/*.jsonl`. Run `native/dev/qa.sh <script> <out-dir>` to inspect captured frames.
- Packaging changes must pass a full `makepkg` build and `python3 packaging/arch/scan_package.py <pkg.tar.zst>`.
- Guide changes in `content/` must validate against a real library (checks catalog IDs, page bounds, and ZIM paths via `libzim`):

```bash
PYTHONPATH=$(bin/test-deps) python3 tools/validate_topics.py --data /path/to/LastbookData --allow-absent
```

Pass `--allow-absent` on Small or Medium packs so citations belonging only to larger packs are listed without failing; review that list to catch mistyped IDs. Omit `--allow-absent` on the All pack. Use `lastbook --data <dir> search` and `read --pages` to verify exact pages.

## Non-negotiable rules

- **No network**: zero listening ports; no connections outside `engine/setup/download.py` ([Privacy and network use](README.md#privacy-and-network-use)). No telemetry, remote fonts/scripts, or update checks. New dependencies must work fully offline, open no sockets, and be documented (purpose + license) in the PR and `THIRD_PARTY_NOTICES.md`.
- **No personal details**: guides use general, location-neutral wording unless the cited source is regional. Never commit home coordinates, usernames, hostnames, LAN IPs, keys, or tokens (use placeholders like `/path/to/lastbook`). Packages build from `git archive HEAD`; `scan_package.py` rejects home-folder paths.
- **Sources first**: every guide card cites a real catalog ID and 1-based PDF page. Record missing coverage in `content/gaps.json` instead of writing advice from memory ([content/SCHEMA.md](content/SCHEMA.md)).
- **Keep the agent skill in sync**: any change to CLI flags, JSON output, or errors updates `skills/lastbook/SKILL.md` in the same PR. Keep it concise: agent workflow only, no engine internals, no restating self-evident errors.
- **Report shown sources**: when `GHOST_SOURCES` is set, any CLI command displaying pages, articles, videos, places, or guides appends JSONL records via `shown()` in `app/cli.py` (`listed` for result sets, `read` for single items) with an `id` accepted by `lastbook open`. Silent no-op if unset or unwritable.
- **Plain UI copy**: short, concrete, calm prose suitable for stressed or non-native readers.

## Pull requests

- Keep changes focused and note what was tested.
- Include light and dark screenshots for visual changes. Generate clean, private captures with `native/dev/preview.sh <out.png> [route [theme-dir]]` (runs in nested Hyprland over `native/dev/seed.py` with an isolated `HOME`).
- Changes touching `engine/setup/`, `app/bridge.py`, `scan_package.py`, or `download.py` require clear rationale for safety and privacy invariants.

## Security and conduct

Report security or privacy vulnerabilities privately to `ferdous@hey.com` (do not open a public issue). Participation follows [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
