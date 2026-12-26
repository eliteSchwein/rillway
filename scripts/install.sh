#!/usr/bin/env bash
# Builds Rillway for daily use, and installs it with a service for systemd's user manager.
#
#   PREFIX    where it belongs: /usr/local (default) or /usr
#   DESTDIR   is put in front of all paths, to build packages
set -euo pipefail

prefix="${PREFIX:-/usr/local}"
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
  systemctl --user daemon-reload
  echo
  echo "Start it now and with every session:  systemctl --user enable --now rillway"
  echo "After an update:                      systemctl --user restart rillway"
fi
