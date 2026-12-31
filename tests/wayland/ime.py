"""Input method tests for Multi Term on native Wayland.

A scripted input method (ime.c, built for each run in the private directory)
speaks input-method-v2 to the private headless Sway of harness.py, which relays
it to the app as text-input-v3. Commits are checked by the bytes that programs
receive. Only compositions are checked on the screen, because the app tells
nobody else about them, and only by whether pixels change and change back.

Tests named fcitx_* use the real Fcitx 5 with its own engines and grabbed keys,
on a private bus and home. They are skipped if it is not installed.
"""
import secrets
import shutil
import signal
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path

import pointer
import suite
from harness import HERE, check, equal
from pointer import Capture, H, W, at, cell, settle, start

TESTS = []
PROTOCOL = HERE / "input-method-unstable-v2.xml"
POPUP = (90, 40, 0xFF00FF)  # A color which the app does not use.
ENGINES = {"hangul": "libhangul.so", "pinyin": "libpinyin.so"}


def test(function):
    TESTS.append(function)
    return function


def unload(desk):
    """Stop the input method that an earlier test left. A seat can only have one."""
    if ime := getattr(desk, "ime", None):
        ime.stop()
        desk.ime = None


class Ime:
    def __init__(self, desk):
        self.desk = desk
        unload(desk)
        desk.ime = self
        self.program = desk.root / "ime-build/ime"
        if not self.program.exists():
            self._build()
        self.log = desk.root / f"ime-{secrets.token_hex(3)}.log"
        with open(self.log, "wb") as log:
            self.process = subprocess.Popen(
                [self.program, desk.display, str(desk.sway)],
                env=desk.env, cwd=desk.root, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=log, text=True, start_new_session=True,
            )
        desk.started.append(self.process)
        self._answer("start")

    def _build(self):
        missing = [t for t in pointer.BUILD_TOOLS if not shutil.which(t, path=self.desk.env["PATH"])]
        if missing:
            raise SystemExit(f"Missing required programs: {', '.join(missing)}")
        build, run = self.program.parent, self.desk.run
        build.mkdir(mode=0o700)
        run(["wayland-scanner", "client-header", PROTOCOL, build / "input-method.h"])
        run(["wayland-scanner", "private-code", PROTOCOL, build / "protocol.c"])
        flags = run(["pkg-config", "--cflags", "--libs", "wayland-client"]).decode().split()
        run(["gcc", "-O1", "-I", build, "-o", self.program, HERE / "ime.c", build / "protocol.c", *flags])

    def _answer(self, command):
        if self.process.stdout.readline() != "ok\n":
            raise RuntimeError(f"The input method failed at '{command}': {self.log.read_text()[-300:]}")

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        self._answer(command)

    def update(self, commit=None, preedit=None, cursor=None):
        """One atomic change. Without a preedit, it ends the composition."""
        if preedit is not None:
            data = preedit.encode()
            begin, end = cursor or (len(data), len(data))
            self.send(f"preedit {begin} {end} {data.hex() or '-'}")
        if commit is not None:
            self.send(f"string {commit.encode().hex() or '-'}")
        self.send("commit")

    def compose(self, text, cursor=None):
        self.update(preedit=text, cursor=cursor)

    def commit(self, text, **options):
        self.update(commit=text, **options)

    def cancel(self):
        self.update(preedit="")

    # What the compositor said

    def events(self):
        return self.log.read_text().splitlines()

    def active(self):
        """Whether the app wants text, by the last state that is complete."""
        state = False
        pending = None
        for event in self.events():
            if event in ("activate", "deactivate"):
                pending = event == "activate"
            elif event.startswith("done") and pending is not None:
                state, pending = pending, None
        return state

    def wait_active(self, active=True):
        self.desk.until(f"the input method to be {'on' if active else 'off'}", lambda: self.active() == active)
        settle(self.desk)
        equal(self.active(), active, "Whether the input method is on, once the app is idle")

    @contextmanager
    def expect_reset(self, what):
        """What is done inside must turn the input method off and on again."""
        before = len(self.events())
        yield
        self.desk.until(
            f"the input method to be reset by {what}",
            lambda: [e for e in self.events()[before:] if e.endswith("activate")][:2] == ["deactivate", "activate"],
        )
        self.wait_active()

    def stop(self):
        """End as if it had crashed, and wait until Sway has noticed."""
        self.process.kill()
        self.process.wait()
        self.desk.swaymsg("-t", "get_version")


