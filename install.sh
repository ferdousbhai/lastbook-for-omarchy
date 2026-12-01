#!/bin/bash
# Install Lastbook for Omarchy (or any Arch Linux) from its signed package
# repository and keep it updating with the system:
#
#   sudo bash install.sh
#
# The README gives the two lines that download a release's copy of this file
# and run it only if its SHA-256 is the one written there.
#
# Every step is idempotent, so re-running is safe. It trusts the
# package-signing key (checked against the fingerprint pinned below), adds
# the [lastbook-for-omarchy] repository, installs an Omarchy hook that
# restores it after `omarchy refresh pacman` rewrites /etc/pacman.conf, and
# installs the package, bringing a copy that was already installed up to the
# repository's version. Then, as the desktop user who ran sudo, it installs
# the agent skill (`lastbook skill install`; `lastbook skill uninstall` takes
# it out). The first launch opens Lastbook's own setup, which downloads the
# library you choose. It asks nothing, and runs no other project's installer:
# where Recall for Omarchy (optional: search by meaning) is not installed, it
# says where that project's own install instructions are.
set -euo pipefail

REPO=lastbook-for-omarchy
RELEASES=${LASTBOOK_RELEASES:-https://github.com/ferdousbhai/lastbook-for-omarchy/releases/latest/download}
SIGNING_KEY_FINGERPRINT=52130299581DAD685226900CA89CA1A6A1E74251
PACKAGE=lastbook-for-omarchy
# Where Recall for Omarchy says how to install it. Only ever printed: its
# installer is that project's, with a version and SHA-256 that this file
# would only carry out of date.
RECALL_INSTALL_PAGE=https://github.com/ferdousbhai/recall-for-omarchy#install

# --- add_signed_repo (shared) ---
# Trust a project's package-signing key (checked against the pinned
# fingerprint), add its signed pacman repository, and keep the repository
# across `omarchy refresh pacman`, which rewrites /etc/pacman.conf from
# Omarchy's defaults and then runs the user's pre-refresh-pacman hooks.
# Works as root (`sudo bash`) or as a desktop user (sudo inside). Other
# installers carry copies, each pinned by its repository's test; a copy
# is only as safe as its last port, so carry a change to every one.
add_signed_repo() {
  local name="$1" release="$2" fingerprint="$3"
  local conf="/etc/pacman.d/$name.conf" include="Include = /etc/pacman.d/$name.conf"
  local sudo='' key user home hook_dir as_user
  (( EUID == 0 )) || sudo=sudo
  key="$(mktemp)"
  if ! curl -fsSL "$release/$name-signing-key.asc" -o "$key"; then
    rm -f "$key"
    echo "Could not download the package-signing key from $release." >&2
    return 1
  fi
  # Exactly one primary key, and it is the pinned one: a subkey with the
  # pinned fingerprint, or a second primary bundled alongside, is refused.
  if ! gpg --batch --with-colons --show-keys "$key" 2>/dev/null | awk -F: -v pin="$fingerprint" '
    $1 == "fpr" && after_pub { primary = $10 }
    { after_pub = 0 }
    $1 == "pub" { pubs++; after_pub = 1 }
    END { exit !(pubs == 1 && primary == pin) }
  '; then
    rm -f "$key"
    echo "The downloaded key does not match the pinned fingerprint $fingerprint; nothing was changed." >&2
    return 1
  fi
  $sudo pacman-key --add "$key"
  $sudo pacman-key --lsign-key "$fingerprint"
  rm -f "$key"
  printf '[%s]\nSigLevel = Required DatabaseRequired\nServer = %s\n' "$name" "$release" | $sudo tee "$conf" >/dev/null
  # ARM updates replace [omarchy] and everything below its header up to
  # the next section. Keep our Include before repository sections so it
  # cannot be mistaken for part of [omarchy], even on an existing install.
  restore_repo_include() {
    local include=$1 temporary sudo=''
    (( EUID == 0 )) || sudo=sudo
    temporary=$(mktemp)
    awk -v repo_include="$include" '
      $0 == repo_include { next }
      !added && /^[[:space:]]*\[/ && !/^[[:space:]]*\[options\]/ {
        print repo_include
        added = 1
      }
      { print }
      END { if (!added) print repo_include }
    ' /etc/pacman.conf > "$temporary"
    if ! cmp -s "$temporary" /etc/pacman.conf; then
      # Whole or not at all: a new file beside it, renamed over it. Where that
      # cannot be (pacman.conf is itself a mount), written in place as before.
      local new=/etc/pacman.conf.new.$$
      # A link (a managed dotfile) is written through, not replaced by a file.
      if [[ -L /etc/pacman.conf ]] || ! { $sudo install -m 644 "$temporary" "$new" && $sudo mv -f "$new" /etc/pacman.conf; } 2>/dev/null; then
        $sudo rm -f "$new" 2>/dev/null || true
        $sudo tee /etc/pacman.conf < "$temporary" >/dev/null
      fi
    fi
    rm -f "$temporary"
  }
  restore_repo_include "$include"
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  home="$(getent passwd "$user" | cut -d: -f6)" || home=''   # no such account: no hook
  if [[ -n $home && -d $home/.config/omarchy ]]; then
    # The home is the user's: write there as them, so a symlink in it cannot
    # turn root's write onto a system file.
    as_user=()
    if (( EUID == 0 )) && [[ $(id -u "$user") != 0 ]]; then
      as_user=(runuser -u "$user" --)
    fi
    hook_dir="$home/.config/omarchy/hooks/pre-refresh-pacman.d"
    "${as_user[@]}" mkdir -p "$hook_dir"
    # The user's shell reads the pipe it inherits (root's pipe cannot be
    # reopened by path once runuser drops privileges), and mv replaces the
    # hook file, never writing through a link there.
    {
      printf '%s\n' '#!/bin/bash' 'set -euo pipefail' \
        "# Restore the [$name] repository before Omarchy's ARM source rewrite."
      declare -f restore_repo_include
      printf 'restore_repo_include %q\n' "$include"
    } | "${as_user[@]}" bash -c 'umask 022; t=$(mktemp "$1.XXXXXX") && cat >"$t" && chmod 755 "$t" && mv -fT "$t" "$1"' _ "$hook_dir/$name"
  fi
  $sudo pacman -Sy
}
# --- end add_signed_repo ---

for arg in "$@"; do
  case $arg in
    -y|--yes) ;; # Accepted as before; this installer asks nothing either way.
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done
if ! command -v pacman >/dev/null; then
  echo "pacman not found: this installer is for Omarchy and other Arch Linux systems." >&2
  exit 1
fi
if [[ ! $SIGNING_KEY_FINGERPRINT =~ ^[0-9A-F]{40}$ ]]; then
  echo "This copy of install.sh has no signing key pinned; nothing was changed." >&2
  exit 1
fi

# One repository per architecture: ARM needs a separate database.
case "$(uname -m)" in
  x86_64) ;;
  aarch64) REPO+=-aarch64 ;;
  *) echo "Unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac

