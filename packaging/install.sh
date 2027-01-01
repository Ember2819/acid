#!/bin/sh
# Also usable offline after extracting a verified release archive.
set -eu
: "${HOME:?Set HOME to your home directory}"
case "${1-}" in
    '') enable=yes ;;
    --no-enable) enable=no ;;
    *) echo "Usage: sh install.sh [--no-enable]" >&2; exit 1 ;;
esac
src=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
bin=$HOME/.local/bin
docs=${XDG_DATA_HOME:-$HOME/.local/share}/multi-term/licenses
mkdir -p -- "$bin" "$docs"
stage=$(mktemp -d "$bin/.acid.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
install -m 755 "$src/acid-server" "$stage/acid-server"
"$stage/acid-server" --version
for file in LICENSE RUST-LICENSES.html THIRD_PARTY_LICENSES.txt; do
    install -m 644 "$src/$file" "$docs/$file"
done
server=$bin/acid-server
if ! cmp -s "$stage/acid-server" "$server"; then
    mv -fT -- "$stage/acid-server" "$server"
fi
# Preserve the old listener path and leave desktop commands in place.
ln -sfT acid-server "$bin/multi-term-server"
if [ ! -e "$bin/multi-term" ] && [ ! -L "$bin/multi-term" ]; then
    ln -s multi-term-server "$bin/multi-term"
fi
if [ ! -e "$bin/acid" ] && [ ! -L "$bin/acid" ]; then
    ln -s acid-server "$bin/acid"
fi
printf 'Installed %s\n' "$server"
[ "$enable" = yes ] || exit 0
if ! command -v tailscale >/dev/null || ! command -v systemctl >/dev/null || ! systemctl --user show-environment >/dev/null 2>&1; then
    echo "To share, sign in to Tailscale and run the following in a systemd user session."
    printf '  "%s" machines enable\n' "$server"
    echo "For a foreground listener, run the following instead."
    printf '  "%s" tailnet\n' "$server"
    exit 0
fi
if ! "$server" machines enable; then
    printf 'Server installed. After resolving the issue, run "%s" machines enable\n' "$server" >&2
    exit 1
fi
echo "Select Pair in Machines on your desktop, then check the code on this host."
printf '  "%s" machines\n' "$server"
printf '  "%s" machines allow ts:DEVICE CODE\n' "$server"
