#!/bin/sh
# Exercise package installs with a harmless stand-in executable. No Cargo,
# compositor, user installation, or real terminal processes required.
set -eu
umask 077
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export HOME="$work/home"
mkdir -p "$HOME" "$work/out/release" "$work/empty"
cat > "$work/out/release/acid" <<'STUB'
#!/bin/sh
printf '<%s>\n' "$*" >> "$HOME/ran"
STUB
cp "$work/out/release/acid" "$work/out/release/acid-server"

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
test -x "$stage/usr/bin/acid-server"
test "$(readlink "$stage/usr/bin/acid")" = acid-server
test "$stage/usr/bin/multi-term" -ef "$stage/usr/bin/acid-server"
test "$stage/usr/bin/multi-term-server" -ef "$stage/usr/bin/acid-server"
test ! -e "$stage/usr/share"
package uninstall-server PREFIX=/usr DESTDIR="$stage"
test -z "$(find "$stage" \( -type f -o -type l \))"
old=$stage/usr/share/applications/multi-term.desktop
mkdir -p "$(dirname "$old")"
printf '%s\n' 'Name=Multi Term' 'Exec=/usr/bin/multi-term' 'StartupWMClass=multi-term' > "$old"
package install-files PREFIX=/usr DESTDIR="$stage"
test ! -e "$old"
test "$stage/usr/bin/multi-term" -ef "$stage/usr/bin/acid"
desktop=$stage/usr/share/applications/acid.desktop
validate "$desktop"
grep -Fxq "Name=Acid" "$desktop"
grep -Fxq "StartupWMClass=acid" "$desktop"
grep -Fxq "Exec=/usr/bin/acid" "$desktop"
grep -Fxq "Exec=/usr/bin/acid --ephemeral" "$desktop"
test -x "$stage/usr/bin/acid"
package install-server-files PREFIX=/usr DESTDIR="$stage"
test ! -L "$stage/usr/bin/acid"
test -x "$stage/usr/bin/acid-server"
cmp assets/icon.svg "$stage/usr/share/icons/hicolor/scalable/apps/acid.svg"
for shell in bash zsh; do
    cmp "share/shell-integration/acid.$shell" "$stage/usr/share/multi-term/shell-integration/multi-term.$shell"
    cmp "share/shell-integration/acid.$shell" \
        "$stage/usr/share/acid/shell-integration/acid.$shell"
done
touch "$stage/usr/bin/keep"
package uninstall PREFIX=/usr DESTDIR="$stage"
test "$(find "$stage" \( -type f -o -type l \))" = "$stage/usr/bin/keep"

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
    ln -s "$stage/usr/bin/keep" "$path/bin/acid"
    package install-files PREFIX="$path"
    # An old launcher uses the same quoting for spaces and percent signs.
    old=$path/share/applications/multi-term.desktop
    sed -e 's/^Name=Acid$/Name=Multi Term/' -e 's|/acid|/multi-term|g' -e 's/^StartupWMClass=acid$/StartupWMClass=multi-term/' "$path/share/applications/acid.desktop" > "$old"
    package install-files PREFIX="$path"
    test ! -e "$old"
    test ! -L "$path/bin/acid"
    test ! -s "$stage/usr/bin/keep"
    validate "$path/share/applications/acid.desktop"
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

app = GioUnix.DesktopAppInfo.new("acid.desktop")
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
    test ! -e "$path/bin/acid"
done
echo "Package and desktop checks passed"
