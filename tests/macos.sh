#!/bin/bash
# Check the shipped ZIP with a clean home, including the shell and control socket.
set -euo pipefail
work=$(mktemp -d)
cleanup() {
    if [[ -n ${pid:-} ]]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    rm -rf "$work"
}
trap cleanup EXIT
ditto -x -k "$1" "$work"
app="$work/Acid.app"
codesign --verify --deep --strict "$app"
test -s "$app/Contents/Resources/THIRD_PARTY_LICENSES.txt"
test -s "$app/Contents/Resources/RUST-LICENSES.html"
bin="$app/Contents/MacOS"
for program in "$bin/acid" "$bin/acid-server"; do
    lipo "$program" -verify_arch "$(uname -m)"
    otool -L "$program"
done
metal=$(xcrun swift -e 'import Metal; print(MTLCreateSystemDefaultDevice()?.name ?? "")')
export HOME="$work/home" SHELL=/bin/zsh
export XDG_CONFIG_HOME="$HOME/.config" XDG_STATE_HOME="$HOME/.local/state"
mkdir -p "$HOME"
cd "$HOME"
name="mac-test-$$"
"$bin/acid-server" serve -s "$name" -d "$HOME" &
pid=$!
for _ in {1..100}; do
    if "$bin/acid" ls -s "$name" >/dev/null 2>&1; then break; fi
    kill -0 "$pid"
    sleep 0.1
done
"$bin/acid" ls -s "$name"
"$bin/acid-server" sessions | grep -Fx "$name"
pane=$("$bin/acid" run -s "$name" -- /bin/sh -c 'test -t 0 && printf "PTY ready\n"')
"$bin/acid" wait -s "$name" "$pane" --timeout 10s
"$bin/acid" read -s "$name" "$pane" | grep -F "PTY ready"
kill "$pid"
wait "$pid" || true
unset pid
if "$bin/acid-server" sessions | grep -Fx "$name"; then
    echo 'A stopped server is still listed' >&2
    exit 1
fi

if [[ -n $metal ]]; then
    echo "Testing the desktop on $metal"
    # Acid sets ACID_BIN for the child shell, which must expand it after launch.
    # shellcheck disable=SC2016
    "$bin/acid" --ephemeral -- /bin/sh -c 'sleep 1; "$ACID_BIN" ctl ls > "$HOME/window"'
    test -s "$HOME/window"
else
    echo "::notice::No Metal device on this runner. Desktop launch skipped."
fi
