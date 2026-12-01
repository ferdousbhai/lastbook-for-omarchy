#!/usr/bin/env bash
# bin/release refuses a release whose README installs from a release with another install.sh, before it bumps, tags or
# signs anything. Run on a made-up repository with stand-ins for vercmp, gh and gpg: nothing is fetched, pushed or
# signed, and nothing in this checkout changes.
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
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
pin() { echo "curl -fsSLO https://github.com/ferdousbhai/lastbook-for-omarchy/releases/download/v$1/install.sh"; }

# release <name> <README's version> <whether install.sh changed after v0.4.1>: bin/release 0.4.2 there.
release() {
  local repo="$work/$1" remote="$work/$1.remote/github.com/ferdousbhai/lastbook-for-omarchy.git"
  mkdir -p "$repo/bin" "$repo/packaging/arch"
  git init -q --bare -b main "$remote"
  git init -q -b main "$repo"
  (
    cd "$repo"
    cp "$root/bin/release" bin/release
    printf "pkgname=lastbook-for-omarchy\npkgver=0.4.1\npkgrel=1\narch=(x86_64 aarch64)\nurl='https://github.com/ferdousbhai/lastbook-for-omarchy'\n" >packaging/arch/PKGBUILD
    echo 0.4.1 >VERSION
    echo 'installer of v0.4.1' >install.sh
    echo 'Notes for v0.4.2' >packaging/release-notes.md
    pin 0.4.1 >README.md
    git add . && git commit -q -m one && git tag v0.4.1
    [[ $3 == same ]] || echo 'installer of v0.4.2' >install.sh
    pin "$2" >README.md
    git commit -q --allow-empty -m two -- install.sh README.md
    git remote add origin "$remote" && git push -q origin main v0.4.1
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

if (( fail )); then
  cat "$work"/*.out >&2
  echo "FAIL release_test" >&2
  exit 1
fi
echo "ok release_test"
