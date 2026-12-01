#!/usr/bin/env bash
# The Omarchy shell plugin's checks (manifest.json, plugin/): the manifest, the catalog, that every text is plain and
# nothing polls or reaches the network, qmllint, and the scenes in tests/plugin/shell.qml, which load the real panel
# offscreen in a Quickshell of its own and drive it with key events against tests/plugin/fake-lastbook. Then what
# the panel ran is read back: one command at a time, the question as one argument, a result opened by its id.
# No library, engine or display is needed; the running shell and an installed copy of the plugin are never touched.
#
#   tests/plugin_test.sh                      every check
#   tests/plugin_test.sh --look DIR           pictures of the panel's views, with the made-up library
#
# Needs quickshell, qmllint (Arch: quickshell, qt6-declarative) and python3. With an Omarchy shell (OMARCHY_PATH,
# default /usr/share/omarchy) the plugin runs against the shell's own Commons and Ui, and Omarchy's validator reads
# the manifest; without one (CI) against the stand-ins in tests/plugin/qs. LASTBOOK_PLUGIN_STANDINS=1 asks for the
# stand-ins anyway. Without quickshell or qmllint the check is skipped, which in CI is a failure.
set -euo pipefail
cd "$(dirname "$0")/.."

look=""
case ${1:-} in
  "") ;;
  --look) look=${2:?usage: tests/plugin_test.sh [--look DIR]} ;;
  *) echo "usage: tests/plugin_test.sh [--look DIR]" >&2; exit 2 ;;
esac

root=$PWD
plugin=$root/plugin
fake=$root/tests/plugin/fake-lastbook
fail() { echo "FAIL $*" >&2; exit 1; }

# ---------------------------------------------------------------------------------------------- what needs no Quickshell --
python3 -I - "$root" <<'PY'
import json, re, sys
from pathlib import Path
root = Path(sys.argv[1])
m = json.loads((root / 'manifest.json').read_text())
want = {'schemaVersion': 1, 'id': 'ferdousbhai.lastbook', 'name': 'Lastbook', 'author': 'Ferdous Bhai', 'license': 'MIT',
        'kinds': ['panel', 'bar-widget'], 'entryPoints': {'panel': 'plugin/SearchPanel.qml', 'barWidget': 'plugin/Widget.qml'}}
for key, value in want.items():
    assert m.get(key) == value, f'manifest.json: {key} is {m.get(key)!r}'
assert re.fullmatch(r'\d+\.\d+\.\d+', m['version']) and m['description'] and m['barWidget']['displayName'] == 'Lastbook'
for entry in m['entryPoints'].values():
    assert (root / entry).is_file(), entry
catalog = json.loads((root / 'plugin/i18n/en.json').read_text())
for key, value in catalog.items():
    assert isinstance(value, str) or (isinstance(value, dict) and {'one', 'other'} <= set(value) and all(isinstance(v, str) for v in value.values())), key
qml = {p.name: p.read_text() for p in sorted((root / 'plugin').glob('*.qml'))}
used = {k for text in qml.values() for k in re.findall(r'strings\.tn?\("([^"]+)"', text)}
assert used <= set(catalog), f'en.json lacks {sorted(used - set(catalog))}'
assert set(catalog) <= used, f'en.json has words nothing reads: {sorted(set(catalog) - used)}'
for name, text in qml.items():
    lines = text.split('\n')
    for i, line in enumerate(lines):
        # A Text reads its words as markup unless told not to: each says it is plain, on its next line.
        if re.search(r'(^|[^A-Za-z_.])Text \{', line) and 'textFormat: Text.PlainText' not in lines[i + 1]:
            sys.exit(f'{name}:{i + 1}: a Text that is not plain text')
    code = '\n'.join(l.split('//')[0] for l in lines)
    assert not re.search(r'repeat:\s*true', code), f'{name} polls'
    assert not re.search(r'XMLHttpRequest|https?:|WebSocket|Socket \{|curl|wget', code), f'{name} reaches for the network'
    assert not re.search(r'tooltipText:(?!\s*strings\.t\()', code), f'{name}: a tooltip with words that are not the catalog\'s'
