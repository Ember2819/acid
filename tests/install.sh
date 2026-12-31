#!/bin/sh
# Exercise package installs with a harmless stand-in executable. No Cargo,
# compositor, user installation, or real terminal processes required.
set -eu
umask 077
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export HOME=$work/home
mkdir -p "$HOME" "$work/out/release" "$work/empty"
cat > "$work/out/release/multi-term" <<'STUB'
#!/bin/sh
printf '<%s>\n' "$*" >> "$HOME/ran"
STUB
cp "$work/out/release/multi-term" "$work/out/release/multi-term-server"

package() {
    env -i PATH="$PATH" HOME="$HOME" CARGO_TARGET_DIR="$work/out" \
        make --no-print-directory -s "$@"
}

validate() {
    if command -v desktop-file-validate >/dev/null; then
        desktop-file-validate "$1"
    fi
}

stage="$work/stage dir"
package install-server-files PREFIX=/usr DESTDIR="$stage"
test -x "$stage/usr/bin/multi-term-server"
test "$(readlink "$stage/usr/bin/multi-term")" = multi-term-server
test ! -e "$stage/usr/share"
package uninstall-server PREFIX=/usr DESTDIR="$stage"
test -z "$(find "$stage" \( -type f -o -type l \))"
package install-files PREFIX=/usr DESTDIR="$stage"
desktop=$stage/usr/share/applications/multi-term.desktop
validate "$desktop"
grep -Fxq "Exec=/usr/bin/multi-term" "$desktop"
grep -Fxq "Exec=/usr/bin/multi-term --ephemeral" "$desktop"
test -x "$stage/usr/bin/multi-term"
package install-server-files PREFIX=/usr DESTDIR="$stage"
test ! -L "$stage/usr/bin/multi-term"
test -x "$stage/usr/bin/multi-term-server"
cmp assets/icon.svg "$stage/usr/share/icons/hicolor/scalable/apps/multi-term.svg"
for shell in bash zsh; do
    cmp "share/shell-integration/multi-term.$shell" \
        "$stage/usr/share/multi-term/shell-integration/multi-term.$shell"
done
touch "$stage/usr/bin/keep"
package uninstall PREFIX=/usr DESTDIR="$stage"
test "$(find "$stage" -type f)" = "$stage/usr/bin/keep"

# Try both actions without BINDIR in PATH. GioUnix isn't a build dependency.
gio=
for python in /usr/bin/python3 python3; do
    if "$python" -c 'from gi.repository import GioUnix' 2>/dev/null; then
        gio=$python
        break
    fi
done
if [ -z "$gio" ]; then
    echo "Skipping action dispatch (Python GioUnix unavailable)"
fi
for path in "$HOME/.local" "$work/tools & tests" "$work/tools 100%"; do
    mkdir -p "$path/bin"
    ln -s "$stage/usr/bin/keep" "$path/bin/multi-term"
    package install-files PREFIX="$path"
    test ! -L "$path/bin/multi-term"
    test ! -s "$stage/usr/bin/keep"
    validate "$path/share/applications/multi-term.desktop"
    if [ -n "$gio" ]; then
        : > "$HOME/ran"
        env -i PATH=/usr/bin:/bin HOME="$HOME" XDG_DATA_HOME="$path/share" \
            XDG_RUNTIME_DIR="$work" XDG_DATA_DIRS="$work/empty" \
            "$gio" - <<'PY'
import gi
gi.require_version("GioUnix", "2.0")
from gi.repository import GioUnix
from pathlib import Path
from time import monotonic, sleep

app = GioUnix.DesktopAppInfo.new("multi-term.desktop")
assert app and app.launch([], None)
# Older GioUnix typelibs expose this as a function without a bound receiver.
GioUnix.DesktopAppInfo.launch_action(app, "Independent", None)
deadline = monotonic() + 3
while True:
    result = (Path.home() / "ran").read_text().splitlines()
    if sorted(result) == ["<--ephemeral>", "<>"]:
        break
    assert monotonic() < deadline, result
    sleep(.02)
PY
    fi
    package uninstall PREFIX="$path"
    test ! -e "$path/bin/multi-term"
done
echo "Package and desktop checks passed"
