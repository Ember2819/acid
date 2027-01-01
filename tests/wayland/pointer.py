"""Pointer tests for Acid on native Wayland.

A virtual mouse (pointer.c, built for each run in the private directory) clicks,
drags and scrolls inside the private headless Sway of harness.py. As in suite.py,
the checks are on shell identity, kernel terminal sizes, bytes received by
programs, the clipboard and the compositor's windows, never on pixels.

Where to click follows from src/view/draw.rs and tabs.rs. Points are chosen well
inside their targets, so small changes to the design don't matter.
"""
import fcntl
import os
import re
import secrets
import shutil
import struct
import subprocess
import sys
import termios
import time
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

import suite
from harness import HERE, Failure, check, equal

TESTS = []
BUILD_TOOLS = ("gcc", "pkg-config", "wayland-scanner")
PROTOCOL = HERE / "wlr-virtual-pointer-unstable-v1.xml"
SCREEN = (1400, 900)  # As in harness.SWAY_CONFIG.
LEFT, MIDDLE, RIGHT, BACK, FORWARD = range(5)
DOUBLE_CLICK = 0.4  # GPUI's limit.

# Geometry of the main window, which fills the screen.
W, H = SCREEN
BAR, HEADER, GAP = 36, 34, 5
TABS = BAR / 2  # The middle of the tab bar.
SPLIT_BUTTON = (W - 104, TABS)
OVERVIEW_BUTTON = (W - 70, TABS)
TAB_START, TAB_WIDTH = 165, 194
# The centers of four overview tiles, in reading order.
TILES = [(W * x, H * y) for y in (0.29, 0.72) for x in (0.27, 0.73)]


def test(function):
    TESTS.append(function)
    return function


def tab(number):
    """In a tab's title, away from the close button that appears at its right."""
    return TAB_START + TAB_WIDTH * (number - 0.6), TABS