# A command is arguments, never a line put together: the one fixed line is the bar's, and has no value in it.
runs = re.findall(r'\.run\(([^\n]*)\)', '\n'.join(qml.values()))
assert runs == ['''"omarchy-shell shell toggle ferdousbhai.lastbook '{}'"'''], runs
assert qml['Backend.qml'].count('"/bin/sh", "-c", "exec \\"$0\\" \\"$@\\""') == 1 and '"sh"' not in qml['Backend.qml']
PY
# `omarchy plugin add` clones the repository and refuses a plugin that holds a symbolic link, wherever it is.
links=$(git ls-files -s | awk '$1 == "120000" { print $4 }')
[[ -z $links ]] || fail "a symbolic link is committed, and Omarchy refuses a plugin that holds one: $links"
echo "ok   manifest, catalog, plain texts, no poll, no network, no committed link"

omarchy=${OMARCHY_PATH:-/usr/share/omarchy}
if [[ -x $omarchy/bin/omarchy-plugin-validate ]]; then
  # Omarchy's own check, of the folder as `omarchy plugin add` would have it: what is committed, and the plugin.
  as_installed=$(mktemp -d /tmp/lastbook-plugin.XXXXXX)
  git ls-files -z | grep -zv '^plugin/\|^manifest.json$' | xargs -0 cp --parents -t "$as_installed"
  cp -r manifest.json plugin "$as_installed/"
  PATH=$omarchy/bin:$PATH "$omarchy/bin/omarchy-plugin-validate" "$as_installed" || { rm -rf "$as_installed"; fail "omarchy plugin validate"; }
  rm -rf "$as_installed"
  echo "ok   omarchy plugin validate"
fi

qmllint=/usr/lib/qt6/bin/qmllint
[[ -x $qmllint ]] || qmllint=$(command -v qmllint6 || command -v qmllint || true)
if ! command -v quickshell >/dev/null || [[ -z $qmllint ]]; then
  echo "skip plugin_test: quickshell and qmllint (qt6-declarative) are needed for the rest" >&2
  exit ${CI:+1}   # skipped on a computer that lacks them; in CI a skip is a failure
fi

