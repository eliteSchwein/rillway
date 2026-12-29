#!/usr/bin/env bash
# Builds Rillway for daily use, and installs it with a service for systemd's user manager.
#
# It uses the same paths as the package rillway-git from the AUR, so each can update the other.
#
#   PREFIX    where it belongs: /usr (default) or /usr/local
#   DESTDIR   is put in front of all paths, to build packages
set -euo pipefail

prefix="${PREFIX:-/usr}"
destination="${DESTDIR:-}"

fail() {
  echo "install.sh: $*" >&2
  exit 1
}

case "$prefix" in
  /usr | /usr/local) ;;
  # systemd would not find the service anywhere else.
  *) fail "PREFIX has to be /usr or /usr/local, not $prefix" ;;
esac
# The build would leave files in the project that only root can change.
[[ $EUID -ne 0 ]] || fail "run it as your user; it asks for sudo when it is needed"
command -v cargo > /dev/null || fail "cargo is missing; install Rust first"

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Otherwise it could be anywhere, depending on the configuration of cargo.
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked

service="$(mktemp)"
trap 'rm -f "$service"' EXIT
sed "s|@PREFIX@|$prefix|" scripts/rillway.service > "$service"

as_root=(sudo)
if [[ -n "$destination" ]]; then
  as_root=()
fi
program="$destination$prefix/bin/rillway"
share_picker="$destination$prefix/bin/rillway-share-picker"
unit="$destination$prefix/lib/systemd/user/rillway.service"
# Replaces the file instead of writing into it, so Rillway may be running.
"${as_root[@]}" install -Dm755 target/release/rillway "$program"
# The desktop portal starts Rillway under this name.
"${as_root[@]}" ln -sfn rillway "$share_picker"
"${as_root[@]}" install -Dm644 "$service" "$unit"
echo "Installed $program"
echo "Installed $share_picker"
echo "Installed $unit"

if [[ -z "$destination" ]]; then
  was_enabled=false
  # Earlier versions of this script installed there. The shell and systemd would prefer those files.
  if [[ "$prefix" == /usr ]]; then
    outdated=()
    for file in /usr/local/{bin/rillway,bin/rillway-share-picker,lib/systemd/user/rillway.service}; do
      if [[ -e "$file" || -L "$file" ]]; then
        outdated+=("$file")
      fi
    done
    if (( ${#outdated[@]} > 0 )); then
      if systemctl --user is-enabled --quiet rillway 2> /dev/null; then
        was_enabled=true
      fi
      sudo rm -f -- "${outdated[@]}"
      printf 'Removed %s\n' "${outdated[@]}"
    fi
  fi
  systemctl --user daemon-reload
  if [[ "$was_enabled" == true ]]; then
    # The link that starts it with the session may still lead to the removed service.
    systemctl --user reenable rillway
  fi
  echo
  echo "Start it now and with every session:  systemctl --user enable --now rillway"
  echo "After an update:                      systemctl --user restart rillway"
fi
