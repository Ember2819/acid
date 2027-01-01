#!/bin/sh
# Offline installer tests. Build real archives first with make package-servers.
set -eu
cd "$(dirname "$0")/.."
DIST=$(realpath "${CARGO_TARGET_DIR:-target}/dist")
export DIST
(cd "$DIST" && sha256sum -c SHA256SUMS)
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp/home with spaces" XDG_DATA_HOME="$tmp/data" PATH="$tmp/bin:$PATH"
unset MULTI_TERM_SOURCE
mkdir -p "$tmp/bin" "$HOME"
cat > "$tmp/bin/gh" <<'GH'
#!/bin/sh
set -eu
if [ "$1" = auth ]; then exit 0; fi
test "$1" = release && test "$2" = download
test "$5" = Ember2819/acid && test "$6" = -p && test "$8" = -O
if [ "${BAD:-}" = 1 ]; then printf 'corrupt' >"$9"; else cp "$DIST/$7" "$9"; fi
GH
printf '#!/bin/sh\nexit 1\n' > "$tmp/bin/systemctl"
printf '#!/bin/sh\nexit 1\n' > "$tmp/bin/curl"
chmod 755 "$tmp"/bin/*
script=$DIST/install-server.sh
server=$HOME/.local/bin/acid-server
alias_path=$HOME/.local/bin/acid
sh "$script" --no-enable
test "$(readlink "$alias_path")" = acid-server
test "$HOME/.local/bin/multi-term" -ef "$server"
test "$HOME/.local/bin/multi-term-server" -ef "$server"
"$alias_path" --version | grep '^acid-server '
test -s "$XDG_DATA_HOME/multi-term/licenses/THIRD_PARTY_LICENSES.txt"
rm "$alias_path"
echo desktop > "$alias_path"
sh "$script"
test "$(cat "$alias_path")" = desktop
before=$(sha256sum "$server")
if BAD=1 sh "$script" --no-enable >"$tmp/result" 2>&1; then
    echo 'Accepted a corrupted archive' >&2
    exit 1
fi
grep -q 'Checksum mismatch' "$tmp/result"
test "$(sha256sum "$server")" = "$before"
printf '#!/bin/sh\necho unknown\n' > "$tmp/bin/uname"
chmod 755 "$tmp/bin/uname"
if sh "$script" --no-enable >"$tmp/result" 2>&1; then
    echo 'Unexpected architecture accepted' >&2
    exit 1
fi
grep -q 'supports Linux' "$tmp/result"
echo 'Server installation, upgrades and rejection checks passed'

if grep -q 'install-desktop.sh$' "$DIST/SHA256SUMS"; then
    rm "$tmp/bin/uname"
    export PREFIX="$tmp/desktop with spaces" XDG_CONFIG_HOME="$tmp/config" XDG_STATE_HOME="$tmp/state"
    sh "$DIST/install-desktop.sh"
    "$PREFIX/bin/acid" doctor | grep '^Settings  *OK'
    "$PREFIX/bin/acid-server" --version | grep '^acid-server '
    test -f "$PREFIX/share/icons/hicolor/scalable/apps/acid.svg"
    test -f "$PREFIX/share/applications/acid.desktop"
    test ! -e "$XDG_STATE_HOME/multi-term/welcome-v1"
fi
