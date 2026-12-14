#!/usr/bin/env bash
# bin/release refuses a release whose README installs from a release with another install.sh, before it bumps, tags or
# signs anything; one whose commit lacks what GitHub's main has; and a package recipe that names another repository
# than the one it fetches. Run on a made-up repository with stand-ins for vercmp, gh and gpg: nothing is fetched from
# the network (the repository's address is answered by a folder here), pushed or signed, and nothing in this checkout
# changes. Then bin/verify-release, with stand-ins for curl, pacman, lastbook and python3: the installer it runs is
# the checkout's, and only when the published one is the same file.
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

# gpg is the first thing bin/release runs after the check: reaching it means the check passed.
mkdir "$work/bin"
printf '#!/bin/sh\nexit 0\n' >"$work/bin/vercmp"
printf '#!/bin/sh\necho "gh must not run" >&2\nexit 1\n' >"$work/bin/gh"
printf '#!/bin/sh\necho "gpg reached" >&2\nexit 1\n' >"$work/bin/gpg"
chmod +x "$work/bin/"*

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_ALLOW_PROTOCOL=file   # git reaches folders only: a fetch that went to the network would fail
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
pin() { echo "  curl -fsSLo \"\$f\" https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v$1/install.sh &&"; }

# release <name> <README's version> <whether install.sh changed after v0.4.1> [behind|<another repository's name>]:
# bin/release 0.4.2 there. With "behind", the remote's main has a commit this one lacks, which only a fetch can tell.
release() {
  local slug=lastbook-for-omarchy
  [[ ${4:-behind} == behind ]] || slug=$4
  local repo="$work/$1" remote="$work/$1.remote/github.com/ferdousbhai/$slug.git"
  mkdir -p "$repo/bin" "$repo/packaging/arch"
  git init -q --bare -b main "$remote"
  git init -q -b main "$repo"
  (
    cd "$repo"
    cp "$root/bin/release" bin/release
    printf "pkgname=lastbook-for-omarchy\npkgver=0.4.1\npkgrel=1\narch=(x86_64 aarch64)\nurl='https://github.com/ferdousbhai/$slug'\n" >packaging/arch/PKGBUILD
    echo 0.4.1 >VERSION
    echo 'installer of v0.4.1' >install.sh
    echo 'Notes for v0.4.2' >packaging/release-notes.md
    pin 0.4.1 >README.md
    git add . && git commit -q -m one && git tag v0.4.1
    [[ $3 == same ]] || echo 'installer of v0.4.2' >install.sh
    pin "$2" >README.md
    git commit -q --allow-empty -m two -- install.sh README.md
    git remote add origin "$remote" && git push -q origin main v0.4.1
    # The address bin/release fetches is this folder.
    git config "url.$work/$1.remote/github.com/ferdousbhai/lastbook-for-omarchy.git.insteadOf" \
      https://github.com/ferdousbhai/lastbook-for-omarchy.git
    if [[ ${4:-} == behind ]]; then
      here=$(git rev-parse HEAD)
      git commit -q --allow-empty -m three && git push -q origin main
      git reset -q --hard "$here" && git update-ref refs/remotes/origin/main "$here"
    fi
    status=0
    PATH="$work/bin:$PATH" bin/release 0.4.2 >"$work/$1.out" 2>&1 || status=$?
    echo "$status" >"$work/$1.status"
    git tag -l v0.4.2 >"$work/$1.tags"
    cat VERSION >"$work/$1.version"
  )
}
refused() { grep -q "The README installs from v$2, whose install.sh is not this release's" "$work/$1.out"; }
passed() { ! grep -q 'The README installs from' "$work/$1.out" && grep -qx 'gpg reached' "$work/$1.out"; }
untouched() { [[ $(cat "$work/$1.status") != 0 && ! -s "$work/$1.tags" && $(cat "$work/$1.version") == 0.4.1 ]]; }

release stale 0.4.1 changed
check "a README installing an earlier release's other install.sh is refused" refused stale 0.4.1
check "nothing was bumped or tagged" untouched stale
release missing none changed   # "vnone" is no version, so the README names no release
check "a README naming no release is refused" refused missing '?'
release same 0.4.1 same
check "an earlier release that published this same install.sh passes" passed same
release moved 0.4.2 changed
check "the release being made passes" passed moved
release behind 0.4.2 changed behind
check "a commit that lacks what the remote's main has is refused" grep -q 'HEAD does not contain origin/main' "$work/behind.out"
check "nothing was bumped or tagged" untouched behind
release elsewhere 0.4.2 changed another-repository
check "a package recipe that names another repository is refused" grep -q 'names another repository than bin/release fetches' "$work/elsewhere.out"
check "nothing was bumped or tagged" untouched elsewhere