echo "Adding the [$REPO] repository"
add_signed_repo "$REPO" "$RELEASES" "$SIGNING_KEY_FINGERPRINT"

echo "Installing $PACKAGE"
if command -v omarchy-pkg-add >/dev/null; then
  # Omarchy's pacman hook aborts a direct `pacman -Syu` (system upgrades go
  # through `omarchy update`), so install the way Omarchy installs its own
  # apps; the next `omarchy update` brings everything current.
  omarchy-pkg-add "$PACKAGE"
  # omarchy-pkg-add only adds what is missing. A copy that was already
  # installed is brought to this repository's version (nothing is done where
  # it is current).
  if (( EUID == 0 )); then
    pacman -S --needed --noconfirm "$PACKAGE"
  else
    sudo pacman -S --needed --noconfirm "$PACKAGE"
  fi
else
  # Upgrade and install in one transaction. add_signed_repo has just synced
  # every repository's database, and installing from those without upgrading
  # is Arch's unsupported partial upgrade.
  if (( EUID == 0 )); then
    pacman -Syu --needed --noconfirm "$PACKAGE"
  else
    sudo pacman -Syu --needed --noconfirm "$PACKAGE"
  fi
fi
# omarchy-pkg-add can skip a package it cannot find and still succeed.
if ! pacman -Q "$PACKAGE" >/dev/null 2>&1; then
  echo "$PACKAGE was not installed. Run this installer again; if it still fails, run: omarchy update" >&2
  exit 1
fi

# The agent skill (how an AI agent on this computer uses the `lastbook`
# commands) is the desktop user's own file, ~/.agents/skills/lastbook, so it is
# written as the user who ran sudo (or pkexec), never as root, and in their
# home. Lastbook itself also installs it on first use and keeps it current, so
# this only makes it available before the first run. A refusal (a skill of that
# name that is not Lastbook's, a home that cannot be written) is a note, not a
# failure. Sets skill: installed, refused, or none (no desktop user to give it
# to: the installer was run by root itself).
skill=none skill_user=''
install_skill() {
  local user uid home as_user=()
  user="${SUDO_USER:-}"
  # pkexec names the caller by number only.
  [[ -z $user && -n ${PKEXEC_UID:-} ]] && user="$(id -un "$PKEXEC_UID" 2>/dev/null)" || true
  user="${user:-${USER:-$(id -un)}}"
  uid="$(id -u "$user" 2>/dev/null)" || uid=''
  home="$(getent passwd "$user" | cut -d: -f6)" || home=''
  if [[ -z $uid || $uid == 0 || -z $home ]]; then
    return 0
  fi
  skill_user=$user
  (( EUID == 0 )) && as_user=(runuser -u "$user" --)
  # The variable is for the tests.
  if "${as_user[@]}" env "HOME=$home" "${LASTBOOK_COMMAND:-/usr/bin/lastbook}" skill install </dev/null >/dev/null 2>&1; then
    skill=installed
  else
    skill=refused
  fi
}
install_skill

echo
echo "Done. Open Lastbook from the application menu; its first launch sets up the"
echo "library and the map."
# Recall for Omarchy is optional: with it, Lastbook also searches by meaning.
# It is another project, with its own installer: this one neither downloads nor
# runs it, and says where its install instructions are.
if ! PATH="$PATH:/usr/bin" command -v "${LASTBOOK_RECALL_COMMAND:-recall}" >/dev/null; then   # the variable is for the tests
  echo "For search by meaning, add Recall for Omarchy (optional). How to install it:"
  echo "  $RECALL_INSTALL_PAGE"
fi
echo "From a terminal or an AI agent: lastbook --help, lastbook skill"
case $skill in
  installed) echo "Coding agents have the lastbook skill (take it out with: lastbook skill uninstall)" ;;
  refused) echo "The agent skill was not installed. To see why, as $skill_user: lastbook skill install" ;;
  none) echo 'For AI agents, as your desktop user: lastbook skill install' ;;
esac
echo "Search in the bar: omarchy plugin add https://github.com/ferdousbhai/lastbook-for-omarchy.git --enable"
echo "Updates arrive with the rest of the system through: omarchy update"