def begin(desk, *args, **options):
    """The app with an active input method."""
    # Before the app, as in a session that starts one.
    ime = Ime(desk)
    app, mouse, shells = start(desk, *args, **options)
    mouse.move(W - 5, H - 5)
    ime.wait_active()
    return app, ime, shells


def pixels(desk, x=0, y=0, w=W, h=H):
    """The pixels of an area of the screen, once the app is idle."""
    settle(desk)
    data = desk.run(["grim", "-t", "ppm", "-g", f"{round(x)},{round(y)} {round(w)}x{round(h)}", "-"])
    return data[-round(w) * round(h) * 3:]


def difference(a, b, w=W):
    """The rectangle (x, y, right, bottom) in which two screens differ, or None."""
    rows = [i for i in range(len(a) // (w * 3)) if a[i * w * 3:(i + 1) * w * 3] != b[i * w * 3:(i + 1) * w * 3]]
    if not rows:
        return None
    columns = [
        i // 3
        for r in rows
        for i in range(w * 3)
        if a[r * w * 3 + i] != b[r * w * 3 + i]
    ]
    return min(columns), rows[0], max(columns) + 1, rows[-1] + 1


def tap(app, chord):
    """Press a chord as slowly as a person, so that the app draws before its release."""
    *mods, key = chord.split("+")
    args = [a for m in mods for a in ("-M", m)] + ["-P", key, "-s", "80", "-p", key]
    app._focused()
    app.desk.wtype(*args, "-s", "80", *[a for m in reversed(mods) for a in ("-m", m)])


@contextmanager
def frozen(app):
    """Let events pile up, so that the app finds all of them at once."""
    app.process.send_signal(signal.SIGSTOP)
    try:
        yield
    finally:
        app.process.send_signal(signal.SIGCONT)


def captures(app, shells):
    """Record the input of each tab. Ends in the first."""
    found = []
    for number, shell in enumerate(shells, 1):
        app.press(f"alt+{number}")
        app.wait_selected(shell)
        found.append(Capture(app))
    app.press("alt+1")
    app.wait_selected(shells[0])
    settle(app.desk)
    return found


# Tests -----------------------------------------------------------------------


@test
def compose_and_commit(desk):
    """Only commits reach the program, each once. A composition is only drawn."""
    app, ime, [shell] = begin(desk)
    program = Capture(app)
    empty = pixels(desk)
    ime.compose("にほん", cursor=(0, 9))
    clause = pixels(desk)
    x, y, right, bottom = difference(empty, clause)
    width, height = cell(shell)
    # `$ bash ...` is on the first line, so the cursor is at the start of the second.
    left, middle = at(shell, 0, 1, part=0)
    check(abs(x - left) <= 2 and right <= left + 8 * width, f"The composition is drawn at {x}-{right}")
    check(middle - height <= y and bottom <= middle + height, f"The composition is drawn at {y}-{bottom} down")
    ime.compose("にほん", cursor=(3, 3))
    check(difference(clause, pixels(desk)), "The cursor in the composition is not shown")
    equal(program.read(), "", "Input while composing")

    expected = "日本"
    ime.commit("日本")
    program.expect(expected, "Commit after a composition")
    equal(difference(empty, pixels(desk)), None, "What is left of the composition")

    # A commit with the next composition, as when typing on after a word.
    ime.compose("ni")
    ime.commit("你", preedit="h")
    program.expect(expected := expected + "你", "Commit with a new composition")
    check(difference(empty, pixels(desk)), "The new composition is not shown")
    ime.commit("好")
    ime.commit("🙂é")
    # GPUI handles single ASCII characters as keys.
    for text in ("a", "a", " ", "é", "~"):
        ime.commit(text)
    program.expect(expected := expected + "好🙂éaa é~", "Commits without a composition")
    ime.commit("x\ny")
    ime.commit("\n")
    program.expect(expected + "x\ry\r".replace("\r", "\n"), "Line breaks as Enter, which the tty translates")
    equal(difference(empty, pixels(desk)), None, "What is left on the screen")
    program.stop()
    app.expect_shell(shell, where="after composing")


@test
def cancel_composition(desk):
    """A cancelled composition leaves nothing in the program or on the screen."""
    app, ime, [shell] = begin(desk)
    program = Capture(app)
    empty = pixels(desk)
    for cancel in (ime.cancel, ime.update):
        ime.compose("ㅎ")
        ime.compose("한")
        check(difference(empty, pixels(desk)), "The composition is not shown")
        cancel()
        equal(difference(empty, pixels(desk)), None, "What is left of the cancelled composition")
    app.type("k")
    program.expect("k", "Typing after a cancelled composition")
    program.stop()
    app.expect_shell(shell, where="after cancelling")


@test
def switch_tab_while_composing(desk):
    """A composition is dropped with its tab's focus, and later text goes to the new tab."""
    app, ime, shells = begin(desk, "--tabs", "2")
    one, two = captures(app, shells)
    ime.compose("にほん")
    with ime.expect_reset("a tab switch"):
        tap(app, "alt+2")
    app.wait_selected(shells[1])
    after = pixels(desk)
    ime.commit("二")
    two.expect("二", "Commit after the switch")
    equal(difference(after, pixels(desk)), None, "Change of a program that echoes nothing")
    app.press("alt+1")
    app.wait_selected(shells[0])
    settle(desk)
    check(ime.active(), "The input method is off after a switch without a composition")
    ime.commit("一")
    one.expect("一", "Commit after switching back")
    equal(two.read(), "二", "Input of the second tab")


def late_commit(desk, text):
    app, ime, shells = begin(desk, "--tabs", "2")
    one, two = captures(app, shells)
    ime.compose("にほん")
    settle(desk)
    with frozen(app):
        desk.wtype(*app.chords("alt+2"))
        ime.commit(text)
    app.wait_selected(shells[1])
    ime.wait_active()
    equal((one.read(), two.read()), ("", ""), f"Input of both tabs after a late commit of {text!r}")
    ime.commit("二")
    two.expect("二", "Commit after the late one")


@test
def late_commit_after_switch(desk):
    """Text composed for one tab, committed as the focus moves, must not reach another."""
    late_commit(desk, "日本")


@test
def late_ascii_commit_after_switch(desk):
    """The same for one ASCII character, which GPUI handles as a key."""
    late_commit(desk, "x")


@test
def switch_window_while_composing(desk):
    """Popping out and moving between native windows drops the composition."""
    app, ime, shells = begin(desk, "--tabs", "2")
    one, two = captures(app, shells)
    ime.compose("にほん")
    app.press("ctrl+alt+Return")
    floating = app.wait_floating()
    ime.wait_active()
    ime.commit("浮")
    one.expect("浮", "Commit in the floating window")

    ime.compose("ni")
    settle(desk)
    main = app.main()
    desk.swaymsg(f"[con_id={main['id']}] focus")
    app.wait_main()
    app.press("alt+2")
    app.wait_selected(shells[1])
    ime.wait_active()
    ime.commit("主")
    two.expect("主", "Commit in the main window")
    before = pixels(desk)
    ime.compose("ni")
    check(difference(before, pixels(desk)), "The composition is not shown in the main window")
    desk.swaymsg(f"[con_id={floating['id']}] focus")
    app.wait_floating()
    ime.wait_active()
    ime.commit("回")
    one.expect("浮回", "Commit back in the floating window")
    equal(two.read(), "主", "Input of the other window")


@test
def commit_after_exit_in_copy_mode(desk):
    """Composed text is held as keys are, until the notice is dismissed."""
    app, ime, (one, two) = begin(desk, "--tabs", "2")
    program = Capture(app)
    app.press("alt+2")
    app.wait_selected(two)
    app.press("ctrl+shift+m")
    ime.wait_active(False)
    suite.end_shell(desk, two)
    app.wait_selected(one)
    time.sleep(0.2)
    ime.commit("你好")
    time.sleep(0.2)
    equal(program.read(), "", "Input of the terminal that came to the front")
    app.press("Escape")
    ime.wait_active()
    ime.commit("你")
    program.expect("你", "Commit after dismissing the notice")
    program.stop()


@test
def copy_mode_refuses_text(desk):
    """Copy mode ends the composition and turns the input method off until it ends."""
    app, ime, [shell] = begin(desk)
    program = Capture(app)
    ime.compose("にほん")
    app.press("ctrl+shift+m")
    ime.wait_active(False)
    copy = pixels(desk)
    ime.compose("ni")
    ime.commit("你好")
    equal(difference(copy, pixels(desk)), None, "Change in copy mode by an inactive input method")
    app.press("Escape")
    ime.wait_active()
    equal(program.read(), "", "Input around copy mode")
    ime.compose("ni")
    ime.commit("你")
    program.expect("你", "Commit after copy mode")
    program.stop()
    app.expect_shell(shell, where="after copy mode")


def late_copy_mode_commit(desk, text):
    app, ime, [shell] = begin(desk)
    program = Capture(app)
    ime.compose("に")
    settle(desk)
    with frozen(app):
        desk.wtype(*app.chords("ctrl+shift+m"))
        ime.commit(text)
    settle(desk)
    ime.wait_active(False)
    equal(program.read(), "", "Input after entering copy mode")
    app.press("Escape")
    ime.wait_active()
    program.stop()
    app.expect_shell(shell, where="after copy mode")


@test
def late_commit_in_copy_mode(desk):
    """Text committed as copy mode starts is dropped."""
    late_copy_mode_commit(desk, "日本")


@test
def late_ascii_commit_in_copy_mode(desk):
    """One ASCII character committed as copy mode starts must not act as its key."""
    late_copy_mode_commit(desk, "q")


@test
def compose_in_find(desk):
    """The find bar takes composed text for its own, and the shell gets none of it."""
    app, ime, [shell] = begin(desk)
    app.run("MARK=find; clear; echo 東京 大阪 ready; echo done > $MT_DIR/ready")
    app.wait_file("ready")
    ime.compose("にほん")
    with ime.expect_reset("the find bar"):
        tap(app, "ctrl+shift+f")
    opened = pixels(desk)
    ime.compose("おおさか")
    x, y, right, bottom = difference(opened, pixels(desk))
    check(bottom <= pointer.BAR and right - x < 200, f"Composing in Find covered the terminal at {x, y, right, bottom}")
    ime.cancel()
    equal(difference(opened, pixels(desk)), None, "What is left of the composition in the find bar")
    ime.compose("おおさか")
    ime.commit("大阪")
    settle(desk)
    app.press("ctrl+shift+c")
    desk.until("the match to be copied", lambda: desk.clipboard() == "大阪")
    # One ASCII character arrives as a key.
    app.press("ctrl+a")
    ime.commit("r")
    app.type("eady")
    app.press("ctrl+shift+c")
    desk.until("the ASCII match to be copied", lambda: desk.clipboard() == "ready")
    with ime.expect_reset("closing the find bar"):
        ime.compose("す")
        settle(desk)
        tap(app, "Escape")
    app.expect_shell(shell, "find", "after composing in the find bar")


@test
def compose_in_commands(desk):
    """Composition stays in the palette and its committed query picks the command."""
    app, ime, [shell] = begin(desk)
    program = Capture(app)
    before = shell.size()
    app.press("F1")
    opened = pixels(desk)
    ime.compose("コマンド")
    change = difference(opened, pixels(desk))
    check(change is not None, "Preedit is missing from command search")
    x, y, right, bottom = change
    check(bottom - y < 40 and right - x < 230 and W // 4 < x < W // 2 and y < H // 3,
          f"The composition should fit in the command query, got {change}")
    ime.cancel()
    equal(difference(opened, pixels(desk)), None, "Clearing the composition restores the field")
    ime.commit("split down")
    settle(desk)
    app.press("Return")
    app.wait_shells(2)
    desk.until("both rows in a split", lambda: shell.size()[1] < before[1])
    app.press("ctrl+alt+Up")
    program.expect("", "Command search must leave the terminal alone")
    program.stop()


@test
def quick_shortcut_while_composing(desk):
    """A shortcut resets the input method even if it is released before the next frame."""
    app, ime, _ = begin(desk)
    for _ in range(3):
        ime.compose("にほん")
        settle(desk)
        with ime.expect_reset("a quick shortcut"):
            with frozen(app):
                desk.wtype(*app.chords("ctrl+shift+f"))
        app.press("Escape")
        ime.wait_active()


@test
def find_from_copy_mode(desk):
    """Copy mode has no text input, but its find bar does."""
    app, ime, [shell] = begin(desk)
    app.run("clear; echo 東京 大阪; echo ready > $MT_DIR/ready")
    app.wait_file("ready")
    app.press("ctrl+shift+m")
    ime.wait_active(False)
    app.press("ctrl+shift+f")
    ime.wait_active()
    ime.compose("とうきょう")
    ime.commit("東京")
    settle(desk)
    app.press("ctrl+shift+c")
    desk.until("the match to be copied", lambda: desk.clipboard() == "東京")
    app.press("Escape")
    settle(desk)
    if not ime.active():
        app.press("Escape")
    ime.wait_active()
    app.expect_shell(shell, where="after finding from copy mode")


@test
def overview_refuses_text(desk):
    """The overview is driven by keys, so it has no text input."""
    app, ime, shells = begin(desk, "--tabs", "2")
    one, two = captures(app, shells)
    ime.compose("にほん")
    app.press("ctrl+shift+o")
    ime.wait_active(False)
    app.press("Escape")
    ime.wait_active()
    ime.commit("一")
    one.expect("一", "Commit after the overview")
    equal(two.read(), "", "Input of the other tab")


@test
def dead_keys(desk):
    """Accents compose without an input method, and with one that takes no keys."""
    unload(desk)
    app, _, _ = start(desk)
    program = Capture(app)
    empty = pixels(desk)
    expected = ""
    for ime in (None, Ime):
        if ime:
            ime(desk).wait_active()
        # One keyboard for both, as a new one starts over with its own keymap.
        keys = desk.spawn([desk.tools["wtype"], "-s", "200", "-k", "dead_acute", "-s", "1500", "-k", "e"])
        desk.until("the accent to be shown", lambda: difference(empty, pixels(desk)))
        check(keys.poll() is None, "This computer is too slow to look at the accent")
        equal(program.read(), expected, "Input after the accent")
        keys.wait(desk.timeout)
        expected += "é"
        program.expect(expected, "The accented letter")
        equal(difference(empty, pixels(desk)), None, "What is left of the accent")


@test
def input_method_restarts(desk):
    """A composition ends with its input method, and a new one works at once."""
    app, ime, [shell] = begin(desk)
    program = Capture(app)
    empty = pixels(desk)
    ime.compose("にほん")
    check(difference(empty, pixels(desk)), "The composition is not shown")
    ime.stop()
    time.sleep(0.2)
    equal(difference(empty, pixels(desk)), None, "What is left of the composition")
    app.type("k")
    program.expect("k", "Typing without an input method")
    ime = Ime(desk)
    ime.wait_active()
    ime.compose("ni")
    ime.commit("你")
    program.expect("k你", "Commit by the new input method")


@test
def input_method_starts_later(desk):
    """An input method that starts after the app works without moving the focus."""
    unload(desk)
    app, _, _ = start(desk)
    program = Capture(app)
    ime = Ime(desk)
    ime.wait_active()
    ime.compose("ni")
    ime.commit("你")
    program.expect("你", "Commit by an input method that started later")


@test
def keyboard_replug(desk):
    """The input method works again after the only keyboard was away, as with a KVM switch."""
    app, ime, _ = begin(desk)
    program = Capture(app)
    desk.keyboard.kill()
    desk.keyboard.wait()
    desk.until("no keyboards", lambda: not desk.keyboards())
    settle(desk)
    desk.keyboard = None
    desk.attach_keyboard()
    ime.wait_active()
    ime.compose("ni")
    ime.commit("你")
    program.expect("你", "Commit with the new keyboard")


@test
def mouse_hotplug(desk):
    """Plugging in the seat's only mouse must not turn the input method off."""
    ime = Ime(desk)
    if hasattr(desk, "mouse"):
        desk.mouse.process.kill()
        desk.mouse.process.wait()
        del desk.mouse
        shutil.rmtree(desk.root / "pointer-build")
    app = desk.app()
    app.launch()
    ime.wait_active()
    program = Capture(app)
    ime.compose("ni")
    desk.mouse = pointer.Mouse(desk)
    time.sleep(0.3)
    settle(desk)
    check(ime.active(), "The input method is off after a mouse was plugged in")
    ime.compose("ni")
    ime.commit("你")
    program.expect("你", "Commit after a mouse was plugged in")


@test
def click_while_composing(desk):
    """A click ends the composition without typing it, and the next one works."""
    app, ime, [shell] = begin(desk)
    program = Capture(app)
    ime.compose("にほん")
    with ime.expect_reset("a click"):
        desk.mouse.click(*at(shell, 30, 10))
        desk.mouse.move(W - 5, H - 5)
    equal(program.read(), "", "Input after a click")
    ime.compose("ni")
    ime.commit("你")
    program.expect("你", "Commit after a click")


@test
def candidate_window_follows_the_cursor(desk):
    """The candidate window opens at the cursor, and moves with it."""
    app, ime, [shell] = begin(desk)
    w, h, color = POPUP

    def popup():
        data = pixels(desk)
        i = data.find(color.to_bytes(3, "big") * w)
        return i >= 0 and (i // 3 % W, i // 3 // W)

    ime.send(f"popup {w} {h} {color:x}")
    ime.compose("ni")
    width, height = cell(shell)
    for column, row in ((2, 0), (40, 12)):
        if row:
            ime.cancel()
            app.run(f"printf '\\e[{row + 1};{column - 1}H'")
            settle(desk)
            ime.compose("ni")
        x, y = at(shell, column, row, part=0)
        y += height / 2
        found = desk.until("the candidate window", popup)
        check(abs(found[0] - x) <= width and 0 <= found[1] - y + 1 <= height,
              f"The candidate window is at {found}, not at {round(x), round(y)}")


@test
def composed_text_in_kitty_mode(desk):
    """Programs that ask for associated text get commits in that form."""
    app, ime, _ = begin(desk)
    program = Capture(app, r"\e[>31u", r"\e[<u")
    ime.compose("ni")
    ime.commit("你好")
    program.expect("\x1b[0;1;20320:22909u", "Commit as an escape code")


def fcitx(desk, engine):
    """Start the real Fcitx 5 with one engine. Its keyboard grab gets all keys from then on."""
    config = desk.dirs["config"] / "fcitx5"
    config.mkdir(exist_ok=True)
    (config / "profile").write_text(
        f"[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM={engine}\n\n"
        f"[Groups/0/Items/0]\nName={engine}\nLayout=\n\n[GroupOrder]\n0=Default\n"
    )
    log = f"fcitx-{secrets.token_hex(3)}.log"
    # Only these addons: none that use the network, the clipboard or a desktop.
    addons = f"wayland,waylandim,keyboard,punctuation,{engine}"
    desk.ime = Fcitx(desk, desk.spawn(["fcitx5", "--disable", "all", "--enable", addons], log=log))
    # It loads an engine when a text input first needs it.
    desk.until(f"Fcitx to use {engine}", lambda: f"Loaded addon {engine}" in (desk.root / log).read_text())
    time.sleep(0.3)
    settle(desk)


class Fcitx:
    def __init__(self, desk, process):
        self.desk, self.process = desk, process

    stop = Ime.stop


@test
def fcitx_pinyin(desk):
    """Compose, choose, cancel and switch tabs with a real engine that holds its composition."""
    unload(desk)
    app, _, shells = start(desk, "--tabs", "2")
    one, two = captures(app, shells)
    fcitx(desk, "pinyin")
    empty = pixels(desk)
    app.type("nihao")
    check(difference(empty, pixels(desk)), "The composition is not shown")
    equal(one.read(), "", "Input while composing")
    app.type(" ")
    one.expect("你好", "The first candidate")
    app.type("nihao")
    app.press("Escape")
    equal(difference(empty, pixels(desk)), None, "What is left after Escape")
    equal(one.read(), "你好", "Input after Escape")
    app.type("nihao")
    tap(app, "alt+2")
    app.wait_selected(shells[1])
    settle(desk)
    app.type(" ")
    two.expect(" ", "Space in the second tab, where nothing was composed")
    equal(one.read(), "你好", "Input of the first tab after leaving it")


@test
def fcitx_hangul(desk):
    """Compose with a real engine that commits as it goes, around copy mode and the find bar."""
    unload(desk)
    app, _, _ = start(desk)
    program = Capture(app)
    fcitx(desk, "hangul")
    empty = pixels(desk)
    app.type("gks")
    check(difference(empty, pixels(desk)), "The composition is not shown")
    equal(program.read(), "", "Input while composing")
    app.type("rmf")
    program.expect("한", "The finished syllable")
    app.press("BackSpace", "BackSpace", "BackSpace")
    equal(difference(empty, pixels(desk)), None, "What is left of the deleted syllable")
    tap(app, "ctrl+shift+m")
    settle(desk)
    # In copy mode these are its keys, and the last one leaves it.
    app.type("jkq")
    settle(desk)
    equal(program.read(), "한", "Input around copy mode")
    tap(app, "ctrl+shift+f")
    settle(desk)
    app.type("gksrmf ")
    settle(desk)
    tap(app, "Escape")
    settle(desk)
    equal(program.read(), "한", "Input around the find bar")
    app.type("rmf ")
    program.expect("한글 ", "Input after the find bar")


if __name__ == "__main__":
    if missing := [e for e, library in ENGINES.items() if not Path("/usr/lib/fcitx5", library).exists()]:
        TESTS = [t for t in TESTS if not any(e in t.__name__ for e in missing)]
        print(f"Skipped, because these Fcitx 5 engines are not installed: {', '.join(missing)}")
    suite.TESTS[:] = TESTS
    suite.__doc__ = __doc__
    try:
        sys.exit(suite.main())
    except KeyboardInterrupt:
        sys.exit(130)
    except RuntimeError as error:
        sys.exit(f"Could not run the tests: {error}")