def full_bar(width=W):
    """The left end, visible tabs and tab width of a bar with more tabs than fit."""
    room = width - 123 - TAB_START - 46 - 2 * 24  # Two arrows, as in Track::fit.
    visible = int(room // 128)
    return TAB_START + 24, visible, room / visible


def slot(number, width=W):
    """Like tab(), but in the `number`th place that is visible in a full bar."""
    left, _, each = full_bar(width)
    return left + each * (number - 0.6), TABS


def new_tab_button(tabs):
    return TAB_START + TAB_WIDTH * tabs + 21, TABS


def near(actual, expected, what, by=1):
    check(abs(actual - expected) <= by, f"{what}: expected about {expected}, got {actual}")


def cpu_time(pid):
    """Milliseconds that a process has run, or was ready to, in all its threads."""
    total = 0
    for task in Path(f"/proc/{pid}/task").glob("*/schedstat"):
        try:
            ran, waited, _ = task.read_text().split()
        except OSError:  # The thread has just ended.
            continue
        total += int(ran) + int(waited)
    return total / 1e6


def settle(desk, limit=None):
    """Wait until the app is idle, having drawn the effects of earlier events.

    A click goes to what was last drawn, and before a resized window is drawn Sway
    has nothing to click there. An idle app uses almost no time, so this also works
    on a busy computer, where fixed delays would not. With a `limit` in seconds,
    don't wait longer than that.
    """
    pids = [app.process.pid for app in desk.apps]

    def idle():
        before = [cpu_time(pid) for pid in pids]
        time.sleep(0.03)
        return all(cpu_time(pid) - b < 0.5 for pid, b in zip(pids, before))

    time.sleep(0.02)
    end = time.monotonic() + (limit or desk.timeout)
    desk.until("the app to be idle", lambda: (idle() and idle()) or (limit and time.monotonic() > end))


class Mouse:
    def __init__(self, desk):
        missing = [t for t in BUILD_TOOLS if not shutil.which(t, path=desk.env["PATH"])]
        if missing:
            raise SystemExit(f"Missing required programs: {', '.join(missing)}")
        self.desk = desk
        build = desk.root / "pointer-build"
        build.mkdir(mode=0o700)
        desk.run(["wayland-scanner", "client-header", PROTOCOL, build / "virtual-pointer.h"])
        desk.run(["wayland-scanner", "private-code", PROTOCOL, build / "protocol.c"])
        flags = desk.run(["pkg-config", "--cflags", "--libs", "wayland-client"]).decode().split()
        program = build / "pointer"
        desk.run(["gcc", "-O1", "-I", build, "-o", program, HERE / "pointer.c", build / "protocol.c", *flags])
        with open(desk.root / "pointer.log", "wb") as log:
            self.process = subprocess.Popen(
                [program, desk.display, str(desk.sway), str(W), str(H)],
                env=desk.env, cwd=build, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=log, text=True, start_new_session=True,
            )
        desk.started.append(self.process)
        self.down = set()
        self.last = (0, 0, 0)  # When and where the last click was.
        self._answer("start")

    def _answer(self, command):
        if self.process.stdout.readline() != "ok\n":
            raise RuntimeError(f"The virtual pointer failed at '{command}': {self.desk.log('pointer.log')}")

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        self._answer(command)

    def move(self, x, y):
        self.send(f"move {round(x)} {round(y)}")

    def burst(self, *points):
        """Move through all points faster than the app can draw."""
        self.process.stdin.write("".join(f"move {round(x)} {round(y)}\n" for x, y in points))
        self.process.stdin.flush()
        for _ in points:
            self._answer("burst")

    def press(self, button=LEFT):
        self.down.add(button)
        self.send(f"down {button}")

    def release(self, button=LEFT):
        self.down.discard(button)
        self.send(f"up {button}")

    def reset(self):
        for button in list(self.down):
            self.release(button)
        self.move(W / 2, H - 2)

    def _aim(self, x, y):
        """Go there, let hover effects appear, and never extend an earlier click."""
        self.move(x, y)
        when, *where = self.last
        settle(self.desk)
        if max(abs(x - where[0]), abs(y - where[1])) < 8:
            time.sleep(max(0, when + DOUBLE_CLICK + 0.05 - time.monotonic()))

    def click(self, x, y, button=LEFT, count=1):
        """Click `count` times, at a pace that lets the app draw after each click."""
        self._aim(x, y)
        for i in range(count):
            pressed = time.monotonic()
            self.press(button)
            time.sleep(0.03)
            self.release(button)
            if i < count - 1:
                settle(self.desk, limit=0.2)
                check(time.monotonic() - pressed < DOUBLE_CLICK - 0.03, "This computer is too busy for a double click")
        settle(self.desk)
        self.last = (time.monotonic(), x, y)

    @contextmanager
    def dragging(self, start, end, slowly=False):
        """Hold the left button from `start` to `end` and release it at the end."""
        self._aim(*start)
        self.press()
        settle(self.desk)
        for i in range(1, 9):
            self.move(*(a + (b - a) * i / 8 for a, b in zip(start, end)))
            if slowly:
                settle(self.desk)
            else:
                time.sleep(0.008)
        settle(self.desk)
        yield
        self.release()
        self.last = (time.monotonic(), *end)
        settle(self.desk)

    def drag(self, start, end, slowly=False):
        with self.dragging(start, end, slowly):
            pass

    def wheel(self, notches):
        """Turn the wheel. Positive is down."""
        for _ in range(abs(notches)):
            self.send(f"wheel {1 if notches > 0 else -1}")
            time.sleep(0.01)
        settle(self.desk)


def start(desk, *args, settings="", trace=False, plain=False):
    """The app, its mouse, and its first shells. Animations are off by default."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir(exist_ok=True)
    config.write_text(settings or 'motion = "off"\n')
    # The app must find a pointer when it starts, as on a real desktop.
    if not hasattr(desk, "mouse"):
        desk.mouse = Mouse(desk)
    desk.mouse.reset()
    app = desk.app(*args, trace=trace, plain=plain)
    shells = app.launch()
    window = app.main()["rect"]
    equal((window["x"], window["y"], window["width"], window["height"]), (0, 0, W, H), "Main window")
    # The window opens smaller, and Sway then makes it fill the screen.
    desk.until(
        "the terminal to fill the window",
        lambda: abs(shells[0].size()[0] - (W - 32) / cell(shells[0])[0]) <= 1.1,
    )
    settle(desk)
    return app, desk.mouse, shells


def cell(shell):
    """The size of a terminal cell in pixels, as reported to programs."""
    fd = os.open(f"/proc/{shell.pid}/fd/0", os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
    try:
        data = fcntl.ioctl(fd, termios.TIOCGWINSZ, bytes(8))
    finally:
        os.close(fd)
    rows, columns, width, height = struct.unpack("4H", data)
    check(width >= columns and height >= rows, f"No pixel size reported for {shell}")
    return width / columns, height / rows


def at(shell, column, row, part=0.5):
    """A point in a zero-based cell of a terminal that has a tab to itself."""
    width, height = cell(shell)
    return 16 + (column + part) * width, BAR + 12 + (row + 0.5) * height


def primary(desk):
    out = desk.run([desk.tools["wl-paste"], "--primary", "--no-newline"], ok=(0, 1))
    return out.decode(errors="replace")


def copied(app):
    """Copy the selection and return it."""
    marker = secrets.token_hex(4)
    app.desk.copy(marker)
    app.press("ctrl+shift+c")
    return app.desk.until("text to be copied", lambda: (t := app.desk.clipboard()) != marker and t)


def show(app, text):
    """Clear the screen and print lines at its top."""
    name = f"shown-{secrets.token_hex(3)}"
    (app.dir / "text").write_text(text)
    app.run(f"printf '\\e[H\\e[2J\\e[3J'; cat $MT_DIR/text; : > $MT_DIR/{name}")
    app.desk.until("text to be printed", lambda: app.file(name) is not None)
    settle(app.desk)


CAPTURE = r"""
# capture NAME ON OFF: record what the terminal sends until Ctrl+C.
saved=$(stty -g)
trap : INT
stty -icanon -echo
# The reply to the status request proves that the modes before it are set.
printf "$2\e[5n"
IFS= read -r -d n
cat > "$MT_DIR/$1"
printf "$3"
stty "$saved"
"""


class Capture:
    def __init__(self, app, on="", off=""):
        self.app = app
        self.name = f"input-{secrets.token_hex(3)}"
        (app.dir / "capture").write_text(CAPTURE)
        app.run(f"bash $MT_DIR/capture {self.name} '{on}' '{off}'")
        app.desk.until("the recording program", lambda: app.file(self.name) is not None)
        settle(app.desk)

    def read(self):
        return self.app.file(self.name)

    def expect(self, text, what):
        try:
            self.app.desk.until(what, lambda: len(self.read()) >= len(text), timeout=4)
        except Failure:
            pass
        settle(self.app.desk)
        equal(self.read(), text, what)

    def stop(self):
        self.app.press("ctrl+c")


@contextmanager
def holding(desk, modifier):
    """Hold a modifier down. Everything inside must take less than two seconds."""
    began = time.monotonic()
    keys = desk.spawn([desk.tools["wtype"], "-M", modifier, "-s", "2300", "-m", modifier])
    time.sleep(0.3)
    yield
    check(time.monotonic() - began < 2.2, f"This computer is too slow to hold {modifier} for this test")
    keys.wait(desk.timeout)


# Tests -----------------------------------------------------------------------


def link_terminal(desk):
    """Give the app only our recording opener and a few shell utilities."""
    if not hasattr(desk, "mouse"):
        desk.mouse = Mouse(desk)
    commands = desk.root / f"commands-{secrets.token_hex(4)}"
    commands.mkdir(mode=0o700)
    for name in ("bash", "cat", "mv", "tty", "stty"):
        (commands / name).symlink_to(shutil.which(name, path=desk.env["PATH"]))
    opener = commands / "xdg-open"
    opener.write_text('#!/bin/sh\nprintf "%s\\n" "$@" >> "$MT_DIR/opened"\n')
    opener.chmod(0o700)
    with patch.dict(desk.env, PATH=str(commands)):
        app, mouse, [shell] = start(desk)
    return app, mouse, shell


def osc_link(destination, label="open this link"):
    return f"\x1b]8;;{destination}\a{label}\x1b]8;;\a"


@test
def ctrl_click_links(desk):
    """Open once on release, preserving the full OSC link and a wrapped URL."""
    app, mouse, shell = link_terminal(desk)
    url = "https://docs.invalid/guide" + ";part" * 20 + "?lang=en&style=dark"
    show(app, osc_link(url) + "\n")
    mouse.move(*at(shell, 3, 0))
    with holding(desk, "ctrl"):
        mouse.press()
        settle(desk)
        equal(app.file("opened"), None, "Press without release")
        mouse.release()
    equal(app.wait_file("opened"), url + "\n", "The complete link destination")

    # A URL longer than the screen. A click in the middle must use scrollback.
    columns, rows = shell.size()
    wrapped = "https://long.invalid/" + "x" * (columns * (rows + 1)) + "?end"
    check(len(wrapped) < 8192, "Wrapped link exceeds the URL length limit")
    show(app, wrapped + "\n")
    with holding(desk, "ctrl"):
        mouse.click(*at(shell, 5, rows // 2), count=2)
    equal(app.file("opened"), url + "\n" + wrapped + "\n", "A double click opens once")


@test
def ctrl_click_interrupted_links(desk):
    """Neither a canceled address nor its URL-shaped label may open."""
    app, mouse, shell = link_terminal(desk)
    lines = [
        f"\x1b]8;;https://partial.invalid/{end}https://label.invalid/\x1b]8;;\a"
        for end in ("\x18", "\x1a", "\x1b[0m", "\tjoined\a")
    ]
    valid = "https://complete.invalid/"
    show(app, "\n".join(lines + [osc_link(valid)]) + "\n")
    with holding(desk, "ctrl"):
        for row in range(len(lines)):
            mouse.click(*at(shell, 4, row))
        mouse.click(*at(shell, 4, len(lines)))
    equal(app.wait_file("opened"), valid + "\n", "Only a complete link opens")


@test
def ctrl_click_link_cancellation(desk):
    """Dragging, changing the link or letting go of Ctrl cancels the press."""
    app, mouse, shell = link_terminal(desk)
    target = "https://docs.invalid/initial"
    show(app, osc_link(target) + "\n")
    point = at(shell, 3, 0)
    mouse.move(*point)
    with holding(desk, "ctrl"):
        mouse.press()
        mouse.move(*at(shell, 9, 0))
        mouse.move(*point)
        mouse.release()
    equal(app.file("opened"), None, "Drag within a link")
    with holding(desk, "ctrl"):
        mouse.press()
    mouse.release()
    settle(desk)
    equal(app.file("opened"), None, "Release after Ctrl")
    # Change the destination without a keyboard event or pointer movement.
    with holding(desk, "ctrl"):
        mouse.press()
        shell.emit("\x1b[H" + osc_link("https://other.invalid/changed"))
        settle(desk)
        mouse.release()
    equal(app.file("opened"), None, "Output changed during the click")
    # A real click on the replacement proves the gesture was otherwise valid.
    with holding(desk, "ctrl"):
        mouse.click(*point)
    equal(app.wait_file("opened"), "https://other.invalid/changed\n", "Click after the change")


@test
def ctrl_click_requires_focus(desk):
    """Losing focus cancels a link even when the window regains it before release."""
    app, mouse, shell = link_terminal(desk)
    target = "https://focus.invalid/"
    show(app, osc_link(target) + "\n")
    point = at(shell, 4, 0)
    mouse.move(*point)
    with holding(desk, "ctrl"):
        mouse.press()
        desk.swaymsg("workspace number 2")
        desk.until("loss of focus", lambda: not app.main()["focused"], timeout=1)
        settle(desk)
        desk.swaymsg(f"[con_id={app.main()['id']}] focus")
        desk.until("the original window", lambda: app.main()["focused"], timeout=1)
        mouse.move(*point)
        settle(desk)
        mouse.release()
    equal(app.file("opened"), None, "Focus changed during the press")
    with holding(desk, "ctrl"):
        mouse.click(*point)
    equal(app.wait_file("opened"), target + "\n", "Click after returning to the window")


@test
def browse_layout_preview(desk):
    """Browsing the diagram leaves the saved focus and the current shells alone."""
    base, folder, _ = suite.cli_layout(desk)
    app, mouse, [one] = start(desk)
    suite.layout_sheet(app, save=False)
    app.type(base.name)
    settle(desk)
    # Step through the tab pages of the preview, then inspect a pane.
    mouse.click(W / 2 + 284, H * 0.15 + 59)
    app.press("alt+Left", "alt+Right")
    mouse.move(W / 2 + 117, H * 0.15 + 162)
    settle(desk)
    equal(app.shells(), [one], "Preview started a shell")
    # The diagram now shows the first tab. Opening adds both saved tabs,
    # with the right-hand pane in the second tab still focused.
    mouse.click(W / 2 - 156, H * 0.15 + 59)
    first, lone, left, right = app.wait_shells(4)
    equal(first, one, "Original shell after opening")
    app.wait_selected(right)
    equal(app.expect_shell(right)["cwd"], str(folder), "Saved pane focus")
    desk.until("saved columns to settle", lambda: left.size()[0] < right.size()[0])
    app.press("alt+2")
    app.expect_shell(lone)


@test
def welcome_clicks(desk):
    """Choose a light theme and left tabs, then decline the skill with the mouse."""
    with suite.first_run_home(desk) as (marker, shared, claude):
        app, mouse, [shell] = start(desk, plain=True)
        x, y = W / 2, H / 2
        mouse.click(x + 172, y - 46)  # Linen
        mouse.click(x + 184, y + 32)  # Left
        mouse.click(x + 178, y + 174)
        mouse.click(x - 215, y - 1)  # Skill
        mouse.click(x + 182, y + 174)
        desk.until("onboarding to finish", marker.is_file)
        config = (desk.dirs["config"] / "multi-term/config.toml").read_text()
        check('"linen"' in config and "vertical_tabs = true" in config, "Appearance choices lost")
        check(not shared.exists() and not claude.exists(), "Declined skill was installed")
        app.expect_shell(shell)


@test
def compact_preferences_picker(desk):
    """Back returns to Preferences. A filtered result is selectable without saving."""
    app, mouse, [shell] = start(desk)
    config = desk.dirs["config"] / "multi-term/config.toml"
    initial = config.read_text()
    x, y = 200, 200
    desk.swaymsg(
        f"[pid={app.process.pid}] floating enable, resize set 320 px 200 px, "
        f"move absolute position {x} px {y} px"
    )
    desk.until("a compact drawer", lambda: (w := app.floating()) and w["rect"]["width"] == 320)
    settle(desk)
    app.press("ctrl+comma", "Down", "space")
    app.type("no such typeface")
    mouse.click(x + 20, y + 20)  # Back, even from an empty result list.
    app.press("Up", "space")
    app.type("paper")
    mouse.click(x + 132, y + 59)
    equal(config.read_text(), initial, "The picker bypassed Save")
    mouse.click(x + 272, y + 178)
    desk.until("the selected theme to be saved", lambda: '"paper"' in config.read_text())
    equal(app.shells(), [shell], "Shell after choosing a theme")


@test
def click_skills_manager(desk):
    """Install the bundled skill only after confirmation, then inspect both providers' copies."""
    with suite.offline_agents(desk):
        app, mouse, [shell] = start(desk)
        home = desk.dirs["home"]
        shared, claude = [home / root / "skills/acid/SKILL.md" for root in (".agents", ".claude")]
        x, y = W / 2, H / 2
        app.press("ctrl+alt+s")
        mouse.click(x + 205, y + 236)  # Install Acid skill
        mouse.click(x + 229, y + 236)  # Cancel
        check(not shared.exists() and not claude.exists(), "Installed after cancellation")
        mouse.click(x + 205, y + 236)
        mouse.click(x + 320, y + 236)  # Confirm
        desk.until("both copies of the skill", lambda: shared.exists() and claude.exists())
        mouse.click(x + 235, y + 188)  # Copy path
        desk.until("the shared skill path", lambda: desk.clipboard() == str(shared))
        mouse.click(x - 228, y - 196)  # Claude Code
        mouse.click(x + 320, y + 188)  # Copy path is the only action for a Claude skill
        desk.until("the Claude skill path", lambda: desk.clipboard() == str(claude))
        mouse.click(x + 356, y - 236)  # Close
        app.expect_shell(shell, where="after closing Skills and MCP servers")


@test
def click_to_edit_shortcut(desk):
    """Clicking a shortcut label records a new key without invoking the command."""
    app, mouse, [one] = start(desk)
    keys = desk.dirs["config"] / "multi-term/keys.toml"
    app.press("F1")
    mouse.click(W/2+185, H*0.15+59)
    equal(app.shells(), [one], "Clicked the shortcut for New tab")
    app.press("F8")
    mouse.click(W/2+148, H/2+70)
    desk.until("shortcut saved with the mouse", lambda: keys.exists() and "new-tab" in keys.read_text())
    app.press("Escape", "F8")
    _, two = app.wait_shells(2)
    app.expect_shell(two)


@test
def click_tabs_and_type(desk):
    """Clicking a tab gives its shell the keyboard. + opens and middle click closes one."""
    app, mouse, [one, two] = start(desk, "--tabs", "2")
    mouse.click(*tab(2))
    app.wait_selected(two)
    app.run("MARK=two")
    mouse.click(*tab(1))
    app.expect_shell(one, "", "after clicking tab 1")
    mouse.click(*tab(2))
    app.expect_shell(two, "two", "after clicking tab 2")

    mouse.click(*new_tab_button(2))
    three = app.wait_shells(3)[2]
    app.expect_shell(three, where="after clicking +")

    # A click inside the terminal must not disturb what is being typed.
    app.type("rec cli")
    mouse.click(*at(three, 30, 10))
    app.type("cked", enter=True)
    check(f"pid={three.pid}\n" in app.wait_file("rec-clicked"), "Typing went to another shell")

    mouse.click(*tab(2), MIDDLE)
    equal(app.wait_shells(2), [one, three], "Shells left after a middle click on tab 2")
    mouse.click(*tab(2))
    app.expect_shell(three, where="in the renumbered tab 2")


@test
def drag_tabs_to_reorder(desk):
    """Dragging a tab along the bar changes only the order of tabs."""
    app, mouse, [one, two, three] = start(desk, "--tabs", "3")
    app.run("MARK=one")
    mouse.drag(tab(1), tab(3), slowly=True)
    app.expect_shell(one, "one", "after dragging its tab")
    for number, shell in enumerate((two, three, one), 1):
        app.press(f"alt+{number}")
        app.expect_shell(shell, where=f"in tab {number} after the drag")
    equal(app.shells(), [one, two, three], "Running shells")


@test
def drag_tab_with_a_fast_mouse(desk):
    """Several motion events per frame, usual for a mouse, also leave a tab where it is dropped."""
    app, mouse, [one, two, three] = start(desk, "--tabs", "3")
    # A redraw can still fall between two events and hide a mistake, so try often.
    for attempt in range(1, 5):
        for source, target, neighbor in ((1, 3, three), (3, 1, two)):
            x, y = tab(target)
            with mouse.dragging(tab(source), tab(source)):
                mouse.burst((x, y), (x + 1, y))
            app.press("alt+2")
            settle(desk)
            title = app.main()["name"].split()[0]
            equal(title, f"pane-{neighbor.pane}",
                  f"Middle tab after dragging tab {source} to {target} (attempt {attempt})")
            mouse.click(*tab(target))
            app.wait_selected(one)


@test
def drag_tab_out_and_dock(desk):
    """A tab dragged below the bar floats in its own window until docked."""
    app, mouse, [one, two] = start(desk, "--tabs", "2")
    mouse.click(*tab(2))
    app.run("MARK=floated")
    docked = two.size()
    x, y = tab(2)
    mouse.drag((x, y), (x, y + 200))
    window = app.wait_floating()
    app.wait_selected(two)
    desk.until("the terminal to fit its window", lambda: two.size() != docked)
    app.expect_shell(two, "floated", "in the floating window")

    r = window["rect"]
    mouse.click(r["x"] + r["width"] - 22, r["y"] + 19)  # Its dock button.
    desk.until("the floating window to close", lambda: not app.floating())
    app.wait_main()
    app.expect_shell(two, "floated", "after docking")
    desk.until("the docked terminal to regain its size", lambda: two.size() == docked)
    mouse.click(*tab(1))
    app.expect_shell(one, where="in the other tab")


def expect_slots(app, mouse, expected, point=slot):
    """Clicking each visible place must select the given shell."""
    for number, shell in expected.items():
        mouse.click(*point(number))
        try:
            app.wait_selected(shell)
        except Failure as error:
            raise Failure(f"Visible tab {number}: {error}") from None


def hold_at_end(desk, mouse, start, end):
    """Drag a tab to `end`, wait there until the bar has come to rest, and drop it."""
    with mouse.dragging(start, end):
        time.sleep(0.25)  # The bar waits a moment before it moves.
        settle(desk)


def drag_past_both_ends(desk, settings):
    app, mouse, shells = start(desk, "--tabs", "16", settings=settings)
    one, two, three = shells[:3]
    left, visible, each = full_bar()
    mouse.click(*slot(2))
    app.run("MARK=held")
    app.expect_shell(two, "held", "before the drag")
    hold_at_end(desk, mouse, slot(2), (left + each * visible + 50, TABS))
    app.expect_shell(two, "held", "after dragging its tab to the end")
    # The last tabs are visible now, and the others kept their order.
    expect_slots(app, mouse, {visible: two, visible - 1: shells[15], 1: shells[16 - visible + 1]})
    hold_at_end(desk, mouse, slot(visible), (left - 20, TABS))
    app.expect_shell(two, "held", "after dragging its tab to the start")
    expect_slots(app, mouse, {1: two, 2: one, 3: three})
    equal(app.shells(), shells, "Running shells")


@test
def drag_tab_past_the_ends_of_a_full_bar(desk):
    """Holding a tab at an end of a full bar scrolls it, taking the tab along."""
    drag_past_both_ends(desk, settings="")


@test
def drag_tab_past_the_ends_with_animations(desk):
    """The same with default motion, where the bar moves smoothly."""
    drag_past_both_ends(desk, settings="# Defaults\n")


@test
def cancel_or_pass_the_end_of_a_full_bar(desk):
    """Escape undoes a drag that scrolled. Passing the end, or leaving there, doesn't scroll."""
    app, mouse, shells = start(desk, "--tabs", "16")
    one, two, three, four = shells[:4]
    left, visible, each = full_bar()
    end = (left + each * visible + 50, TABS)
    with mouse.dragging(slot(2), end):
        time.sleep(0.25)
        settle(desk)
        app.press("Escape")
        settle(desk)
        time.sleep(0.25)  # Still held at the end, but no longer dragging.
        settle(desk)
    app.wait_selected(two)
    # The bar scrolled back only as far as needed to show the tab.
    expect_slots(app, mouse, {1: two, 2: three, 3: four})
    app.press("alt+1")
    app.wait_selected(one)
    settle(desk)

    with mouse.dragging(slot(2), slot(2)):
        mouse.burst(end, slot(4))
    expect_slots(app, mouse, {1: one, 2: three, 3: four, 4: two})

    # Past the corner of the bar into a window of its own.
    last = shells[visible - 1]
    mouse.click(*slot(visible))
    mouse.drag(slot(visible), (end[0], 250))
    r = app.wait_floating()["rect"]
    app.wait_selected(last)
    mouse.click(r["x"] + r["width"] - 22, r["y"] + 19)  # Its dock button.
    desk.until("the floating window to close", lambda: not app.floating())
    app.wait_main()
    settle(desk)
    expect_slots(app, mouse, {1: one, visible: last, visible - 1: shells[visible - 2]})
    equal(app.shells(), shells, "Running shells")


@test
def drag_tab_past_the_ends_of_the_sidebar(desk):
    """Vertical tabs scroll in the same way."""
    count = 30
    app, mouse, shells = start(desk, "--tabs", str(count))
    one, two, three = shells[:3]
    app.press("ctrl+shift+s")
    settle(desk)
    top, height, each = BAR + 4, H - 80, 32  # As in View::draw_sidebar.

    def first(number):
        return 80, top + each * (number - 0.5)

    def last(number):
        return 80, top + height - each * (count - number + 0.5)

    hold_at_end(desk, mouse, first(2), (80, H - 6))
    app.wait_selected(two)
    expect_slots(app, mouse, {count: two, count - 1: shells[-1], count - 2: shells[-2]}, last)
    hold_at_end(desk, mouse, last(count), (80, 4))
    app.wait_selected(two)
    expect_slots(app, mouse, {1: two, 2: one, 3: three}, first)
    equal(app.shells(), shells, "Running shells")


@test
def drag_tab_beyond_the_window(desk):
    """A tab dragged out of a small window still scrolls, and a drop there ends the drag."""
    app, mouse, shells = start(desk, "--tabs", "10")
    one, two, three = shells[:3]
    width, height, x, y = 900, 500, 200, 200
    desk.swaymsg(
        f"[pid={app.process.pid}] floating enable, resize set {width} px {height} px, "
        f"move absolute position {x} px {y} px"
    )

    def placed():
        r = (app.floating() or {"rect": {}})["rect"]
        return [r.get(k) for k in ("x", "y", "width", "height")] == [x, y, width, height]

    desk.until("the window to be placed", placed)
    settle(desk)
    _, visible, _ = full_bar(width)

    def inside(number):
        a, b = slot(number, width)
        return x + a, y + b

    beyond = (x + width + 150, y + 22)
    # Out in a single motion event, and dropped before the bar would move.
    mouse.move(*inside(2))
    settle(desk)
    mouse.press()
    settle(desk)
    mouse.burst(beyond)
    mouse.release()
    time.sleep(0.4)
    settle(desk)
    mouse.click(*inside(3))
    app.wait_selected(three)
    expect_slots(app, mouse, {1: one, 2: two}, inside)

    with mouse.dragging(inside(2), inside(2)):
        mouse.burst(beyond)
        time.sleep(0.25)
        settle(desk)
    expect_slots(app, mouse, {visible: two, visible - 1: shells[-1]}, inside)
    equal(app.shells(), shells, "Running shells")


@test
def click_panes_and_drag_divider(desk):
    """Clicks choose a pane, and the divider follows the pointer."""
    app, mouse, [left] = start(desk)
    app.run("MARK=left")
    mouse.click(*SPLIT_BUTTON)
    right = app.wait_shells(2)[1]
    app.expect_shell(right, "", "after clicking the split button")
    mouse.click(W * 0.25, H * 0.6)
    app.expect_shell(left, "left", "after clicking the left pane")
    mouse.click(W * 0.75, H * 0.6)
    app.expect_shell(right, "", "after clicking the right pane")
    width, _ = cell(left)
    rows = left.size()[1]
    middle = W / 2

    def expect(x):
        """Both terminals fill their side of a divider centered at `x`."""
        for shell, space in ((left, x), (right, W - x)):
            columns = (space - GAP / 2 - 24) / width
            desk.until(
                f"{shell} to have about {columns:.0f} columns, not {shell.size()[0]}",
                lambda s=shell, c=columns: abs(s.size()[0] - c) <= 1.1,
            )
            equal(shell.size()[1], rows, f"Rows of {shell}")

    expect(middle)
    with mouse.dragging((middle, H * 0.5), (980, H * 0.7)):
        expect(980)  # Already before the button is released.
    expect(980)
    mouse.move(500, H * 0.5)
    settle(desk)
    expect(980)  # Released: moving on has no effect.
    app.expect_shell(right, "", "after dragging the divider")

    mouse.click(980, H * 0.5, count=2)
    expect(middle)

    # A pane's header zooms it on a double click, and restores it on another.
    split = left.size()
    mouse.click(W * 0.3, BAR + HEADER / 2, count=2)
    desk.until("the pane to be zoomed", lambda: left.size()[0] > split[0] * 1.9)
    app.expect_shell(left, "left", "while zoomed")
    mouse.click(W * 0.3, BAR + HEADER / 2, count=2)
    desk.until("the split to return", lambda: left.size() == split)


@test
def extra_buttons_during_a_drag(desk):
    """A side click during selection or resize does not steal the gesture."""
    app, mouse, [left] = start(desk)
    show(app, "alpha bravo charlie\n")
    with mouse.dragging(at(left, 6, 0, 0.2), at(left, 7, 0, 0.8)):
        mouse.press(RIGHT)
        mouse.release(RIGHT)
        mouse.move(*at(left, 10, 0, 0.8))
        settle(desk)
    desk.until("a complete primary selection", lambda: primary(desk) == "bravo")
    equal(copied(app), "bravo", "Selection after a right click")

    app.press("ctrl+shift+d")
    right = app.wait_shells(2)[1]
    settle(desk)
    with mouse.dragging((W / 2, H / 2), (W * 0.6, H / 2)):
        mouse.press(MIDDLE)
        mouse.release(MIDDLE)
        mouse.move(W * 0.35, H / 2)
        settle(desk)
    desk.until("the divider to cross the center", lambda: left.size()[0] < right.size()[0] * 0.65)


@test
def reflow_during_a_divider_drag(desk):
    """Both PTYs catch up if the mouse stops, and again on release."""
    app, mouse, [left] = start(desk)
    app.press("ctrl+shift+d")
    right = app.wait_shells(2)[1]
    for name, x in (("left", W / 4), ("right", 3 * W / 4)):
        mouse.click(x, H / 2)
        app.run(f"printf '%0240d\\n' {{1..1700}}; echo yes > $MT_DIR/printed-{name}")
        app.wait_file(f"printed-{name}")
    settle(desk)
    original = [s.size() for s in (left, right)]
    width, _ = cell(left)
    offset = int(width * 18)
    middle = W / 2
    with mouse.dragging((middle, H / 2), (middle - offset, H / 2)):
        for s, (cols, _), delta in zip((left, right), original, (-18, 18)):
            desk.until("waiting pane to fit while the button is held",
                       lambda: abs(s.size()[0] - cols - delta) <= 1)
        for x in range(int(middle - offset), int(middle), 12):
            mouse.move(x, H / 2)
            time.sleep(.007)
        mouse.move(middle, H / 2)
    desk.until("all pending reflows to finish", lambda: [left.size(), right.size()] == original)
    app.expect_shell(right, where="after reflowing both panes")


@test
def drag_pane_to_a_new_split(desk):
    """A pane's header can be dragged to another side, a tab, or +. Escape cancels."""
    app, mouse, [one] = start(desk)
    full = one.size()
    mouse.click(*SPLIT_BUTTON)
    two = app.wait_shells(2)[1]
    app.wait_selected(two)
    app.run("MARK=dragged")
    header = (W * 0.65, BAR + HEADER / 2)
    below = (W * 0.25, H - 45)  # Near the bottom of the left pane.
    desk.until("columns to be shared", lambda: one.size()[0] < full[0] * 0.6)
    columns = [one.size(), two.size()]

    with mouse.dragging(header, below):
        app.press("Escape")
        settle(desk)
    app.expect_shell(two, "dragged", "after cancelling with Escape")
    equal([one.size(), two.size()], columns, "Sizes after a cancelled drag")

    mouse.drag(header, below)
    desk.until(
        f"panes stacked at full width, not {columns}",
        lambda: all(s.size()[0] >= full[0] - 1 and s.size()[1] < full[1] * 0.55 for s in (one, two)),
    )
    app.expect_shell(two, "dragged", "after moving below")
    mouse.click(W / 2, H * 0.3)
    app.expect_shell(one, "", "in the upper half")
    mouse.click(W / 2, H * 0.8)
    app.expect_shell(two, "dragged", "in the lower half")

    lower_header = (W * 0.5, BAR + (H - BAR) / 2 + GAP / 2 + HEADER / 2)
    mouse.drag(lower_header, new_tab_button(1))
    desk.until("each pane to fill its own tab", lambda: two.size() == full)
    app.expect_shell(two, "dragged", "in its new tab")
    mouse.click(*tab(1))
    app.expect_shell(one, "", "in the tab it left")
    desk.until("the other pane to fill its tab", lambda: one.size() == full)

    # Split tab 1, then drop the new pane on tab 2.
    mouse.click(*SPLIT_BUTTON)
    three = app.wait_shells(3)[2]
    app.wait_selected(three)
    mouse.drag(header, tab(2))
    app.expect_shell(three, "", "after joining tab 2")
    desk.until("tab 2 to be shared", lambda: all(s.size()[0] < full[0] * 0.6 for s in (two, three)))
    mouse.click(W * 0.25, H * 0.6)
    app.expect_shell(two, "dragged", "beside the pane that joined it")
    equal(app.shells(), [one, two, three], "Running shells")


@test
def recall_a_floating_tile(desk):
    """Shift-click toggles the external window. A normal click brings a live pane here."""
    app, mouse, shells = start(desk, "--tabs", "4")
    one = shells[0]
    app.run("MARK=from_grid")
    app.expect_shell(one, "from_grid")
    mouse.click(*OVERVIEW_BUTTON)
    for shortcut in (True, False):
        with holding(desk, "shift"):
            mouse.click(*TILES[0])
        window = app.wait_floating()
        app.expect_shell(one, "from_grid", "in a pop-out")
        # Leave the top-left tile visible. Focus the overview without docking.
        desk.swaymsg(f"[con_id={window['id']}] move position 655 410")
        desk.swaymsg(f"[con_id={app.main()['id']}] focus")
        desk.until("the overview to have focus", lambda: app.main()["focused"])
        settle(desk)
        if shortcut:
            with holding(desk, "shift"):
                mouse.click(*TILES[0])
        else:
            mouse.click(*TILES[0])
        desk.until("docking from the tile", lambda: not app.floating())
    app.expect_shell(one, "from_grid", "while enlarged")
    equal(app.shells(), shells, "New shells after bringing a pane back")


@test
def click_overview_and_lift(desk):
    """A click enlarges exactly the clicked terminal, and only that one is resized."""
    app, mouse, shells = start(desk, "--tabs", "4")
    for number in (2, 3, 4, 1):
        mouse.click(*tab(number))
        app.wait_selected(shells[number - 1])
    desk.until("all tabs to have the same size", lambda: len({s.size() for s in shells}) == 1)
    full = shells[0].size()

    mouse.click(*OVERVIEW_BUTTON)
    for index in (2, 1, 3):
        shell = shells[index]
        mouse.click(*TILES[index])
        app.wait_selected(shell)
        desk.until(f"{shell} to be enlarged", lambda: shell.size() < full)
        app.run(f"MARK=lifted{index}")
        app.expect_shell(shell, f"lifted{index}", "while enlarged")
        equal(shells[0].size(), full, "Size of a terminal behind it")
        mouse.click(W / 2, H - 30)  # Outside: back to the overview.
    app.type("rec leaked")  # Filters terminals. Must not reach a shell.
    app.press("Escape")
    app.wait_selected(shells[3])
    check(app.file("rec-leaked") is None, "Text typed in the overview ran in a shell")

    with holding(desk, "ctrl"):
        mouse.click(*TILES[1])
    app.expect_shell(shells[1], "lifted1", "after Ctrl+click opened its tab")
    desk.until("it to regain its size", lambda: shells[1].size() == full)
    equal(app.shells(), shells, "Running shells")


@test
def selection_survives_display_scale_changes(desk):
    """Keep the logical desktop fixed while switching its physical pixel density."""
    app, mouse, [shell] = start(desk)
    initial = shell.size(), cell(shell)

    def set_scale(scale):
        mode = f"{round(W * scale)}x{round(H * scale)}"
        desk.swaymsg(f"output HEADLESS-1 mode --custom {mode} scale {scale}")
        desk.until(
            f"the terminal to report physical pixels at {scale}x",
            lambda: abs(shell.size()[0] - (W - 32) * scale / cell(shell)[0]) <= 1.1,
        )
        settle(desk)

    try:
        for scale in (1.25, 2, 1.25):
            set_scale(scale)
            columns, rows = shell.size()
            w, h = cell(shell)
            row = rows * 2 // 3
            # Well away from the top left, even a half-cell error accumulates.
            start_col, end_col = columns // 2, columns - 5
            line = "".join(chr(97 + i % 26) for i in range(columns - 1))
            show(app, (line + "\n") * (row + 2))
            y = BAR + 12 + (row + 0.5) * h / scale
            mouse.drag(
                (16 + (start_col + 0.15) * w / scale, y),
                (16 + (end_col + 0.85) * w / scale, y),
            )
            equal(copied(app), line[start_col : end_col + 1], f"Selection at {scale}x")

        app.press("ctrl+alt+Return")
        app.wait_floating()
        desk.until(
            "the floating terminal to report its own pixel size",
            lambda: (win := app.floating()) and
            abs(shell.size()[0] - (win["rect"]["width"] - 32) * 1.25 / cell(shell)[0]) <= 1.1,
        )
        app.press("ctrl+alt+Return")
        desk.until("the terminal to redock", lambda: not app.floating())
    finally:
        desk.swaymsg(f"output HEADLESS-1 mode --custom {W}x{H} scale 1")
    desk.until("the original grid to return", lambda: (shell.size(), cell(shell)) == initial)
    equal(app.shells(), [shell], "Shell after changing scales")


@test
def click_filtered_card_and_return(desk):
    """A selection that temporarily owns the keyboard preserves the grid query."""
    app, mouse, (one, two, three) = start(desk, "--tabs", "3")
    full = one.size()
    mouse.click(*OVERVIEW_BUTTON)
    app.type("#2")
    app.wait_selected(two)
    mouse.click(W / 2, H / 2)
    app.run("MARK=inspected")
    app.expect_shell(two, "inspected", "in the selected result")
    check(two.size() < full, "Single click opened the tab instead of lifting")
    mouse.click(W / 2, H - 30)
    app.press("Tab", "Return")
    app.expect_shell(two, "inspected", "back in the same filtered result")
    desk.until("the clicked terminal filling its tab", lambda: two.size() == full)
    equal(app.shells(), [one, two, three], "Shells after a filtered click")


@test
def double_click_opens_from_overview(desk):
    """Double-clicking a terminal in the overview opens its tab."""
    app, mouse, shells = start(desk, "--tabs", "4")
    mouse.click(*tab(3))
    app.wait_selected(shells[2])
    full = shells[2].size()
    mouse.click(*OVERVIEW_BUTTON)
    mouse.click(*TILES[2], count=2)
    app.expect_shell(shells[2], where="after a double click")
    size = shells[2].size()
    check(size == full, f"The terminal has {size} cells instead of its tab's {full}, so it is only enlarged")


@test
def drag_and_resize_lifted_terminal(desk):
    """A lifted terminal moves by its header without resizing, and resizes by its corner."""
    app, mouse, [one, two] = start(desk, "--tabs", "2")
    mouse.click(*OVERVIEW_BUTTON)
    mouse.click(W * 0.27, H * 0.5)
    app.wait_selected(one)
    app.run("MARK=lifted")
    app.expect_shell(one, "lifted", "while enlarged")
    width, height = cell(one)
    # View::lift centers it at 76% of the window.
    x, y = W * 0.12, H * 0.12
    right, bottom = W - x, H - y
    desk.until("it to have its enlarged size", lambda: abs(one.size()[0] - (right - x - 32) / width) <= 1.1)
    lifted = one.size()

    mouse.drag((x + 400, y + 19), (x + 300, y - 41))
    app.expect_shell(one, "lifted", "after moving it")
    equal(one.size(), lifted, "Size after moving it")
    right, bottom = right - 100, bottom - 60

    # That the corner is found here shows that it did move.
    def smaller():
        columns, rows = one.size()
        return abs(columns - lifted[0] + 300 / width) <= 1.1 and abs(rows - lifted[1] + 200 / height) <= 1.1

    with mouse.dragging((right - 12, bottom - 12), (right - 312, bottom - 212)):
        desk.until("the size to follow the pointer", smaller)
    app.expect_shell(one, "lifted", "after dragging the corner")
    check(smaller(), f"Releasing the corner changed the size to {one.size()}")
    app.expect_shell(one, "lifted", "after resizing it")

    mouse.click(right - 300 - 78, y - 60 + 19)  # The zoom button in its header.
    desk.until("it to open in its tab", lambda: one.size()[0] > lifted[0])
    app.expect_shell(one, "lifted", "in its tab")
    mouse.click(*tab(2))
    app.expect_shell(two, "", "in the other tab")


@test
def resize_lift_after_retile(desk):
    """A lifted pane near the right edge must stay in reach when a neighbor opens."""
    app, mouse, [one, _] = start(desk, "--tabs", "2")
    app.press("ctrl+shift+o", "space")
    settle(desk)
    # Shrink the pane, then move its left edge past the middle of the display.
    right, bottom = W * 0.88, H * 0.88
    mouse.drag((right - 10, bottom - 10), (right - 510, bottom - 210))
    mouse.drag((368, 127), (1008, 127))
    other = desk.app()
    other.wait_main()
    desk.until("the window to be tiled", lambda: app.main()["rect"]["width"] == W // 2)
    settle(desk)
    before = one.size()[0]
    width, _ = cell(one)
    x, y = W / 2 - 8 - 10, bottom - 210
    with mouse.dragging((x, y), (x - 100, y)):
        desk.until("the visible corner to follow the mouse",
                   lambda: abs(before - one.size()[0] - 100 / width) <= 1.1)
    app.expect_shell(one, where="in the resized lift after retiling")


@test
def drag_tile_into_split(desk):
    """In the overview, dropping a tile on another's edge puts both in one tab."""
    app, mouse, shells = start(desk, "--tabs", "4")
    one, two, three, four = shells
    full = one.size()
    mouse.click(*tab(4))
    app.run("MARK=four")
    app.expect_shell(four, "four")
    mouse.click(*OVERVIEW_BUTTON)
    mouse.drag(TILES[3], (W * 0.085, TILES[0][1]))
    app.wait_selected(four)
    app.press("Return")
    app.expect_shell(four, "four", "after opening it")
    desk.until("both to share the tab", lambda: all(s.size()[0] < full[0] * 0.6 for s in (one, four)))
    mouse.click(W * 0.75, H * 0.6)
    app.expect_shell(one, "", "on the right")
    mouse.click(W * 0.25, H * 0.6)
    app.expect_shell(four, "four", "on the left, where it was dropped")
    # Its own tab is gone, so the others are now tabs 2 and 3.
    for number, shell in ((2, two), (3, three)):
        mouse.click(*tab(number))
        app.expect_shell(shell, "", f"in tab {number}")
    equal(app.shells(), shells, "Running shells")


@test
def resume_after_exit_by_click(desk):
    """Middle-click and the click to resume must not reach a mouse-aware program."""
    app, mouse, (one, two) = start(desk, "--tabs", "2")
    program = Capture(app, r"\e[?1000h\e[?1006h", r"\e[?1000l\e[?1006l")
    app.press("alt+2")
    app.wait_selected(two)
    app.press("ctrl+shift+m")
    suite.end_shell(desk, two)
    app.wait_selected(one)
    mouse.click(*at(one, 4, 3), MIDDLE)
    mouse.click(*at(one, 6, 3), RIGHT)
    app.type("held")
    equal(program.read(), "", "Mouse or keys leaked before resuming")
    mouse.click(*at(one, 4, 3))
    app.type("awake")
    program.expect("awake", "First deliberate input")
    program.stop()


@test
def select_copy_and_middle_click_paste(desk):
    """Dragging, double and triple clicks select text exactly. Nothing is typed by it."""
    app, mouse, [shell] = start(desk)
    show(app, "alpha bravo charlie\nrec middle\n")
    desk.copy("untouched")
    mouse.drag(at(shell, 6, 0, 0.2), at(shell, 10, 0, 0.8))
    desk.until("the primary selection", lambda: primary(desk) == "bravo")
    equal(desk.clipboard(), "untouched", "Clipboard after only selecting")
    equal(copied(app), "bravo", "Text dragged over")
    mouse.drag(at(shell, 10, 0, 0.8), at(shell, 6, 0, 0.2))
    equal(copied(app), "bravo", "Text dragged over backwards")
    mouse.click(*at(shell, 15, 0), count=2)
    equal(copied(app), "charlie", "Double-clicked word")
    mouse.drag(at(shell, 6, 0, 0.2), at(shell, 2, 1, 0.8))
    equal(copied(app), "bravo charlie\nrec", "Text dragged over two lines")
    mouse.click(*at(shell, 4, 1), count=3)
    equal(copied(app).rstrip("\n"), "rec middle", "Triple-clicked line")

    mouse.drag(at(shell, 0, 1, 0.2), at(shell, 9, 1, 0.8))
    desk.until("the primary selection", lambda: primary(desk) == "rec middle")
    mouse.click(*at(shell, 40, 12), MIDDLE)
    time.sleep(0.3)
    check(app.file("rec-middle") is None, "Pasting ran a command without Enter")
    app.press("Return")
    check(f"pid={shell.pid}\n" in app.wait_file("rec-middle"), "The paste reached another shell")


@test
def wheel_scrolls_history(desk):
    """At a prompt, the wheel moves through history and typing returns to the end."""
    app, mouse, [shell] = start(desk)
    show(app, "".join(f"{n}\n" for n in range(1, 501)))

    def line():
        """The number shown in the fifth row."""
        mouse.click(*at(shell, 0, 4), count=3)
        return int(copied(app))

    bottom = line()
    mouse.wheel(-3)
    up = line()
    check(up < bottom, f"Scrolling up moved from line {bottom} to {up}")
    mouse.wheel(-3)
    # A notch need not be a whole number of lines. The rest counts later.
    near(line() - up, up - bottom, "Lines scrolled by the same movement")
    mouse.wheel(3)
    near(line(), up, "Line after scrolling back down")
    mouse.wheel(-200)
    equal(line(), 5, "Line at the start of the history")
    mouse.wheel(3)
    app.expect_shell(shell, where="after scrolling")
    check(line() >= bottom, "Typing did not return to the end")


@test
def find_scrolls_the_log(desk):
    """Read around a hit without losing the query, the selected text or the terminal size."""
    app, mouse, [shell] = start(desk)
    show(app, "".join(f"{n}\n" for n in range(1, 501)))
    initial = shell.size()

    def line():
        mouse.click(*at(shell, 0, 4), count=3)
        return int(copied(app))

    def find():
        mouse.move(*at(shell, 3, 6))
        mouse.wheel(200)
        app.press("ctrl+shift+f")
        app.type("499")
        equal(copied(app), "499", "The selected hit")
        equal(shell.size(), initial, "Find must not resize the program")

    bottom = line()
    find()
    mouse.move(*at(shell, 2, 9))
    mouse.wheel(-4)
    equal(copied(app), "499", "The selected hit after scrolling up")
    app.press("Escape")
    up = line()
    check(up < bottom, f"The wheel did not reveal the earlier log ({up} vs {bottom})")
    find()
    app.press("Page_Up")
    equal(copied(app), "499", "The selected hit after Page Up")
    app.press("Escape")
    near(bottom - line(), initial[1], "Page Up in Find")
    find()
    app.press("Page_Up", "Page_Down", "Escape")
    equal(line(), bottom, "Page Down in Find")


@test
def find_uses_the_tab_bar(desk):
    """Stepping through the first rows keeps both the header and its buttons in place."""
    app, mouse, [shell] = start(desk)
    show(app, " " * 118 + "check-1\n" + " " * 118 + "check-2\n")
    for side in (False, True):
        if side:
            app.press("ctrl+shift+s")
            desk.until("a sidebar", lambda: shell.size()[0] < 140)
        original = shell.size()
        app.press("ctrl+shift+f", "alt+r")
        app.type(r"check-[12]")
        equal(copied(app), "check-2", "Bottom result")
        end, y = (212, 51) if side else (W - 8, TABS)
        mouse.click(end - 38, y)
        equal(copied(app), "check-1", "Up button")
        mouse.click(end - 12, y)
        equal(copied(app), "check-2", "Down button")
        equal(shell.size(), original, "Search left the terminal in place")
        app.press("Escape")
    app.expect_shell(shell)


@test
def find_does_not_scroll_a_program(desk):
    """The wheel and paging keys in Find never reach a mouse-reporting alternate screen."""
    app, mouse, [shell] = start(desk)
    program = Capture(app, r"\e[?1049h\e[?1002h\e[?1006h", r"\e[?1002l\e[?1006l\e[?1049l")
    app.press("ctrl+shift+f")
    app.type("find")
    mouse.move(*at(shell, 2, 9))
    mouse.wheel(-2)
    mouse.wheel(1)
    app.press("Page_Up", "Page_Down", "Escape")
    program.expect("", "Input while finding text")
    program.stop()
    app.expect_shell(shell)


@test
def programs_receive_the_mouse(desk):
    """A program that asks for the mouse gets every event in the right cell."""
    app, mouse, [shell] = start(desk)
    program = Capture(app, r"\e[?1002h\e[?1006h", r"\e[?1002l\e[?1006l")
    mouse.click(*at(shell, 7, 3))
    expected = "\x1b[<0;8;4M\x1b[<0;8;4m"
    program.expect(expected, "Left click")
    mouse.click(*at(shell, 20, 11), RIGHT)
    expected += "\x1b[<2;21;12M\x1b[<2;21;12m"
    program.expect(expected, "Right click")

    mouse.move(*at(shell, 30, 5))
    settle(desk)
    mouse.press()
    for column, row in ((31, 5), (32, 6)):
        mouse.move(*at(shell, column, row))
        settle(desk)
    mouse.release()
    expected += "\x1b[<0;31;6M\x1b[<32;32;6M\x1b[<32;33;7M\x1b[<0;33;7m"
    program.expect(expected, "Drag")

    for notches, button in ((-1, 64), (1, 65)):
        before = program.read()
        mouse.wheel(notches)
        desk.until("wheel events", lambda: program.read() != before)
        events = program.read()[len(before):]
        check(re.fullmatch(rf"(\x1b\[<{button};33;7M)+", events), f"Wheel events: {events!r}")

    # Shift selects text instead, without the program noticing.
    before = program.read()
    desk.copy("before")
    with holding(desk, "shift"):
        mouse.drag(at(shell, 0, 0, 0.2), at(shell, 0, 0, 0.8))
    equal(program.read(), before, "Events during a drag with Shift")
    equal(primary(desk), "$", "Text selected with Shift")

    program.stop()
    app.expect_shell(shell, where="after the program ended")
    size = len(program.read())
    mouse.click(*at(shell, 7, 3))
    app.expect_shell(shell, where="after a click at the prompt")
    equal(len(program.read()), size, "Input recorded after the program ended")


MOUSE_ON, MOUSE_OFF = r"\e[?1002h\e[?1006h", r"\e[?1002l\e[?1006l"


@test
def programs_receive_legacy_mouse_releases_on_wide_screens(desk):
    """Legacy coordinates stop at column 223. A drag beyond it still ends."""
    app, mouse, [shell] = start(desk, settings='motion = "off"\nfont_size = 9\n')
    columns, _ = shell.size()
    if columns < 225:  # A wide system font may not have room for the test.
        return
    program = Capture(app, r"\e[?1000h", r"\e[?1000l")
    target = app.dir / program.name
    mouse.move(*at(shell, 0, 0))
    settle(desk)
    mouse.press()
    mouse.move(*at(shell, 224, 0))
    mouse.release()
    expected = b"\x1b[M !!\x1b[M#\xff!"
    desk.until("a release at the last encodable column", lambda: len(target.read_bytes()) >= len(expected))
    equal(target.read_bytes(), expected, "Legacy drag")
    mouse.click(*at(shell, 224, 0))
    equal(target.read_bytes(), expected, "No unmatched release for an unencodable click")


@test
def programs_receive_overlapping_buttons(desk):
    """Each button is released as itself, and one still held goes on dragging."""
    app, mouse, [shell] = start(desk)
    program = Capture(app, MOUSE_ON, MOUSE_OFF)

    def move(column):
        mouse.move(*at(shell, column, 5))
        settle(desk)

    move(10)
    mouse.press(LEFT)
    move(11)
    mouse.press(RIGHT)
    move(12)
    mouse.release(RIGHT)
    move(13)
    mouse.release(LEFT)
    expected = ("\x1b[<0;11;6M\x1b[<32;12;6M\x1b[<2;12;6M\x1b[<34;13;6M"
                "\x1b[<2;13;6m\x1b[<32;14;6M\x1b[<0;14;6m")
    program.expect(expected, "Right click during a left drag")
    # The first one pressed can also be the first one released.
    for action, button in ((mouse.press, LEFT), (mouse.press, RIGHT), (mouse.release, LEFT), (mouse.release, RIGHT)):
        action(button)
        settle(desk)
    expected += "\x1b[<0;14;6M\x1b[<2;14;6M\x1b[<0;14;6m\x1b[<2;14;6m"
    program.expect(expected, "Overlapping clicks")

    for button, code in ((BACK, 128), (FORWARD, 129)):
        move(10)
        mouse.press(button)
        move(11)
        mouse.release(button)
        expected += f"\x1b[<{code};11;6M\x1b[<{code+32};12;6M\x1b[<{code};12;6m"
        program.expect(expected, "Navigation button drag")


@test
def programs_receive_releases_after_keys(desk):
    """Typing, a new text size or another tab must not leave a button held for the program."""
    app, mouse, [shell, other] = start(desk, "--tabs", "2")
    program = Capture(app, MOUSE_ON, MOUSE_OFF)
    down, drag, up = "\x1b[<0;31;11M", "\x1b[<32;41;13M", "\x1b[<0;41;13m"

    mouse.move(*at(shell, 30, 10))
    mouse.press()
    app.press("x")
    mouse.release()  # Without any motion since the key.
    expected = f"{down}x\x1b[<0;31;11m"
    program.expect(expected, "Release after typing")

    mouse.press()
    settle(desk)
    before = cell(shell)
    app.press("ctrl+equal")
    desk.until("a larger font", lambda: cell(shell) != before)
    settle(desk)
    mouse.move(*at(shell, 40, 12))
    settle(desk)
    mouse.release()
    expected += down + drag + up
    program.expect(expected, "Drag across a change of text size")

    mouse.move(*at(shell, 30, 10))
    settle(desk)
    mouse.press()
    mouse.move(*at(shell, 40, 12))
    settle(desk)
    app.press("alt+2")
    app.wait_selected(other)
    settle(desk)
    mouse.move(*at(shell, 50, 14))
    settle(desk)
    mouse.release()
    expected += down + drag + up
    program.expect(expected, "Release after switching tabs")


@test
def programs_receive_release_before_copy_mode(desk):
    """Copy mode can consume mouse events only after balancing every press."""
    app, mouse, [shell] = start(desk)
    program = Capture(app, MOUSE_ON, MOUSE_OFF)
    mouse.move(*at(shell, 5, 6))
    settle(desk)
    mouse.press()
    settle(desk)
    app.press("ctrl+shift+m")
    expected = "\x1b[<0;6;7M\x1b[<0;6;7m"
    program.expect(expected, "Copy mode releases the program's drag")
    mouse.move(*at(shell, 7, 8))
    mouse.release()
    settle(desk)
    app.press("Escape")
    app.type("f")
    program.expect(expected + "f", "No duplicate release at the end of copy mode")


@test
def drag_from_a_terminal_beyond_the_window(desk):
    """Programs and selections follow a drag out of the window and hear of its end."""
    app, mouse, [shell] = start(desk)
    x, y, width, height = 200, 200, 900, 500
    desk.swaymsg(
        f"[pid={app.process.pid}] floating enable, resize set {width} px {height} px, "
        f"move absolute position {x} px {y} px"
    )
    desk.until("the window to be placed", lambda: (w := app.floating()) and w["rect"]["width"] == width)
    settle(desk)

    def inside(*where):
        a, b = at(shell, *where)
        return x + a, y + b

    show(app, "alpha bravo\n")
    mouse.move(*inside(6, 0, 0.2))
    settle(desk)
    mouse.press()
    mouse.move(*inside(9, 0, 0.8))
    settle(desk)
    mouse.move(x + width + 100, inside(0, 0)[1])
    settle(desk)
    mouse.release()
    desk.until("the primary selection", lambda: primary(desk).rstrip() == "bravo")

    program = Capture(app, MOUSE_ON, MOUSE_OFF)
    columns, rows = shell.size()
    expected = ""
    for button, code in ((LEFT, 0), (MIDDLE, 1), (RIGHT, 2)):
        mouse.move(*inside(5, 5))
        settle(desk)
        mouse.press(button)
        # Past the right edge, still beside row 9, then past the corner.
        for point in ((x + width + 100, inside(0, 8)[1]), (x + width + 100, y + height + 100)):
            mouse.move(*point)
            settle(desk)
        mouse.release(button)
        expected += (f"\x1b[<{code};6;6M\x1b[<{code + 32};{columns};9M"
                     f"\x1b[<{code + 32};{columns};{rows}M\x1b[<{code};{columns};{rows}m")
        program.expect(expected, f"Drag out of the window with button {button}")


@test
def programs_receive_the_mouse_only_on_their_screen(desk):
    """While scrolled back, reports use the program's own rows, and history stays ours."""
    app, mouse, [shell] = start(desk)
    show(app, "".join(f"{n}\n" for n in range(1, 301)))
    program = Capture(app)
    mouse.move(*at(shell, 3, 0))
    mouse.wheel(-1)
    shell.emit("\x1b[?1000h\x1b[?1006h")
    settle(desk)
    # One notch is three lines: rows 0 to 2 are history, and the program's screen follows.
    mouse.click(*at(shell, 3, 1))
    equal(program.read(), "", "Click on the scrollback")
    mouse.click(*at(shell, 3, 3))
    expected = "\x1b[<0;4;1M\x1b[<0;4;1m"
    program.expect(expected, "Click on the program's first row")
    mouse.click(*at(shell, 3, 10))
    expected += "\x1b[<0;4;8M\x1b[<0;4;8m"
    program.expect(expected, "Click further down")
    # Over scrollback the wheel scrolls it. Back at the end it is the program's again.
    mouse.move(*at(shell, 3, 1))
    mouse.wheel(1)
    program.expect(expected, "Wheel over the scrollback")
    mouse.wheel(1)
    program.expect(expected + "\x1b[<65;4;2M" * 3, "Wheel at the end")


@test
def shift_wheel_scrolls_history(desk):
    """Shift keeps the wheel from a program, and changes nothing at a prompt."""
    app, mouse, [shell] = start(desk)
    show(app, "".join(f"{n}\n" for n in range(1, 301)))

    def line():
        with holding(desk, "shift"):
            mouse.click(*at(shell, 0, 4), count=3)
        return int(primary(desk))

    def turn(notches):
        with holding(desk, "shift"):
            mouse.wheel(notches)

    bottom = line()
    turn(-2)
    check(line() < bottom, "Shift+wheel did not scroll at the prompt")
    program = Capture(app, r"\e[?1000h\e[?1006h", r"\e[?1000l\e[?1006l")
    bottom = line()
    turn(-2)
    check(line() < bottom, "Shift+wheel did not scroll behind the program")
    turn(2)
    equal(line(), bottom, "Line after scrolling back down")
    equal(program.read(), "", "Events that reached the program")


@test
def hover_is_reported_after_a_drag(desk):
    """Returning to the cell where a drag began is motion like any other."""
    app, mouse, [shell] = start(desk)
    program = Capture(app, r"\e[?1003h\e[?1006h", r"\e[?1003l\e[?1006l")
    mouse.move(*at(shell, 10, 5))
    settle(desk)
    mouse.press()
    mouse.move(*at(shell, 20, 5))
    settle(desk)
    mouse.release()
    settle(desk)
    mouse.move(*at(shell, 10, 5))
    program.expect("\x1b[<35;11;6M\x1b[<0;11;6M\x1b[<32;21;6M\x1b[<0;21;6m\x1b[<35;11;6M",
                   "Drag away and hover back")


@test
def wheel_in_alternate_screen(desk):
    """Full-screen programs without mouse support get arrow keys from the wheel."""
    app, mouse, [shell] = start(desk)
    plain = Capture(app)
    mouse.move(*at(shell, 10, 10))
    mouse.wheel(-2)
    equal(plain.read(), "", "Input from the wheel on the normal screen")
    plain.stop()

    pager = Capture(app, r"\e[?1049h", r"\e[?1049l")
    mouse.wheel(-1)
    up = desk.until("arrow keys", pager.read)
    check(re.fullmatch(r"(\x1b[O\[]A)+", up), f"Keys for the wheel turned up: {up!r}")
    mouse.wheel(1)
    down = desk.until("more arrow keys", lambda: pager.read()[len(up):])
    check(re.fullmatch(r"(\x1b[O\[]B)+", down), f"Keys for the wheel turned down: {down!r}")
    near(len(down) / 3, len(up) / 3, "Keys for the same movement down")
    pager.stop()
    app.expect_shell(shell, where="back on the normal screen")


@test
def pointer_with_animations(desk):
    """With default motion, targets are where they should be once animations end."""
    app, mouse, shells = start(desk, "--tabs", "4", settings="# Defaults\n")
    full = shells[0].size()
    mouse.click(*OVERVIEW_BUTTON)
    settle(desk)
    mouse.click(*TILES[3])
    app.wait_selected(shells[3])
    app.expect_shell(shells[3], where="while enlarged")
    mouse.click(W / 2, H - 30)
    settle(desk)
    app.press("Escape")
    app.wait_selected(shells[0])
    settle(desk)
    mouse.click(*SPLIT_BUTTON)
    new = app.wait_shells(5)[4]
    app.wait_selected(new)
    settle(desk)
    mouse.drag((W * 0.65, BAR + HEADER / 2), (W * 0.25, H - 45))
    desk.until("panes to be stacked", lambda: new.size()[0] >= full[0] - 1)
    app.expect_shell(new, where="after moving below")


def tab_order(app, count):
    """The shells in tab order, by pane. Leaves the last tab selected."""
    found = []
    for n in range(1, count + 1):
        app.press(f"alt+{n}")
        settle(app.desk)
        found.append(int(app.main()["name"].split()[0].removeprefix("pane-")))
    return found


def strip_open(app, mouse, x):
    """Click where a preview would be and see whether the tab changes."""
    before = app.main()["name"]
    mouse.click(x, BAR + 40)
    return app.main()["name"] != before


@test
def drag_tab_below_the_bar(desk):
    """A tab dragged along the bar keeps its place when the pointer drifts below it."""
    for y in (50, 95):
        app, mouse, shells = start(desk, "--tabs", "4")
        mouse.drag(tab(1), (tab(4)[0], y), slowly=True)
        check(len(app.windows()) == 1, "The tab was torn off")
        equal(tab_order(app, 4), [2, 3, 4, 1], f"Order after a drop at y {y}")
        app.stop()
    app, mouse, shells = start(desk, "--tabs", "4")
    app.press("ctrl+shift+s")
    settle(desk)
    mouse.drag((80, BAR + 20), (235, BAR + 116), slowly=True)
    equal(tab_order(app, 4), [2, 3, 4, 1], "Order after drifting out of the sidebar")


@test
def flick_tab_past_the_last(desk):
    """Empty space after the last tab means the last place, even in one motion event."""
    app, mouse, shells = start(desk, "--tabs", "3")
    x = tab(3)[0] + 260
    with mouse.dragging(tab(1), tab(1)):
        mouse.burst((x, TABS), (x + 1, TABS))
    equal(tab_order(app, 3), [2, 3, 1], "Order after a flick past the last tab")


@test
def quick_clicks_where_the_bar_moves(desk):
    """The second of two quick clicks never acts as a double click on something new."""
    app, mouse, shells = start(desk, "--tabs", "2")
    mouse.click(*new_tab_button(2), count=2)
    three = app.wait_shells(3)[2]
    app.expect_shell(three, where="after two clicks on +")  # Not a rename field.
    mouse.click(*tab(2), count=2)  # On a tab a double click still renames.
    app.type("renamed", enter=True)
    app.expect_shell(shells[1], where="after renaming")
    app.stop()

    app, mouse, _ = start(desk, "--tabs", "10", trace=True)
    left, visible, each = full_bar()
    arrow = left + each * visible + 12, TABS
    for _ in range(10 - visible - 1):
        mouse.click(*arrow)
        time.sleep(DOUBLE_CLICK)
    _, since = app.wayland_events()
    mouse.click(*arrow, count=2)
    mouse.click(*arrow)
    time.sleep(0.2)
    asked = [e for e in app.wayland_events(since)[0] if "set_maximized" in e or "toplevel#" in e and ".move(" in e]
    equal(asked, [], "Window requests from clicks on an arrow at its end")


@test
def close_tab_button(desk):
    """Release on the same tab to close. A split asks once for the whole tab."""
    app, mouse, (one, two, three) = start(desk, "--tabs", "3")
    close = (TAB_START + TAB_WIDTH * 2 - 19, TABS)
    mouse.move(*close)
    settle(desk)
    mouse.drag(close, tab(2))
    app.expect_shell(one, where="after cancelling a close gesture")
    mouse.move(*close)
    settle(desk)
    mouse.click(*close)
    equal(app.wait_shells(2), [one, three], "Background tab closed")
    app.expect_shell(one, where="after closing a background tab")
    app.press("alt+2")
    app.wait_selected(three)
    app.run("sleep 60")
    settle(desk)
    app.press("alt+1")
    app.wait_selected(one)
    mouse.move(*close)
    settle(desk)
    mouse.click(*close)
    app.press("Escape")
    app.expect_shell(one, where="after cancelling the close of a running job")
    equal(app.shells(), [one, three], "Busy tab closed without confirmation")
    app.press("alt+2", "ctrl+shift+d")
    app.wait_shells(3)
    app.press("alt+1")
    app.wait_selected(one)
    for key in ("Escape", "Return"):
        mouse.move(*tab(2))
        settle(desk)
        mouse.move(*close)
        settle(desk)
        mouse.click(*close)
        equal(len(app.shells()), 3, "Split closed without confirmation")
        app.press(key)
    equal(app.wait_shells(1), [one], "Both panes of the split closed")
    app.expect_shell(one)


@test
def middle_click_a_background_tab(desk):
    """Closing another tab keeps the current one, unless its command needs a question."""
    app, mouse, shells = start(desk, "--tabs", "5")
    app.run("MARK=here")
    mouse.click(*tab(4), MIDDLE)
    equal(app.wait_shells(4), shells[:3] + shells[4:], "Shells left")
    app.expect_shell(shells[0], "here", "after closing tab 4")
    app.press("alt+3")
    app.wait_selected(shells[2])
    mouse.click(*tab(1), MIDDLE)
    app.wait_shells(3)
    app.expect_shell(shells[2], where="after closing a tab before it")
    app.press("alt+1")
    app.wait_selected(shells[1])
    app.run("sleep 60")
    settle(desk)
    time.sleep(0.4)
    app.press("alt+2")
    app.wait_selected(shells[2])
    mouse.click(*tab(1), MIDDLE)
    app.wait_selected(shells[1])
    equal(len(app.shells()), 3, "Shells while asking")


@test
def previews_after_a_new_tab(desk):
    """A tiny nudge after clicking + keeps the new terminal visible."""
    app, mouse, _ = start(desk, "--tabs", "4", settings="# defaults\n")
    x, y = new_tab_button(4)
    mouse.click(x, y)
    app.wait_selected(app.wait_shells(5)[4])
    settle(desk)
    mouse.move(x + 1, y)
    time.sleep(0.9)
    check(not strip_open(app, mouse, tab(2)[0]), "A small pointer tremor opened previews")
    mouse.move(*tab(3))
    time.sleep(0.9)
    check(strip_open(app, mouse, tab(2)[0]), "Deliberate hover no longer opened previews")


@test
def previews_do_not_cover_typing(desk):
    """Previews neither open after a click on a tab nor stay while typing or without a pointer."""
    app, mouse, shells = start(desk, "--tabs", "4", settings="# defaults\n")
    two = shells[1]
    mouse.move(700, 500)
    settle(desk)
    mouse.move(*tab(2))
    time.sleep(0.05)
    mouse.press()
    time.sleep(0.03)
    mouse.release()
    app.wait_selected(two)
    time.sleep(0.9)
    settle(desk)
    check(not strip_open(app, mouse, tab(4)[0]), "Previews opened after the click")
    # Hovering still opens them, and typing closes them.
    mouse.move(*tab(2))
    time.sleep(0.9)
    settle(desk)
    app.type("x")
    time.sleep(0.5)
    settle(desk)
    check(not strip_open(app, mouse, tab(4)[0]), "Previews stayed while typing")
    mouse.move(*tab(2))
    time.sleep(0.9)
    settle(desk)
    check(strip_open(app, mouse, tab(4)[0]), "Previews never opened")
    app.press("alt+2")
    app.wait_selected(two)

    desk.swaymsg(
        f"[pid={app.process.pid}] floating enable, resize set 1000 px 600 px, "
        "move absolute position 200 px 200 px"
    )
    desk.until("the window to float", lambda: (w := app.floating()) and w["rect"]["width"] == 1000)
    settle(desk)
    mouse.move(500, 500)
    settle(desk)
    mouse.move(500, 222)
    time.sleep(0.05)
    mouse.move(500, 100)
    time.sleep(1)
    settle(desk)
    # A press without an earlier move into the bar.
    each = min(194, (1000 - 165 - 123 - 46) / 4)
    mouse.move(200 + 165 + each * 3.4, 200 + BAR + 40)
    mouse.press()
    mouse.release()
    settle(desk)
    app.wait_selected(two)


@test
def selected_tab_stays_in_a_full_bar(desk):
    """An earlier shell that exits can't push the selected tab off the bar."""
    app, mouse, shells = start(desk, "--tabs", "16")
    app.press("alt+1")
    app.wait_selected(shells[0])
    app.run("while [ ! -e $MT_DIR/go ]; do sleep 0.05; done; exit")
    app.press("alt+9")
    app.wait_selected(shells[8])
    settle(desk)
    left, visible, each = full_bar()
    for _ in range(6):  # Tab 9 becomes the first that is visible.
        mouse.click(left + each * visible + 12, TABS)
        time.sleep(DOUBLE_CLICK)
    (app.dir / "go").touch()
    app.wait_shells(15)
    time.sleep(0.2)
    settle(desk)
    mouse.click(*slot(2))
    app.wait_selected(shells[9])  # So the first place still holds tab 9.
    mouse.click(*slot(1))
    app.wait_selected(shells[8])


if __name__ == "__main__":
    # Share the runner, its options and its failure reports with suite.py.
    suite.TESTS[:] = TESTS
    suite.__doc__ = __doc__
    try:
        sys.exit(suite.main())
    except KeyboardInterrupt:
        sys.exit(130)
    except RuntimeError as error:
        sys.exit(f"Could not run the tests: {error}")
