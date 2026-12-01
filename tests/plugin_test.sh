#!/usr/bin/env bash
# The Omarchy shell plugin's checks (manifest.json, plugin/): the manifest, the catalog, that every text is plain and
# nothing polls or reaches the network, qmllint, and the scenes in tests/plugin/shell.qml, which load the real panel
# offscreen in a Quickshell of its own and drive it with key events against tests/plugin/fake-lastbook. Then what
# the panel ran is read back: one command at a time, the question as one argument, a result opened by its id.
# No library, engine or display is needed; the running shell and an installed copy of the plugin are never touched.
#
#   tests/plugin_test.sh                      every check
#   tests/plugin_test.sh --look DIR           pictures of the panel's views, with the made-up library
#   QT_SCALE_FACTOR=2 tests/plugin_test.sh --look DIR     the same at twice the size: preview.png is its list.png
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
# What the plugin marketplace takes at most, in characters.
for key, most in {'id': 128, 'name': 120, 'author': 120, 'license': 120, 'version': 64, 'description': 500}.items():
    assert len(m[key]) <= most, f'manifest.json: {key} is {len(m[key])} characters, and the marketplace takes {most}'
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

# Runs one scene: its picture, the stand-in command's mode, the command to run, and the name its files go by (the
# scene's, unless the same scene is run again in another mode).
scene() {
  local scene=$1 shot=${2:-} mode=${3:-ok} program=${4:-$fake} name=${5:-$1}
  local log=$work/$name.log
  : > "$work/$name.calls"
  env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS HOME="$work/home" XDG_STATE_HOME="$work/home/.local/state" \
    XDG_CONFIG_HOME="$work/home/.config" XDG_RUNTIME_DIR="$work/runtime" OMARCHY_PATH="$omarchy" \
    OMARCHY_LANGUAGE_FILE="$work/language" QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QT_QPA_PLATFORMTHEME= \
    QT_STYLE_OVERRIDE= LASTBOOK_PLUGIN="$plugin" LASTBOOK_PROGRAM="$program" LASTBOOK_SCENE="$scene" LASTBOOK_SHOT="$shot" \
    LASTBOOK_FAKE_MODE="$mode" LASTBOOK_FAKE_LOG="$work/$name.calls" \
    timeout 90 quickshell -p "$work/config" --no-color >"$log" 2>&1 </dev/null || true
  # Anything the plugin's own files warn about counts, even when the scene's assertions pass.
  local problems
  problems=$(grep -E "WARN|ERROR" "$log" | grep -F "$plugin" | sed -E 's/^ *(WARN|ERROR)[^:]*: //' | sort -u || true)
  if grep -q "HARNESS_OK $scene" "$log" && [[ -z $problems ]]; then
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
  scene "$@" >"$work/${5:-$1}.out" 2>&1 &
  names+=("${5:-$1}") pids+=($!)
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

# With the stand-in as it is, every search goes to its `search --serve`.
for name in list plain-text words-only no-match markup one-argument latest-wins broken widget \
  served server-dies server-leaves server-failing server-wrong server-huge server-chatter server-stall one-line; do
  beside "$name"
done
beside missing "" ok "$work/no-such-lastbook"
beside no-library "" nolibrary
beside hang "" hang
beside server-babble "" babble
beside server-unready "" unready
# A lastbook from before `search --serve`: the same scenes, each question a command of its own.
for name in fallback list words-only no-match markup one-argument latest-wins broken; do beside "$name" "" old "$fake" "old-$name"; done
gather
((failed == 0)) || fail "the panel's scenes"

# What the panel ran, as the stand-in command wrote it down. A server still there when its scene ended is stopped
# with the scene's shell, and whether it wrote that down in time says nothing.
calls() { sed -E '${/^serve (stopped|ended)$/d}' "$work/$1.calls"; }
expect() {   # scene, what its calls must be
  [[ $(calls "$1") == "$2" ]] || { echo "the calls of $1:"; calls "$1"; echo "expected:"; echo "$2"; fail "what $1 ran"; }
}
# One command at a time, in every scene: no call begins before the one before it has ended. One server at a time too,
# no command of a search's own while there is one, and no question to a server before the answer to the one before.
for file in "$work"/*.calls; do
  awk '/^begin / { if (open) { print FILENAME ": two commands at once: " $0; bad = 1 } open = 1 } /^end$/ { open = 0 }
       /^serve \[/ { if (serving) { print FILENAME ": two servers at once"; bad = 1 } serving = 1 }
       /^serve (stopped|ended)$/ { serving = 0 }
       /^begin \[search\]/ && serving { print FILENAME ": a search command beside a server: " $0; bad = 1 }
       END { exit bad }' "$file" \
    || fail "one command at a time"
done
status='begin [status]
end'
serve='serve [search][--serve][--limit][8]'
refused='refused [search][--serve][--limit][8]'
command() { printf 'begin [search][--limit][8][--][%s]\nend' "$1"; }
hostile='--data /tmp "$(touch pwned)"; `touch pwned` '"'x'"
expect list "$status
$serve
ask [treat a burn]
[open][--][video-campfire-burns][185]"
expect markup "$status
$serve
ask [markup]
[open][--][safe-water]"
expect one-argument "$status
$serve
ask [$hostile]"
expect one-line "$status
$serve
ask [burn status --serve x y [2J]
ask [$(printf 'q%.0s' {1..199})…]"
expect latest-wins "$status
$serve
ask [slow]
ask [burn]"
expect no-match "$status
$serve
ask [none]"
expect served "$status
$serve
ask [burn]
ask [none]
ask [words]
serve stopped
$status
$serve
ask [treat a burn]"
expect server-dies "$status
$serve
ask [burn]
ask [die]
serve ended
$(command die)
$(command none)"
expect server-leaves "$status
$serve
ask [leave]
serve ended
$serve
ask [burn]"
expect server-failing "$status
$serve
ask [failing]
ask [burn]"
expect server-wrong "$status
$serve
ask [wrong]
serve stopped
$(command wrong)"
expect server-huge "$status
$serve
ask [huge]
serve stopped
$(command huge)"
expect server-chatter "$status
$serve
ask [chatter]
serve stopped
$(command none)"
expect server-babble "$status
$serve
serve stopped
$(command burn)"
expect server-unready "$status
$serve
serve stopped
$(command burn)"
expect server-stall "$status
$serve
ask [stall]"
# Without the mode, what 1.5.1 is asked: the option once, refused, then a command a question, as before it.
expect old-fallback "$status
$refused
$(command burn)
$(command none)"
expect old-list "$status
$refused
$(command 'treat a burn')
[open][--][video-campfire-burns][185]"
expect old-markup "$status
$refused
$(command markup)
[open][--][safe-water]"
expect old-one-argument "$status
$refused
$(command "$hostile")"
expect old-latest-wins "$status
$refused
$(command slow)
$(command burn)"
expect old-no-match "$status
$refused
$(command none)"
expect no-library 'begin [status]
end
[]'
expect missing ''
[[ ! -e pwned && ! -e $work/pwned && ! -e $work/config/pwned ]] || fail "a question was run as a command"
echo "ok   one question at a time; a served question is one line, and the question and the id of a command single arguments"
echo "Plugin checks passed, with $with."
