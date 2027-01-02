#!/usr/bin/env bash
# Run install.sh for real, with pacman, pacman-key, curl, gpg and uname
# stubbed, inside a user and mount namespace where /etc/pacman.conf,
# /etc/pacman.d and /root are scratch copies: nothing on this machine
# changes. Covers both architectures, plain Arch, re-running and options.
# First, outside the namespace, checks that every shell script parses
# (`bash -n`), the add_signed_repo hash, and that the install commands
# people are given check install.sh before running it; only the installer
# runs are skipped where unprivileged namespaces are off.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"

work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT
fail=0
check() { # check <description> <command...>
  local what=$1
  shift
  if "$@"; then echo "ok $what"; else echo "FAIL $what"; fail=1; fi
}
not() { ! "$@"; }

if [[ ${LASTBOOK_INSTALL_TEST_INNER:-} != 1 ]]; then
  # Every shell script parses. bin/check-changed.rules and .cases are tables, not scripts.
  git ls-files bin '*.sh' packaging/arch/PKGBUILD ':!bin/check-changed.*' | xargs -n1 bash -n
  hash_of() { sed -n '/^# --- add_signed_repo (shared) ---$/,/^# --- end add_signed_repo ---$/p' "$1" | sed '1d;$d' | sha256sum | cut -d' ' -f1; }
  check "add_signed_repo hash in install.sh" [ "$(hash_of install.sh)" = "$(cat tests/add_signed_repo.sha256)" ]
  if ((fail)); then
    echo "add_signed_repo drifted from its pinned hash: review the change and update tests/add_signed_repo.sha256" >&2
    exit 1
  fi
  # The install commands people are given (the README, the docs, the release notes, the agent skill, the window's
  # own text) run an installer only after checking it: a release's install.sh by its version, with the SHA-256 it
  # must have. Nothing there pipes a download into a shell. Lastbook's pinned file is this tree's install.sh
  # (bin/release refuses a pin that is not what its version published), so a change to install.sh needs the pin moved
  # to the version that will carry it. Recall's installer is another repository's: its version and SHA-256 would only
  # go stale here, so every page, the window and install.sh point at that project's own install instructions, and
  # install.sh neither downloads nor runs another project's installer.
  tree_sum=$(sha256sum install.sh | cut -d' ' -f1)
  pkg_version=$(cat VERSION)
  has_git=0 shallow=0
  if command -v git >/dev/null 2>&1 && [[ "$(git rev-parse --show-toplevel 2>/dev/null || true)" == "$PWD" ]]; then
    has_git=1
    [[ "$(git rev-parse --is-shallow-repository)" != true ]] || shallow=1
  fi
  semver_gt() {
    local -a a b
    local IFS=. i
    read -ra a <<< "$1"
    read -ra b <<< "$2"
    for ((i = 0; i < 3; i++)); do
      (( 10#${a[i]:-0} > 10#${b[i]:-0} )) && return 0
      (( 10#${a[i]:-0} < 10#${b[i]:-0} )) && return 1
    done
    return 1
  }
  valid_sums="$tree_sum"
  pinned=0
  while read -r page; do
    if grep -nE '\|[[:space:]]+(sudo[[:space:]]+)?(ba|z)?sh([[:space:]]|$|")' "$page"; then
      echo "$page pipes into a shell: download install.sh, check its SHA-256, then run it" >&2
      exit 1
    fi
    if grep -nE 'curl.*install\.sh' "$page" | grep -vE '^[0-9]+:  curl -fsSLo "\$f" https://github\.com/ferdousbhai/lastbook-for-omarchy/releases/download/v[0-9.]+/install\.sh &&$'; then
      echo "$page downloads install.sh some other way than root's own checked file" >&2
      exit 1
    fi
    while read -r version; do
      expected_sum='' expected_src=''
      if (( has_git )) && git rev-parse -q --verify "refs/tags/v$version" >/dev/null 2>&1; then
        expected_sum=$(git show "v$version:install.sh" | sha256sum | cut -d' ' -f1)
        expected_src="v$version's"
      elif (( has_git && ! shallow )) || { [[ -n $pkg_version ]] && semver_gt "$version" "$pkg_version"; }; then
        expected_sum=$tree_sum
        expected_src="this tree's"
      fi
      if [[ -n $expected_sum ]]; then
        valid_sums+=$'\n'"$expected_sum"
        before="sudo bash -c 'f=\$(mktemp) && trap \"rm -f \$f\" EXIT &&" check="  echo \"$expected_sum  \$f\" | sha256sum -c && bash \"\$f\"" \
          awk '
            wanted { if (index($0, ENVIRON["check"]) != 1 || $0 !~ /\x27$/) bad = 1; wanted = 0 }
            /^  curl -fsSLo "\$f" https:\/\/github\.com\/ferdousbhai\/lastbook-for-omarchy\/releases\/download\/v[0-9.]+\/install\.sh &&$/ { wanted = 1; if (last != ENVIRON["before"]) bad = 1 }
            { last = $0 }
            END { exit bad || wanted }' "$page" \
          || { echo "$page downloads v$version's install.sh without root checking it against $expected_src SHA-256 ($expected_sum)" >&2; exit 1; }
      else
        before="sudo bash -c 'f=\$(mktemp) && trap \"rm -f \$f\" EXIT &&" \
          awk '
            wanted { if ($0 !~ /^  echo "[0-9a-f]{64}  \$f" \| sha256sum -c && bash "\$f"/) bad = 1; wanted = 0 }
            /^  curl -fsSLo "\$f" https:\/\/github\.com\/ferdousbhai\/lastbook-for-omarchy\/releases\/download\/v[0-9.]+\/install\.sh &&$/ { wanted = 1; if (last != ENVIRON["before"]) bad = 1 }
            { last = $0 }
            END { exit bad || wanted }' "$page" \
          || { echo "$page downloads v$version's install.sh without root checking its SHA-256" >&2; exit 1; }
      fi
      [[ $page != README.md ]] || pinned=$((pinned + 1))
    done < <(sed -n 's|^  curl -fsSLo "\$f" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v\([0-9.]*\)/install.sh &&$|\1|p' "$page")
  done < <(git ls-files README.md CONTRIBUTING.md 'docs/*.md' packaging/release-notes.md 'skills/*.md' 'native/src/*.rs')
  check "the README has a checked install command" [ "$pinned" -ge 1 ]
  recall_page='https://github.com/ferdousbhai/recall-for-omarchy#install'
  for page in README.md native/src/search.rs install.sh; do
    check "$page points at Recall's own install instructions" grep -qF "$recall_page" "$page"
  done
  # No page, script or text of the window carries a command for Recall's installer (a release of it, or a copy on the
  # website), and the one SHA-256 written beside an install.sh anywhere is this tree's.
  check "nothing names an installer of Recall" not git grep -qE 'recall(-for-omarchy)?/(releases/[^ ]*/)?install\.sh' -- . ':!tests/install_test.sh'
  if (( has_git && ! shallow )); then
    check "every installer SHA-256 matches its tagged release or this tree" bash -c '
      valid=$(cat)
      while read -r h; do
        grep -qxF "$h" <<<"$valid" || exit 1
      done < <(git grep -ohE "[0-9a-f]{64}  (install\.sh|\\\$f)" -- . | cut -d" " -f1 | sort -u)
    ' <<<"$valid_sums"
  fi
  check "install.sh shows no download piped into a shell" not grep -nE '\|[[:space:]]+(sudo[[:space:]]+)?(ba|z)?sh([[:space:]]|$|")' install.sh
  # The one download install.sh makes is the package-signing key, checked against the pinned fingerprint.
  check "install.sh downloads the signing key and nothing else" [ "$(grep -c 'curl ' install.sh)" = 1 ]
  ((fail == 0)) || exit 1
  if ! unshare -rm true 2>/dev/null; then
    echo "skip install_test: unprivileged user namespaces are unavailable" >&2
    exit ${CI:+1}   # skipped on a computer that cannot run them; in CI a skip is a failure
  fi
  rm -rf "${work:?}"
  exec env LASTBOOK_INSTALL_TEST_INNER=1 unshare -rm "$root/tests/install_test.sh"
fi

# The scratch copies are mounted over /etc/pacman.conf and /etc/pacman.d, so both must be there to mount over (CI,
# which is not Arch, makes them empty first).
if [[ ! -f /etc/pacman.conf || ! -d /etc/pacman.d ]]; then
  echo "install_test: /etc/pacman.conf and /etc/pacman.d must exist (they are never written)" >&2
  exit 1
fi
# Stubs: pacman logs its arguments, curl "downloads" an empty key and logs what it was asked for, gpg reports the
# pinned fingerprint for it. `lastbook` stands in for the installed command (install.sh runs it through
# LASTBOOK_COMMAND), and id, getent and runuser make a desktop user, "tester", whose home is /root/tester: runuser
# cannot change user in this namespace, so it writes down who the command was to run as, and runs it.
mkdir -p "$work/bin"
cat >"$work/bin/pacman" <<'STUB'
#!/bin/sh
echo "pacman $*" >>"$PACMAN_LOG"
# STUB_NOT_INSTALLED: the install "succeeds" but the package is not there afterwards (pacman -Q fails).
[ "$1" = -Q ] && [ -n "${STUB_NOT_INSTALLED:-}" ] && exit 1
exit 0
STUB
cat >"$work/bin/omarchy-pkg-add" <<'STUB'
#!/bin/sh
echo "omarchy-pkg-add $*" >>"$PACMAN_LOG"
STUB
cat >"$work/bin/pacman-key" <<'STUB'
#!/bin/sh
exit 0
STUB
cat >"$work/bin/curl" <<'STUB'
#!/bin/sh
echo "curl $*" >>"$CURL_LOG"
while [ $# -gt 0 ]; do [ "$1" = -o ] && : >"$2"; shift; done
STUB
cat >"$work/bin/lastbook" <<'STUB'
#!/bin/sh
echo "lastbook $* (as ${STUB_RAN_AS:-nobody}, HOME=$HOME)" >>"$SKILL_LOG"
[ -z "${STUB_SKILL_REFUSES:-}" ] || { echo "lastbook: could not install the skill: it is not Lastbook's" >&2; exit 1; }
mkdir -p "$HOME/.agents/skills/lastbook" && : >"$HOME/.agents/skills/lastbook/SKILL.md"
STUB
real_id=$(command -v id) real_getent=$(command -v getent)
cat >"$work/bin/id" <<STUB
#!/bin/sh
case "\$*" in
  "-u tester"|"-u -- tester") echo 1000; exit 0 ;;
esac
exec $real_id "\$@"
STUB
cat >"$work/bin/getent" <<STUB
#!/bin/sh
case "\$*" in
  "passwd tester"|"passwd -- tester") echo 'tester:x:1000:1000::/root/tester:/bin/bash'; exit 0 ;;
esac
exec $real_getent "\$@"
STUB
cat >"$work/bin/runuser" <<'STUB'
#!/bin/sh
[ "$1" = -u ] && [ "$3" = -- ] || { echo "runuser: unexpected arguments: $*" >&2; exit 1; }
STUB_RAN_AS=$2
export STUB_RAN_AS
shift 3
exec "$@"
STUB
cat >"$work/bin/uname" <<'STUB'
#!/bin/sh
echo "${STUB_ARCH:-x86_64}"
STUB
fingerprint=$(sed -n 's/^SIGNING_KEY_FINGERPRINT=//p' install.sh)
printf '#!/bin/sh\necho "pub:u:4096:1:A89CA1A6A1E74251:1:::u:::scESC:"\necho "fpr:::::::::%s:"\n' "$fingerprint" >"$work/bin/gpg"
chmod 755 "$work/bin/"*
export PATH="$work/bin:$PATH" PACMAN_LOG="$work/pacman.log" CURL_LOG="$work/curl.log" SKILL_LOG="$work/skill.log" SUDO_USER=root
export LASTBOOK_COMMAND="$work/bin/lastbook"

# A fresh scratch /etc and /root for each scenario.
setup() {
  local s="$work/scene"
  umount -q /etc/pacman.conf /etc/pacman.d /root 2>/dev/null || true
  rm -rf "${s:?}" "$PACMAN_LOG" "$SKILL_LOG"
  mkdir -p "$s/pacman.d" "$s/root/.config/omarchy/hooks/pre-refresh-pacman.d"
  printf '[options]\nArchitecture = auto\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n' >"$s/pacman.conf"
  mount --bind "$s/pacman.conf" /etc/pacman.conf
  mount --bind "$s/pacman.d" /etc/pacman.d
  mount --bind "$s/root" /root
}
hooks=/root/.config/omarchy/hooks/pre-refresh-pacman.d
# What the last install asked for, whichever way it installed (omarchy-pkg-add on Omarchy).
installed() { grep -E '^(pacman -Syu|omarchy-pkg-add) ' "$PACMAN_LOG" | tail -1 | sed -E 's/^(pacman -Syu --needed --noconfirm|omarchy-pkg-add) //'; }
# The package commands of the last run, in order, without the database sync and the check that it is there.
transactions() { grep -vE '^pacman (-Sy|-Q .*)$' "$PACMAN_LOG" | tr '\n' ';'; }
count_include() { grep -cxF "Include = /etc/pacman.d/$1.conf" /etc/pacman.conf || true; }

release_tag=$(sed -n 's/^RELEASE_TAG=//p' install.sh)
setup
# Recall is another project's: the installer says where its install instructions are, unless it is there already.
export LASTBOOK_RECALL_COMMAND=no-such-recall-command
bash install.sh >"$work/out" 2>&1 || { cat "$work/out" >&2; exit 1; }
check "install.sh installs lastbook-for-omarchy" [ "$(installed)" = "lastbook-for-omarchy" ]
check "initial key fetch uses the pinned release" grep -q "releases/download/$release_tag/lastbook-for-omarchy-signing-key.asc" "$CURL_LOG"
check "the repository config switches to latest for ongoing updates" grep -qx 'Server = https://github.com/ferdousbhai/lastbook-for-omarchy/releases/latest/download' /etc/pacman.d/lastbook-for-omarchy.conf
check "the repository requires signatures" grep -qx 'SigLevel = Required DatabaseRequired' /etc/pacman.d/lastbook-for-omarchy.conf
check "the Include line is added" [ "$(count_include lastbook-for-omarchy)" = 1 ]
check "the Omarchy hook is installed" [ -x "$hooks/lastbook-for-omarchy" ]
check "it says where Recall's install instructions are" grep -qx '  https://github.com/ferdousbhai/recall-for-omarchy#install' "$work/out"
check "it never installs Recall itself" not grep -q recall "$PACMAN_LOG"
check "it prints no command that pipes into a shell" not grep -qE '\|[[:space:]]*(sudo[[:space:]]+)?(ba|z)?sh' "$work/out"
check "it prints no command for another installer" not grep -qE 'curl|install\.sh' "$work/out"
# omarchy-pkg-add only adds what is missing: the pacman after it brings an installed copy to the repository's version.
check "an installed copy is brought up to date" [ "$(transactions)" = 'omarchy-pkg-add lastbook-for-omarchy;pacman -S --needed --noconfirm lastbook-for-omarchy;' ]
check "the installer says it is done" grep -q '^Done' "$work/out"
# Coding-agent skill registration is opt-in.
check "by default it prints the opt-in skill hint" grep -qx 'Optional coding-agent skill: lastbook skill install' "$work/out"
check "by default it writes no skill" [ ! -e /root/.agents ]
check "by default it does not run lastbook skill" [ ! -e "$SKILL_LOG" ]
check "it says how to add the search panel" grep -qx 'Search in the bar: omarchy plugin add https://github.com/ferdousbhai/lastbook-for-omarchy.git --enable' "$work/out"
check "it names the command line" grep -q 'lastbook --help' "$work/out"
check "updates come through omarchy update" grep -q 'omarchy update' "$work/out"
LASTBOOK_RECALL_COMMAND=true bash install.sh >"$work/have-recall.out" 2>&1
check "with Recall already installed it does not suggest it" not grep -qi 'recall' "$work/have-recall.out"
bash install.sh --yes >/dev/null 2>&1
check "re-running (with --yes) keeps one Include line" [ "$(count_include lastbook-for-omarchy)" = 1 ]
check "on Omarchy it never runs pacman -Syu (Omarchy's update guard aborts it)" not grep -q '^pacman -Syu' "$PACMAN_LOG"
setup
bash install.sh --pin-release >/dev/null 2>&1
check "--pin-release keeps the repository pinned to this release" grep -qx "Server = https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/$release_tag" /etc/pacman.d/lastbook-for-omarchy.conf

# A desktop user ran sudo: skill is opt-in; without --with-skill, nothing is written to their home's skills.
setup
mkdir -p /root/tester/.config/omarchy
SUDO_USER=tester bash install.sh >"$work/out" 2>&1 || { cat "$work/out" >&2; exit 1; }
check "without --with-skill, desktop user's skill is not installed" [ ! -e "$SKILL_LOG" ]
check "without --with-skill, opt-in hint is printed" grep -qx 'Optional coding-agent skill: lastbook skill install' "$work/out"
check "the Omarchy hook is the desktop user's" [ -x /root/tester/.config/omarchy/hooks/pre-refresh-pacman.d/lastbook-for-omarchy ]
# Already-installed recall (~/.local/bin/recall), skill, and bar plugin skip redundant prompts.
setup
mkdir -p /root/tester/.config/omarchy/plugins/ferdousbhai.lastbook /root/tester/.agents/skills/lastbook /root/tester/.local/bin
printf '#!/bin/sh\nexit 0\n' >/root/tester/.local/bin/recall
chmod +x /root/tester/.local/bin/recall
printf '# lastbook skill\n' >/root/tester/.agents/skills/lastbook/SKILL.md
env -u LASTBOOK_RECALL_COMMAND SUDO_USER=tester bash install.sh >"$work/out" 2>&1 || { cat "$work/out" >&2; exit 1; }
check "existing ~/.local/bin/recall skips Recall prompt" not grep -q 'add Recall for Omarchy' "$work/out"
check "existing skill omits opt-in skill hint" not grep -qx 'Optional coding-agent skill: lastbook skill install' "$work/out"
check "existing bar plugin omits omarchy plugin add hint" not grep -q 'omarchy plugin add' "$work/out"
# With --with-skill: installed as them, in their home, and said.
setup
mkdir -p /root/tester/.config/omarchy
SUDO_USER=tester bash install.sh --with-skill >"$work/out" 2>&1 || { cat "$work/out" >&2; exit 1; }
check "with --with-skill, the skill is installed as the desktop user, in their home" [ "$(cat "$SKILL_LOG")" = 'lastbook skill install (as tester, HOME=/root/tester)' ]
check "the skill is in the desktop user's home" [ -e /root/tester/.agents/skills/lastbook/SKILL.md ]
check "root's home gets no skill" [ ! -e /root/.agents ]
check "it says the skill is there, and how to take it out" grep -qx 'Coding agents have the lastbook skill (take it out with: lastbook skill uninstall)' "$work/out"
# A refusal (a skill of that name that is not Lastbook's) is a note: the install still succeeds.
setup
status=0
SUDO_USER=tester STUB_SKILL_REFUSES=1 bash install.sh --with-skill >"$work/out" 2>&1 || status=$?
check "a refused skill does not fail the installer" [ "$status" = 0 ]
check "a refused skill is a note saying how to see why" grep -qx 'The agent skill was not installed. To see why, as tester: lastbook skill install' "$work/out"
check "and the installer still says it is done" grep -q '^Done' "$work/out"
check "and does not claim the skill" not grep -q 'Coding agents have' "$work/out"
# pkexec names the caller by number.
setup
env -u SUDO_USER PKEXEC_UID=0 USER=root bash install.sh --with-skill >"$work/out" 2>&1
check "run by root itself with --with-skill, by pkexec too, it says how to install the skill" grep -qx 'For AI agents, as your desktop user: lastbook skill install' "$work/out"

setup
status=0
bash install.sh --bogus >/dev/null 2>&1 || status=$?
check "an unknown option exits 2" [ "$status" = 2 ]
check "an unknown option changes nothing" [ ! -e /etc/pacman.d/lastbook-for-omarchy.conf ]

# ARM's update helper removes the old [omarchy] block before appending
# a restricted replacement. A trailing Include must survive that rewrite.
setup
printf '\n[omarchy]\nServer = old\nInclude = /etc/pacman.d/lastbook-for-omarchy.conf\n' >> /etc/pacman.conf
bash install.sh >/dev/null 2>&1
awk '/^[[:space:]]*\[/ { omit = ($0 ~ /^[[:space:]]*\[omarchy\][[:space:]]*(#.*)?$/) } !omit { print }' /etc/pacman.conf > "$work/arm.conf"
check "repository Include survives ARM source replacement" grep -qxF 'Include = /etc/pacman.d/lastbook-for-omarchy.conf' "$work/arm.conf"
check "moving an existing Include keeps one copy" [ "$(count_include lastbook-for-omarchy)" = 1 ]
printf '[options]\n[omarchy]\nServer = old\n' > /etc/pacman.conf
bash "$hooks/lastbook-for-omarchy"
awk '/^[[:space:]]*\[/ { omit = ($0 ~ /^[[:space:]]*\[omarchy\][[:space:]]*(#.*)?$/) } !omit { print }' /etc/pacman.conf > "$work/arm.conf"
check "refresh hook Include survives ARM source replacement" grep -qxF 'Include = /etc/pacman.d/lastbook-for-omarchy.conf' "$work/arm.conf"

# aarch64: its own repository.
setup
STUB_ARCH=aarch64 bash install.sh >/dev/null 2>&1
check "aarch64 uses the [lastbook-for-omarchy-aarch64] repository" [ "$(count_include lastbook-for-omarchy-aarch64)" = 1 ]
check "aarch64 repository config is written" [ -e /etc/pacman.d/lastbook-for-omarchy-aarch64.conf ]
check "aarch64 leaves the x86 repository out" [ "$(count_include lastbook-for-omarchy)" = 0 ]
check "aarch64 installs lastbook-for-omarchy" [ "$(installed)" = "lastbook-for-omarchy" ]

setup
status=0
STUB_ARCH=riscv64 bash install.sh >/dev/null 2>&1 || status=$?
check "an unsupported architecture fails" [ "$status" = 1 ]
check "an unsupported architecture changes nothing" [ ! -e /etc/pacman.d/lastbook-for-omarchy.conf ]

setup
status=0
STUB_NOT_INSTALLED=1 bash install.sh >"$work/out" 2>&1 || status=$?
check "a package that did not install fails the installer" [ "$status" = 1 ]
check "and says so" grep -q 'was not installed' "$work/out"

# Plain Arch: no Omarchy commands anywhere on PATH, so one pacman -Syu transaction.
setup
mkdir -p "$work/plain"
cp "$work/bin/pacman" "$work/bin/pacman-key" "$work/bin/curl" "$work/bin/gpg" "$work/bin/uname" "$work/plain/"
for tool in bash sh sed grep mktemp rm tee id getent cut install chown chmod cat env dirname basename tr sort head tail awk cmp mkdir mv; do
  ln -sf "$(command -v "$tool")" "$work/plain/$tool"
done
PATH="$work/plain" bash install.sh >"$work/plain.out" 2>&1 || true
check "without Omarchy it installs in one pacman -Syu" grep -qx 'pacman -Syu --needed --noconfirm lastbook-for-omarchy' "$PACMAN_LOG"
check "without Omarchy there is no second transaction" [ "$(transactions)" = 'pacman -Syu --needed --noconfirm lastbook-for-omarchy;' ]

# In every run above, the one thing downloaded was the package-signing key: never another project's installer.
check "only the signing key was ever downloaded" not grep -qv -- '-signing-key\.asc -o ' "$CURL_LOG"
check "the signing key was downloaded" grep -q 'lastbook-for-omarchy-signing-key.asc' "$CURL_LOG"

umount -q /etc/pacman.conf /etc/pacman.d /root 2>/dev/null || true
if (( fail )); then
  echo "FAIL install_test" >&2
  exit 1
fi
echo "ok install_test"