# bin/verify-release, as it runs inside bin/arch-run's root. curl hands out what the test put at each address, the
# package is "installed" at the release's version, and the package's folder in /usr/lib is a folder here.
mkdir "$work/verify-bin"
cat >"$work/verify-bin/curl" <<'STUB'
#!/bin/sh
# curl -fsSL <address> -o <file>
case $2 in
  https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v0.4.2/install.sh) served=$PUBLISHED ;;
  https://ferdousbhai.com/lastbook/install.sh) served=$SITE ;;
  *) echo "curl: unexpected address $2" >&2; exit 2 ;;
esac
[ "$3" = -o ] && [ -f "$served" ] && cp "$served" "$4"
STUB
printf '#!/bin/sh\n[ "$1" = -Q ] && echo "lastbook-for-omarchy 0.4.2-1"\nexit 0\n' >"$work/verify-bin/pacman"
printf '#!/bin/sh\necho "lastbook 0.4.2"\n' >"$work/verify-bin/lastbook"
printf '#!/bin/sh\nexit 0\n' >"$work/verify-bin/python3"
chmod +x "$work/verify-bin/"*

# verify <name> <the published install.sh> <the site's>: bin/verify-release v0.4.2 in a made-up checkout. Each address
# serves the checkout's installer ("here"), another one ("other") or nothing ("none").
verify() {
  local repo="$work/$1" status=0
  mkdir -p "$repo/bin" "$repo/packaging/arch"
  cp "$root/bin/verify-release" "$repo/bin/verify-release"
  printf "pkgname=lastbook-for-omarchy\npkgrel=1\nurl='https://github.com/ferdousbhai/lastbook-for-omarchy'\n" >"$repo/packaging/arch/PKGBUILD"
  echo 'echo "the installer of the checkout, for $LASTBOOK_RELEASES" >>"$RAN"' >"$repo/install.sh"
  cp "$repo/install.sh" "$work/$1.here"
  echo 'echo "a downloaded installer" >>"$RAN"' >"$work/$1.other"
  (
    cd() { if [[ $1 == /usr/lib/* ]]; then builtin cd "$work"; else builtin cd "$@"; fi; }
    export -f cd
    PATH="$work/verify-bin:$PATH" LASTBOOK_ARCH_ROOT=1 RAN="$work/$1.ran" PUBLISHED="$work/$1.$2" SITE="$work/$1.$3" \
      "$repo/bin/verify-release" v0.4.2
  ) >"$work/$1.out" 2>&1 || status=$?
  echo "$status" >"$work/$1.status"
}
stopped() { [[ $(cat "$work/$1.status") != 0 ]] && ! grep -q '^Verified' "$work/$1.out"; }
ran_the_checkout() {
  [[ $(cat "$work/$1.ran") == 'the installer of the checkout, for https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v0.4.2' ]]
}

verify verified here here
check "a release whose installer is published everywhere is verified" grep -qx "Verified: lastbook-for-omarchy 0.4.2 on $(uname -m)" "$work/verified.out"
check "the installer that ran is the checkout's, once, told where the release is" ran_the_checkout verified
verify published-other other here
check "a published installer that is not the checkout's stops the verification" stopped published-other
check "and no installer runs, the download least of all" [ ! -e "$work/published-other.ran" ]
verify published-none none here
check "a release without an installer stops it, and none runs" eval 'stopped published-none && [ ! -e "$work/published-none.ran" ]'
verify site-other here other
check "another installer at the site's address is refused" eval 'stopped site-other && grep -q "differs from the install.sh of v0.4.2" "$work/site-other.out"'
verify site-none here none
check "no installer at the site's address is refused" eval 'stopped site-none && grep -q "is missing or unreachable" "$work/site-none.out"'

if (( fail )); then
  cat "$work"/*.out >&2
  echo "FAIL release_test" >&2
  exit 1
fi
echo "ok release_test"
