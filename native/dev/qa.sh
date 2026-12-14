#!/usr/bin/env bash
set -Eeuo pipefail

# Runs the window, built with feature `qa`, through a QA script over the made-up library of dev/seed.py, by omui's own
# runner: dev/qa.sh of the omui native/Cargo.lock pins (omui's README, "Scripted QA"). That runner gives the window a
# broadway display of its own, a private HOME and XDG directories and no session bus: no window opens anywhere visible,
# nothing of the desktop this is run from is read, and no real library or Recall is used. Prints each command with its
# answer and exits with the window's status, non-zero when a command failed or GLib logged a warning or a critical.
# bin/test runs every script in dev/qa. The window is started as the desktop entry starts it, `lastbook open`.
#
#   native/dev/qa.sh <script.jsonl> [shots-dir]
#
# A script's `shot` paths are relative to `shots-dir`; without one the pictures are thrown away with the run.
#
# A script with a folder of its own name beside it, `<name>.engine/engine_pipe.py`, is run over that stand-in engine in
# place of the real one: what the window shows while the engine is slow, when it fails, and while a download runs.
#
#   LASTBOOK_QA_BINARY   the window to run (default native/target/debug/lastbook, `cargo build --features qa`)
#   LASTBOOK_QA_TIMEOUT  seconds before the whole run is stopped (default 120)
(( $# == 1 || $# == 2 )) || { echo "usage: $0 <script.jsonl> [shots-dir]" >&2; exit 2; }
script=$(realpath -e -- "$1")
here=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(realpath -e -- "$here/../..")
binary=$(realpath -m -- "${LASTBOOK_QA_BINARY:-${CARGO_TARGET_DIR:-$repo/native/target}/debug/lastbook}")
[[ -x $binary ]] || { echo "qa: build the window first (cargo build --features qa --manifest-path native/Cargo.toml)" >&2; exit 1; }
if [[ -n ${LASTBOOK_QA_RUNNER:-} ]]; then
  runner=$LASTBOOK_QA_RUNNER
else
  command -v cargo >/dev/null || export PATH="$HOME/.cargo/bin:$PATH"
  omui=$(cargo metadata --locked --format-version 1 --manifest-path "$repo/native/Cargo.toml" | python3 -c \
    'import json, sys; print(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"] == "omui"))')
  runner=${omui%/*}/dev/qa.sh
fi
[[ -x $runner ]] || { echo "qa: omui's runner is not at $runner" >&2; exit 1; }
engine=()
[[ ! -f ${script%.jsonl}.engine/engine_pipe.py ]] || engine=(LASTBOOK_ENGINE="${script%.jsonl}.engine/engine_pipe.py")
# WebKit puts its page processes in a bubblewrap sandbox, which a container without user namespaces (CI's) cannot make:
# the window would abort at its first web page. There, and only there, the test runs them unsandboxed.
sandbox=()
if [[ -n ${LASTBOOK_QA_SANDBOX:-} ]]; then
  [[ $LASTBOOK_QA_SANDBOX == 0 ]] && sandbox=(WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1)
else
  bwrap --unshare-user --ro-bind / / true 2>/dev/null || sandbox=(WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1)
fi
# The two wheels Arch does not carry, from the cache bin/test uses: found before HOME is replaced.
deps=${LASTBOOK_QA_DEPS:-$("$repo/bin/test-deps")}

# The runner's root (OMUI_QA_ROOT): the window's home and XDG directories, which it leaves for this script to remove.
root=$(mktemp -d "${TMPDIR:-/tmp}/lastbook-qa.XXXXXX")
shots=$(realpath -m -- "${2:-$root/shots}")
mkdir -p "$shots"
runner_pid=""
cleanup() {
  local status=$?
  trap - EXIT INT TERM
  # The runner stops the window and the display it started. The engine is the window's child and leaves when its
  # input closes.
  [[ -z $runner_pid ]] || kill -TERM "$runner_pid" 2>/dev/null || true
  [[ -z $runner_pid ]] || wait "$runner_pid" 2>/dev/null || true
  rm -rf -- "$root"
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# No cross-fade between screens: a shot taken as one opens would show the last one through it.
mkdir -p "$root/config/gtk-4.0"
printf '[Settings]\ngtk-enable-animations=false\n' > "$root/config/gtk-4.0/settings.ini"

if [[ -n ${LASTBOOK_QA_SEED:-} && -d $LASTBOOK_QA_SEED ]]; then
  cp -a --reflink=auto "$LASTBOOK_QA_SEED" "$root/library"
else
  PYTHONPATH=$deps python3 -B "$here/seed.py" "$root/library" > "$root/seed.log" 2>&1 \
    || { echo "qa: could not make the library" >&2; sed -n '1,40p' "$root/seed.log" >&2; exit 1; }
fi

# In the background, waited for: bash runs a trap only once the foreground command ends. The window runs in the
# shots folder, where its `shot` paths are written.
# WEBKIT_DISABLE_DMABUF_RENDERER: else WebKit warns that broadway has no GL, and any warning fails the run.
status=0
(
  cd "$shots"
  exec env -u LASTBOOK_DATA -u LASTBOOK_ENGINE -u LASTBOOK_OPEN -u XDG_DOCUMENTS_DIR -u LLAMA_BASE_URL \
    LASTBOOK_DEV=1 PYTHONPATH="$deps" LASTBOOK_RECALL_SOCKET="$root/no-recall.sock" LASTBOOK_MAP_OFFER=0 LASTBOOK_LLM_URL=none "${engine[@]}" \
    WEBKIT_DISABLE_DMABUF_RENDERER=1 "${sandbox[@]}" \
    OMUI_QA_ROOT="$root" OMUI_QA_TIMEOUT="${LASTBOOK_QA_TIMEOUT:-120}" \
    "$runner" "$binary" "$script" open --data "$root/library"
) &
runner_pid=$!
wait "$runner_pid" || status=$?
runner_pid=""
exit "$status"