# ------------------------------------------------------------------------------------------------ the plugin, running --
# Short: Quickshell puts a socket under the runtime directory, and a socket's path has little room.
work=$(mktemp -d /tmp/lastbook-plugin.XXXXXX)
trap 'rm -rf "${work:?}"' EXIT
mkdir -p "$work/config" "$work/imports" "$work/home/.config" "$work/home/.local/state" "$work/runtime"
chmod 700 "$work/runtime"
if [[ -z ${LASTBOOK_PLUGIN_STANDINS:-} && -f $omarchy/shell/Commons/Translations.qml ]]; then
  with="the Omarchy shell in $omarchy"
  for item in "$omarchy"/shell/*; do
    [[ $(basename "$item") == shell.qml ]] || ln -s "$item" "$work/config/$(basename "$item")"
  done
  ln -s "$omarchy/shell" "$work/imports/qs"
  # The theme of the day, and nothing else of this desktop: the palette alone, in a home of the test's own.
  theme=${XDG_STATE_HOME:-$HOME/.local/state}/omarchy/current/theme/colors.toml
  if [[ -f $theme ]]; then
    mkdir -p "$work/home/.local/state/omarchy/current/theme"
    cp "$theme" "$work/home/.local/state/omarchy/current/theme/colors.toml"
  fi
else
  with="stand-ins for the Omarchy shell (tests/plugin/qs)"
  ln -s "$root/tests/plugin/qs/Commons" "$root/tests/plugin/qs/Ui" "$work/config/"
  ln -s "$root/tests/plugin/qs" "$work/imports/qs"
fi
cp tests/plugin/shell.qml "$work/config/shell.qml"
printf 'en\n' > "$work/language"

# Two kinds of warning are the shell's typing, not mistakes here: Style.font and Style.spacing are plain objects, so
# their sizes look undeclared, and Quickshell's PanelWindow is registered as not creatable. Anything else fails.
lint=$("$qmllint" -I "$work/imports" "$plugin"/*.qml 2>&1 | awk '
  /^(Warning|Error):/ {
    header = $0; getline source
    if (header ~ /Type PanelWindow is not creatable/) next
    if (header ~ /not found on type "(QObject|QVariant)"/ && match(header, /Member "[A-Za-z]+"/)) {
      member = substr(header, RSTART + 8, RLENGTH - 9)
      if (index(source, "Style.font." member) || index(source, "Style.spacing." member)) next
    }
    print header; print source
  }') || true
[[ -z $lint ]] || { echo "$lint"; fail "qmllint"; }
echo "ok   qmllint, with $with"

# Runs one scene: its picture, the stand-in command's mode, the command to run.
scene() {
  local name=$1 shot=${2:-} mode=${3:-ok} program=${4:-$fake} log=$work/$1.log
  : > "$work/$name.calls"
  env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS HOME="$work/home" XDG_STATE_HOME="$work/home/.local/state" \
    XDG_CONFIG_HOME="$work/home/.config" XDG_RUNTIME_DIR="$work/runtime" OMARCHY_PATH="$omarchy" \
    OMARCHY_LANGUAGE_FILE="$work/language" QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QT_QPA_PLATFORMTHEME= \
    QT_STYLE_OVERRIDE= LASTBOOK_PLUGIN="$plugin" LASTBOOK_PROGRAM="$program" LASTBOOK_SCENE="$name" LASTBOOK_SHOT="$shot" \
    LASTBOOK_FAKE_MODE="$mode" LASTBOOK_FAKE_LOG="$work/$name.calls" \
    timeout 90 quickshell -p "$work/config" --no-color >"$log" 2>&1 </dev/null || true
  # Anything the plugin's own files warn about counts, even when the scene's assertions pass.
  local problems
  problems=$(grep -E "WARN|ERROR" "$log" | grep -F "$plugin" | sed -E 's/^ *(WARN|ERROR)[^:]*: //' | sort -u || true)
  if grep -q "HARNESS_OK $name" "$log" && [[ -z $problems ]]; then
    echo "ok   $name${shot:+  $shot}"
  else
    echo "FAIL $name"
    grep -o "HARNESS_FAIL.*" "$log" || true
    [[ -z $problems ]] || echo "$problems"
    grep -q "HARNESS_" "$log" || tail -n 15 "$log"
    return 1
  fi
}
# Each scene is a Quickshell of its own with its own log, so they run side by side.
failed=0 names=() pids=()
beside() {
  scene "$@" >"$work/$1.out" 2>&1 &
  names+=("$1") pids+=($!)
}
gather() {
  local i
  for i in "${!pids[@]}"; do
    wait "${pids[i]}" || failed=1
    cat "$work/${names[i]}.out"
  done
  names=() pids=()
}

if [[ -n $look ]]; then
  mkdir -p "$look"
  look=$(realpath "$look")
  beside look-list "$look/list.png"
  beside look-intro "$look/intro.png"
  beside look-none "$look/no-match.png"
  beside look-markup "$look/markup.png"
  beside look-missing "$look/not-installed.png" ok "$work/no-such-lastbook"
  beside look-no-library "$look/no-library.png" nolibrary
  gather
  exit $failed
fi

for name in list plain-text words-only no-match markup one-argument latest-wins broken widget; do beside "$name"; done
beside missing "" ok "$work/no-such-lastbook"
beside no-library "" nolibrary
beside hang "" hang
gather
((failed == 0)) || fail "the panel's scenes"

# What the panel ran, as the stand-in command wrote it down.
calls() { cat "$work/$1.calls"; }
expect() {   # scene, what its calls must be
  [[ $(calls "$1") == "$2" ]] || { echo "the calls of $1:"; calls "$1"; echo "expected:"; echo "$2"; fail "what $1 ran"; }
}
# One command at a time, in every scene: no call begins before the one before it has ended.
for file in "$work"/*.calls; do
  awk '/^begin / { if (open) { print FILENAME ": two commands at once: " $0; bad = 1 } open = 1 } /^end$/ { open = 0 } END { exit bad }' "$file" \
    || fail "one command at a time"
done
expect list 'begin [status]
end
begin [search][--limit][8][--][treat a burn]
end
[open][--][video-campfire-burns][185]'
expect markup 'begin [status]
end
begin [search][--limit][8][--][markup]
end
[open][--][safe-water]'
expect one-argument 'begin [status]
end
begin [search][--limit][8][--][--data /tmp "$(touch pwned)"; `touch pwned` '"'x'"']
end'
expect latest-wins 'begin [status]
end
begin [search][--limit][8][--][slow]
end
begin [search][--limit][8][--][burn]
end'
expect no-library 'begin [status]
end
[]'
expect missing ''
expect no-match 'begin [status]
end
begin [search][--limit][8][--][none]
end'
[[ ! -e pwned && ! -e $work/pwned && ! -e $work/config/pwned ]] || fail "a question was run as a command"
echo "ok   one command at a time; the question and the id are single arguments"
echo "Plugin checks passed, with $with."
