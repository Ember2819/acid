"""Integration tests for Acid on native Wayland.

Each test starts its own randomly named session in a private headless Sway (see
harness.py), types with a virtual keyboard, and checks facts that do not depend
on rendering: files written by the shells, their kernel terminal sizes, process
identity, and the compositor's window tree.
"""
import argparse
import json
import os
import resource
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import traceback
import tomllib
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

from harness import Desktop, Process, check, descendants, equal, proc_stat

DEFAULT_BINARY = Path(__file__).resolve().parents[2] / "target/debug/acid"
TESTS = []


def test(function):
    TESTS.append(function)
    return function


def sizes(shells):
    return [s.size() for s in shells]


@test
def tabs_keep_their_shells(desk):
    """New, next, previous and numbered tabs each reach their own unchanged shell."""
    app = desk.app()
    [one] = app.launch()
    work = desk.dirs["home"] / "work dir"
    work.mkdir(exist_ok=True)
    app.run("cd 'work dir'; MARK=one")
    app.expect_shell(one, "one", "at startup")

    app.press("ctrl+shift+t")
    _, two = app.wait_shells(2)
    app.wait_selected(two)
    app.run("MARK=two")
    info = app.expect_shell(two, "two", "after opening tab 2")
    equal(info["cwd"], str(work), "Directory inherited by a new tab")

    app.press("ctrl+shift+t")
    _, _, three = app.wait_shells(3)
    app.wait_selected(three)
    app.run("MARK=three")
    equal(len({s.pid for s in (one, two, three)}), 3, "Distinct shells")

    app.press("alt+1")
    app.expect_shell(one, "one", "after Alt+1")
    app.press("ctrl+Tab")
    app.expect_shell(two, "two", "after Ctrl+Tab")
    app.press("ctrl+shift+Tab", "ctrl+shift+Tab")
    app.expect_shell(three, "three", "after going back past the first tab")

    # An idle shell closes without a question, and only that one.
    app.press("alt+2", "ctrl+shift+w")
    equal(app.wait_shells(2), [one, three], "Shells left after closing tab 2")
    app.press("alt+1")
    app.expect_shell(one, "one", "after closing tab 2")
    app.press("alt+2")
    app.expect_shell(three, "three", "in the renumbered tab 2")


@test
def keys_without_echo_do_not_repaint_the_previous_screen(desk):
    """A program can take input silently and display a result later."""
    with patch.dict(desk.env, MULTI_TERM_TRACE_FRAMES="1"):
        app = desk.app()
    [shell] = app.launch()
    keys = "silentinput"
    app.run(f'echo ready > "$MT_DIR/ready"; IFS= read -rsn {len(keys)} keys; '
            'printf %s "$keys" > "$MT_DIR/input"; IFS= read -rsn 1')
    app.wait_file("ready")
    time.sleep(0.3)  # Allow startup and process name updates to settle.

    def frames():
        return sum(line.startswith(b"frame ") for line in (desk.root / app.log).read_bytes().splitlines())

    before = frames()
    desk.wtype("-d", "25", keys)
    equal(app.wait_file("input"), keys, "Keys received by the silent program")
    # Allow an unrelated refresh, but never a fresh frame per silent key.
    count = frames() - before
    check(count <= 1, f"{count} frames while typing {len(keys)} keys without echo")
    before = frames()
    shell.emit("result")
    desk.until("a frame for the result", lambda: frames() > before)


@test
def overview_and_lift(desk):
    """The overview selects without typing or resizing. A lifted terminal is usable."""
    app = desk.app("--tabs", "3")
    one, two, three = app.launch()
    # A background tab gets its real size when first shown.
    for shell, key in ((two, "alt+2"), (three, "alt+3"), (one, "alt+1")):
        app.press(key)
        app.wait_selected(shell)
    desk.until("all tabs to have the same size", lambda: len(set(sizes([one, two, three]))) == 1)
    before = sizes([one, two, three])

    app.press("ctrl+shift+o", "Tab")
    app.wait_selected(two)
    # Typing here filters terminals. It must not reach a shell.
    app.type("rec leaked", enter=False)
    app.press("Escape")
    app.wait_selected(two)
    equal(sizes([one, two, three]), before, "Terminal sizes in the overview")

    app.press("space")
    desk.until("the lifted terminal to shrink", lambda: two.size() < before[1])
    app.run("MARK=lifted")
    app.expect_shell(two, "lifted", "while lifted")
    equal([one.size(), three.size()], [before[0], before[2]], "Sizes of the terminals behind it")

    # Back to the grid, across to the next terminal, and open it as a tab.
    app.press("Escape", "Tab")
    app.wait_selected(three)
    app.press("Return")
    app.expect_shell(three, where="after opening a tab from the overview")
    app.press("alt+2")
    app.expect_shell(two, "lifted", "in its tab after being lifted")
    desk.until("the lifted terminal to regain its size", lambda: two.size() == before[1])
    check(app.file("rec-leaked") is None, "Text typed in the overview ran in a shell")


@test
def overview_neighbor_after_close(desk):
    """Closing a tile or its lift keeps the selection in the same part of the grid."""
    app = desk.app("--tabs", "5")
    first, second, third, fourth, fifth = app.launch()
    app.press("ctrl+shift+o", "Tab", "Tab")
    app.wait_selected(third)
    app.press("ctrl+shift+w")
    app.wait_selected(fourth)
    app.press("space")
    app.run("exit")
    app.wait_selected(fifth)
    app.press("ctrl+shift+w")
    app.wait_selected(second)
    equal(app.wait_shells(2), [first, second], "Shells left after closing neighbors")
    app.press("Return")
    app.expect_shell(second, where="after closing the last tile")


@test
def overview_filter(desk):
    """Narrow the grid, open a multi-word title and pop out a numbered match."""
    app = desk.app("--tabs", "3")
    one, two, three = app.launch()
    app.press("alt+2")
    app.wait_selected(two)
    app.run("printf '\\033]2;Build server\\007'; MARK=build; echo ready > $MT_DIR/set")
    app.wait_file("set")
    app.press("alt+1")
    app.wait_selected(one)
    before = sizes([one, two, three])
    app.press("ctrl+shift+o")
    app.type("build server")
    desk.until("a live filtered result", lambda: app.main()["name"].startswith("Build server "))
    equal(sizes([one, two, three]), before, "Filtering must keep PTY sizes")
    app.press("Return")
    app.expect_shell(two, "build", "in the only matching terminal")

    # A missing result must keep the search active and the shell protected.
    app.press("ctrl+shift+o", "ctrl+shift+k")
    app.type("rec leaked", enter=True)
    app.press("ctrl+a")
    app.type("#3")
    app.press("ctrl+alt+Return")
    app.wait_floating()
    app.expect_shell(three, where="in the numbered result's pop-out")
    app.press("ctrl+alt+Return")
    app.wait_main()
    app.expect_shell(three, where="after docking the filtered result")
    check(app.file("rec-leaked") is None, "An unmatched query ran in a shell")
    app.press("ctrl+shift+o", "ctrl+shift+k")
    app.type("#1")
    app.press("ctrl+shift+space")
    app.expect_shell(one, where="after enlarging a filtered preview")
    # A lift owns its own input and can open another editor. Returning to the
    # grid restores the old query. Tab in this one-result grid must stay put.
    app.press("ctrl+shift+f")
    app.type("some search")
    app.press("Escape", "Escape", "Tab", "Return")
    app.expect_shell(one, where="after inspecting the only filtered match")


@test
def filter_rechecks_after_inspecting_a_terminal(desk):
    """A title can change while the terminal is lifted above its matches."""
    app = desk.app("--tabs", "3")
    one, two, three = app.launch()
    for tab, shell in ((1, one), (3, three)):
        app.press(f"alt+{tab}")
        app.wait_selected(shell)
        app.run(f"printf '\\033]2;Workroom {tab}\\007'")
        desk.until("a workroom title", lambda: app.main()["name"].startswith(f"Workroom {tab} "))
    app.press("alt+2")
    app.wait_selected(two)
    app.press("ctrl+shift+o")
    app.type("workroom")
    desk.until("first result", lambda: app.main()["name"].startswith("Workroom 1 "))
    app.press("ctrl+shift+space")
    app.run("printf '\\033]2;Closed\\007'; MARK=finished")
    desk.until("updated title in the lift", lambda: app.main()["name"].startswith("Closed "))
    app.press("Escape")
    desk.until("only remaining result", lambda: app.main()["name"].startswith("Workroom 3 "))
    app.press("Return")
    app.expect_shell(three, where="after a lifted pane stopped matching")
    app.press("alt+1")
    app.expect_shell(one, "finished", "the previous result is still running")


@test
def named_split_search(desk):
    """Both forms of Go To can target a specific shell in a renamed split."""
    app = desk.app("--tabs", "2")
    left, other = app.launch()
    app.press("ctrl+shift+r")
    app.type("Build farm", enter=True)
    app.press("ctrl+shift+d")
    _, _, right = app.wait_shells(3)
    app.wait_selected(right)
    split = sizes([left, right])

    app.press("ctrl+shift+k")
    app.type("#01.1", enter=True)
    app.wait_selected(left)
    app.press("ctrl+shift+o")
    app.type("#1.2", enter=True)
    app.wait_selected(right)
    app.press("alt+2")
    app.wait_selected(other)
    app.press("ctrl+shift+k")
    app.type("build farm", enter=True)
    app.wait_selected(left)
    app.press("ctrl+shift+k")
    app.type(f"pane-{right.pane}", enter=True)
    app.wait_selected(right)
    desk.until("the original split dimensions", lambda: sizes([left, right]) == split)

    # After a split moves into its own tab it no longer has a dotted address.
    app.press("ctrl+shift+y")
    app.wait_selected(right)
    app.press("ctrl+shift+k")
    app.type("#1.2", enter=True)
    app.press("ctrl+a")
    app.type("#1", enter=True)
    app.expect_shell(left, where="after moving the other pane away")


@test
def overview_recalls_detached_terminals(desk):
    """Reopen a floating pane here, keeping its job and the very first typed key."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("alt+2")
    app.wait_selected(two)
    app.run("MARK=second; count job &")
    app.wait_progress("job")
    app.press("ctrl+shift+o")
    for attempt, keys in enumerate([("space",), ("Return",), ("ctrl+shift+space",)]):
        app.press("ctrl+alt+Return")
        app.wait_floating()
        app.expect_shell(two, "second", "in its own window")
        desk.swaymsg(f"[con_id={app.main()['id']}] focus")
        desk.until("main overview to regain focus", lambda: app.main()["focused"])
        if attempt == 2:
            app.type("#2")
        # Send the command together with the shortcut to expose any lost key.
        desk.wtype(*app.chords(*keys), f"rec bring{attempt}", "-k", "Return")
        desk.until("shell to return to this window", lambda: not app.floating())
        equal(app.wait_file(f"rec-bring{attempt}").splitlines()[0], f"pid={two.pid}", "First key and shell")
        app.expect_shell(two, "second", "in the original tab or lifted view")
        app.wait_progress("job")
        if attempt == 0:
            app.press("Escape")
        elif attempt == 1:
            app.press("ctrl+shift+o")
    equal(app.shells(), [one, two], "Recall started new shells")


@test
def search_and_switch_recall_a_floating_pane(desk):
    """Explicit jumps bring a pane here. Cycling past it leaves its window alone."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("alt+2")
    app.wait_selected(two)
    app.run("MARK=second; seq -f 'match-%04g' 300; count job &")
    app.wait_progress("job")
    for history in (False, True):
        app.press("ctrl+alt+Return")
        app.wait_floating()
        app.expect_shell(two, "second", "in the native window")
        desk.swaymsg(f"[con_id={app.main()['id']}] focus")
        desk.until("focused main window", lambda: app.main()["focused"])
        app.press("ctrl+Page_Up")
        app.wait_selected(one)
        app.press("ctrl+Page_Down")
        app.wait_selected(two)
        app.press("ctrl+Page_Down")
        app.wait_selected(one)
        check(app.floating(), "Cycling tabs closed a pop-out")
        if history:
            app.press("ctrl+shift+h")
            app.type("match-0243", enter=True)
        else:
            app.press("ctrl+shift+k")
            app.type("#2", enter=True)
        desk.until("pane returned to its tab", lambda: not app.floating())
        app.wait_selected(two)
        if history:
            app.press("ctrl+shift+c")
            desk.until("copied hit after reflow", lambda: desk.clipboard() == "match-0243")
            app.press("Escape")
        app.expect_shell(two, "second")
        app.wait_progress("job")
        equal(app.shells(), [one, two], "Recall changed shells")


@test
def native_popout_and_dock(desk):
    """Ctrl+Alt+Enter moves a running shell to a floating window and back."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("alt+2")
    app.wait_selected(two)
    app.run("MARK=popped; count job &")
    app.wait_progress("job")
    docked = two.size()

    app.press("ctrl+alt+Return")
    window = app.wait_floating()
    check(app.main(), "The main window disappeared")
    equal(len(app.windows()), 2, "Windows after popping out")
    app.wait_selected(two)
    app.expect_shell(two, "popped", "in the floating window")
    desk.until("the terminal to fit its window", lambda: two.size() != docked)
    app.wait_progress("job")

    app.press("ctrl+alt+Return")
    desk.until("the floating window to close", lambda: not app.floating())
    app.wait_main()
    app.wait_selected(two)
    app.expect_shell(two, "popped", "after docking")
    desk.until("the docked terminal to regain its size", lambda: two.size() == docked)

    # Closing the native window docks too. It must not end the shell.
    app.press("ctrl+alt+Return")
    again = app.wait_floating()
    check(again["id"] != window["id"], "Expected a new window")
    desk.swaymsg(f"[con_id={again['id']}] kill")
    desk.until("the floating window to close", lambda: not app.floating())
    app.wait_main()
    app.wait_selected(two)
    app.expect_shell(two, "popped", "after closing the floating window")
    app.wait_progress("job")
    app.press("alt+1")
    app.expect_shell(one, where="in the tab that was never popped out")


@contextmanager
def second_output(desk, mode, scale):
    """Another monitor to the right of the first, unplugged at the end."""
    names = lambda: {o["name"] for o in desk.swaymsg("-t", "get_outputs")}
    before = names()
    desk.swaymsg("create_output")
    [name] = desk.until("the second output", lambda: names() - before)
    try:
        desk.swaymsg(f"output {name} resolution {mode} scale {scale} position 1400 0")
        yield name
    finally:
        desk.swaymsg(f"output {name} unplug")
        desk.until("the second output to go", lambda: names() == before)


@test
def dock_from_another_output(desk):
    """Docking takes the keyboard back to the main window, not to what is next to the pop-out."""

    def move_away(window, output):
        desk.swaymsg(f"[con_id={window['id']}] move container to output {output}")
        desk.swaymsg(f"[con_id={window['id']}] focus")
        app.wait_floating()

    def dock():
        app.press("ctrl+alt+Return")
        desk.until("the floating window to close", lambda: not app.floating())
        app.wait_main()
        app.wait_selected(two)

    # Sway only marks the window as urgent by default. Omarchy allows this in Hyprland.
    desk.swaymsg("focus_on_window_activation focus")
    try:
        with second_output(desk, "2560x1600", 2) as output:
            app = desk.app("--tabs", "2")
            one, two = app.launch()
            app.press("alt+2")
            app.wait_selected(two)
            app.run("MARK=popped")
            docked = two.size()

            app.press("ctrl+alt+Return")
            window = app.wait_floating()
            desk.until("the terminal to fit its window", lambda: two.size() != docked)
            floating = two.size()
            move_away(window, output)
            app.expect_shell(two, "popped", "on the other output")
            equal(two.size(), floating, "Terminal size at another whole scale")
            dock()
            app.expect_shell(two, "popped", "after docking from the other output")
            desk.until("the docked terminal to regain its size", lambda: two.size() == docked)

            # The main window has moved on to another tab in the meantime.
            app.press("ctrl+alt+Return")
            window = app.wait_floating()
            desk.swaymsg(f"[con_id={app.main()['id']}] focus")
            app.press("alt+1")
            app.wait_selected(one)
            move_away(window, output)
            dock()
            app.expect_shell(two, "popped", "after docking next to another tab")
    finally:
        desk.swaymsg("focus_on_window_activation urgent")


@test
def dock_when_activation_is_denied(desk):
    """On a different output, a rejected focus request must not give the next keys to a neighbor."""
    desk.swaymsg("focus_on_window_activation urgent")
    with second_output(desk, "1920x1200", 1.5) as output:
        app = desk.app("--tabs", "2")
        one, two = app.launch()
        main = app.main()
        app.press("alt+2", "ctrl+alt+Return")
        pop = app.wait_floating()
        desk.swaymsg(f"[con_id={pop['id']}] move container to output {output}")
        desk.swaymsg(f"[con_id={main['id']}] focus")
        app.press("alt+1")
        app.wait_selected(one)
        desk.swaymsg(f"[con_id={pop['id']}] focus")
        app.wait_floating()
        app.press("ctrl+alt+Return")
        desk.until("the activation request", lambda: app.main()["urgent"])
        app.expect_shell(two, where="when the compositor declined activation")
        desk.swaymsg(f"[con_id={main['id']}] focus")
        desk.until("the pop-out to finish docking", lambda: not app.floating())
        app.wait_main()
        app.expect_shell(two, where="after finishing the dock")


@test
def dock_with_another_app_on_the_same_monitor(desk):
    """A neighbor now next in the focus order must never receive the next command."""
    desk.swaymsg("focus_on_window_activation urgent")
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("alt+2", "ctrl+alt+Return")
    pop = app.wait_floating()
    main = app.main()
    desk.swaymsg(f"[con_id={main['id']}] focus")
    app.press("alt+1")
    app.wait_selected(one)

    # A busy renderer can receive both focus changes in one event batch.
    # Hold this app briefly to reproduce it, without slowing the compositor.
    app.process.send_signal(signal.SIGSTOP)
    try:
        other = desk.app(attach_keyboard=False)
        other.launch()
        desk.swaymsg(f"[con_id={pop['id']}] focus")
        app.wait_floating()
    finally:
        app.process.send_signal(signal.SIGCONT)
    app.press("ctrl+alt+Return")
    desk.until("the activation request", lambda: app.main()["urgent"])
    app.expect_shell(two, where="with a neighbor on the same output")
    app.press("ctrl+alt+Return")  # Cancel, then visit main without completing a dock.
    desk.swaymsg(f"[con_id={main['id']}] focus")
    app.wait_selected(one)
    check(app.floating(), "A cancelled request docked on the next visit")
    desk.swaymsg(f"[con_id={pop['id']}] focus")
    app.wait_floating()
    desk.wtype(*app.chords("ctrl+alt+Return"), "rec immediate", "-k", "Return")
    receipt = dict(line.split("=", 1) for line in app.wait_file("rec-immediate").splitlines())
    equal(int(receipt["pid"]), two.pid, "The whole first command after Dock")
    desk.until("the direct return to the main window", lambda: not app.floating())
    app.wait_main()
    app.expect_shell(two, where="on a direct return to the main window")


@test
def docking_keeps_the_keyboard_in_its_terminal(desk):
    """Typing continues in a docked terminal, whatever the main window showed."""
    for main in ("lift", "closed"):
        app = desk.app("--tabs", "2")
        one, two = app.launch()
        app.press("alt+2")
        app.wait_selected(two)
        app.press("ctrl+alt+Return")
        window = app.wait_floating()
        desk.swaymsg(f"[con_id={app.main()['id']}] focus")
        desk.until("the main window to have focus", lambda: app.main()["focused"])
        app.press("ctrl+Page_Up")
        app.wait_selected(one)
        if main == "lift":
            app.press("ctrl+shift+o", "space")
            desk.swaymsg(f"[con_id={window['id']}] focus")
        else:
            desk.swaymsg(f"[con_id={app.main()['id']}] kill")
            desk.until("the main window to close", lambda: not app.main())
        app.wait_floating()
        app.press("ctrl+alt+Return")
        desk.until("the pane to dock", lambda: not app.floating())
        app.wait_main()
        app.wait_selected(two)
        app.expect_shell(two, where=f"after docking (main window: {main})")
        app.stop()


@test
def dock_does_not_accept_a_dialog(desk):
    """Return meant for a pop-out cannot approve Quit in the main window."""
    desk.swaymsg("focus_on_window_activation focus")
    try:
        app = desk.app("--tabs", "2")
        one, two = app.launch()
        app.press("alt+2", "ctrl+alt+Return")
        pop = app.wait_floating()
        main = app.main()
        desk.swaymsg(f"[con_id={main['id']}] focus")
        app.press("alt+1", "ctrl+shift+q")
        app.wait_selected(one)
        desk.swaymsg(f"[con_id={pop['id']}] focus")
        app.wait_floating()
        app.press("ctrl+alt+Return")
        app.expect_shell(two, where="when Quit was open in the main window")
        desk.swaymsg(f"[con_id={main['id']}] focus")
        app.wait_main()
        app.press("Escape")
        app.expect_shell(one, where="after explicitly dismissing Quit")
        check(app.floating(), "The blocked Dock request remained pending")
    finally:
        desk.swaymsg("focus_on_window_activation urgent")


@test
def popout_fits_a_small_output(desk):
    """The frame, with its Dock button, stays on an output smaller than the usual pop-out."""
    with second_output(desk, "1920x1080", 2) as output:
        desk.swaymsg(f"focus output {output}")
        app = desk.app()
        app.launch()
        app.press("ctrl+alt+Return")
        r = app.wait_floating()["rect"]
        o = next(o["rect"] for o in desk.swaymsg("-t", "get_outputs") if o["name"] == output)
        check(
            o["x"] <= r["x"] and o["y"] <= r["y"]
            and r["x"] + r["width"] <= o["x"] + o["width"]
            and r["y"] + r["height"] <= o["y"] + o["height"],
            f"The pop-out {r} does not fit on {o}",
        )


@test
def splits_and_dividers(desk):
    """Panes are separate shells, and each divider moves only its own panes."""
    app = desk.app()
    [left] = app.launch()
    app.run("MARK=left")
    app.expect_shell(left, "left", "before splitting")
    full = left.size()

    app.press("ctrl+shift+d")
    _, top = app.wait_shells(2)
    app.expect_shell(top, "", "after splitting right")
    desk.until("columns to be shared", lambda: left.size()[0] < full[0] * 0.6 and top.size()[0] < full[0] * 0.6)
    app.press("ctrl+shift+e")
    _, _, bottom = app.wait_shells(3)
    app.expect_shell(bottom, "", "after splitting down")
    panes = [left, top, bottom]
    desk.until("rows to be shared", lambda: top.size()[1] < left.size()[1] * 0.6)
    desk.until("equal rows", lambda: abs(top.size()[1] - bottom.size()[1]) <= 1)
    start = sizes(panes)

    # The horizontal divider concerns only the two right panes.
    app.press("ctrl+alt+k", "ctrl+alt+k")
    desk.until("the lower pane to grow", lambda: bottom.size()[1] > start[2][1] + 1)
    app.expect_shell(bottom, "", "after resizing")
    rows = sizes(panes)
    equal(rows[0], start[0], "Size of the left pane after moving the right side's divider")
    check(rows[1][1] < start[1][1], "The upper pane did not shrink")
    equal([s[0] for s in rows], [s[0] for s in start], "Columns after moving the horizontal divider")

    # The vertical one changes columns on both sides and no rows.
    app.press("ctrl+alt+Left")
    app.expect_shell(left, "left", "after moving focus left")
    app.press("ctrl+alt+l", "ctrl+alt+l")
    desk.until("the left pane to grow", lambda: left.size()[0] > rows[0][0] + 2)
    app.expect_shell(left, "left", "after resizing")
    columns = sizes(panes)
    check(columns[1][0] < rows[1][0], "The right side did not shrink")
    equal(columns[1][0], columns[2][0], "Columns of the two right panes")
    equal([s[1] for s in columns], [s[1] for s in rows], "Rows after moving the vertical divider")

    # Zooming gives one pane all the space, then restores the same layout.
    app.press("ctrl+shift+Return")
    desk.until("the zoomed pane to fill the tab", lambda: left.size()[0] > full[0] * 0.9)
    equal(sizes([top, bottom]), columns[1:], "Sizes of the hidden panes")
    app.press("ctrl+shift+Return")
    desk.until("the layout to be restored", lambda: sizes(panes) == columns)

    app.press("ctrl+shift+w")
    equal(app.wait_shells(2), [top, bottom], "Panes left after closing one")
    desk.until("the others to take its space", lambda: top.size()[0] > full[0] * 0.9)


def layout_sheet(app, save):
    app.press("F1")
    app.type("save current layout" if save else "open saved layout", enter=True)


def layout_file(desk, name):
    return desk.dirs["state"] / "multi-term" / "layouts" / f"{name}.toml"


def cli_layout(desk):
    """A saved two-tab workspace with focus in the right pane of tab two."""
    base = Path(tempfile.mkdtemp(prefix="Studio ", dir=desk.root))
    test = base / "Tests"
    test.mkdir()
    path = layout_file(desk, base.name)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"""schema = 1
active = 1

[[tabs]]
active = 0
nodes = [{{ pane = {json.dumps(str(base))} }}]

[[tabs]]
active = 1
nodes = [
    {{ columns = 0.35 }},
    {{ pane = {json.dumps(str(base))} }},
    {{ pane = {json.dumps(str(test))} }},
]
""")
    return base, test, path


@test
def launch_layout_and_reconnect(desk):
    """One shortcut opens a project, then reopens its live shells without replay."""
    base, tests, path = cli_layout(desk)
    name = base.name
    check(name in desk.run([desk.binary, "--list-layouts"]).decode().splitlines(), "Layout missing")
    app = desk.app(layout_session=name)
    app.wait_main()
    first, left, right = app.wait_shells(3)
    app.wait_selected(right)
    equal(app.expect_shell(right)["cwd"], str(tests), "Saved focus and folder")
    desk.until("saved split ratio", lambda: 0.45 < left.size()[0] / right.size()[0] < 0.65)
    app.press("ctrl+alt+Left")
    equal(app.expect_shell(left)["cwd"], str(base), "Left folder")
    app.press("alt+1")
    app.wait_selected(first)
    app.run("MARK=kept")
    app.expect_shell(first, "kept")
    app.press("ctrl+shift+b")
    desk.until("detachment", lambda: not app.windows())
    equal(desk.run([desk.binary, "--list-sessions"]).decode().splitlines(), [name], "Session name")
    path.unlink()  # Attaching must not depend on the template still existing.
    desk.run(app.args)
    app.wait_main()
    app.wait_selected(first)
    equal(app.shells(), [first, left, right], "Reconnecting never adds shells")
    app.expect_shell(first, "kept")


@test
def layout_shells_start_at_the_saved_split_sizes(desk):
    """Both launch and the picker place visible panes before shell initialization."""
    base, _, _ = cli_layout(desk)
    rc = desk.dirs["home"] / ".bashrc"
    before = rc.read_text()
    try:
        rc.write_text('stty size > "$MT_DIR/size-$MULTI_TERM_PANE"\n' + before)
        app = desk.app(layout_session=base.name)
        app.wait_main()
        for count in (3, 6):
            if count == 6:
                layout_sheet(app, save=False)
                app.type(base.name, enter=True)
            left, right = app.wait_shells(count)[-2:]
            app.wait_selected(right)
            desk.until("the saved split", lambda: 0.45 < left.size()[0] / right.size()[0] < 0.65)
            for shell in (left, right):
                rows, columns = map(int, app.wait_file(f"size-{shell.pane}").split())
                equal((columns, rows), shell.size(), f"Initial size of pane {shell.pane}")
    finally:
        rc.write_text(before)


@test
def launch_layout_with_a_separate_session(desk):
    """Two independent sessions can start from the same layout, including in overview."""
    base, _, _ = cli_layout(desk)
    a = desk.app("--layout", base.name)
    a.wait_main()
    first_batch = a.wait_shells(3)
    a.press("ctrl+shift+b")
    desk.until("first session detached", lambda: not a.windows())
    b = desk.app("--overview", f"--layout={base.name}")
    b.wait_main()
    new = b.wait_shells(3)
    b.press("Escape")
    b.wait_selected(new[-1])
    b.expect_shell(new[-1])
    equal(set(desk.run([desk.binary, "--list-sessions"]).decode().splitlines()), {a.name, b.name},
          "List separate sessions")
    equal(a.shells(), first_batch, "Launching a copy affected the original")
    check(not set(new).intersection(first_batch), "Two sessions somehow share a shell")


@test
def launch_layout_fails_cleanly(desk):
    """Validate every directory before starting even the first shell."""
    base, tests, path = cli_layout(desk)
    tests.rmdir()
    for kind in ("missing directory", "invalid layout", "missing layout"):
        if kind == "invalid layout":
            path.write_text("schema = 0\n")
        if kind == "missing layout":
            path.unlink()
        app = desk.app("--layout", base.name)
        desk.until("a startup error", lambda: app.process.poll() is not None)
        equal(app.process.returncode, 1, kind)
        equal(list(app.dir.glob("shell-*")), [], "Partial startup")
        equal(app.windows(), [], "Window left by a failed launch")


@test
def session_picker_after_an_upgrade(desk):
    """A running session keeps its image. Creating a session uses the replacement."""
    app = desk.app()
    [one] = app.launch()
    old = os.stat(f"/proc/{app.process.pid}/exe")
    # The harness copies the program into this private temporary directory.
    equal(desk.binary.parent, desk.root, "Test installation directory")
    new = desk.root / "new-release"
    shutil.copy(desk.binary, new)
    os.replace(new, desk.binary)
    installed = desk.binary.stat()
    check(not os.path.samestat(old, installed), "Binary was not replaced")

    desk.wtype(*app.chords("ctrl+shift+g"), "after-upgrade", "-k", "Return")
    def other_window():
        return next((w for w in desk.windows() if w["pid"] != app.process.pid), None)
    window = desk.until("a new session", other_window)
    pid = window["pid"]
    check(pid in descendants(app.process.pid), "Second session was not created by the picker")
    try:
        check(os.path.samestat(os.stat(f"/proc/{pid}/exe"), installed), "New session used the old executable")
        check(os.path.samestat(os.stat(f"/proc/{app.process.pid}/exe"), old), "Existing session changed")
    finally:
        if pid in descendants(app.process.pid):
            os.kill(pid, signal.SIGTERM)
    desk.until("the created session to close", lambda: not other_window())
    app.wait_main()
    app.expect_shell(one, where="after installing a new release")


@test
def type_ahead_never_reaches_the_previous_session(desk):
    """What is typed after choosing another session is not for the shell left behind."""
    other = desk.app()
    [new] = other.launch()
    # A detached session opens a new window, which gets the focus. A compositor
    # may only mark an existing one as urgent, and then the notice stays.
    other.press("ctrl+shift+b")
    desk.until("the other session to detach", lambda: not other.windows())
    app = desk.app()
    [old] = app.launch()
    desk.wtype(*app.chords("ctrl+shift+g"), other.name, "-k", "Return", "rec early", "-k", "Return")
    other.wait_main()
    other.wait_selected(new)
    time.sleep(0.3)
    check(app.file("rec-early") is None, "Typing for another session ran in the previous one")
    other.press("ctrl+u")
    other.expect_shell(new, where="in the chosen session")
    # Coming back needs no dismissal.
    desk.swaymsg(f"[con_id={app.main()['id']}] focus")
    app.wait_selected(old)
    app.expect_shell(old, where="after returning to the first session")


@test
def session_picker_reconnects_by_name(desk):
    """Type and confirm during discovery. Activation keeps both sets of shells intact."""
    first = desk.app()
    original, = first.launch()
    first.run("MARK=kept")
    first.expect_shell(original, "kept")
    first.press("ctrl+shift+b")
    desk.until("first session to detach", lambda: not first.windows())
    second = desk.app()
    current, = second.launch()
    desk.wtype(*second.chords("ctrl+shift+g"), first.name, "-k", "Return")
    first.wait_main()
    first.wait_selected(original)
    first.expect_shell(original, "kept")
    equal(first.shells(), [original], "Session picker opened extra shells")
    equal(second.shells(), [current], "Session picker replaced the current shell")
    equal(set(desk.run([desk.binary, "--list-sessions"]).decode().splitlines()),
          {first.name, second.name}, "Unexpected session created by the picker")


@test
def session_picker_uses_the_requesting_workspace(desk):
    """The session being raised has no current input. Its picker does."""
    desk.swaymsg("workspace 1")
    previous = desk.env
    try:
        # A launcher's token should never be inherited by the shell.
        desk.env = previous | {"XDG_ACTIVATION_TOKEN": "test-launch-1"}
        first = desk.app()
    finally:
        desk.env = previous
    original, = first.launch()
    first.run("MARK=original")
    first.expect_shell(original, "original")
    desk.swaymsg("workspace 2")
    try:
        desk.swaymsg("focus_on_window_activation focus")
        second = desk.app()
        current, = second.launch()
        desk.wtype(*second.chords("ctrl+shift+g"), first.name, "-k", "Return")
        first.wait_selected(original)
        first.run('test -z "${XDG_ACTIVATION_TOKEN+x}" && rec unchanged')
        first.wait_file("rec-unchanged")
        first.expect_shell(original, "original")
        equal(second.shells(), [current], "Lost the picker shell")
    finally:
        desk.swaymsg("focus_on_window_activation urgent")
        desk.swaymsg("workspace 1")


@test
def layout_picker_tracks_filtered_choice(desk):
    """One burst of keys filters, moves, and opens. Escape discards the first picker."""
    app = desk.app()
    original, = app.launch()
    for suffix in ("Alpha", "Beta", "Museum"):
        folder = app.dir / suffix
        folder.mkdir()
        path = layout_file(desk, app.name + suffix)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f'schema = 1\nactive = 0\n[[tabs]]\nactive = 0\nnodes = [{{pane = "{folder}"}}]\n')
    picker = ["-k", "F1", "open saved layout", "-k", "Return"]
    desk.wtype(*picker, app.name + "M", "-k", "Escape",
               *picker, app.name, "-k", "Down", "-k", "Return")
    first, second = app.wait_shells(2)
    equal(original, first, "Original shell")
    app.wait_selected(second)
    equal(app.expect_shell(second)["cwd"], str(app.dir / "Beta"), "Filtered layout")
    equal(app.shells(), [first, second], "Unexpected extra layout")


@test
def layouts_keep_their_directories(desk):
    """Rebuilt folders and short-lived foreground jobs restore as fresh, correctly focused panes."""
    app = desk.app()
    left, = app.launch()
    build = app.dir / "build"
    build.mkdir()
    app.run('cd "$MT_DIR/build"; MARK=left')
    app.expect_shell(left, "left")
    # The old inode is still this shell's cwd even after a new checkout.
    build.rmdir()
    build.mkdir()
    app.press("ctrl+shift+d")
    _, right = app.wait_shells(2)
    equal(app.expect_shell(right)["cwd"], str(build), "New split after replacement")
    app.run('cd "$MT_DIR"; mkdir job; MARK=right; (cd job; echo ready > started; exec sleep 60)')
    app.wait_file("job/started")
    (app.dir / "job/started").unlink()
    (app.dir / "job").rmdir()
    start = sizes([left, right])
    app.press("ctrl+alt+h")
    desk.until("both PTYs to resize before saving", lambda:
               left.size()[0] < start[0][0] and right.size()[0] > start[1][0])
    original = sizes([left, right])
    layout_sheet(app, save=True)
    app.type(app.name, enter=True)
    file = layout_file(desk, app.name)
    desk.until("the saved layout", file.is_file)
    text = file.read_text()
    check(" (deleted)" not in text, "Saved a path with the kernel's deleted-file annotation")
    check("MARK=" not in text and "sleep 60" not in text, "Commands leaked into the layout")
    equal(file.stat().st_mode & 0o777, 0o600, "Saved layout permissions")
    layout_sheet(app, save=False)
    app.type(app.name, enter=True)
    one, two, three, four = app.wait_shells(4)
    equal([one, two], [left, right], "Existing shells after opening a layout")
    desk.until("the saved split ratio", lambda: sizes([three, four]) == original)
    equal(app.expect_shell(four, "")["cwd"], str(app.dir), "Temporary job fell back to its shell")
    app.press("ctrl+alt+Left")
    equal(app.expect_shell(three, "")["cwd"], str(build), "Rebuilt working directory")
    app.press("alt+1", "ctrl+c")
    app.expect_shell(right, "right", "after returning to the original tab")


@test
def layout_confirmation_does_not_overwrite_changes(desk):
    """A name taken while typing or a second edit during the prompt needs confirmation."""
    app = desk.app()
    shell, = app.launch()
    file = layout_file(desk, app.name)
    file.parent.mkdir(parents=True, exist_ok=True)
    layout_sheet(app, save=True)
    file.write_text("schema = 50\n")
    app.type(app.name, enter=True)
    time.sleep(0.35)
    equal(file.read_text(), "schema = 50\n", "Silently replaced a newly taken name")

    change = file.with_suffix(".new")
    change.write_text("schema = 51\n")
    change.replace(file)
    app.press("Return")
    time.sleep(0.35)
    equal(file.read_text(), "schema = 51\n", "Replaced a newer version after stale confirmation")
    app.press("Escape")
    another = app.name + " 別"
    app.type(another, enter=True)
    desk.until("a save with a different name", layout_file(desk, another).is_file)
    equal(file.read_text(), "schema = 51\n", "Back and rename changed the original")
    layout_sheet(app, save=True)
    app.type(app.name, enter=True)
    app.press("Return")
    desk.until("an explicitly confirmed replacement", lambda: file.read_text().startswith("schema = 1\n"))
    app.expect_shell(shell)


@test
def missing_layout_directory(desk):
    """An unusable layout neither replaces the last good one nor partially opens fresh shells."""
    app = desk.app()
    first, = app.launch()
    app.press("ctrl+shift+t")
    _, second = app.wait_shells(2)
    place = app.dir / "temporary"
    place.mkdir()
    app.run('cd "$MT_DIR/temporary"; MARK=second')
    app.expect_shell(second, "second")
    file = layout_file(desk, app.name)
    layout_sheet(app, save=True)
    app.type(app.name, enter=True)
    desk.until("a valid layout", file.is_file)
    stamp = file.stat()
    place.rmdir()
    layout_sheet(app, save=True)
    app.type(app.name, enter=True)
    app.press("Return")
    time.sleep(0.3)
    equal(file.stat().st_ino, stamp.st_ino, "Replaced a usable layout with a broken one")
    app.press("Escape")
    layout_sheet(app, save=False)
    app.type(app.name, enter=True)
    app.expect_shell(second, "second")
    equal(app.shells(), [first, second], "Opened part of a broken layout")
    place.mkdir()
    app.press("Escape")
    layout_sheet(app, save=False)
    app.type(app.name, enter=True)
    last = app.wait_shells(4)[-1]
    equal(app.expect_shell(last)["cwd"], str(place), "Retry after rebuilding missing folder")


@test
def layout_handles_early_shell_exit(desk):
    """Startup events from queued panes survive publication, including an immediate exit."""
    app = desk.app()
    original, = app.launch()
    rc = desk.dirs["home"] / ".bashrc"
    before = rc.read_text()
    file = layout_file(desk, app.name)
    file.parent.mkdir(parents=True, exist_ok=True)
    folder = desk.dirs["home"]
    tab = f'[[tabs]]\nactive = 0\nnodes = [{{pane = "{folder}"}}]\n'
    file.write_text("schema = 1\nactive = 1\n" + tab * 12)
    try:
        rc.write_text('if [[ "$MULTI_TERM_PANE" == 2 ]]; then exit 2; fi\n' + before)
        layout_sheet(app, save=False)
        app.type(app.name, enter=True)
        shells = app.wait_shells(12)
        equal(shells[0], original, "Original shell after opening a layout")
        equal(shells[1].pane, 3, "First surviving new shell")
        app.wait_selected(shells[1])
        app.expect_shell(shells[1])
        app.press("alt+1")
        app.expect_shell(original)
        app.press("alt+2")
        app.expect_shell(shells[1], where="after removing the short-lived tab")
        desk.until("all exited children to be reaped",
                   lambda: set(descendants(app.process.pid)) == {s.pid for s in shells})
    finally:
        rc.write_text(before)


@test
def panes_move_between_tabs(desk):
    """Breaking a pane out and joining it again keeps the running shell."""
    app = desk.app()
    [one] = app.launch()
    app.expect_shell(one)
    full = one.size()
    app.press("ctrl+shift+d")
    _, two = app.wait_shells(2)
    app.wait_selected(two)
    app.run("MARK=moved")
    app.expect_shell(two, "moved", "in the split")
    desk.until("the split to be laid out", lambda: two.size()[0] < full[0] * 0.6)

    app.press("ctrl+shift+y")
    app.expect_shell(two, "moved", "in its new tab")
    desk.until("the pane to fill its tab", lambda: two.size() == full)
    app.press("alt+1")
    app.expect_shell(one, where="in the tab it left")
    desk.until("the other pane to fill its tab", lambda: one.size() == full)

    app.press("alt+2", "ctrl+shift+j")
    app.expect_shell(two, "moved", "after joining the first tab")
    desk.until("both panes to share a tab", lambda: all(s[0] < full[0] * 0.6 for s in sizes([one, two])))
    equal(app.shells(), [one, two], "Running shells")


@test
def held_shortcuts_are_single_actions(desk):
    """Holding a shortcut never creates or closes a stream of terminals."""
    app = desk.app("--tabs", "4")
    one, two, three, four = app.launch()

    def hold(*chord, duration=950):
        *mods, key = chord
        keys = [arg for m in mods for arg in ("-M", m)]
        keys += ["-P", key, "-s", str(duration), "-p", key]
        keys += [arg for m in reversed(mods) for arg in ("-m", m)]
        desk.wtype(*keys)

    # Verify repeat is actually happening and still reaches terminal programs.
    app.type("printf '%s' ")
    hold("a")
    app.run(" > \"$MT_DIR/repeated\"")
    repeated = app.wait_file("repeated")
    check(len(repeated) > 3 and set(repeated) == {"a"}, "A held letter should repeat")

    hold("ctrl", "shift", "w")
    equal(app.wait_shells(3), [two, three, four], "Only the first terminal closed")
    hold("ctrl", "shift", "t")
    shells = app.wait_shells(4)
    app.expect_shell(shells[-1], where="after holding New Tab")
    hold("ctrl", "shift", "d")
    app.wait_shells(5)
    hold("ctrl", "alt", "Return", duration=1250)
    app.wait_floating()
    equal(len(app.windows()), 2, "Only one pop-out")
    app.press("ctrl+alt+Return")
    app.wait_main()
    desk.until("the pane to dock", lambda: len(app.windows()) == 1)
    app.run("DRAWS=0; PROMPT_COMMAND='((++DRAWS))'")
    app.press("ctrl+shift+r")
    app.type("renamed")
    hold("Return")
    app.run("printf '%s' \"$DRAWS\" > \"$MT_DIR/draws\"")
    equal(app.wait_file("draws"), "1", "Holding Return typed into the shell after renaming")

    hold("F11")
    check(app.main()["fullscreen_mode"] != 0, "Holding F11 toggled fullscreen more than once")
    app.press("F11")
    desk.until("fullscreen to end", lambda: app.main()["fullscreen_mode"] == 0)


@test
def held_eof_stops_when_the_shell_exits(desk):
    """A held Ctrl+D ends one shell, never the one that receives focus next."""
    app = desk.app("--tabs", "3")
    first, second, third = app.launch()
    app.press("ctrl+shift+d")
    split = app.wait_shells(4)[-1]
    app.wait_selected(split)
    for expected in ([first, second, third], [second, third]):
        desk.wtype("-M", "ctrl", "-P", "d", "-s", "1000", "-p", "d", "-m", "ctrl")
        equal(app.wait_shells(len(expected)), expected, "Surviving shells after Ctrl+D")
        app.expect_shell(expected[0], where="after a held Ctrl+D")


@contextmanager
def offline_agents(desk):
    """Only run the local fixtures, including in the interactive PTY."""
    with tempfile.TemporaryDirectory(dir=desk.root) as directory:
        for name in ("codex", "claude", "opencode", "copilot", "pi", "agy", "grok", "droid"):
            stub = Path(directory) / name
            shutil.copyfile(Path(__file__).with_name("agent_fixture.py"), stub)
            stub.chmod(0o700)
        with patch.dict(desk.env, PATH=f"{directory}:/usr/bin:/bin"):
            yield


def agent_call(app, pane, index):
    return json.loads(app.wait_file(f"call-{pane}-{index}"))


@contextmanager
def first_run_home(desk):
    """Keep both the completion marker and the skill copies private to this test."""
    with tempfile.TemporaryDirectory(dir=desk.root) as root, offline_agents(desk):
        home = Path(root)
        shutil.copy(desk.dirs["home"] / ".bashrc", home / ".bashrc")
        with patch.dict(desk.env, HOME=root, XDG_STATE_HOME=str(home / "state")):
            yield (home / "state/multi-term/welcome-v1",
                   home / ".agents/skills/acid/SKILL.md", home / ".claude/skills/acid/SKILL.md")


@test
def welcome_install(desk):
    """Preview, back and finish. A second launch should accept shell input immediately."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    with first_run_home(desk) as (marker, shared, claude):
        app = desk.app(plain=True)
        [shell] = app.launch()
        app.press("Right", "Tab", "Return", "Left")
        check(not any(path.exists() for path in (config, marker, shared, claude)), "Preview wrote files")
        app.press("Return", "Return")
        desk.until("welcome completion", marker.is_file)
        equal(shared.read_text(), claude.read_text(), "Both skill copies")
        check("name: acid" in shared.read_text(), "Missing skill content")
        settings = tomllib.loads(config.read_text())
        equal(settings["theme"], "tide", "Selected theme")
        equal(settings["vertical_tabs"], True, "Selected tab position")
        app.expect_shell(shell)
        app.press("ctrl+shift+q", "Return")
        equal(app.wait_exit(), 0, "End first session")
        app = desk.app(plain=True)
        [shell] = app.launch()
        app.expect_shell(shell, where="after first-run completion")


@test
def welcome_skip_and_replay(desk):
    """Skipping and clearing the optional skill should both leave agent folders alone."""
    with first_run_home(desk) as (marker, shared, claude):
        app = desk.app(plain=True)
        [shell] = app.launch()
        app.press("Right", "Escape")
        desk.until("skip marker", marker.is_file)
        config = desk.dirs["config"] / "multi-term/config.toml"
        check(not config.exists(), "Skip saved preferences")
        app.press("F1")
        app.type("Welcome to Acid", enter=True)
        app.press("Right", "Return", "space", "Return")
        desk.until("preferences after replay", config.is_file)
        check(not shared.exists() and not claude.exists(), "Declined skill was installed")
        app.expect_shell(shell)


@test
def welcome_existing_session(desk):
    """A plain launch during an upgrade preserves the running session and a foreign skill."""
    with first_run_home(desk) as (marker, shared, claude):
        shared.parent.mkdir(parents=True)
        shared.write_text("my skill")
        # A prior desktop owns main without ever entering first-run setup.
        main = desk.app("--session", "main")
        [active] = main.launch()
        main.press("ctrl+shift+b")
        desk.until("main detached", lambda: not main.windows())
        app = desk.app(plain=True)
        [shell] = app.launch()
        app.press("Return", "Return")
        time.sleep(0.35)
        check(not marker.exists() and not claude.exists(), "Foreign skill did not stop installation")
        equal(shared.read_text(), "my skill", "Foreign skill changed")
        app.press("space", "Return")
        desk.until("welcome completion after declining install", marker.is_file)
        app.expect_shell(shell)
        check(active.alive(), "First run closed a running terminal")
        app.press("ctrl+shift+b")
        desk.until("new window detached", lambda: not app.windows())
        desk.run([desk.binary])
        app.wait_main()
        app.expect_shell(shell, where="after reactivating the upgraded desktop")
        app.press("ctrl+shift+q", "Return")
        equal(app.wait_exit(), 0, "Quit upgraded desktop")
        desk.run([desk.binary])
        main.wait_main()
        main.expect_shell(active, where="after releasing the launcher")


@test
def agents_interactive(desk):
    """Start normal shells, launch interactive CLIs, and return to the same shell on exit."""
    with offline_agents(desk):
        app = desk.app("--agent", "opencode", "-d", str(desk.dirs["home"]))
        app.wait_main()
        equal(json.loads(app.wait_file("pty-1")), ["opencode", False, str(desk.dirs["home"]), True], "Interactive CLI")
        app.press("ctrl+shift+l", "Down", "Return")
        equal(json.loads(app.wait_file("pty-2"))[0], "claude", "CLI selected in launcher")
        one, two = app.wait_shells(2)
        app.type("quit", enter=True)
        desk.until("the CLI to return control to the shell", lambda: not descendants(two.pid))
        app.expect_shell(two, where="after exiting the CLI")
        app.press("ctrl+shift+w")
        equal(app.wait_shells(1), [one], "Remaining shell")
        app.type("here", enter=True)
        equal(json.loads(app.wait_file("typed-1")), "here", "Keystrokes in first PTY")


def open_team(desk, *crew):
    """A manager and its workers, ready for their first prompt."""
    workers = [arg for name in crew[1:] for arg in ("--worker", name)]
    app = desk.app("--team", crew[0], "--workers", str(len(crew) - 1), *workers)
    app.wait_main()
    app.wait_shells(len(crew))
    for pane, name in enumerate(crew, 1):
        provider, joined, _, tty = json.loads(app.wait_file(f"pty-{pane}"))
        equal((provider, joined, tty), (name, True, True), "CLI of a team member")
    return app


def control(app, *args, pane=None, ok=(0,)):
    """Run an `acid` command as a program in a terminal of the app would."""
    env = app.desk.env
    command = [app.desk.binary, *args[:1], "-s", app.name, *args[1:]]
    if pane:
        shell = next(s for s in app.shells() if s.pane == pane)
        data = Path(f"/proc/{shell.pid}/environ").read_text()
        env = dict(pair.split("=", 1) for pair in data.split("\0") if pair)
        command = [app.desk.binary, *args]
    result = subprocess.run(command, env=env, text=True, capture_output=True, timeout=30)
    check(result.returncode in ok, f"{args} exited with {result.returncode}: {result.stderr}")
    return result.stdout or result.stderr


def batch(app, brief, pane=1):
    """Submit to the independent runner. A native terminal never interprets this text."""
    return control(app, "team", "run", str(pane), brief)


@test
def agents_cli_team(desk):
    """Every member of a default team has its own CLI and PTY, including in overview."""
    with offline_agents(desk):
        app = open_team(desk, "claude", "codex", "opencode")
        shells = app.wait_shells(3)
        check("You are Manager" in json.loads(app.wait_file("brief-1")), "Brief of the manager")
        check("Worker 2" in json.loads(app.wait_file("brief-3")), "Brief of a worker")
        app.type("first message", enter=True)
        equal(json.loads(app.wait_file("typed-1")), "first message", "Interactive manager")
        app.press("ctrl+shift+o", "Tab", "space")
        app.type("second message", enter=True)
        equal(json.loads(app.wait_file("typed-2")), "second message", "Lifted worker")
        app.press("Escape", "Escape", "alt+3")
        app.type("quit", enter=True)
        app.expect_shell(shells[2], where="after a worker quits")
        check(not list(app.dir.glob("call-*")), "CLI tab invoked the automated runner")


def codex_trust(app, pane):
    args = json.loads(app.wait_file(f"options-{pane}"))
    projects = [arg for arg in args if arg.startswith("projects=")]
    return tomllib.loads("\n".join(projects)).get("projects", {})


@test
def agents_share_trust(desk):
    """One native decision per CLI, even when the manager uses a different one."""
    with offline_agents(desk), patch.dict(desk.env, MT_TRUST_STARTUP="1"):
        app = desk.app("--team", "codex", "--worker", "claude", "--worker", "codex", "--worker", "claude")
        app.wait_main()
        for pane in (1, 2):
            app.wait_file(f"startup-{pane}")
        for pane in (3, 4):
            desk.until("a worker waiting for its own CLI", lambda: "Waiting for" in control(app, "read", str(pane)))
            check(not app.file(f"startup-{pane}"), "Duplicate startup prompt")
        desk.until("pending setup in the roster", lambda: "waiting for setup" in control(app, "team", pane=1))
        control(app, "team", "send", "Worker 2", "hello", pane=1)
        app.press("Return")
        app.wait_file("pty-3")
        equal(json.loads(app.wait_file("got-3-1")), ["Manager", "hello"], "Queued through setup")
        check(not app.file("startup-4"), "Codex released a Claude worker")
        app.press("alt+2", "Return")
        app.wait_file("pty-4")
        for pane in (1, 2, 3, 4):
            equal(codex_trust(app, pane), {}, "Native decision was overridden")


@test
def agents_trust_leader_exit(desk):
    """Quitting the first CLI releases its peer without granting it trust."""
    with offline_agents(desk), patch.dict(desk.env, MT_TRUST_STARTUP="1"):
        app = desk.app("--team", "claude", "--workers", "1")
        app.wait_main()
        app.wait_file("startup-1")
        desk.until("worker to await setup", lambda: "waiting for setup" in control(app, "team", pane=1))
        app.press("ctrl+shift+w", "Return")
        app.wait_file("startup-2")
        desk.until("the worker to ask", lambda: "Trust this folder?" in control(app, "read", "2"))
        check(not app.file("pty-2"), "Trust granted after manager closed")
        app.press("Return")
        app.wait_file("pty-2")


@test
def agents_auto_approve(desk):
    """Only the assigned worker directory gets the override. Preserve other permission prompts."""
    repo = example_repository(desk)
    with offline_agents(desk), patch.dict(desk.env, MT_TRUST_STARTUP="1"):
        app = desk.app("--team", "codex", "--workers", "2", "--auto-approve", "--managed", "--worktrees", "-d", str(repo))
        app.wait_main()
        app.wait_file("startup-1")
        for pane in (2, 3):
            cwd = json.loads(app.wait_file(f"pty-{pane}"))[2]
            check(cwd != str(repo), "Worker outside a checkout")
            equal(codex_trust(app, pane), {cwd: {"trust_level": "trusted"}}, "Worker trust scope")
            check("read-only" in json.loads(app.wait_file(f"options-{pane}")), "Worker lost its sandbox")
        check(not app.file("pty-1"), "Manager trust was approved")
        app.press("Return")
        equal(codex_trust(app, 1), {}, "Manager override")
        app.press("ctrl+shift+l", "End", "Return", "Escape")
        cwd = json.loads(app.wait_file("pty-4"))[2]
        equal(codex_trust(app, 4), {cwd: {"trust_level": "trusted"}}, "Added worker")
        app.press("alt+2")
        app.type("permission", enter=True)
        desk.until("command permission", lambda: "Allow this?" in control(app, "read", "2"))
        time.sleep(0.4)
        check(not app.file("allowed-2"), "Command approval was automated")
        app.press("Return")
        app.wait_file("allowed-2")
        desk.until("team checkpoint", lambda: (checkpoint(desk, app) or {}).get("teams"))
        check(not checkpoint(desk, app)["teams"][0]["setup"]["auto_approve"], "Consent replayable after recovery")


@test
def agents_auto_approve_launcher(desk):
    """A remote launcher grants Codex trust for one team and never for arbitrary directories."""
    repo = example_repository(desk)
    other = example_repository(desk)
    with offline_agents(desk):
        app = desk.app("--host", "local", "-d", str(repo))
        app.launch()
        app.press("ctrl+shift+l", "t", "a", "Return")
        equal(codex_trust(app, 2), {}, "Manager")
        for pane in (3, 4):
            equal(codex_trust(app, pane), {str(repo): {"trust_level": "trusted"}}, "Remote worker")
        control(app, "agent", "codex", "-d", str(other), pane=2)
        equal(codex_trust(app, 5), {}, "Unrelated project")
        app.press("alt+1", "ctrl+shift+l", "t", "Return")
        equal(codex_trust(app, 7), {}, "Next team inherited approval")


@test
def agents_talk(desk):
    """The manager briefs a worker, which asks another one, and both replies come back."""
    with offline_agents(desk):
        app = open_team(desk, "opencode", "claude", "codex")
        app.type("tell Worker 1: ask Worker 2: say blue", enter=True)
        equal(json.loads(app.wait_file("got-2-1")), ["Manager", "ask Worker 2: say blue"], "First task")
        equal(json.loads(app.wait_file("got-3-1")), ["Worker 1", "say blue"], "Question to a peer")
        reply, failed = json.loads(app.wait_file("reply-2"))
        check("blue" in reply and not failed, f"Answer to the question: {reply}")
        equal(json.loads(app.wait_file("got-1-1")), ["Worker 1", "It is blue"], "Report as the manager's next prompt")
        # Neither an answer that was waited for nor a delivered report arrives twice.
        time.sleep(1)
        check(not app.file("got-2-2") and not app.file("got-1-2"), "A message was delivered twice")
        app.type("tell Nobody: hello", enter=True)
        desk.until("the unknown name to be refused", lambda: json.loads(app.file("told-1"))[1])


@test
def dispatch_across_clis(desk):
    """Resolve every destination before queuing work, including role aliases."""
    with offline_agents(desk):
        app = open_team(desk, "codex", "grok", "droid")
        first = {"to":"Worker 1", "text":"say first", "title":"Parser"}
        for bad in ({"to":"2","text":"duplicate"}, {"to":"Worker 2","text":" "}):
            control(app, "team", "dispatch", json.dumps([first, bad]), pane=1, ok=(1, 2))
        app.type("dispatch " + json.dumps([first, {"to":"Worker 2", "text":"say second"}]), enter=True)
        check(not json.loads(app.wait_file("dispatch-1"))[1], "Dispatch failed")
        for pane, expected in [(2,"say first"), (3,"say second")]:
            equal(json.loads(app.wait_file(f"got-{pane}-1")), ["Manager", expected], f"Worker {pane}")
        def replied():
            text = " ".join(p.read_text() for p in app.dir.glob("got-1-*"))
            return "first" in text and "second" in text
        desk.until("both CLI replies", replied)
        check(not app.file("got-2-2"), "Rejected dispatch sent a task")


@test
def agents_of_every_cli_join(desk):
    """Every CLI can manage a team or work in one, with the same tools."""
    with offline_agents(desk):
        app = open_team(desk, "agy", "copilot", "pi", "opencode", "claude")
        app.type("tell all: say here", enter=True)
        for pane in range(2, 6):
            equal(json.loads(app.wait_file(f"got-{pane}-1")), ["Manager", "say here"], f"Message to {pane}")

        def senders():
            """Reports that arrive together share a prompt."""
            text = "\n".join(p.read_text() for p in app.dir.glob("got-1-*"))
            return all(f"Worker {n}" in text for n in range(1, 5))

        desk.until("every report to arrive", senders)


@test
def agents_map(desk):
    """The user leads a team from its map, which follows every task."""
    with offline_agents(desk):
        app = open_team(desk, "claude", "codex")

        def standing(text):
            desk.until(f"the team to show {text!r}", lambda: text in control(app, "team", pane=1))

        app.press("ctrl+shift+l")
        app.type("ignored")
        app.press("Return")
        app.type("tell Worker 1: Fix the parser | hold", enter=True)
        equal(json.loads(app.wait_file("typed-1")), "tell Worker 1: Fix the parser | hold", "Native manager received only terminal input")
        equal(json.loads(app.wait_file("got-2-1")), ["Manager", "hold"], "Task")
        standing('working, on "Fix the parser" for')
        # The map is only navigation. It never types into a busy CLI.
        app.press("ctrl+shift+l", "Down", "Return")
        (app.dir / "release-2").touch()
        standing('ended "Fix the parser" without a report')
        equal(json.loads(app.wait_file("got-1-1"))[0], "Acid", "Notice about the silent end")

        app.press("ctrl+shift+l", "End", "Right", "Return")
        equal(json.loads(app.wait_file("pty-3"))[:2], ["claude", True], "Worker added on the map")
        check("Worker 2 joined with Claude Code" in control(app, "team", "feed", pane=1), "New hire missing")
        check(not app.file("got-1-2"), "Adding a worker triggered a paid turn")
        check("You work for Manager (Claude Code)" in json.loads(app.wait_file("brief-3")), "Brief of the new worker")
        app.press("Up", "Up", "Return")
        app.type("tell all: Say hi | say hi", enter=True)
        desk.until("both reports", lambda: control(app, "team", pane=1).count('reported on "Say hi"') == 2)
        # Marking a task reported precedes delivery to the manager's idle PTY.
        def reported():
            reports = "\n".join(p.read_text() for p in app.dir.glob("got-1-*"))
            return "Worker 1" in reports and "Worker 2" in reports
        desk.until("both reports in the native manager", reported)
        app.type("here", enter=True)
        desk.until("the manager's terminal", lambda: json.loads(app.file("typed-1")) == "here")


# Runs its command like sshd would: with sh, in the home directory and without a display.
SSH = """#!/bin/bash
echo $$ > "$MT_DIR/ssh"
printf '%s\\n' "$@" > "$MT_DIR/ssh-arguments"
while [ "$1" != -- ]; do shift; done
[ "$2" = far ] || exit 255
[ -e "$MT_DIR/unplugged" ] && exit 255
shift 2
unset WAYLAND_DISPLAY DISPLAY XDG_RUNTIME_DIR MULTI_TERM_SSH
exec sh -c "$*"
"""


@test
def another_computer(desk):
    """A window shows a session over ssh, survives a lost connection, and leaves it running."""
    bin = desk.dirs["home"] / ".local/bin"
    bin.mkdir(parents=True, exist_ok=True)
    (bin / "acid").unlink(missing_ok=True)
    (bin / "acid").symlink_to(desk.binary)
    ssh = desk.root / "ssh"
    ssh.write_text(SSH)
    ssh.chmod(0o700)
    project = desk.root / "a project's $folder"
    project.mkdir(exist_ok=True)
    with patch.dict(desk.env, MULTI_TERM_SSH=str(ssh)):
        app = desk.app("--host", "far", "-d", str(project))
        (left,) = app.launch()
        equal(app.expect_shell(left)["cwd"], str(project), "Quoted remote working directory")
        app.run("MARK=kept")
        app.press("ctrl+shift+d")
        right = app.wait_shells(2)[1]
        app.wait_selected(right)
        app.expect_shell(right, where="after a split over ssh")
        app.press("ctrl+alt+Left")
        app.wait_selected(left)
        app.expect_shell(left, "kept", "after a change of focus")
        # Both sides know the size of the pane, not that of a shell without a window.
        check(left.size() != (32, 110), "The shell kept its first size")
        desk.copy("rec pasted")
        app.press("ctrl+shift+v", "Return")
        app.wait_file("rec-pasted")

        # Typed while the connection is gone, a command must not run later.
        (app.dir / "unplugged").touch()
        os.kill(int(app.file("ssh")), signal.SIGKILL)
        time.sleep(0.4)
        app.run("rec lost")
        (app.dir / "unplugged").unlink()
        first = app.file("ssh")
        desk.until("another connection", lambda: app.file("ssh") != first)

        def back():
            app.run("rec back")
            time.sleep(0.2)
            return app.file("rec-back")

        check(f"pid={left.pid}" in desk.until("the shell to come back", back), "Another shell has the keyboard")
        equal(app.file("rec-lost"), None, "A command from before")

        # The window goes and the shells stay.
        app.press("ctrl+shift+b")
        equal(app.wait_exit(), 0, "Exit status of a window that detaches")
        equal(len(app.shells()), 2, "Shells without a window")
        app.process = desk.spawn(app.args, log=app.log, env=app.env)
        app.wait_main()
        app.wait_selected(left)
        app.expect_shell(left, "kept", "in a new window")

        # Commands reach the session as well.
        rows = json.loads(desk.run([desk.binary, "ls", "--json", "-s", app.name]))
        equal([row["id"] for row in rows], [left.pane, right.pane], "Terminals")

        app.press("ctrl+shift+q", "Return")
        equal(app.wait_exit(), 0, "Exit status of a session that ends")
        desk.until("the shells to end", lambda: not app.shells())
        desk.until(
            "the server to release its name",
            lambda: app.name not in desk.run([desk.binary, "sessions"]).decode().splitlines(),
        )


@test
def activity_refresh(desk):
    """A blocker moving to the top keeps the selected idle terminal selected."""
    # Other cases leave recovery checkpoints, which sort above idle panes.
    with patch.dict(desk.env, XDG_STATE_HOME=str(desk.root / "inbox-test-state")):
        app = desk.app("--tabs", "3")
    first, second, third = app.launch()
    app.press("ctrl+shift+n")
    time.sleep(0.5)
    app.press("ctrl+i", "Down")
    third.emit("\033]7501;state=blocked:kind=permission\007")
    desk.until("the new request", lambda: any(
        session["name"] == app.name and any(
            item["status"] == "blocked" and item["id"] == third.pane for item in session["items"]
        )
        for session in json.loads(desk.run([desk.binary, "activity", "--json"]))["here"]["sessions"]
    ))
    time.sleep(2.2)  # At least one refresh of the local board.
    app.press("Return")
    app.wait_selected(second)
    app.expect_shell(second)
    check(first.alive(), "The old selection was closed")


@test
def activity_across_projects(desk):
    """The inbox focuses the selected split even in a detached desktop session."""
    first = desk.app()
    left, = first.launch()
    first.press("ctrl+shift+d")
    right = first.wait_shells(2)[1]
    first.wait_selected(right)
    first.press("ctrl+alt+Left")
    first.wait_selected(left)
    first.press("ctrl+shift+b")
    desk.until("the first session to detach", lambda: not first.windows())
    second = desk.app()
    second.launch()
    second.press("ctrl+shift+n")
    second.type(first.name)
    time.sleep(0.6)
    second.press("Down", "Return")
    first.wait_main()
    first.wait_selected(right)
    first.expect_shell(right)


@test
def command_automations(desk):
    """Shell status rules receive the exit code, and the host reloads rule changes."""
    config = desk.dirs["config"] / "multi-term"
    config.mkdir(exist_ok=True)
    events = desk.root / "commands.log"
    script = desk.root / "command-hook"
    script.write_text('#!/bin/sh\necho "$MULTI_TERM_EVENT $MULTI_TERM_PANE $MULTI_TERM_EXIT_CODE" >> "' + str(events) + '"\n')
    script.chmod(0o700)
    app = desk.app()
    app.launch()
    (config / "automations.toml").write_text("".join(
        f'[[on]]\nevent = "{event}"\nsession = "{app.name}"\nrun = ["{script}"]\n'
        for event in ("command_succeeded", "command_failed")
    ))
    integration = Path(__file__).resolve().parents[2] / "share/shell-integration/acid.bash"
    shutil.copyfile(integration, app.dir / "marks")
    app.run('source "$MT_DIR/marks"')
    time.sleep(1.4)
    app.run("false")
    desk.until("the failure hook", lambda: events.exists() and "command_failed 1 1" in events.read_text())
    app.run("true")
    desk.until("the success hook", lambda: events.read_text().endswith("command_succeeded 1 0\n"))


def example_repository(desk):
    repo = Path(tempfile.mkdtemp(prefix="Review project ", dir=desk.root))
    (repo / "example").write_text("original\n")

    def git(*args):
        desk.run(["git", "-C", repo, *args])

    git("init", "-q")
    git("add", "example")
    git("-c", "user.name=Test", "-c", "user.email=test@example.org", "commit", "-qm", "base")
    return repo


def checkpoint(desk, app, server=False):
    root = desk.dirs["state"] / "multi-term" / "recovery"
    for file in root.glob("*/" + app.name.encode().hex() + ".json"):
        if (file.parent.name == "server") == server:
            return json.loads(file.read_text())


@test
def pinned_project_reopen(desk):
    """Keep a pinned layout on quit, including exact native Claude ID. Undo never replays commands."""
    with offline_agents(desk):
        app = desk.app()
        left, = app.launch()
        app.press("ctrl+shift+t")
        _, old = app.wait_shells(2)
        app.wait_selected(old)
        app.press("ctrl+shift+w")
        app.wait_shells(1)
        app.press("ctrl+alt+u")
        _, fresh = app.wait_shells(2)
        app.wait_selected(fresh)
        check(old.pid != fresh.pid, "Expected a fresh shell")
        app.press("F1")
        app.type("pin or unpin", enter=True)
        saved = desk.dirs["state"] / "multi-term/projects/workspaces.json"
        desk.until("project saved", saved.exists)
        app.press("ctrl+alt+p", "Escape", "F1")
        app.type("toggle background notifications", enter=True)
        app.press("ctrl+shift+l", "Down", "Return")
        app.wait_file("pty-4")
        flags = json.loads(app.wait_file("options-4"))
        conversation = flags[flags.index("--session-id")+1]
        app.press("ctrl+shift+q", "Return")
        app.wait_exit()
        data = checkpoint(desk, app)
        equal(data["ids"], [1, 3, 4], "Quit lost pinned layout")
        check(data["notifications"], "Background preference was lost")
        (app.dir / "options-4").unlink()
        (desk.dirs["state"] / "multi-term/welcome-v1").touch()
        app.process = desk.spawn([desk.binary], log=app.log, env=app.env)
        app.wait_main()
        flags = json.loads(app.wait_file("options-4"))
        equal(flags[flags.index("--resume")+1], conversation, "Wrong Claude conversation")


@test
def review_local_actions(desk):
    """Review a line, run tests on a clean copy, then publish to a local bare repository with a stub gh."""
    with offline_agents(desk):
        repo = example_repository(desk)
        bare = desk.root / "origin.git"
        desk.run(["git", "init", "--bare", "-q", bare])
        for key, value in (("user.name", "Author"), ("user.email", "example@example.org")):
            desk.run(["git", "-C", repo, "config", key, value])
        desk.run(["git", "-C", repo, "remote", "add", "origin", bare])
        (repo / "Makefile").write_text("test:\n\tgrep -q revised example && echo ok > \"$$MT_DIR/verified\"\n")
        desk.run(["git", "-C", repo, "add", "Makefile"])
        desk.run(["git", "-C", repo, "commit", "-qm", "runner"])
        stubs=desk.root / "test-gh"
        stubs.mkdir(exist_ok=True)
        gh = stubs / "gh"
        gh.write_text('#!/bin/sh\nprintf "%s\\n" "$@" > "$MT_DIR/published"\n')
        gh.chmod(0o700)
        with patch.dict(desk.env, PATH=str(stubs)+":"+desk.env["PATH"]):
            app = desk.app("--team","codex","--workers","1","--worktrees","-d",str(repo))
            app.wait_main()
            tree = Path(json.loads(app.wait_file("pty-2"))[2])
            (tree/"example").write_text("revised\n")
            app.press("alt+2", "ctrl+shift+z")
            time.sleep(0.6)
            app.press("Down","c")
            app.type("Check whitespace", enter=True)
            desk.until("line comment",lambda: "example:1" in (app.file("typed-2") or ""))
            app.press("t","Return")
            app.wait_file("verified")
            time.sleep(0.35)
            app.press("b")
            app.type("Revise example",enter=True)
            desk.until("local branch",lambda: list((repo/".git/refs/heads/acid").glob("review-*")))
            time.sleep(0.3)
            check(not list((bare/"refs/heads/acid").glob("review-*")), "Implicit push")
            app.press("p","Return")
            check("--draft" in app.wait_file("published"), "Expected a draft")
            check(list((bare/"refs/heads/acid").glob("review-*")), "Missing remote branch")
            equal((repo/"example").read_text(),"original\n","Changed the primary checkout")


@test
def review_workers(desk):
    """A blocked worker surfaces in the inbox. Apply only an approved worker diff."""
    repo = example_repository(desk)
    config = desk.dirs["config"] / "multi-term"
    config.mkdir(exist_ok=True)
    log = desk.root / "automation"
    action = desk.root / "record-event"
    action.write_text('#!/bin/sh\necho "$MULTI_TERM_EVENT $MULTI_TERM_PANE" >> "' + str(log) + '"\n')
    action.chmod(0o700)
    (config / "automations.toml").write_text(f'[[on]]\nevent = "blocked"\nrun = ["{action}"]\n')
    with offline_agents(desk):
        app = desk.app("--host", "local", "-d", str(repo))
        left, = app.launch()
        app.press("ctrl+shift+l", "Tab", "w", "ctrl+Return")
        manager, one, two = [Path(json.loads(app.wait_file(f"pty-{n}"))[2]) for n in (2, 3, 4)]
        equal(manager, repo, "Main tree")
        check(len({manager, one, two}) == 3, "Workers share files")
        (one / "example").write_text("reviewed\n")
        (one / "added").write_text("new file\n")
        (one / "aaa").write_text("excluded\n")
        control(app, "team", "send", "Worker 2", "permission", "--title", "Release check", pane=2)
        desk.until("the event rule", log.exists)
        app.press("alt+1", "ctrl+shift+n")
        app.type(app.name)
        desk.until("blocked worker", lambda: any(
            s["name"] == app.name and any(i["status"] == "blocked" and i["id"] == 4 for i in s["items"])
            for s in json.loads(desk.run([desk.binary, "activity", "--json"]))["here"]["sessions"]
        ))
        time.sleep(0.4)
        app.press("Return")
        desk.until("the blocked terminal to be selected", lambda: any(
            item["id"] == 4 and item["focused"] for item in json.loads(control(app, "ls", "--json", pane=2))
        ))
        # Review from a plain terminal must never apply an unrelated team's patch.
        app.press("alt+1", "ctrl+shift+z")
        time.sleep(0.55)
        app.press("ctrl+Return", "Return")
        time.sleep(0.4)
        equal((repo / "example").read_text(), "original\n", "Wrong team selected")
        app.press("Escape", "alt+3", "ctrl+shift+l", "Home", "Down", "ctrl+shift+z")
        time.sleep(0.7)
        app.press("f", "ctrl+Return")
        equal((repo / "example").read_text(), "original\n", "Confirmation required")
        app.press("Return")
        desk.until("the patch", lambda: (repo / "added").exists())
        equal((repo / "example").read_text(), "reviewed\n", "Applied changes")
        check(not (repo / "aaa").exists(), "An excluded file was applied")
        equal((two / "example").read_text(), "original\n", "Other checkout")
        equal(log.read_text().splitlines(), ["blocked 4"], "Once per transition")
        app.press("Escape", "alt+1")
        app.wait_selected(left)
        desk.until("worktree paths to be saved", lambda: (checkpoint(desk, app, True) or {}).get("teams"))
        app.press("ctrl+shift+q", "Return")
        equal(app.wait_exit(), 0, "Server ended")
        desk.until("server checkpoint removed", lambda: not checkpoint(desk, app, True))
        check((one / "added").is_file(), "Ending a session discarded worker files")


@test
def recover_agent_project(desk):
    """Restore a stopped task runner by exact conversation ID without repeating any requests."""
    repo = example_repository(desk)
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--worker", "claude", "--managed", "--worktrees", "-d", str(repo))
        app.wait_main()
        batch(app, "parallel review")
        app.wait_file("done-1-2")
        first = agent_call(app, 2, 1)
        check(first["cwd"] != str(repo), "Managed worker ran in the original checkout")

        def saved():
            data = checkpoint(desk, app)
            return data and data["teams"] and not data["pending"] and all(m["session"] for m in data["teams"][0]["members"])

        desk.until("saved conversations", saved)
        check("parallel review" not in json.dumps(checkpoint(desk, app)), "Brief saved")
        app.process.kill()
        app.wait_exit()
        app.process = desk.spawn([desk.binary, "-s", app.name], log=app.log, env=app.env)
        app.wait_main()
        check(not app.file("call-1-3"), "Recovery made a model call")
        app.press("alt+2")
        batch(app, "Only this worker", 2)
        direct = agent_call(app, 2, 2)
        equal(direct["cwd"], first["cwd"], "Recovered checkout")
        check(first["session"] in direct["argv"], "Lost worker conversation")
        app.wait_file("done-2-2")
        app.press("ctrl+shift+q", "Return")
        app.wait_exit()
        check(not checkpoint(desk, app), "Explicit end left recovery information")


@test
def recover_splits(desk):
    """Fresh shells start in the previous split layout and the right pane has focus."""
    app = desk.app()
    app.launch()
    app.press("ctrl+shift+d")
    right = app.wait_shells(2)[1]
    app.wait_selected(right)
    app.run("MARK=old")
    desk.until("two panes on disk", lambda: len((checkpoint(desk, app) or {}).get("ids", [])) == 2)
    app.process.kill()
    app.wait_exit()
    desk.until("old shells to exit", lambda: not app.shells())
    app.process = desk.spawn(app.args, log=app.log, env=app.env)
    app.wait_main()
    new = app.wait_shells(2)[1]
    app.wait_selected(new)
    check(new.pid != right.pid, "A process was reused")
    app.expect_shell(new, "")


@test
def server_layout(desk):
    """Saving and opening a layout in a separate session happens on its server."""
    app = desk.app("--host", "local")
    (left,) = app.launch()
    app.press("ctrl+shift+d")
    right = app.wait_shells(2)[1]
    app.wait_selected(right)
    layout_sheet(app, save=True)
    app.type(app.name, enter=True)
    desk.until("the server to save the layout", lambda: layout_file(desk, app.name).exists())
    app.expect_shell(right)
    layout_sheet(app, save=False)
    app.type(app.name, enter=True)
    panes = app.wait_shells(4)
    app.wait_selected(panes[-1])
    app.expect_shell(panes[-1])
    equal(panes[:2], [left, right], "Original panes")
    app.press("ctrl+shift+q", "Return")
    equal(app.wait_exit(), 0, "Ended")
    desk.until("the shells to exit", lambda: not app.shells())


@test
def server_team(desk):
    """The server runs the team, including messages exchanged with no window open."""
    with offline_agents(desk):
        app = desk.app("--host", "local")
        app.launch()
        app.press("ctrl+shift+l", "Tab", "ctrl+Return")
        for pane in (2, 3, 4):
            check(json.loads(app.wait_file(f"pty-{pane}"))[1], "Agent did not join")
        app.press("ctrl+shift+l", "Return")
        app.type("tell Worker 1: Review | ask Worker 2: say blue", enter=True)
        equal(json.loads(app.wait_file("got-2-1")), ["Worker 1", "It is blue"], "Peer reply")
        app.press("ctrl+shift+b")
        equal(app.wait_exit(), 0, "Detached")
        control(app, "team", "post", "Checking the parser", pane=3)
        control(app, "team", "claim", "src/parser", pane=3)
        control(app, "team", "send", "Worker 2", "say green", pane=2)
        equal(json.loads(app.wait_file("got-2-2")), ["Worker 2", "green"], "Report while detached")
        app.process = desk.spawn(app.args, log=app.log, env=app.env)
        app.wait_main()
        check("Checking the parser" in control(app, "team", "feed", pane=4), "Lost the feed on reconnect")
        app.press("ctrl+shift+l", "f", "Return")
        app.type("tell Worker 1: say back", enter=True)
        equal(json.loads(app.wait_file("got-2-3")), ["Worker 1", "back"], "Map after reconnect")
        app.press("ctrl+shift+q", "Return")
        equal(app.wait_exit(), 0, "Ended")
        desk.until("the agents to exit", lambda: not app.shells())


@test
def token_usage(desk):
    """Tokens are read from the logs of the CLIs, and its page keeps all keys to itself."""
    with tempfile.TemporaryDirectory(dir=desk.root) as directory:
        home = Path(directory)
        logs = home / ".claude/projects/app"
        logs.mkdir(parents=True)
        (home / "app/.git").mkdir(parents=True)
        (home / "app/src").mkdir()

        def respond(index, model, output, folder="app"):
            # The latest response of a log can still grow for a minute.
            stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 120))
            usage = {"input_tokens": 10, "cache_read_input_tokens": 1000, "output_tokens": output}
            message = {"id": f"m{index}", "model": model, "usage": usage}
            line = {"timestamp": stamp, "cwd": str(home / folder), "requestId": f"r{index}", "message": message}
            with (logs / "one.jsonl").open("a") as log:
                log.write(json.dumps(line) + "\n")

        def usage(by):
            rows = json.loads(desk.run([desk.binary, "stats", "--by", by, "--json"]))["usage"]
            return [(row["name"], row["total"]) for row in rows]

        with patch.dict(desk.env, CLAUDE_CONFIG_DIR=str(home / ".claude")):
            respond(1, "opus", 500)
            respond(1, "opus", 500)
            respond(2, "haiku", 90, "app/src")
            equal(usage("model"), [("opus", 1510), ("haiku", 1100)], "Tokens by model")
            equal(usage("project"), [(str(home / "app"), 2610)], "Tokens by project")

            app = desk.app()
            (shell,) = app.launch()
            before = shell.size()
            shots = []

            def changed(what):
                def probe():
                    path = desk.root / f"usage-{len(shots)}.png"
                    desk.screenshot(path)
                    picture = path.read_bytes()
                    return picture not in shots and (shots.append(picture) or True)

                desk.until(what, probe)

            changed("the terminal")
            app.press("ctrl+shift+u")
            changed("the page")
            time.sleep(1)
            for key, what in (("Down", "a selected line"), ("Tab", "the models"), ("Right", "another period")):
                app.press(key)
                changed(what)
            respond(3, "sonnet", 7000)
            changed("what was used since")
            app.type("echo leaked > $MT_DIR/leaked", enter=True)
            app.press("Escape")
            app.expect_shell(shell, where="after the usage page")
            check(app.file("leaked") is None, "Keys on the usage page ran in a shell")
            equal(shell.size(), before, "Terminal size")


@test
def agents_wait_for_the_user(desk):
    """A message never joins an unsent prompt or answers a question meant for the user."""
    with offline_agents(desk):
        app = open_team(desk, "claude", "codex", "codex")
        app.type("half a thought")
        control(app, "team", "send", "Manager", "are you there", pane=2)
        time.sleep(4)
        check(not app.file("typed-1"), "A message was typed into a draft")
        app.type(" ends", enter=True)
        equal(json.loads(app.wait_file("typed-1")), "half a thought ends", "The user's own prompt")
        equal(json.loads(app.wait_file("got-1-1")), ["Worker 1", "are you there"], "Message after the draft")

        app.press("alt+2")
        app.type("permission", enter=True)
        desk.until("the question to be noticed", lambda: "needs permission" in control(app, "team", pane=1).lower())
        control(app, "team", "send", "Worker 1", "carry on", pane=1)
        time.sleep(4)
        check(not app.file("allowed-2"), "A message answered a question for the user")
        app.press("Return")
        app.wait_file("allowed-2")
        equal(json.loads(app.wait_file("got-2-1")), ["Manager", "carry on"], "Message after the question")

        # A worker that never reports back does not leave its manager waiting.
        notice = json.loads(app.wait_file("got-1-2"))
        equal(notice[0], "Acid", "Sender of a notice")
        check("Worker 1 ended its turn without" in notice[1], f"Notice about a silent worker: {notice[1]}")
        control(app, "team", "send", "Worker 2", "fail", pane=1)
        notice = json.loads(app.wait_file("got-1-3"))[1]
        check("Worker 2" in notice, f"Notice about a worker that quit: {notice}")


@test
def agents_never_confirm_a_dialog(desk):
    """Return only follows text that has arrived, and the user is told about the rest."""
    with offline_agents(desk):
        app = open_team(desk, "claude", "codex")
        app.press("alt+2")
        app.type("dialog", enter=True)
        app.wait_file("typed-2")
        control(app, "team", "send", "Worker 1", "carry on", pane=1)
        desk.until("the refusal", lambda: "needs the user, 1 unread" in control(app, "team", pane=1))
        time.sleep(3)
        check(not app.file("trusted-2"), "A message confirmed a dialog")
        app.press("Return")
        app.wait_file("trusted-2")
        equal(json.loads(app.wait_file("got-2-1")), ["Manager", "carry on"], "Message after the dialog")


def inventory_source(app, query, path):
    app.type(query)

    def copied():
        app.press("Return")
        return app.desk.clipboard() == str(path)

    app.desk.until(f"the source of {query}", copied)


@test
def agents_inventory(desk):
    """The selected agent owns the list. Editing a user setting needs a fresh confirmation."""
    with tempfile.TemporaryDirectory(dir=desk.root) as directory, offline_agents(desk):
        root = Path(directory)
        skill = root / "skills/demo/SKILL.md"
        worker = root / "claude/skills/review/SKILL.md"
        for path in (skill, worker):
            path.parent.mkdir(parents=True)
            path.write_text("A personal skill")
        config = root / "config.toml"
        original = '[mcp_servers.docs]\ncommand = "never-run"\n'
        config.write_text(original)
        with patch.dict(desk.env, CODEX_HOME=directory, CLAUDE_CONFIG_DIR=str(root / "claude")):
            app = open_team(desk, "codex", "claude")
        app.press("ctrl+alt+s")
        inventory_source(app, "demo", skill)
        app.press("ctrl+e", "Escape")
        equal(config.read_text(), original, "Canceled change")
        app.press("ctrl+e", "Return")
        desk.until("the skill setting", lambda: "skills.config" in config.read_text())
        equal(tomllib.loads(config.read_text())["skills"]["config"], [{"path": str(skill), "enabled": False}], "Disabled skill")
        equal(skill.read_text(), "A personal skill", "Skill preserved")
        app.press("Tab")
        inventory_source(app, "docs", config)
        app.press("ctrl+e")
        newer = config.read_text() + "\n# edited outside the app\n"
        config.write_text(newer)
        app.press("Return")
        time.sleep(0.3)
        equal(config.read_text(), newer, "Stale edit discarded")
        app.press("ctrl+r")
        time.sleep(0.3)
        app.press("ctrl+e", "Return")
        desk.until("server disabled", lambda: tomllib.loads(config.read_text())["mcp_servers"]["docs"].get("enabled") is False)
        check("edited outside the app" in config.read_text(), "Lost external edit")
        app.press("Escape", "alt+2", "ctrl+alt+s")
        inventory_source(app, "review", worker)
        check(not app.file("typed-1") and not app.file("typed-2"), "Menu keys reached a CLI")


@test
def agents_inventory_remote(desk):
    """A reattached window browses and changes the server's settings, even with a different home."""
    with tempfile.TemporaryDirectory(dir=desk.root) as directory, offline_agents(desk):
        root = Path(directory)
        config = root / "config.toml"
        config.write_text('[mcp_servers.manual]\ncommand = "never-run"\n')
        with patch.dict(desk.env, CODEX_HOME=directory):
            app = desk.app("--host", "local")
            app.launch()
        app.press("ctrl+shift+b")
        equal(app.wait_exit(), 0, "Detached")
        other = root / "other"
        app.process = desk.spawn(app.args, log=app.log, env=app.env | {"CODEX_HOME": str(other)})
        app.wait_main()
        app.press("ctrl+shift+l", "m", "Tab")
        inventory_source(app, "manual", config)
        app.press("ctrl+e", "Return")
        desk.until("server-side setting", lambda: tomllib.loads(config.read_text())["mcp_servers"]["manual"].get("enabled") is False)
        check(not other.exists(), "Wrote to the client")
        app.press("Escape", "ctrl+shift+q", "Return")
        equal(app.wait_exit(), 0, "Ended")


@test
def agents_skill(desk):
    """The launcher and the command install the same skill, and neither replaces a foreign one."""
    copies = [desk.dirs["home"] / d / "skills/acid/SKILL.md" for d in (".claude", ".agents")]
    with offline_agents(desk):
        app = desk.app()
        app.launch()
        app.press("ctrl+shift+l", "s")
        desk.until("the skill", lambda: all(c.exists() for c in copies))
        app.press("Escape")
    skill = lambda *args, ok=(0,): subprocess.run(
        [desk.binary, "skill", *args], env=desk.env, capture_output=True, text=True, timeout=20
    ).returncode in ok
    check(skill("status"), "Status of an installed skill")
    copies[0].write_text("my own notes")
    check(skill("install", ok=(1,)) and skill("remove", ok=(0, 1)), "Skill commands")
    equal(copies[0].read_text(), "my own notes", "Skill of someone else")
    copies[0].unlink()


@test
def agents_control_terminals(desk):
    """Commands open, read, type into, wait for and close terminals in the background."""
    app = desk.app()
    shell, = app.launch()
    number = control(app, "run", "--name", "job", "--", "sh", "-c", "echo ready; read x; echo got $x; exit 7").strip()
    equal(number, "2", "Number of the new terminal")
    control(app, "wait", "job", "--text", "ready", "--timeout", "10s")
    app.expect_shell(shell, where="after a command opened a tab in the background")
    control(app, "type", "job", "42", "--enter")
    control(app, "wait", number, "--timeout", "10s", ok=(7,))
    check("got 42" in control(app, "read", number), "Output of the job")
    check("job" in control(app, "ls"), "List of terminals")
    control(app, "close", number)
    desk.until("the terminal to close", lambda: "job" not in control(app, "ls"))
    control(app, "read", number, ok=(3,))
    app.type("unfinished")
    desk.until("the draft to be protected", lambda: "typing" in control(app, "type", "1", "rm", ok=(0, 1)))


@test
def agents_team(desk):
    """Run providers in parallel, route one peer note and resume each CLI by ID."""
    with offline_agents(desk), patch.dict(desk.env, MT_AGENT_DELAY="0.22"):
        app = desk.app("--team", "codex", "--worker", "claude", "--managed")
        app.wait_main()
        check(not list(app.dir.glob("call-*")), "Team creation made a model call")
        batch(app, "parallel review\nin read-only mode")
        manager = agent_call(app, 1, 1)
        equal(manager["input"]["user"], "parallel review\nin read-only mode", "Manager message")
        check("read-only" in manager["argv"] and "parallel review" not in str(manager["argv"]), "Prompt or sandbox")
        app.press("ctrl+shift+b")
        desk.until("the manager to detach", lambda: not app.windows())
        app.wait_file("done-1-2")
        worker = agent_call(app, 3, 1)
        equal(worker["cmd"], "claude", "Worker CLI")
        check("dontAsk" in worker["argv"] and "Read,Glob,Grep" in worker["argv"], "Worker permissions")
        note = agent_call(app, 3, 2)
        equal(note["input"]["notes"][0][0], 1, "Peer sender")
        check(worker["session"] in note["argv"], "Peer delivery lost its context")
        summary = agent_call(app, 1, 2)
        equal(len(summary["input"]["reports"]), 3, "Reports including peer reply")
        check(manager["session"] in summary["argv"], "Manager context")
        desk.until("batch result", lambda: "Complete" in control(app, "team", "result", "1"))
        desk.run(app.args)
        app.wait_main()
        app.press("ctrl+shift+l", "Down", "Return")
        desk.until("the worker from the map", lambda: app.main()["name"].startswith("Worker 1 "))
        check("Worker 1" in control(app, "team", pane=1), "Batch assignment renamed a live peer")
        batch(app, "Only this worker", 2)
        direct = agent_call(app, 2, 2)
        equal(direct["step"], "direct", "Direct worker question")
        check(agent_call(app, 2, 1)["session"] in direct["argv"], "Direct reply lost worker context")
        check(not app.file("call-1-3"), "Direct question also sent to manager")


@test
def agents_dependencies(desk):
    """Release dependent workers only after success and retry only the unfinished branch."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--workers", "3", "--managed")
        app.wait_main()
        batch(app, "dependencies fail once")
        app.wait_file("done-1-2")
        summary = agent_call(app, 1, 2)["input"]["reports"]
        equal({r["from"]: r["status"] for r in summary}, {1: "skipped", 2: "failed", 3: "complete"}, "Partial run")
        check(not app.file("call-2-1"), "Worker started without its inputs")
        def statuses():
            boards = json.loads(desk.run([desk.binary, "activity", "--json"]))
            session = next(s for s in boards["here"]["sessions"] if s["name"] == app.name)
            return {i["id"]: i["label"] for i in session["items"]}
        desk.until("unfinished assignments", lambda: statuses().get(1) == "Incomplete")
        equal(statuses()[2], "Skipped", "Dependency status in inbox")
        batch(app, "/retry verify the small case")
        app.wait_file("done-1-3")
        check("verify the small case" in agent_call(app, 3, 2)["input"]["user"], "Lost retry clarification")
        inputs = agent_call(app, 2, 1)["input"]["prerequisites"]
        equal(inputs[0]["from"], 2, "Prerequisite worker")
        check("new frame" in inputs[0]["report"], "Prerequisite report missing")
        check(not app.file("call-4-2"), "Successful independent worker ran again")
        summary = agent_call(app, 1, 3)["input"]["reports"]
        check(any(r.get("status") == "reused" and r["from"] == 3 for r in summary), "Lost successful report")
        desk.until("complete manager", lambda: statuses().get(1) == "Complete")


@test
def agents_blocked_report(desk):
    """A successful CLI exit with a blocked report cannot unlock dependent work."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--managed")
        app.wait_main()
        batch(app, "dependencies user input")
        app.wait_file("done-1-2")
        summary = agent_call(app, 1, 2)["input"]["reports"]
        equal({r["from"]: r["status"] for r in summary}, {1: "skipped", 2: "blocked"}, "Blocked report")
        check(not app.file("call-2-1"), "Unresolved dependency launched a worker")
        desk.until("actionable item", lambda: any(
            s["name"] == app.name and any(i["status"] == "blocked" and "deployment" in i["task"] for i in s["items"])
            for s in json.loads(desk.run([desk.binary, "activity", "--json"]))["here"]["sessions"]
        ))


@test
def agents_cycle(desk):
    """Even an independent worker stays idle when the plan has a cycle."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--workers", "3", "--managed")
        app.wait_main()
        batch(app, "dependencies cycle")
        app.wait_file("done-1-1")
        desk.until("invalid plan", lambda: any(
            s["name"] == app.name and any(i["id"] == 1 and "Circular" in i["task"] for i in s["items"])
            for s in json.loads(desk.run([desk.binary, "activity", "--json"]))["here"]["sessions"]
        ))
        check(not any(app.file(f"call-{n}-1") for n in (2, 3, 4)), "Invalid plan launched work")


@test
def roster_and_hiring(desk):
    """Reload a preset without trust, then let only the manager use a single hiring grant."""
    with offline_agents(desk):
        app = desk.app()
        app.launch()
        app.press("ctrl+shift+l", "Tab", "a", "p")
        app.type("Mixed", enter=True)
        path = desk.dirs["config"] / "multi-term/teams.json"
        desk.until("preset", path.exists)
        check(not json.loads(path.read_text())["Mixed"]["auto_approve"], "Preset remembered trust")
        app.press("p", "Return", "ctrl+Return")
        app.wait_file("pty-2")
        app.type("hire pi", enter=True)
        check(json.loads(app.wait_file("hire-2-pi"))[1], "Unapproved hire")
        app.press("ctrl+shift+l", "t")
        app.type("/hire on", enter=True)
        app.press("Escape", "Escape")
        app.type("hire claude", enter=True)
        check(not json.loads(app.wait_file("hire-2-claude"))[1], "Approved hire failed")
        app.wait_file("pty-5")
        app.type("hire opencode", enter=True)
        check(json.loads(app.wait_file("hire-2-opencode"))[1], "Grant reused")


@test
def plan_approval(desk):
    """Preview stays inert across restart. Approve once, without replanning."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--workers", "2", "--managed")
        app.wait_main()
        app.press("ctrl+shift+l", "t")
        app.type("/hire", enter=True)
        app.press("ctrl+a")
        app.type("/next now", enter=True)
        app.press("ctrl+a")
        app.type("parallel review", enter=True)
        app.wait_file("done-1-1")
        def pending():
            data = checkpoint(desk, app)
            return data and data["teams"][0]["board"]["awaiting_approval"] and data["teams"][0]["board"]["tasks"]
        desk.until("the plan to be saved", pending)
        equal(checkpoint(desk,app)["teams"][0]["members"][0]["tokens"], 25, "Do not double count cached input")
        control(app, "team", "run", "1", "/approve 999", ok=(1, 2))
        control(app, "team", "run", "1", "/retry", ok=(1, 2))
        app.process.kill()
        app.wait_exit()
        app.process = desk.spawn(app.args, log=app.log, env=app.env)
        app.wait_main()
        app.press("ctrl+shift+l", "t")
        app.type("/memory")
        app.press("ctrl+Return")
        time.sleep(0.3)
        check(not app.file("call-2-1"), "A slash command approved a pending plan")
        app.press("ctrl+Return")
        app.wait_file("done-1-2")
        check(app.file("done-2-1") and "reports" in agent_call(app, 1, 2)["input"], "Plan was not reused")
        desk.until("completion", lambda: "Complete" in control(app, "team", "result", "1"))


@test
def agents_persistent_tasks(desk):
    """A blocked plan and queued work survive a restart without making a call."""
    repo = example_repository(desk)
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--workers", "3", "--managed", "-d", str(repo))
        app.wait_main()
        batch(app, "/remember Keep the parser streaming")
        batch(app, "/queue hello next")
        batch(app, "dependencies user input")
        app.wait_file("done-1-2")
        def paused():
            data = checkpoint(desk, app)
            return data and data["pending"] and data["teams"][0]["board"]["can_retry"]
        desk.until("saved tasks and reports", paused)
        equal(agent_call(app, 4, 1)["input"]["project_notes"], "Keep the parser streaming", "Shared context")
        app.process.kill()
        app.wait_exit()
        app.process = desk.spawn(app.args, log=app.log, env=app.env)
        app.wait_main()
        time.sleep(0.4)
        check(not app.file("call-1-3") and not app.file("call-3-2"), "Restored work started by itself")
        batch(app, "/retry use staging")
        app.wait_file("done-1-3")
        check(not app.file("call-4-2"), "A finished task ran twice")
        check("use staging" in agent_call(app, 3, 2)["input"]["user"], "Missing retry answer")
        desk.until("successful retry to clear pending work", lambda: not checkpoint(desk, app)["pending"])
        batch(app, "/next")
        equal(agent_call(app, 1, 4)["input"]["user"], "hello next", "Queued brief")
        app.wait_file("done-1-4")
        desk.until("saved team history", lambda: checkpoint(desk, app)["teams"][0]["board"]["past"])
        batch(app, "/history")
        batch(app, "/forget all")
        check(not app.file("call-1-5"), "A local command started a model")
        batch(app, "hello after clearing")
        equal(agent_call(app, 1, 5)["input"]["project_notes"], "", "Project notes still reaching the manager")


@test
def agents_code_handoff(desk):
    """The dependent receives new and modified files. A peer reply is read-only."""
    repo = example_repository(desk)
    with offline_agents(desk):
        app = desk.app("--host", "local", "-d", str(repo))
        app.launch()
        app.press("ctrl+shift+l", "Tab", "Down", "Down", "Down", "Down", "Right", "Down", "Right", "w", "ctrl+Return")
        desk.until("remote task runner", lambda: app.main()["name"].startswith("Manager "))
        batch(app, "dependencies handoff two rounds", 2)
        app.wait_file("done-2-2")
        downstream = agent_call(app, 3, 1)
        check(downstream["input"]["received_code"], "Missing handoff")
        check(Path(downstream["cwd"]) != Path(agent_call(app, 4, 1)["cwd"]), "Shared working tree")
        equal((repo / "example").read_text(), "original\n", "Changed the main checkout")
        check(not (repo / "upstream").exists(), "Unapproved new file")
        equal(agent_call(app, 3, 2)["input"]["notes"][0][0], 2, "Reply went to the wrong worker")
        check("read-only" in agent_call(app, 4, 2)["argv"], "Editable peer turn")
        equal(len(agent_call(app, 2, 2)["input"]["reports"]), 4, "Missing report")
        app.press("ctrl+shift+q", "Return")
        app.wait_exit()


@test
def agents_call_limits(desk):
    """A call budget reserves the summary. Retrying does not rerun successful tasks."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--managed")
        app.wait_main()
        batch(app, "/limits turns=3 rounds=0")
        batch(app, "dependencies")
        app.wait_file("done-1-2")
        check(not app.file("call-2-1"), "Overran user budget")
        check(any("Call limit" in r.get("report", "") for r in agent_call(app, 1, 2)["input"]["reports"]), "Limit not reported")
        time.sleep(0.3)
        batch(app, "/retry")
        app.wait_file("done-1-3")
        check(not app.file("call-3-2"), "Replayed success")
        check(not app.file("call-2-2"), "Used a disabled peer round")


@test
def agents_transient_retry(desk):
    """Retry transient read-only errors once and never repeat an edit automatically."""
    with offline_agents(desk):
        for options in (["--managed"], ["--allow-edits"]):
            app = desk.app("--team", "codex", *options)
            app.wait_main()
            batch(app, "transient")
            app.wait_file("done-1-2")
            if "--managed" in options:
                equal(agent_call(app, 3, 2)["step"], "worker", "Read-only retry")
            else:
                check(not app.file("call-3-2"), "Replayed an edit")
            app.press("ctrl+shift+q", "Return")
            app.wait_exit()


@test
def agents_consultation(desk):
    """An adviser reads the requester's checkout before the dependent can start."""
    repo = example_repository(desk)
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--worker", "claude", "--worker", "codex", "--allow-edits", "--worktrees", "-d", str(repo))
        app.wait_main()
        batch(app, "dependencies consultation")
        app.wait_file("done-1-2")
        original = agent_call(app, 3, 1)
        consult = agent_call(app, 3, 2)
        equal((consult["cmd"], consult["cwd"]), ("claude", original["cwd"]), "Advisor and checkout")
        check("dontAsk" in consult["argv"] and "--resume" not in consult["argv"], "Advisor borrowed write permissions or context")
        final = agent_call(app, 3, 3)
        check(original["session"] in final["argv"], "Lost requesting worker context")
        equal(final["input"]["consultation_answer"], "Use a second frame.", "Advisor answer")
        equal(agent_call(app, 2, 1)["input"]["prerequisites"][0]["report"], "Checked two frames.", "Dependency started early")


@test
def agents_workspace_controls(desk):
    """Open a native team from the launcher, hire a worker and toggle the panel."""
    from pointer import Mouse
    with offline_agents(desk):
        mouse = Mouse(desk)
        app = desk.app()
        app.launch()
        app.press("ctrl+shift+l", "t", "Return")
        for pane in (2, 3, 4):
            app.wait_file(f"pty-{pane}")
        app.press("ctrl+shift+l", "End", "Right", "Return", "Escape")
        equal(json.loads(app.wait_file("pty-5"))[:2], ["claude", True], "New native worker")
        manager = next(shell for shell in app.shells() if shell.pane == 2)
        cols = manager.size()[0]
        app.type("draft")
        mouse.click(1258, 18)
        desk.until("full terminal", lambda: manager.size()[0] > cols)
        mouse.click(1258, 18)
        desk.until("team panel reopened", lambda: manager.size()[0] == cols)
        app.type(" survives", enter=True)
        equal(json.loads(app.wait_file("typed-2")), "draft survives", "Native draft after toggling panel")
        check(not list(app.dir.glob("call-*")), "A UI action started a batch job")


@test
def agents_managed_pty(desk):
    """Managed panes stay native, including input, approval keys, hires and restarts."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--workers", "1", "--worker", "claude", "--managed")
        app.wait_main()
        for pane in (1, 2):
            check(json.loads(app.wait_file(f"pty-{pane}"))[3], "No PTY")
        check("read-only" in json.loads(app.wait_file("options-1")), "Missing Codex sandbox")
        check("Read,Glob,Grep" in json.loads(app.wait_file("options-2")), "Missing Claude tool limits")
        app.type("cancel this")
        app.press("ctrl+c")
        app.type("/help", enter=True)
        equal(json.loads(app.wait_file("typed-1")), "/help", "Native slash command")
        desk.copy("review the diff\ncheck the cases")
        app.press("ctrl+shift+v", "Return")
        desk.until("bracketed paste in the manager CLI", lambda: json.loads(app.file("typed-1")) == "review the diff\ncheck the cases")
        app.press("alt+2")
        app.type("permission", enter=True)
        app.wait_file("typed-2")
        app.press("Return")
        app.wait_file("allowed-2")
        app.press("ctrl+shift+l", "End", "Return", "Escape")
        app.wait_file("pty-3")
        check("read-only" in json.loads(app.wait_file("options-3")), "New worker lost policy")
        check(not list(app.dir.glob("call-*")), "Native input invoked batch mode")


@test
def agents_collaboration(desk):
    """Team-scoped updates are silent, advisory claims reject overlap and expire on CLI exit."""
    with offline_agents(desk):
        app = open_team(desk, "codex", "claude", "opencode")
        control(app, "team", "post", "Release freeze")
        check("Release freeze" in control(app, "team", "feed", pane=2), "Missing session update")
        control(app, "team", "claim", "docs", ok=(1,))
        app.type("post Use the streaming parser", enter=True)
        check(not json.loads(app.wait_file("posted-1"))[1], "MCP post refused")
        app.press("alt+2")
        app.type("claim src/parser", enter=True)
        check(not json.loads(app.wait_file("claim-2"))[1], "MCP claim refused")
        check("Worker 1" in control(app, "team", "claim", "src/parser/a", pane=3, ok=(1,)), "No owner on conflict")
        control(app, "team", "release", "src/parser", pane=3, ok=(1,))
        control(app, "team", "post", "API is ready", pane=3)
        desk.until("checkpoint", lambda: checkpoint(desk, app))
        data = json.dumps(checkpoint(desk, app))
        check("streaming parser" not in data and "src/parser" not in data, "Ephemeral team state persisted")
        app.press("alt+3")
        app.type("feed", enter=True)
        feed, failed = json.loads(app.wait_file("feed-3"))
        check(not failed and all(s in feed for s in ("Worker 1", "src/parser", "streaming", "API is ready")), "Feed lost an update")
        app.press("ctrl+shift+l", "Tab", "Tab", "Return")
        app.wait_file("pty-4")
        check("streaming" not in control(app, "team", "feed", pane=4), "Cross-team leak")
        control(app, "team", "feed", ok=(1,))
        control(app, "team", "claim", "src/parser", pane=4)
        app.press("alt+2")
        app.type("quit", enter=True)
        desk.until("released claim", lambda: "src/parser" not in control(app, "team", "feed", pane=1))
        control(app, "team", "claim", "src/parser/a", pane=3)
        control(app, "team", "release", "src/parser/a", pane=3)
        check(not list(app.dir.glob("got-*")), "Feed generated a prompt")


@test
def agents_context_recovery(desk):
    """A read-only worker can start with fresh context when its old session fills up."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--managed")
        app.wait_main()
        batch(app, "first review")
        app.wait_file("done-1-2")
        time.sleep(0.3)
        batch(app, "context full")
        app.wait_file("done-1-4")
        check("resume" in agent_call(app, 2, 2)["argv"], "Did not try the existing conversation")
        check("resume" not in agent_call(app, 2, 3)["argv"], "Retried a full context")
        equal(agent_call(app, 2, 2)["input"], agent_call(app, 2, 3)["input"], "Retry changed task inputs")


@test
def agents_peer_retry(desk):
    """A failed peer turn remains resumable without repeating completed assignments."""
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--managed")
        app.wait_main()
        batch(app, "peer outage")
        app.wait_file("done-1-2")
        def saved_peer():
            data = checkpoint(desk, app)
            return data and data["pending"] and data["pending"][0][1]["mail"] and data["teams"][0]["board"]["can_retry"]
        desk.until("unfinished peer request", saved_peer)
        batch(app, "/retry")
        app.wait_file("done-1-3")
        equal(agent_call(app, 3, 3)["step"], "peer", "Retried a completed assignment")
        check(not app.file("call-2-2"), "Repeated the sender's work")
        equal(agent_call(app, 1, 3)["input"]["unfinished"], 0, "Unresolved peer review")


@test
def agents_partial_handoff(desk):
    """The second attempt keeps the dependent worker's partial edits."""
    repo = example_repository(desk)
    with offline_agents(desk):
        app = desk.app("--team", "codex", "--allow-edits", "--worktrees", "-d", str(repo))
        app.wait_main()
        batch(app, "dependencies handoff partial")
        app.wait_file("done-1-2")
        check(agent_call(app, 1, 2)["input"]["unfinished"], "Expected an interrupted dependent")
        time.sleep(.25)
        batch(app, "/retry")
        app.wait_file("done-1-3")
        equal(agent_call(app, 1, 3)["input"]["unfinished"], 0, "Failed to preserve partial edits")
        equal((repo / "example").read_text(), "original\n", "Modified main checkout")


@test
def agents_cancel(desk):
    """Stop both workers and their child processes, and reject late reports."""
    with offline_agents(desk):
        app = desk.app()
        shell, = app.launch()
        app.press("ctrl+shift+l", "Tab", "Down", "Down", "Down", "Down", "Right", "ctrl+Return")
        desk.until("the manager", lambda: app.main()["name"].startswith("Manager "))
        batch(app, "pause here", 2)
        tasks = [Process(pid) for pane in (3, 4) for pid in json.loads(app.wait_file(f"blocked-{pane}-1"))]
        check(all(t.alive() for t in tasks), "Worker did not start")
        control(app, "team", "stop", "2")
        desk.until("worker process groups to stop", lambda: not any(t.alive() for t in tasks))
        check(not app.file("call-2-2"), "Cancelled reports reached the manager")
        batch(app, "hello again", 2)
        equal(agent_call(app, 2, 2)["input"]["user"], "hello again", "Next brief after Stop")
        app.press("alt+1")
        app.expect_shell(shell, where="after cancelling an agent team")


@test
def detach_and_reopen(desk):
    """With no window left, jobs continue and a second launch shows the same session."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.run("MARK=kept; count job")  # In the foreground.
    app.wait_progress("job")

    def reopen():
        client = desk.spawn(app.args, log=app.log, env=app.env)
        desk.until("the second launch to return", lambda: client.poll() is not None)
        equal(client.returncode, 0, "Exit code of the second launch")
        app.wait_main()
        equal(len(app.windows()), 1, "Windows after reopening")
        equal(app.shells(), [one, two], "Shells after reopening")

    app.press("ctrl+shift+b")
    desk.until("the window to close", lambda: not app.windows())
    app.wait_progress("job", by=10)
    check(app.identity.alive(), "Detaching ended the session")
    # Listing must neither open the window nor name sessions of other displays.
    listed = desk.run([desk.binary, "--list-sessions"]).decode().split()
    equal(listed, [app.name], "Listed sessions")
    check(not app.windows(), "Listing sessions opened a window")
    reopen()

    # Closing the window natively is the same as detaching.
    desk.swaymsg(f"[con_id={app.main()['id']}] kill")
    desk.until("the window to close", lambda: not app.windows())
    # Leave enough time to release the display server connection.
    app.wait_progress("job", by=31)
    reopen()

    app.press("ctrl+c")
    app.expect_shell(one, "kept", "after interrupting the job")
    app.press("alt+2")
    app.expect_shell(two, where="in the second tab")


@test
def reattach_preserves_terminal_size(desk):
    """The foreground job sees the compositor's final size, never the startup geometry."""
    app = desk.app()
    [shell] = app.launch()
    (app.dir / "winch.py").write_text("""
import os, signal, sys
with open(sys.argv[1], "a", buffering=1) as log:
    def record(*_):
        print(*os.get_terminal_size(0), file=log)
    signal.signal(signal.SIGWINCH, record)
    record()
    while True:
        signal.pause()
""")
    app.run("python3 -I -S $MT_DIR/winch.py $MT_DIR/sizes")
    app.wait_file("sizes")
    initial = shell.size()
    for narrower in (False, True):
        app.press("ctrl+shift+b")
        desk.until("the window to close", lambda: not app.windows())
        if narrower:
            desk.app(attach_keyboard=False).launch()
        client = desk.spawn(app.args, log=app.log, env=app.env)
        desk.until("the second launch to return", lambda: client.poll() is not None)
        equal(client.returncode, 0, "Exit code of the second launch")
        app.wait_main()
        if narrower:
            desk.until("the tile to shrink", lambda: shell.size()[0] < initial[0] * 0.6)
        # Catch transient changes even when the final size is the original one.
        time.sleep(0.45)
        seen = [tuple(map(int, line.split())) for line in app.file("sizes").splitlines()]
        equal(seen, [initial, shell.size()] if narrower else [initial], "Sizes received by the job")
    app.press("ctrl+c")
    app.expect_shell(shell, where="after reopening in a smaller tile")


@test
def closing_a_busy_terminal_asks(desk):
    """A running program is ended only after confirmation, without its neighbours."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.run("(echo $BASHPID > $MT_DIR/busy; exec sleep 600)")
    job = Process(int(app.wait_file("busy")))
    app.press("ctrl+shift+w", "Escape")
    # Reaching the other tab proves that both keys were handled.
    app.press("alt+2")
    app.expect_shell(two, where="after cancelling")
    check(job.alive() and one.alive(), "Cancelling ended the terminal")

    app.press("alt+1")
    app.wait_selected(one)
    app.press("ctrl+shift+w", "Return")
    equal(app.wait_shells(1), [two], "Shells left")
    desk.until("the program to end", lambda: not job.alive())
    app.expect_shell(two, where="after its neighbour ended")


@test
def quit_after_confirmation(desk):
    """Quitting asks first, then ends every shell and job and exits cleanly."""
    app = desk.app("--tabs", "2")
    shells = app.launch()
    app.run("(echo $BASHPID > $MT_DIR/busy; exec sleep 600)")
    job = Process(int(app.wait_file("busy")))
    app.press("alt+2")
    app.wait_selected(shells[1])

    app.press("ctrl+shift+q", "Escape")
    app.expect_shell(shells[1], where="after cancelling")
    check(job.alive(), "Cancelling ended a job")

    app.press("ctrl+shift+q", "Return")
    equal(app.wait_exit(), 0, "Exit code")
    for process in [*shells, job]:
        desk.until("every shell and job to end", lambda p=process: not p.alive())
    equal(app.windows(), [], "Windows left")
    equal(desk.run([desk.binary, "--list-sessions"]), b"", "Sessions left")


@test
def close_protects_shell_builtins(desk):
    """A command inside the shell can be busy without spawning a process."""
    app = desk.app("--tabs", "2")
    first, second = app.launch()

    def cancel_close():
        app.press("ctrl+shift+w", "Escape", "alt+2")
        app.wait_selected(second)
        equal(app.shells(), [first, second], "Closing a busy shell should ask")
        app.press("alt+1")
        app.wait_selected(first)

    # Ordinary shell, no integration. The builtin waits in canonical mode.
    app.run("echo ready > $MT_DIR/waiting; read -r word; echo $word > $MT_DIR/answer")
    app.wait_file("waiting")
    cancel_close()
    app.run("kept")
    equal(app.wait_file("answer").strip(), "kept", "Input reached the original read")
    # A builtin can also take over the line editor. In that case use the shell's mark.
    app.run(
        r"printf '\e]133;C\a'; echo ready > $MT_DIR/reading; read -er word;"
        r" printf '\e]133;D;0\a'; echo $word > $MT_DIR/edited"
    )
    app.wait_file("reading")
    cancel_close()
    app.run("edited")
    equal(app.wait_file("edited").strip(), "edited", "Input reached readline")
    app.expect_shell(first)
    app.press("ctrl+shift+w")
    equal(app.wait_shells(1), [second], "The idle shell closes directly")


def end_shell(desk, shell):
    """End a test's own shell from outside, like a lost connection."""
    os.kill(shell.pid, signal.SIGKILL)
    desk.until("the shell to end", lambda: not shell.alive())


@test
def copy_mode_keys_outlive_their_terminal(desk):
    """Return copies in copy mode. If the terminal is gone, it must not run a neighbor's draft."""
    for place in ("tab", "split", "window", "lift"):
        app = desk.app("--tabs", "2")
        one, two = app.launch()
        if place == "split":
            app.press("ctrl+shift+d")
            two = app.wait_shells(3)[2]
            app.wait_selected(two)
            app.press("ctrl+alt+Left")
            app.wait_selected(one)
        app.type("rec draft")
        app.press("ctrl+alt+Right" if place == "split" else "alt+2")
        app.wait_selected(two)
        if place == "window":
            app.press("ctrl+alt+Return")
            app.wait_floating()
        elif place == "lift":
            app.press("ctrl+shift+o", "space")
        app.press("ctrl+shift+m", "k", "shift+v")
        end_shell(desk, two)
        app.wait_selected(one)
        # Neither copy mode's keys nor a shortcut meant for the old terminal.
        app.press("Return", "Return", "y", "ctrl+shift+w")
        time.sleep(0.3)
        check(app.file("rec-draft") is None, f"A copy mode key ran a draft in the next terminal ({place})")
        check(one.alive(), f"A shortcut for the old terminal closed the next one ({place})")
        app.press("Escape")
        if place == "lift":
            app.press("Return")
        app.press("ctrl+u")
        app.expect_shell(one, where=f"after dismissing the notice ({place})")
        app.stop()


@test
def lost_shell_at_prompt(desk):
    """An unexpected shell loss can turn a single Return into a command."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.type("rec unintended")
    app.press("alt+2")
    app.wait_selected(two)
    end_shell(desk, two)
    app.wait_selected(one)
    app.press("Return")
    time.sleep(0.2)
    check(app.file("rec-unintended") is None, "A draft ran after a signal at the prompt")
    app.press("Escape", "ctrl+u")
    app.expect_shell(one)


@test
def lost_popout_above_quit(desk):
    """Copy in a pop-out must not confirm a dialog behind it, even after exit."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("alt+2", "ctrl+alt+Return")
    pop = app.wait_floating()
    desk.swaymsg(f"[con_id={app.main()['id']}] focus")
    app.wait_main()
    app.press("alt+1", "ctrl+shift+q")
    app.wait_selected(one)
    desk.swaymsg(f"[con_id={pop['id']}] focus")
    app.wait_floating()
    app.press("ctrl+shift+m")
    end_shell(desk, two)
    app.wait_selected(one)
    app.press("Return")
    time.sleep(0.3)
    check(one.alive(), "A copy command approved Quit in the main window")
    app.press("Escape", "Escape")
    app.expect_shell(one)


@test
def unfinished_line_outlives_its_terminal(desk):
    """An exit in the middle of a line holds the rest. An exit the user asked for does not."""
    app = desk.app("--tabs", "4")
    one, two, three, four = app.launch()
    app.press("alt+4")
    app.wait_selected(four)
    app.type("rec draft")
    app.press("alt+3")
    app.wait_selected(three)
    app.type("echo unfinished")
    end_shell(desk, three)
    app.wait_selected(four)
    app.type(" line", enter=True)
    time.sleep(0.3)
    check(app.file("rec-draft") is None, "The rest of a line ran a draft in the next terminal")
    app.press("Escape", "ctrl+u")
    app.expect_shell(four, where="after dismissing the notice")
    app.run("exit")
    app.wait_shells(2)
    app.wait_selected(two)
    app.expect_shell(two, where="right after typing exit")
    app.press("ctrl+d")
    app.wait_shells(1)
    app.wait_selected(one)
    app.expect_shell(one, where="right after Ctrl+D")


@test
def dialog_outlives_terminal(desk):
    """An exit under a dialog cannot redirect text or confirm a command in a neighbor."""
    for dialog in ("find", "rename", "confirm"):
        app = desk.app("--tabs", "2")
        _, other = app.launch()
        if dialog == "confirm":
            # Keep unsubmitted text in the shell that will come to the front.
            app.press("alt+2")
            app.wait_selected(other)
            app.type("rec unexpected")
            app.press("alt+1")
        app.run("echo ready > $MT_DIR/busy; until [[ -e $MT_DIR/go ]]; do sleep .05; done; exit")
        app.wait_file("busy")
        app.press({"find": "ctrl+shift+f", "rename": "ctrl+shift+r", "confirm": "ctrl+shift+w"}[dialog])
        if dialog != "confirm":
            app.type("first")
        (app.dir / "go").touch()
        app.wait_selected(other)
        if dialog == "confirm":
            app.press("Return", "ctrl+u")
        else:
            app.type("last; rec unexpected", enter=True)
            if dialog == "find":
                app.press("Escape")
        time.sleep(0.2)
        check(app.file("rec-unexpected") is None, f"{dialog} sent input into the next terminal")
        app.expect_shell(other, where=f"after dismissing {dialog}")
        app.stop()


@test
def close_protects_shell_jobs(desk):
    """A background job, stopped job or exec'd program needs confirmation."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.run("(echo $BASHPID > $MT_DIR/background; exec sleep 300) &")
    background = Process(int(app.wait_file("background")))
    app.expect_shell(one)
    app.press("ctrl+shift+w", "Escape")
    app.expect_shell(one, where="after keeping the background job")
    check(background.alive(), "Background job killed")
    app.run("kill %1; wait")
    desk.until("background job to end", lambda: not background.alive())
    app.run("(echo $BASHPID > $MT_DIR/foreground; exec sleep 300)")
    stopped = Process(int(app.wait_file("foreground")))
    app.press("ctrl+z")
    app.expect_shell(one)
    app.press("ctrl+shift+w", "Escape")
    app.expect_shell(one, where="after keeping the stopped job")
    check(stopped.alive(), "Suspended job killed")
    app.press("alt+2")
    app.wait_selected(two)
    app.run("exec sleep 300")
    desk.until("replacement program", lambda: Path(f"/proc/{two.pid}/comm").read_text().strip() == "sleep")
    app.press("ctrl+shift+w", "Escape", "alt+1")
    app.wait_selected(one)
    check(two.alive(), "Replacement program killed")
    app.press("alt+2", "ctrl+shift+w", "Return")
    equal(app.wait_shells(1), [one], "Only the confirmed terminal should end")


@test
def confirmed_close_hangs_up_the_shells_jobs(desk):
    """A normal background job belongs to the shell. A disowned job does not."""
    app = desk.app("--tabs", "2")
    shells = app.launch()
    for index, shell in enumerate(shells):
        app.wait_selected(shell)
        app.run(f"sleep 40 & echo $! > $MT_DIR/job{index}; "
                f"sleep 40 & echo $! > $MT_DIR/kept{index}; disown")
        job = Process(int(app.wait_file(f"job{index}")))
        kept = Process(int(app.wait_file(f"kept{index}")))
        app.expect_shell(shell)
        check(job.alive() and kept.alive(), "Failed to start both jobs")
        if index == 0:
            app.press("ctrl+shift+w", "Return")
            equal(app.wait_shells(1), shells[1:], "Only one shell closed")
        else:
            app.press("ctrl+shift+q", "Return")
            equal(app.wait_exit(), 0, "End session")
        desk.until("the shell to hang up its job", lambda: not job.alive())
        check(kept.alive(), "Disowned job was terminated")


@test
def dock_last_ephemeral_window(desk):
    """Closing the main window and docking its only pop-out preserves all jobs."""
    app = desk.app("--ephemeral", "--tabs", "2")
    one, two = app.launch()
    app.run("count busy")
    app.wait_progress("busy")
    app.press("alt+2")
    app.wait_selected(two)
    app.press("ctrl+alt+Return")
    app.wait_floating()
    desk.swaymsg(f"[con_id={app.main()['id']}] kill")
    desk.until("the main window to close", lambda: not app.main())
    floating = app.wait_floating()
    desk.swaymsg(f"[con_id={floating['id']}] kill")
    app.wait_progress("busy", by=5)
    app.press("Escape", "ctrl+alt+Return")
    app.wait_main()
    app.wait_progress("busy")
    app.expect_shell(two, where="after docking the last floating window")
    equal(app.shells(), [one, two], "Shells kept after docking")


@test
def copy_and_safe_paste(desk):
    """Copying uses the native clipboard. Pasted text waits for Enter."""
    app = desk.app()
    [shell] = app.launch()
    app.run("printf 'copy-%s\\n' $((6 * 7)); echo done > $MT_DIR/printed")
    app.wait_file("printed")
    app.press("ctrl+shift+a", "ctrl+shift+c")
    desk.until("the copied text", lambda: "copy-42" in desk.clipboard().splitlines())

    # Several lines, then an attempt to end the bracketed paste early.
    desk.copy("rec first\nrec second\x1b[201~\nrec third\n")
    app.press("ctrl+shift+v")
    app.press("ctrl+c")
    app.expect_shell(shell, where="after abandoning a paste")
    for name in ("first", "second", "third"):
        check(app.file(f"rec-{name}") is None, f"Pasting ran '{name}' without Enter")

    desk.copy("rec pasted")
    app.press("ctrl+shift+v", "Return")
    check(f"pid={shell.pid}\n" in app.wait_file("rec-pasted"), "The paste reached another shell")


@contextmanager
def offer(desk, text, primary=False):
    """Own a selection, but answer no request until the process gets SIGCONT."""
    source = desk.spawn([desk.tools["wl-copy"], "--foreground", *(["--primary"] if primary else []), "--", text])
    read = [desk.tools["wl-paste"], "--no-newline", *(["--primary"] if primary else [])]
    desk.until("the selection to be set", lambda: desk.run(read, ok=(0, 1)).decode() == text)
    source.send_signal(signal.SIGSTOP)
    desk.until("its owner to stop", lambda: proc_stat(source.pid)[0] == "T")
    try:
        yield source
    finally:
        source.kill()
        source.wait()


@test
def paste_from_a_slow_program(desk):
    """Other tabs stay usable. The text and the keys after it still reach the right shell, in order."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    for primary, key in ((False, "ctrl+shift+v"), (True, "shift+Insert")):
        name = f"slow-{primary}"
        with offer(desk, f"rec {name}", primary) as source:
            app.press(key, "x", "Return", "alt+2")
            began = time.monotonic()
            app.expect_shell(two, where="while the first tab waits for the clipboard")
            check(time.monotonic() - began < 2, "A slow clipboard held up another tab")
            check(app.file(f"rec-{name}x") is None, "A key overtook the paste before it")
            source.send_signal(signal.SIGCONT)
            check(f"pid={one.pid}\n" in app.wait_file(f"rec-{name}x"), "The paste reached another shell")
            app.press("alt+1")
            app.expect_shell(one, where="after a slow paste")


@test
def paste_does_not_outlive_its_program(desk):
    """An editor's late paste never runs in the shell. Type-ahead during a plain command still does."""
    app = desk.app()
    [shell] = app.launch()
    for name, enter, leave in (
        ("editor", r"stty raw -echo; printf '\e[?1049h'", r"printf '\e[?1049l'; stty sane"),
        ("login", "stty raw -echo", "stty sane"),
        ("plain", ":", ":"),
    ):
        app.run(f"({enter}; echo > $MT_DIR/{name}-ready; until [ -e $MT_DIR/{name}-end ]; do sleep .05; done; "
                f"{leave}; echo > $MT_DIR/{name}-gone)")
        app.wait_file(f"{name}-ready")
        with offer(desk, f"rec late-{name}") as source:
            app.press("ctrl+shift+v", "Return")
            (app.dir / f"{name}-end").touch()
            app.wait_file(f"{name}-gone")
            time.sleep(0.2)
            source.send_signal(signal.SIGCONT)
            if name == "plain":
                app.wait_file(f"rec-late-{name}")
            else:
                time.sleep(0.4)
                check(app.file(f"rec-late-{name}") is None, f"The shell ran a paste meant for the {name}")
                app.press("Escape")
        app.expect_shell(shell, where=f"after a late paste ({name})")


@test
def paste_waiting_behind_another(desk):
    """Recheck an editor's paste when a slower primary selection finally arrives."""
    app = desk.app()
    [shell] = app.launch()
    app.run(
        r"echo ready > $MT_DIR/plain; until [[ -e $MT_DIR/start ]]; do sleep .05; done; "
        r"(stty raw -echo; printf '\e[?1049h'; echo started > $MT_DIR/editing; "
        r"until [[ -e $MT_DIR/stop ]]; do sleep .05; done; "
        r"printf '\e[?1049l'; stty sane); echo done > $MT_DIR/prompt"
    )
    app.wait_file("plain")
    with offer(desk, ":; ", primary=True) as first:
        app.press("shift+Insert")
        (app.dir / "start").touch()
        app.wait_file("editing")
        desk.copy("rec overtaken")
        app.press("ctrl+shift+v", "Return")
        time.sleep(0.25)
        (app.dir / "stop").touch()
        app.wait_file("prompt")
        time.sleep(0.1)
        first.send_signal(signal.SIGCONT)
        time.sleep(0.5)
        check(app.file("rec-overtaken") is None, "A queued paste missed its editor and ran in the shell")
        app.press("Escape", "ctrl+u")
    app.expect_shell(shell, where="after pastes from two owners")


@test
def paste_after_hidden_input(desk):
    """When read -s times out, its paste must not reach the same shell's next prompt."""
    app = desk.app()
    [shell] = app.launch()
    with offer(desk, "rec late-hidden") as source:
        app.run("echo ready > $MT_DIR/secret; read -rst 1.8 value; echo done > $MT_DIR/prompt")
        app.wait_file("secret")
        time.sleep(0.1)
        app.press("ctrl+shift+v", "Return")
        check(app.file("prompt") is None, "The read was already over before paste")
        app.wait_file("prompt")
        time.sleep(0.1)
        source.send_signal(signal.SIGCONT)
        time.sleep(0.45)
        check(app.file("rec-late-hidden") is None, "Input for read -s reached the next prompt")
        app.press("Escape")
    app.expect_shell(shell, where="after a silent read timed out")


@test
def paste_follows_its_field(desk):
    """Slow field reads stay in order. Closing or replacing the field cancels the read."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    with offer(desk, "Marmalade") as source:
        app.press("ctrl+shift+r", "ctrl+v", "x", "Return")
        time.sleep(0.65)
        source.send_signal(signal.SIGCONT)
        app.expect_shell(one, where="after a delayed rename")
    app.press("alt+2", "ctrl+shift+k")
    app.type("marmaladex", enter=True)
    app.wait_selected(one)

    # Open the very same field, with the same tab, before the first
    # owner's reply. It must never reach this new edit or the shell.
    with offer(desk, "late") as source:
        began = time.monotonic()
        app.press("ctrl+shift+r", "ctrl+v", "Return", "Escape", "ctrl+shift+r")
        app.type("fresh")
        source.send_signal(signal.SIGCONT)
        time.sleep(0.2)
        app.press("Return", "alt+2")
        app.wait_selected(two)
        check(time.monotonic() - began < 2.5, "A clipboard read blocked the next edit")
    app.press("ctrl+shift+k")
    app.type("fresh", enter=True)
    app.expect_shell(one, where="after cancelling an old field paste")

    # Replacing a pending paste need not wait for a silent owner.
    with offer(desk, "silent"):
        began = time.monotonic()
        app.press("ctrl+shift+r", "ctrl+v", "ctrl+a")
        app.type("ocean", enter=True)
        app.press("alt+2")
        app.wait_selected(two)
        check(time.monotonic() - began < 2.5, "A pending paste prevented replacing a field")
    app.press("ctrl+shift+k")
    app.type("ocean", enter=True)
    app.expect_shell(one, where="after typing over a slow paste")


@test
def paste_that_never_arrives(desk):
    """A paste that fails or is cancelled takes the keys after it along, and the shell stays usable."""
    app = desk.app()
    [shell] = app.launch()
    with offer(desk, "lost"):
        app.type("rec typed")
        app.press("ctrl+shift+v", "Return")
        # The program that owns the clipboard gets four seconds without any data.
        time.sleep(4.5)
        app.press("Return")
        time.sleep(0.1)
        check(not list(app.dir.glob("rec-typed*")), "A command ran without the text pasted into it")
        # Escape dismisses the message. What was typed before the paste is still there.
        app.press("Escape", "Return")
        check(f"pid={shell.pid}\n" in app.wait_file("rec-typed"), "The text before the paste was lost")

        app.type("rec cancel")
        app.press("ctrl+shift+v", "Return")
        time.sleep(0.8)
        app.press("ctrl+c")
        # Ctrl+C only cancelled the paste. The shell did not abandon its line.
        app.type("led", enter=True)
        app.wait_file("rec-cancelled")
        app.expect_shell(shell, where="after cancelling a paste")


@test
def copy_to_a_slow_program(desk):
    """A program that asks for the clipboard and does not read it holds nothing up."""
    app = desk.app()
    [shell] = app.launch()
    # Far more than any pipe holds, so that sending it depends on the reader.
    size = 3_000_000
    app.run(f"printf '\\033]52;c;%s\\007' \"$(head -c {size} /dev/zero | tr '\\0' x | base64 -w0)\"; echo > $MT_DIR/sent")
    app.wait_file("sent")
    desk.until("the copied text", lambda: len(desk.clipboard()) == size)
    reader = subprocess.Popen(
        [desk.tools["wl-paste"], "--no-newline"], env=desk.env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
    )
    desk.started.append(reader)
    time.sleep(0.5)
    try:
        app.expect_shell(shell, where="while another program is slow to paste")
        app.run("printf '\\033]52;c;bmV3ZXI=\\007'")
        desk.until("a fresh copy while the previous one is still sending", lambda: desk.clipboard() == "newer")
    finally:
        text = reader.stdout.read()
        reader.wait()
    check(text == b"x" * size, f"The slow program received {len(text)} of {size} bytes")


@test
def copy_mode_find_and_yank(desk):
    """Find an older line, keep reading while more output arrives, then yank it."""
    app = desk.app()
    [shell] = app.launch()
    app.run("MARK=copy; seq -f 'job-%03g' 160; echo ready > $MT_DIR/index")
    app.wait_file("index")
    app.press("ctrl+shift+f")
    app.type("job-077")
    app.press("ctrl+shift+c")
    desk.until("the correct line", lambda: desk.clipboard() == "job-077")
    app.press("ctrl+shift+m", "shift+v", "j", "j", "y")
    desk.until("three complete lines", lambda: desk.clipboard() == "job-077\njob-078\njob-079\n")
    app.expect_shell(shell, "copy", "after yanking keyboard selection")
    app.run("count tracked & (for i in {1..100}; do seq 10; sleep .05; done) &")
    app.wait_progress("tracked")
    app.press("ctrl+shift+m", "g", "g", "Down", "shift+v", "Down")
    app.wait_progress("tracked", by=6)
    app.press("y")
    desk.until("the original two lines while scrolling", lambda: desk.clipboard() == "job-001\njob-002\n")
    app.expect_shell(shell, "copy", "after copying during live output")


@test
def recover_after_interrupted_editor(desk):
    """A failed foreground application must not leave the shell speaking CSI-u."""
    app = desk.app("--tabs", "2")
    one, _ = app.launch()
    snippet = Path(__file__).resolve().parents[2] / "share/shell-integration/acid.bash"
    (desk.dirs["home"] / "prompt.bash").write_bytes(snippet.read_bytes())
    app.run("MARK=preserved; echo ready > $MT_DIR/ready")
    app.wait_file("ready")
    for name in ("plain", "marks"):
        if name == "marks":
            app.run("source ~/prompt.bash; echo ready > $MT_DIR/hooked")
            app.wait_file("hooked")
        # Emulate a TUI on the other side of a dropped connection. Let its
        # process group own the terminal until its output has been read.
        app.run(r"(printf '\e[?1049h\e[?25l\e[?1004h\e[?1000;1006h\e[>4;2m\e[=3;1u\e[?2031h'; "
                f"sleep 0.2; echo done > $MT_DIR/{name}; exit 255)")
        app.wait_file(name)
        time.sleep(0.2)
        app.press("alt+2", "alt+1")
        app.wait_selected(one)
        app.expect_shell(one, "preserved", f"after interruption ({name})")


@test
def reset_terminal_input(desk):
    """The manual recovery leaves history intact, cancels a paste and sends no command."""
    app = desk.app()
    [one] = app.launch()
    app.run("MARK=kept; seq -f 'saved-%04g' 100; echo ready > $MT_DIR/list")
    app.wait_file("list")
    with offer(desk, "rec unwanted") as source:
        app.press("ctrl+shift+v", "Return")
        # Deliberately no foreground transition. Only an explicit reset can
        # return from this screen.
        one.emit("\x1b[?1049h\x1b[>4;2m\x1b[=3;1u\x1b[?25l\x1b[?1000hSTRANDED")
        time.sleep(0.15)
        app.press("F1")
        app.type("reset terminal input", enter=True)
        time.sleep(0.3)
        source.send_signal(signal.SIGCONT)
        app.expect_shell(one, "kept", "after input reset")
        check(app.file("rec-unwanted") is None, "A paste escaped into the shell")
    desk.copy("before")
    app.press("ctrl+shift+a", "ctrl+shift+c")
    desk.until("the original scrollback", lambda: "saved-0001" in desk.clipboard().splitlines())
    check("STRANDED" not in desk.clipboard(), "Alternate screen leaked into history")


@test
def prompt_marks_and_output(desk):
    """Optional shell marks let the user copy output without prompt or command text."""
    app = desk.app()
    [shell] = app.launch()
    snippet = Path(__file__).resolve().parents[2] / "share/shell-integration/acid.bash"
    (desk.dirs["home"] / "prompt.bash").write_bytes(snippet.read_bytes())
    app.run("source ~/prompt.bash; echo ready > $MT_DIR/hooked")
    app.wait_file("hooked")
    app.run("printf 'item-%02d\\n' {1..95}; echo ready > $MT_DIR/list")
    app.wait_file("list")
    app.press("ctrl+shift+x", "ctrl+shift+c")
    expected = "\n".join(f"item-{i:02}" for i in range(1, 96))
    desk.until("only the 95 output lines", lambda: desk.clipboard() == expected)
    last = "printf 'ok 界\\n'; echo ready > $MT_DIR/result"
    app.run(last)
    app.wait_file("result")
    app.press("ctrl+shift+x", "ctrl+shift+c")
    desk.until("only the short output", lambda: desk.clipboard() == "ok 界")
    app.press("ctrl+shift+m", "ctrl+shift+Up", "ctrl+shift+Up", "ctrl+shift+Down", "shift+v", "y")
    desk.until("the last command's prompt", lambda: desk.clipboard() == f"$ {last}\n")
    app.expect_shell(shell, where="after jumping to shell prompts")


@test
def live_status_filter(desk):
    """A command may fail after the filter has opened. The new result must be selected."""
    app = desk.app("--tabs", "2")
    job, other = app.launch()
    snippet = Path(__file__).resolve().parents[2] / "share/shell-integration/acid.bash"
    (desk.dirs["home"] / "prompt.bash").write_bytes(snippet.read_bytes())
    app.run("source ~/prompt.bash; echo ready > $MT_DIR/hooked")
    app.wait_file("hooked")
    app.run('until [[ -e $MT_DIR/go ]]; do sleep .025; done; false')
    app.press("alt+2")
    app.wait_selected(other)
    app.press("ctrl+shift+o")
    # "#" alone matches every terminal, so it selects the first one for a moment.
    # See that happen, or it could later be taken for the result of the job.
    app.type("#")
    app.wait_selected(job)
    app.type("failed")
    app.wait_selected(other)
    (app.dir / "go").touch()
    app.wait_selected(job)
    app.press("Return")
    app.expect_shell(job, where="in the newly failed terminal")
    app.press("alt+2")
    app.wait_selected(other)
    # A consumed failure shouldn't show up again when using the switcher.
    app.press("ctrl+shift+k")
    app.type("#failed", enter=True)
    app.press("Escape")
    app.expect_shell(other, where="after the failure was acknowledged")


@test
def jump_to_alerts(desk):
    """A failed job and a bell in different splits are each visited only once."""
    keys = desk.dirs["config"] / "multi-term/keys.toml"
    keys.parent.mkdir()
    keys.write_text('f6 = "next-alert"\n')
    app = desk.app("--tabs", "2")
    first, other = app.launch()
    snippet = Path(__file__).resolve().parents[2] / "share/shell-integration/acid.bash"
    (desk.dirs["home"] / "prompt.bash").write_bytes(snippet.read_bytes())
    app.run("source ~/prompt.bash; echo ready > $MT_DIR/hooked")
    app.wait_file("hooked")
    wait = 'until [[ -e $MT_DIR/go ]]; do sleep .025; done; '
    app.run(wait + "echo ready > $MT_DIR/first; false")
    app.press("ctrl+shift+d")
    _, _, split = app.wait_shells(3)
    app.wait_selected(split)
    app.run(wait + "printf '\\a'; echo ready > $MT_DIR/bell")
    app.press("alt+2")
    app.wait_selected(other)
    (app.dir / "go").touch()
    app.wait_file("first")
    app.wait_file("bell")
    app.press("ctrl+shift+p")
    app.type("Next alert")
    # The process refresh is coalesced at 115 ms.
    time.sleep(.25)
    app.press("Return")
    app.wait_selected(first)
    app.press("f6")
    app.wait_selected(split)
    app.press("alt+2")
    app.wait_selected(other)
    app.press("f6")
    app.expect_shell(other, where="after all alerts were seen")


@test
def copy_mode_per_pane(desk):
    """Panes keep their mode across switches. Pasting and typing cannot reach a protected shell."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.run("MARK=original; echo done > $MT_DIR/ready")
    app.wait_file("ready")
    desk.copy("rec leaked")
    app.press("ctrl+shift+m", "alt+2")
    app.expect_shell(two, where="in a different terminal")
    app.press("alt+1")
    app.wait_selected(one)
    app.press("ctrl+shift+v", "Escape", "Return")
    app.expect_shell(one, "original", "after leaving copy mode")
    check(app.file("rec-leaked") is None, "A paste reached the shell while copy mode was active")
    app.press("ctrl+shift+o", "space", "ctrl+shift+m")
    app.type("xz")
    app.press("Escape")
    app.expect_shell(one, "original", "after exiting copy mode in a floating preview")


@test
def search_keeps_keys_from_the_shell(desk):
    """The find bar takes the keyboard, then gives it back."""
    app = desk.app()
    [shell] = app.launch()
    app.run("MARK=found; seq 200")
    app.press("ctrl+shift+f")
    app.type("rec leaked", enter=True)
    app.press("Escape")
    app.expect_shell(shell, "found", "after closing the find bar")
    check(app.file("rec-leaked") is None, "Text typed in the find bar ran in the shell")


@test
def search_workspace_and_copy(desk):
    """Jump to a hidden terminal, find a regex, and copy the actual grid selection."""
    app = desk.app("--tabs", "3")
    one, two, _ = app.launch()
    app.press("alt+2")
    app.wait_selected(two)
    app.run("MARK=job; seq -f 'runner-%04g' 5000; echo ready > $MT_DIR/index")
    app.wait_file("index")
    app.press("alt+1")
    app.wait_selected(one)
    app.press("ctrl+shift+h")
    # Accept immediately, before the background index has necessarily finished.
    app.type("runner-3350", enter=True)
    app.wait_selected(two)
    app.press("ctrl+shift+c")
    desk.until("selection copied from tab 2", lambda: desk.clipboard() == "runner-3350")
    app.press("alt+r", "ctrl+a")
    app.type("^runner-49[0-9]7$")
    app.press("ctrl+shift+c")
    desk.until("last regex match", lambda: desk.clipboard() == "runner-4997")
    app.press("shift+Return", "ctrl+shift+c")
    desk.until("previous regex match", lambda: desk.clipboard() == "runner-4987")
    app.press("Escape")
    app.expect_shell(two, "job", "in the selected result's terminal")


@test
def search_accents_and_copy(desk):
    """Find either spelling across tabs, then copy the bytes printed by the job."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("alt+2")
    app.wait_selected(two)
    combined, separate = "café", "cafe\u0301"
    (app.dir / "words").write_text(f"one {combined}\ntwo {separate}\n")
    app.run("cat $MT_DIR/words; seq 200; echo yes > $MT_DIR/printed")
    app.wait_file("printed")
    app.press("alt+1")
    app.wait_selected(one)
    app.press("ctrl+shift+h")
    desk.copy(combined)
    app.press("ctrl+v", "Return")
    app.wait_selected(two)
    desk.copy("waiting")
    app.press("ctrl+shift+c")
    desk.until("original combining mark", lambda: desk.clipboard() == separate)
    app.press("shift+Return", "ctrl+shift+c")
    desk.until("original precomposed spelling", lambda: desk.clipboard() == combined)
    app.press("Escape")
    app.expect_shell(two)


@test
def search_rechecks_hidden_output(desk):
    """An idle tab can change twice without ever being on screen between writes."""
    app = desk.app("--tabs", "3")
    one, two, three = app.launch()
    two.emit("\r\nknown-pane\r\n")
    three.emit("\r\nold-message\r\n")
    app.press("ctrl+shift+h")
    app.type("known-pane", enter=True)
    app.wait_selected(two)
    # No keyboard or focus change for three between the workspace queries.
    three.emit("\r\nnew-message-in-scroll")
    three.emit("back\r\n")
    app.press("alt+a", "ctrl+a")
    app.type("new-message-in-scrollback", enter=True)
    app.wait_selected(three)
    app.press("ctrl+shift+c")
    desk.until("latest hidden output", lambda: desk.clipboard() == "new-message-in-scrollback")
    app.press("Escape")
    equal(app.shells(), [one, two, three], "Search kept every shell alive")


@test
def search_during_output(desk):
    """Matches still refer to their original text after scrollback grows."""
    app = desk.app()
    [shell] = app.launch()
    app.run("printf 'MATCH-%d\\n' 10 20 30; count tracked & "
            "(for i in {1..100}; do seq 30; sleep .04; done) &")
    app.wait_progress("tracked")
    app.press("ctrl+shift+f", "alt+r")
    app.type("^MATCH-[0-9]+$")
    app.press("ctrl+shift+c")
    desk.until("newest match", lambda: desk.clipboard() == "MATCH-30")
    app.wait_progress("tracked", by=5)
    app.press("Up", "ctrl+shift+c")
    desk.until("match before more output", lambda: desk.clipboard() == "MATCH-20")
    app.press("Escape")
    app.expect_shell(shell)


@test
def search_in_full_history(desk):
    """An older match keeps its place when a full log takes another hundred lines."""
    app = desk.app()
    app.launch()
    app.run("seq -f 'job-%05g ERROR' 10400; echo ok > $MT_DIR/ready; "
            "until [[ -e $MT_DIR/go ]]; do sleep .02; done; "
            "seq -f 'job-%05g ERROR' 10401 10500; echo ok > $MT_DIR/done")
    app.wait_file("ready")
    app.press("ctrl+shift+f", "alt+r")
    app.type("^job-[0-9]+ ERROR$")
    app.press("ctrl+shift+c")
    desk.until("the original last match", lambda: desk.clipboard() == "job-10400 ERROR")
    (app.dir / "go").touch()
    app.wait_file("done")
    app.press("Up", "ctrl+shift+c")
    desk.until("the preceding original match", lambda: desk.clipboard() == "job-10399 ERROR")


@test
def search_rechecks_before_copying(desk):
    """A progress display must not replace a selection just before Copy."""
    app = desk.app()
    app.launch()
    app.run("printf 'progress 10%%'; echo ok > $MT_DIR/ready; "
            "until [[ -e $MT_DIR/go ]]; do sleep .02; done; "
            "printf '\\rprogress 57%%'; echo ok > $MT_DIR/done; sleep 60")
    app.wait_file("ready")
    app.press("ctrl+shift+f", "alt+r")
    app.type("^progress 10%$")
    app.press("ctrl+shift+c")
    desk.until("original progress", lambda: desk.clipboard() == "progress 10%")
    desk.copy("untouched")
    (app.dir / "go").touch()
    app.wait_file("done")
    app.press("ctrl+shift+c")
    time.sleep(0.3)
    equal(desk.clipboard(), "untouched", "Clipboard after the selected text changed")


@test
def search_follows_a_hidden_result(desk):
    """Keep the chosen result across the fresh search when the destination opens."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("alt+2")
    app.wait_selected(two)
    app.run("printf '%s ERROR\\n' alpha beta; echo ok > $MT_DIR/ready; "
            "until [[ -e $MT_DIR/go ]]; do sleep .02; done; "
            "printf '%s ERROR\\n' gamma delta; echo ok > $MT_DIR/done")
    app.wait_file("ready")
    app.press("alt+1")
    app.wait_selected(one)
    app.press("ctrl+shift+h", "alt+r")
    app.type("^[a-z]+ ERROR$")
    time.sleep(0.6)
    (app.dir / "go").touch()
    app.wait_file("done")
    app.press("Return")
    app.wait_selected(two)
    app.press("ctrl+shift+c")
    desk.until("the chosen row, not the latest row", lambda: desk.clipboard() == "beta ERROR")


@test
def settings_apply_live(desk):
    """Saving config.toml resizes running terminals. A mistake leaves them alone."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    config.write_text("font_size = 14\n")
    app = desk.app()
    [shell] = app.launch()
    app.expect_shell(shell)
    before = shell.size()

    def save(text):
        temporary = config.with_suffix(".new")
        temporary.write_text(text)
        temporary.rename(config)

    save("font_size = 28\n")
    desk.until("larger text to leave fewer columns", lambda: shell.size()[0] < before[0] * 0.6)
    large = shell.size()
    save("font_size = 'huge'\n")
    app.expect_shell(shell, where="after an invalid setting")
    equal(shell.size(), large, "Size after an invalid setting")
    save("font_size = 14\n")
    desk.until("the original size", lambda: shell.size() == before)


@test
def settings_resume_after_descriptor_pressure(desk):
    """An inotify allocation failure cannot permanently disable live reload."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    config.write_text("font_size = 14\n")
    app = desk.app()
    [shell] = app.launch()
    app.expect_shell(shell)
    before = shell.size()
    pid = app.process.pid
    old = resource.prlimit(pid, resource.RLIMIT_NOFILE)
    check(app.identity.alive(), "Test child exited before changing its limit")
    # Only the disposable app is restricted. Existing PTYs and the compositor
    # connection continue to work while the next inotify open fails.
    resource.prlimit(pid, resource.RLIMIT_NOFILE, (3, old[1]))
    try:
        config.write_text("font_size = 20\n")
        time.sleep(0.6)
    finally:
        if app.identity.alive():
            resource.prlimit(pid, resource.RLIMIT_NOFILE, old)
    config.write_text("font_size = 28\n")
    desk.until("the file watcher to recover", lambda: shell.size()[0] < before[0] * 0.6, timeout=9)
    config.write_text("font_size = 14\n")
    desk.until("the next live edit", lambda: shell.size() == before)
    app.expect_shell(shell, where="after the file watcher recovered")


@test
def settings_keep_live_history(desk):
    """A temporary lower limit cannot erase old output. New panes use the new limit."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    config.write_text("scrollback = 14000\nfont_size = 18\n")
    app = desk.app()
    [one] = app.launch()
    app.expect_shell(one)
    original = one.size()

    def fill(shell, prefix, count):
        app.run(f"seq -f '{prefix}%g' {count} && echo ok > $MT_DIR/{prefix}")
        app.wait_file(prefix)
        app.expect_shell(shell)

    def capture():
        desk.copy("before")
        app.press("ctrl+shift+a", "ctrl+shift+c")
        desk.until("copy terminal history", lambda: desk.clipboard() != "before")
        return {line.strip() for line in desk.clipboard().splitlines()}

    fill(one, "old", 12000)
    config.unlink()
    desk.until("reload defaults", lambda: one.size()[0] > original[0])
    config.write_text("scrollback = 5\nfont_size = 22\n")
    desk.until("temporary limit", lambda: one.size()[0] < original[0])
    history = capture()
    equal(sum(f"old{i}" in history for i in range(1, 12001)), 12000, "Retained lines")

    app.press("ctrl+shift+t")
    _, two = app.wait_shells(2)
    app.wait_selected(two)
    fill(two, "new", 300)
    history = capture()
    check("new1" not in history and "new300" in history, "New pane must use the lower limit")
    config.write_text("scrollback = 1000\nfont_size = 18\n")
    desk.until("larger history", lambda: two.size() == original)
    fill(two, "grown", 300)
    history = capture()
    check("grown1" in history and "grown300" in history, "Higher limits must apply live")


@test
def theme_contrast_preserves_ansi(desk):
    """Contrast belongs to painted glyphs, not OSC 4 or saved color values."""
    folder = desk.dirs["config"] / "multi-term"
    folder.mkdir()
    config = folder / "config.toml"
    config.write_text('theme = "test.toml"\n')
    palette = folder / "test.toml"
    data = 'background = "#f5f2eb"\nforeground = "#302e2b"\nbright_blue = "#eeefff"\n'
    palette.write_text(data)
    app = desk.app()
    one, = app.launch()
    adjust = ("ctrl+comma", *(["Down"] * 6))
    app.press(*adjust, "Right", "Return")
    desk.until("save high contrast", lambda: 'contrast = "high"' in config.read_text())
    app.press(*adjust, "Left", "Escape")
    app.expect_shell(one)
    equal(palette.read_text(), data, "Modified the original palette")
    check('contrast = "high"' in config.read_text(), "Cancel did not preserve contrast")
    app.run("s=$(stty -g); stty raw -echo; printf '\\e]4;12;?\\a'; "
            "IFS= read -r -t 2 -d $'\\a' color; stty $s; "
            "printf '%s' \"$color\" > $MT_DIR/bright-blue")
    equal(app.wait_file("bright-blue").split("rgb:")[-1], "eeee/efef/ffff", "Program sees adjusted palette")


@test
def theme_picker_is_local_until_selected(desk):
    """Hovering or filtering is visual. Selection changes OSC 11, Escape rolls back."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    original = 'theme = "graphite"\n'
    config.write_text(original)
    app = desk.app()
    [one] = app.launch()
    app.run("s=$(stty -g); stty raw -echo; echo ready > $MT_DIR/ready; "
            "for i in 1 2 3 4; do IFS= read -r -t 8 -d $'\\a' color; "
            "printf '%s' \"${color#*rgb:}\" > $MT_DIR/color$i; done; stty $s")
    app.wait_file("ready")

    def ask(i):
        one.emit("\x1b]11;?\a")
        return app.wait_file(f"color{i}")

    background = ask(1)
    app.press("ctrl+comma", "space")
    app.type("paper")
    time.sleep(0.24)
    equal(ask(2), background, "Preview changed a program's view of the palette")
    app.press("Return")
    equal(ask(3), "f5f5/f2f2/ebeb", "Chosen Paper background")
    app.press("Escape")
    equal(ask(4), background, "Cancel did not revert to the original palette")
    equal(config.read_text(), original, "A preview touched the settings file")
    app.expect_shell(one)


@test
def personal_theme_discovery_and_save(desk):
    """Save a palette by name, preserving other settings. Never save a missing file."""
    folder = desk.dirs["config"] / "multi-term"
    themes = folder / "themes"
    themes.mkdir(parents=True)
    config = folder / "config.toml"
    text = 'theme = "graphite" # keep\npadding = 14\n'
    config.write_text(text)
    custom = themes / "Copper Sky.toml"
    data = 'background = "#224466"\nforeground = "#eeeeee"\n'
    custom.write_text(data)
    # A stray invalid file, directory or FIFO mustn't block the other themes.
    (themes / "broken.toml").write_text("not a palette")
    (themes / "nested.toml").mkdir()
    os.mkfifo(themes / "pending.toml")
    app = desk.app()
    one, = app.launch()
    desk.wtype(*app.chords("ctrl+comma", "space"), "copper sky", "-k", "Return")
    time.sleep(0.3)
    equal(config.read_text(), text, "Theme should not be saved until confirmed")
    custom.unlink()
    app.press("Return")
    time.sleep(0.4)
    equal(config.read_text(), text, "A missing theme was written to settings")
    custom.write_text(data)
    app.press("Return")
    desk.until("confirmed custom theme", lambda: "themes/Copper Sky.toml" in config.read_text())
    equal(config.read_text(), text.replace("graphite", "themes/Copper Sky.toml"), "Saved relative path")
    app.expect_shell(one)


@test
def settings_theme_after_preview(desk):
    """An external theme adopted on closing Preferences stays under observation."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    config.write_text("font_size = 15\n")
    custom = config.with_name("custom.toml")
    custom.write_text('background = "#112233"\nforeground = "#eeeeee"\n')
    app = desk.app()
    [one] = app.launch()
    app.expect_shell(one)

    def background():
        name = f"bg-{time.monotonic_ns()}"
        app.run("s=$(stty -g); stty raw -echo; printf '\\e]11;?\\a'; "
                "IFS= read -r -t 2 -d $'\\a' color; stty $s; "
                f"printf '%s' \"${{color#*rgb:}}\" > $MT_DIR/.{name}; mv $MT_DIR/.{name} $MT_DIR/{name}")
        return app.wait_file(name)

    app.press("ctrl+comma")
    # Wait for the watcher to see the edit during the preview.
    config.write_text('theme = "custom.toml"\n')
    time.sleep(0.4)
    app.press("Escape")
    desk.until("initial custom theme", lambda: background() == "1111/2222/3333")
    custom.write_text('background = "#445566"\nforeground = "#eeeeee"\n')
    desk.until("new palette without touching config", lambda: background() == "4444/5555/6666")


@test
def settings_quit_during_preview(desk):
    """The quit prompt ends the preview even when the quit itself is cancelled."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    config.write_text("font_size = 15\n")
    app = desk.app("--ephemeral", "--tabs", "2")
    one, _ = app.launch()
    app.expect_shell(one)
    initial = one.size()
    app.press("ctrl+comma", "Down", "Down", "Right", "Right", "Right")
    desk.until("preview bigger text", lambda: one.size()[0] < initial[0])
    desk.swaymsg(f"[con_id={app.main()['id']}] kill")
    desk.until("restore previous settings", lambda: one.size() == initial)
    app.press("Escape")
    app.expect_shell(one)
    config.write_text("font_size = 30\n")
    desk.until("config reloaded after cancelling quit", lambda: one.size()[0] < initial[0] * 0.7)


@test
def settings_save_merged_changes(desk):
    """Save only the field edited in Preferences. Keep the editor's other changes."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    target = desk.dirs["home"] / "preferences.toml"
    config.symlink_to(target)
    target.write_text("font_size = 15\n")
    app = desk.app()
    [one] = app.launch()
    app.expect_shell(one)
    start = one.size()
    app.press("ctrl+comma", "Down", "Down", "Right")
    desk.until("preview new type size", lambda: one.size()[0] < start[0])
    target.write_text("font_size = 15 # px\npadding = 30\n")
    target.chmod(0o640)
    app.press("Return")
    desk.until("saved size", lambda: "font_size = 16" in target.read_text())
    equal(target.read_text(), "font_size = 16 # px\npadding = 30\n", "Merged file")
    check(config.is_symlink(), "Dotfile link was replaced")
    equal(target.stat().st_mode & 0o777, 0o640, "Existing file permissions")
    app.expect_shell(one)

    # Another editor modifies the same key as the user this time.
    app.press("ctrl+comma", "Down", "Down", "Right")
    target.write_text("font_size = 30\n")
    app.press("Return")
    time.sleep(0.3)
    app.press("Escape")
    desk.until("adopt the external font size", lambda: one.size()[0] < start[0] * 0.6)
    equal(target.read_text(), "font_size = 30\n", "External edit after conflict")
    app.expect_shell(one)


@test
def settings_special_files(desk):
    """A device or pipe in place of a config document cannot block startup or reload."""
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    keys = config.with_name("keys.toml")
    color = config.with_name("theme.toml")
    for path in (config, keys, color):
        os.mkfifo(path)
    app = desk.app()
    [one] = app.launch()
    app.expect_shell(one)
    start = one.size()
    config.unlink()
    config.write_text('theme = "theme.toml"\n')
    time.sleep(0.3)
    app.expect_shell(one)
    config.write_text("font_size = 28\n")
    desk.until("reading a regular file again", lambda: one.size()[0] < start[0]*0.7)


@test
def settings_and_keys_recover_independently(desk):
    """Recover after a missing path, symlinked dotfile and bad shortcut edits."""
    app = desk.app()
    [one] = app.launch()
    app.expect_shell(one, where="after the first window is laid out")
    before = one.size()
    config = desk.dirs["config"] / "multi-term/config.toml"
    config.parent.mkdir()
    keys = config.with_name("keys.toml")
    keys.write_text('ctrl-shift-n = "misspelt"\n')
    real = desk.dirs["home"] / "repo/theme/config.toml"
    config.symlink_to(real)
    app.expect_shell(one)
    # The target directory did not exist when we last armed the watcher.
    real.parent.mkdir(parents=True)
    real.write_text("font_size = 28\n")
    desk.until("larger type despite bad keys", lambda: one.size()[0] < before[0] * 0.7)
    replacement = real.with_suffix(".new")
    replacement.write_text("font_size = 11\n")
    replacement.replace(real)
    desk.until("the changed symlink target", lambda: one.size()[0] > before[0])
    small = one.size()
    real.write_text("font_size = false\n")
    keys.write_text('ctrl-shift-n = "new-tab"\n')
    app.expect_shell(one)
    app.press("ctrl+shift+n")
    _, two = app.wait_shells(2)
    app.wait_selected(two)
    app.expect_shell(two, where="after a shortcut change with invalid config")
    equal(two.size(), small, "Previous font size after invalid config")
    config.unlink()
    desk.until("default font size after unlink", lambda: two.size() == before)


@test
def keyboard_hotplug(desk):
    """Sway may send modifiers before a valid keymap at startup."""
    desk.attach_keyboard()
    desk.wtype("-k", "x")
    desk.until("a single remaining keyboard", lambda: len(desk.keyboards()) == 1)
    app = desk.app(attach_keyboard=False, trace=True)
    [one] = app.launch()
    app.expect_shell(one)
    # Drop the last long-lived keyboard, so that each use of the keyboard below is
    # a hotplug. The first is gone again before the floating window is created.
    desk.keyboard.kill()
    desk.keyboard.wait()
    desk.keyboard = None
    app.hotplug(*app.chords("ctrl+alt+Return"), unplug_first=True)
    app.wait_floating()
    app.expect_shell(one, where="after losing keyboard focus during pop-out", hotplug=True)
    # There was no keyboard during the trip from main, so the application
    # cannot tell which window is next in the focus order. Sway may refuse
    # activation. In that case select the window asking for attention.
    app.hotplug(*app.chords("ctrl+alt+Return"))
    main = desk.until("activation or urgency after docking", lambda: (
        w if (w := app.main()) and (w["urgent"] or w["focused"]) else None
    ))
    if not main["focused"]:
        app.wait_floating()
        desk.swaymsg(f"[con_id={main['id']}] focus")
    app.wait_main()
    app.expect_shell(one, where="after restoring the main window", hotplug=True)
    desk.until("the pending dock on keyboard reattachment", lambda: not app.floating())


@test
def record_shortcut_from_palette(desk):
    """The recorder owns typing and action keys. Saving updates the running workspace."""
    path = desk.dirs["config"] / "multi-term/keys.toml"
    app = desk.app()
    [one] = app.launch()
    app.expect_shell(one)
    app.press("F1", "ctrl+k", "ctrl+shift+q", "Escape", "Escape")
    app.expect_shell(one, where="after cancelling an action key")
    check(not path.exists(), "Opening or cancelling must not create keys.toml")

    app.press("F1", "ctrl+k", "F8", "x", "Return")
    time.sleep(0.2)
    check(not path.exists(), "A normal typing key must clear the prior draft")
    app.press("F7", "Return")
    desk.until("a shortcut to be saved", path.exists)
    text = path.read_text()
    check('f7 = "new-tab"' in text and 'ctrl-shift-t = "passthrough"' in text, text)
    app.press("Escape", "F7")
    _, two = app.wait_shells(2)
    app.expect_shell(two, where="using the newly recorded shortcut")
    app.press("ctrl+shift+t", "ctrl+u")
    app.expect_shell(two, where="after the previous shortcut")
    equal(len(app.shells()), 2, "The old shortcut should be inactive")


@test
def shortcut_punctuation(desk):
    """The virtual keyboard sends a symbol. Saving and using it must round-trip."""
    path = desk.dirs["config"] / "multi-term/keys.toml"
    app = desk.app()
    [one] = app.launch()
    app.press("F1", "ctrl+k", "ctrl+question", "Return")
    desk.until("reassigned punctuation", path.exists)
    check('"ctrl-?" = "new-tab"' in path.read_text(), "Shifted symbol changed in keys.toml")
    app.press("Escape", "ctrl+question")
    _, two = app.wait_shells(2)
    app.expect_shell(two)
    # Other aliases of the command palette should keep working.
    app.press("F1", "Escape", "alt+1")
    app.expect_shell(one)


@test
def shortcut_owner_changes(desk):
    """An external reassignment invalidates the recorder's request to take a key."""
    path = desk.dirs["config"] / "multi-term/keys.toml"
    path.parent.mkdir()
    start = "# One key for the search field\nf8 = 'find'\n"
    path.write_text(start)
    app = desk.app()
    [one] = app.launch()
    app.press("F1", "ctrl+k", "F8")
    external = start.replace("'find'", "'paste'")
    path.write_text(external)
    time.sleep(0.4)
    app.press("Return")
    time.sleep(0.3)
    equal(path.read_text(), external, "A newly assigned key should stay with its owner")
    app.press("F8", "Return")
    desk.until("explicit confirmation of the new owner", lambda: "new-tab" in path.read_text())
    check("# One key" in path.read_text(), "Lost a comment while reassigning")
    app.press("Escape", "F8")
    _, two = app.wait_shells(2)
    app.expect_shell(two)
    app.press("alt+1")
    app.expect_shell(one)


@test
def shortcut_for_numbered_tab(desk):
    """Filter the shortcut list, edit a tab, clear it, then restore only that entry."""
    path = desk.dirs["config"] / "multi-term/keys.toml"
    path.parent.mkdir()
    original = 'f4 = "new-tab" # custom\n'
    path.write_text(original)
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.press("F1")
    app.type("keyboard shortcuts", enter=True)
    app.type("go to tab 2", enter=True)
    app.press("F8", "Return")
    desk.until("numbered tab shortcut", lambda: 'f8 = "tab-2"' in path.read_text())
    # The recorder must return to the same filtered row.
    app.press("Return", "BackSpace", "Return")
    desk.until("clear tab shortcut", lambda: "f8" not in path.read_text())
    check('alt-2 = "passthrough"' in path.read_text(), "Clearing must disable the standard key")
    app.press("Return", "Delete", "Return")
    desk.until("restore the original tab key", lambda: path.read_text() == original)
    app.press("Escape")
    app.expect_shell(one, where="after editing numbered shortcuts")
    app.press("alt+2")
    app.expect_shell(two, where="after restoring Alt 2")


@test
def custom_shortcuts(desk):
    """An atomic key file reload updates actions and keeps the last valid mapping."""
    keys = desk.dirs["config"] / "multi-term/keys.toml"
    keys.parent.mkdir()
    keys.write_text('ctrl-shift-n = "new-tab"\nctrl-shift-t = "passthrough"\n')
    app = desk.app()
    [one] = app.launch()
    app.press("ctrl+shift+n")
    _, two = app.wait_shells(2)
    app.expect_shell(two)
    app.press("ctrl+shift+t")
    app.press("ctrl+u")
    app.expect_shell(two, where="after a disabled shortcut")
    equal(app.shells(), [one, two], "Number of shells")
    temp = keys.with_suffix(".new")
    temp.write_text('ctrl-shift-n = "tab-1"\n')
    temp.replace(keys)
    app.expect_shell(two)
    app.press("ctrl+shift+n")
    app.expect_shell(one, where="after remapping")
    temp.write_text('ctrl-shift-n = "nonexistent"\n')
    temp.replace(keys)
    app.press("alt+2")
    app.expect_shell(two)
    app.press("ctrl+shift+n")
    app.expect_shell(one, where="after a rejected mapping")
    keys.unlink()
    app.expect_shell(one)
    app.press("ctrl+shift+t")
    _, _, three = app.wait_shells(3)
    app.expect_shell(three, where="after removing the overrides")


@test
def international_input(desk):
    """A committed Unicode string reaches the PTY exactly once."""
    app = desk.app()
    app.launch()
    value = "café東京π🙂"
    app.run(f"echo '{value}' > \"$MT_DIR/unicode\"")
    equal(app.wait_file("unicode"), value + "\n", "Typed Unicode")


@test
def independent_command(desk):
    """`-- COMMAND` runs one program with its exact arguments, then exits."""
    script = 'printf "%s|" "$@" > "$MT_DIR/arguments"; read -r line; echo "$line" > "$MT_DIR/line"'
    app = desk.app(command=["--", "bash", "-c", script, "bash", "two words", "$HOME", ""])
    app.wait_main()
    equal(app.wait_file("arguments"), "two words|$HOME||", "Arguments")
    app.run("typed input")
    equal(app.wait_exit(), 0, "Exit code")
    equal(app.file("line"), "typed input\n", "Input read by the program")


@test
def command_beside_new_tabs(desk):
    """The first tab owns the command even though its siblings are created first."""
    work = desk.dirs["home"] / "tab-root"
    (work / "child").mkdir(parents=True)
    script = 'cd child; echo "$MULTI_TERM_PANE" >> "$MT_DIR/ran"; read -r text; echo "$text" > "$MT_DIR/text"; exit 38'
    app = desk.app("-d", work, "--tabs", "3", command=["--", "sh", "-c", script])
    app.wait_main()
    two, three = app.wait_shells(2)
    equal((two.pane, three.pane), (2, 3), "Sibling pane IDs")
    equal(app.wait_file("ran"), "1\n", "Command pane ID")
    app.type("entered")
    app.press("alt+2")
    equal(app.expect_shell(two)["cwd"], str(work), "Second tab directory")
    app.press("alt+3")
    equal(app.expect_shell(three)["cwd"], str(work), "Third tab directory")
    app.press("alt+1", "Return")
    equal(app.wait_file("text"), "entered\n", "Input to the first tab")
    desk.until("the command to exit", lambda: "pane-2" in app.main()["name"])
    app.press("ctrl+shift+q", "Return")
    equal(app.wait_exit(), 38, "Original command's exit status")


@test
def independent_command_initial_size(desk):
    """A one-shot program can query the tile size before it writes anything."""
    measure = 'stty size > "$MT_DIR/first"; read -r line; stty size > "$MT_DIR/last"'
    app = desk.app(command=["--", "sh", "-c", measure])
    app.wait_main()
    first = app.wait_file("first")
    app.press("Return")
    equal(app.wait_exit(), 0, "Command status")
    final = app.wait_file("last")
    equal(first, final, "Terminal dimensions before the first line of output")


@test
def independent_command_requires_its_directory(desk):
    """A failed chdir must not run a command elsewhere, even in the launcher's cwd."""
    touch = ["--", "sh", "-c", 'pwd > "$MT_DIR/ran"']
    with tempfile.TemporaryDirectory(dir=desk.dirs["home"]) as tmp:
        here = Path(tmp)
        target = here / "inaccessible"
        target.mkdir(mode=0)
        try:
            if not os.access(target, os.X_OK):
                app = desk.app("-d", target, command=touch)
                check(app.wait_exit() != 0, "Command with inaccessible -d directory succeeded")
                check(app.file("ran") is None, "Ran the command in a different directory")
                check(str(target) in desk.log(app.log), "Missing directory in launch error")
        finally:
            target.chmod(0o700)

        target.rmdir()
        vanished = here / "gone"
        vanished.mkdir()
        marker = here / "ran"
        launch = [
            "sh", "-c", 'cd "$1" && rmdir "$1" && shift && exec "$@"', "sh", vanished,
            desk.binary, "--", "touch", marker,
        ]
        process = desk.spawn(launch, log="deleted-cwd.log")
        check(process.wait(desk.timeout) != 0, "Command with a deleted cwd succeeded")
        check(not marker.exists(), "Command launched after its directory disappeared")
        check("working directory" in desk.log("deleted-cwd.log"), "Missing working directory error")


@test
def independent_command_missing_program(desk):
    """A successful graphics setup cannot disguise an executable error."""
    for args in ([], ["--overview"]):
        app = desk.app(*args, command=["--", desk.root / "missing-program"])
        equal(app.wait_exit(), 1, "Launching a missing program")
        check("Could not start a terminal" in desk.log(app.log), "Missing program error")
        equal(app.windows(), [], "A failed start left a window")


@test
def independent_command_reports_exit_status(desk):
    """Scripts can distinguish a nonzero status and a terminating signal."""
    failed = desk.app(command=["--", "sh", "-c", "exit 37"])
    equal(failed.wait_exit(), 37, "Status of the independent command")
    signalled = desk.app(command=["-e", "sh", "-c", "kill -TERM $$"])
    equal(signalled.wait_exit(), 128 + signal.SIGTERM, "Shell-compatible signal status")


@test
def hold_preserves_the_last_output(desk):
    """A completed command has searchable scrollback and no live PTY."""
    script = "seq -f 'task-%03g' 300; printf 'last-line-without-newline'; exit 27"
    app = desk.app("--hold", command=["--", "sh", "-c", script])
    app.wait_main()

    def released():
        for fd in Path(f"/proc/{app.process.pid}/fd").iterdir():
            try:
                if os.readlink(fd).endswith("/ptmx"):
                    return False
            except FileNotFoundError:
                continue
        return True

    desk.until("the PTY to be released", released)
    app.press("ctrl+shift+a", "ctrl+shift+c")
    desk.until("the last bytes of the command", lambda: "last-line-without-newline" in desk.clipboard())
    app.press("ctrl+shift+f")
    app.type("task-098")
    app.press("ctrl+shift+c")
    desk.until("an earlier line to be found", lambda: desk.clipboard() == "task-098")
    app.press("Escape", "ctrl+alt+Return")
    app.wait_floating()
    app.press("ctrl+alt+Return")
    app.wait_main()
    app.press("ctrl+shift+w")
    equal(app.wait_exit(), 27, "Status after closing a held command")


@test
def stale_display(desk):
    """A stale Wayland socket produces a launch error before any command runs."""
    log = "stale-display.log"
    marker = desk.root / "executed"
    env = desk.env | {"WAYLAND_DISPLAY": str(desk.dirs["run"] / "missing-socket")}
    process = desk.spawn([desk.binary, "--ephemeral", "--", "touch", marker], log=log, env=env)
    desk.until("a clean failure", lambda: process.poll() is not None)
    equal(process.returncode, 1, "Exit status without a compositor")
    check("Could not connect to the display" in desk.log(log), "Missing display error")
    check(not marker.exists(), "A command ran in an invisible window")


@test
def failed_renderer(desk):
    """A live compositor without a usable render device must not run a command."""
    marker = desk.root / "started-without-renderer"
    missing = str(desk.root / "no-driver")
    env = desk.env | {key: missing for key in (
        "VK_DRIVER_FILES", "VK_ICD_FILENAMES", "__EGL_VENDOR_LIBRARY_FILENAMES", "LIBGL_DRIVERS_PATH",
    )}
    log = "failed-renderer.log"
    proc = desk.spawn([desk.binary, "--", "sh", "-c", 'echo started > "$1"; sleep 20', "sh", marker],
                      log=log, env=env)
    desk.until("a launch error", lambda: proc.poll() is not None)
    check("Could not open the window" in desk.log(log), "Missing renderer error")
    check(not marker.exists(), "A command started before its window was available")
    equal(proc.returncode, 1, "Command exit status without a renderer")

    # The first launch can also have another client waiting for its result.
    group = [desk.spawn([desk.binary, "-s", "no-renderer"], log=log, env=env) for _ in range(3)]
    desk.until("all launches to finish", lambda: all(p.poll() is not None for p in group))
    equal([p.returncode for p in group], [1] * len(group), "Concurrent failed launches")
    check(not desk.windows(), "A failed start left a window")


@test
def failed_reconnect(desk):
    """A failed reconnect reports an error and leaves the detached shell running."""
    app = desk.app()
    [one] = app.launch()
    app.run("MARK=kept")
    app.expect_shell(one, "kept")
    app.press("ctrl+shift+b")
    desk.until("detachment", lambda: not app.windows())
    time.sleep(1.6)  # Allow GPUI to release the old connection.
    hidden = desk.display.with_name("hidden-display")
    desk.display.rename(hidden)
    log = "failed-reattach.log"
    try:
        client = desk.spawn(app.args, log=log, env=app.env)
        desk.until("a reconnect error", lambda: client.poll() is not None)
    finally:
        hidden.rename(desk.display)
    equal(client.returncode, 1, "Launch that showed nothing")
    check("session is still running" in desk.log(log), "Missing information about the detached session")
    relaunch(desk, app)
    app.expect_shell(one, "kept", "after a failed reconnect")


@test
def command_waits_for_requested_tabs(desk):
    """Running out of file handles while creating other tabs must not run a command."""
    marker = desk.root / "command-ran"
    args = [
        "sh", "-c", 'ulimit -Sn 160 && exec "$@"', "sh", desk.binary, "--tabs", "24",
        "--", "sh", "-c", ': > "$1"', "sh", marker,
    ]
    process = desk.spawn(args, log="tab-limit.log")
    check(process.wait(desk.timeout) != 0, "Low file limit unexpectedly created all terminals")
    check("file limit" in desk.log("tab-limit.log").lower(), "Expected a file-limit diagnostic")
    check(not marker.exists(), "A failed launch ran the command")


@test
def recover_from_descriptor_pressure(desk):
    """A failed split or reconnect under a low file limit preserves the running PTYs."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    pid = app.process.pid
    old = resource.prlimit(pid, resource.RLIMIT_NOFILE)

    def restrict_to_spare(spare):
        # Only change the soft limit on this test's child. A sparse file table
        # can contain high-numbered descriptors that do not use lower slots.
        check(app.identity.alive(), "Test child exited before changing the limit")
        used = {int(f) for f in os.listdir(f"/proc/{pid}/fd")}
        ceiling = 0
        while spare:
            if ceiling not in used:
                spare -= 1
            ceiling += 1
        resource.prlimit(pid, resource.RLIMIT_NOFILE, (ceiling, old[1]))

    # Initial drawing and font loading temporarily open many descriptors.
    app.expect_shell(one, where="before restricting the active session")
    restrict_to_spare(40)
    try:
        for action in ("ctrl+shift+d", "ctrl+shift+t"):
            desk.wtype(*app.chords(action), "rec wrong", "-k", "Return")
            time.sleep(0.15)
            check(app.file("rec-wrong") is None, "The old shell received input for the refused pane")
            app.press("Escape")
            app.expect_shell(one, where=f"after the refused pane ({action})")
            equal(app.shells(), [one, two], "Shells under pressure")
    finally:
        if app.identity.alive():
            resource.prlimit(pid, resource.RLIMIT_NOFILE, old)

    app.run("MARK=kept; count job")
    app.wait_progress("job")
    app.press("ctrl+shift+b")
    desk.until("the window to close", lambda: not app.windows())
    app.wait_progress("job", by=36)
    restrict_to_spare(1)
    try:
        # accept() now takes the last available descriptor.
        client = desk.spawn(app.args, log="pressure.log", env=app.env)
        desk.until("a refused request", lambda: client.poll() is not None)
        equal(client.returncode, 1, "Exit code at the file limit")
        check("open file limit" in desk.log("pressure.log"), "Missing the resource error")
        check(not app.windows(), "The display should still be detached")
        app.wait_progress("job", by=6)
    finally:
        if app.identity.alive():
            resource.prlimit(pid, resource.RLIMIT_NOFILE, old)

    client = desk.spawn(app.args, log=app.log, env=app.env)
    desk.until("a successful launch", lambda: client.poll() is not None)
    equal(client.returncode, 0, "Exit code after restoring the limit")
    app.wait_main()
    app.press("ctrl+c")
    app.expect_shell(one, "kept", "after recovering from descriptor pressure")
    equal(app.shells(), [one, two], "Shells after recovering")


def restart_compositor(desk, how, while_gone):
    """Stop this test's own compositor, call `while_gone`, and start another at the same address."""
    # Desktop.start() verified the identities of our two private sockets.
    # Never stop an unrelated compositor, even if the original has already exited.
    original = desk.display
    leader = Process(desk.sway)
    check(leader.pid in descendants(os.getpid()), "Private Sway no longer running")
    os.kill(leader.pid, how)
    desk.until("the private compositor to exit", lambda: not leader.alive())
    desk.keyboard.terminate()
    desk.keyboard.wait(timeout=desk.timeout)
    desk.keyboard = None
    for path in (original, original.with_name(original.name + ".lock"), desk.ipc):
        path.unlink(missing_ok=True)  # A killed compositor leaves its sockets behind.
    desk.env.pop("WAYLAND_DISPLAY")
    desk.env.pop("DBUS_SESSION_BUS_ADDRESS")
    while_gone()
    desk.start()
    equal(desk.display, original, "Display address after the restart")
    desk.attach_keyboard()


def relaunch(desk, app):
    client = desk.spawn(app.args, log=app.log, env=app.env)
    desk.until("the second launch to return", lambda: client.poll() is not None)
    equal(client.returncode, 0, "Exit code of the second launch")
    app.wait_main()


@test
def detached_compositor_restart(desk):
    """After detachment, the same shell reconnects to a fresh display on the same socket path."""
    app = desk.app()
    [one] = app.launch()
    app.run("MARK=kept; count running")
    app.wait_progress("running")
    app.press("ctrl+shift+b")
    desk.until("a detached session", lambda: not app.windows())
    app.wait_progress("running", by=34)
    restart_compositor(desk, signal.SIGTERM, lambda: app.wait_progress("running", by=8))
    relaunch(desk, app)
    app.press("ctrl+c")
    app.expect_shell(one, "kept", "after the compositor restarted")


@test
def attached_compositor_loss(desk):
    """Losing the compositor closes every window but keeps the shells for the next launch."""
    app = desk.app("--tabs", "2")
    one, two = app.launch()
    app.run("MARK=kept; count running")
    app.wait_progress("running")
    for how in (signal.SIGKILL, signal.SIGTERM):
        app.press("alt+2")
        app.wait_selected(two)
        app.press("ctrl+alt+Return")
        app.wait_floating()
        restart_compositor(desk, how, lambda: app.wait_progress("running", by=20))
        check(app.identity.alive(), "Losing the display ended the session")
        relaunch(desk, app)
        equal(len(app.windows()), 1, "Windows after reopening")
        equal(app.shells(), [one, two], "Shells after reopening")
    app.press("alt+1", "ctrl+c")
    app.expect_shell(one, "kept", "after losing the display twice")
    # A session that ends with its last window has nothing left to show.
    other = desk.app("--ephemeral")
    other.launch()
    restart_compositor(desk, signal.SIGKILL, lambda: equal(other.wait_exit(), 0, "Exit status"))


def many_terminals(desk):
    """Start 128 shells, jump to the last by number, detach and recover every PTY."""
    old = resource.getrlimit(resource.RLIMIT_NOFILE)
    try:
        # The owner inherits a typical Linux descriptor limit, even on hosts
        # with a much higher soft limit. Leave the caller's limits alone.
        resource.setrlimit(resource.RLIMIT_NOFILE, (min(old[0], 1024), old[1]))
        app = desk.app("--tabs", "128")
    finally:
        resource.setrlimit(resource.RLIMIT_NOFILE, old)
    shells = app.launch()
    app.expect_shell(shells[0], where="at startup")
    app.press("ctrl+shift+o")
    app.type("#128", enter=True)
    app.wait_selected(shells[-1])
    app.expect_shell(shells[-1], where="in the 128th tab")
    app.run("MARK=kept; count job")
    app.wait_progress("job")
    app.press("ctrl+shift+b")
    desk.until("the window to close", lambda: not app.windows())
    app.wait_progress("job", by=33)
    client = desk.spawn(app.args, log=app.log, env=app.env)
    desk.until("the second launch to return", lambda: client.poll() is not None)
    equal(client.returncode, 0, "Exit code of the second launch")
    app.wait_main()
    app.press("ctrl+c")
    app.expect_shell(shells[-1], "kept", "after restoring all tabs")
    equal(app.shells(), shells, "All 128 original shells")


@test
def keyboard_layout_and_keypad(desk):
    """Enhanced keyboard reporting distinguishes shifted symbols and keypad navigation."""
    from keyboard import exercise

    exercise(desk, "\x1b[>1u", [
        ("LCTL+LFSH+AE02", "\x1b[50;6u"),
        ("LALT+LFSH+AB10", "\x1b[47;4u"),
        ("KPEN", "\x1b[57414u"),
        ("KP4", "\x1b[57417u"),
        ("RTRN", "\r"),
        ("LFSH+AE01", "!"),
    ])
    exercise(desk, "\x1b[>1u", [("LCTL+LFSH+AE02", "\x1b[233;6u")], "fr")
    exercise(desk, "\x1b[>5u", [("LCTL+AB03", "\x1b[1089::99;5u")], "ru,us")
    exercise(desk, "", [("LCTL+AD11", "ü"), ("LCTL+RALT+AE08", "\x1b")], "de")


@test
def keyboard_modify_other_keys(desk):
    """Keep editor shortcuts distinct through tmux and respect the requested keyboard protocol."""
    from keyboard import exercise

    exercise(desk, "\x1b[>4;1m\x1b[?4m", [
        ("LCTL+AC01", "\x01"),
        ("LFSH+AC01", "A"),
        ("LFSH+RTRN", "\x1b[27;2;13~"),
        ("LALT+AC01", "\x1b[27;3;97~"),
        ("LCTL+AE01", "\x1b[27;5;49~"),
    ], reply="\x1b[>4;1m")
    exercise(desk, "\x1b[>4;2m\x1b[?4m", [
        ("LCTL+AD08", "\x1b[27;5;105~"),
        ("TAB", "\t"),
        ("LFSH+TAB", "\x1b[27;2;9~"),
        ("LFSH+AC01", "\x1b[27;2;65~"),
        ("LCTL+LFSH+AE01", "\x1b[27;6;33~"),
        ("LCTL+UP", "\x1b[1;5A"),
    ], reply="\x1b[>4;2m")
    exercise(desk, "\x1b[>4;2m\x1b[>1u", [("LFSH+RTRN", "\x1b[13;2u")])
    exercise(desk, "\x1b[>4;2m\x1b[>4m\x1b[?4m", [
        ("LCTL+AB03", "\x03"),
        ("LFSH+RTRN", "\r"),
    ], reply="\x1b[>4;0m")


@test
def keyboard_physical_releases(desk):
    """Match composed text to its release even when Shift or the symbol changes."""
    from keyboard import exercise

    exercise(desk, "\x1b[>3u", [
        ("LFSH+AE01/", "!\x1b[49;1:3u"),
        ("KPEN", "\x1b[57414u\x1b[57414;1:3u"),
        ("AC11", ""),
        ("AD03", "é\x1b[233;1:3u"),
    ], variant="intl")


@test
def keyboard_modifier_sides_and_locks(desk):
    """Overlapping modifier keys are separate even if the combined mask stays the same."""
    from keyboard import exercise

    exercise(desk, "\x1b[>11u", [
        ("LFSH+RTSH", "\x1b[57441;2u\x1b[57447;2u\x1b[57447;2:3u\x1b[57441;1:3u"),
        ("RCTL", "\x1b[57448;5u\x1b[57448;1:3u"),
        ("CAPS", "\x1b[57358;65u\x1b[57358;65:3u"),
        ("UP", "\x1b[1;65A\x1b[1;65:3A"),
        ("CAPS", "\x1b[57358;65u\x1b[57358;1:3u"),
        ("NMLK", "\x1b[57360;129u\x1b[57360;129:3u"),
        ("KP4", "\x1b[57403;129u\x1b[57403;129:3u"),
        ("NMLK", "\x1b[57360;129u\x1b[57360;1:3u"),
    ])


@test
def keyboard_mode_returns_with_the_original_program(desk):
    """A nested program must restore the shell's keyboard flags and Escape encoding."""
    app = desk.app()
    app.launch()
    for name, borrow in (("push", r"\e[>1u\e[<u"), ("screen", r"\e[?1049h\e[=1u\e[?1049l")):
        app.run(f"printf '\\e[=5u{borrow}\\e[?u'; echo > $MT_DIR/ready-{name}; "
                f"IFS= read -rsd q keys; printf '\\e[=0u'; printf '%s.' \"$keys\" > $MT_DIR/keys-{name}")
        app.wait_file(f"ready-{name}")
        app.press("Escape")
        app.type("q")
        equal(app.wait_file(f"keys-{name}"), "\x1b[?5u\x1b[27u.", f"Keyboard mode after {name}")


@test
def full_screen_programs_get_shifted_paging_keys(desk):
    """Shift+PageUp and the like scroll at a prompt, but belong to a program on the alternate screen."""
    app = desk.app()
    app.launch()
    paging = "\x1b[5;2~\x1b[6;2~\x1b[1;2H\x1b[1;2F"
    for name, enter, expected in (("prompt", "", ""), ("full", r"\e[?1049h", paging)):
        # Bash reads raw bytes up to the q, so a missing key fails at once instead of timing out.
        app.run(f"printf '{enter}'; echo > $MT_DIR/ready-{name}; IFS= read -rsd q keys; "
                f"printf '\\e[?1049l'; printf '%s.' \"$keys\" > $MT_DIR/keys-{name}")
        app.wait_file(f"ready-{name}")
        app.press("shift+Prior", "shift+Next", "shift+Home", "shift+End")
        app.type("q")
        equal(app.wait_file(f"keys-{name}"), expected + ".", f"Keys that reached the {name} screen")


# Running ---------------------------------------------------------------------


def report_failure(desk, name, artifacts):
    """Save what is needed to diagnose a failure outside the temporary directory."""
    directory = artifacts / name
    directory.mkdir(parents=True, exist_ok=True)
    traceback.print_exc(limit=-3)
    try:
        for app in desk.apps:
            print(f"    app {'running' if app.process.poll() is None else app.process.returncode}, "
                  f"shells {[(s, s.size()) for s in app.shells()]}")
            for w in app.windows():
                kind = "floating" if w["is_floating"] else "main"
                print(f"    {kind} window {w['name']!r}, focused={w['focused']}")
            if log := desk.log(app.log):
                print("    app log:\n" + log)
                (directory / "app.log").write_text(log)
        desk.screenshot(directory / "screen.png")
        print(f"    saved in {directory}")
    except Exception as error:  # Diagnosis must not hide the failure itself.
        print(f"    could not collect everything: {error}")


def run_once(options, tests, artifacts):
    desk = Desktop(options.binary, options.timeout)
    failed = []
    try:
        desk.start()
        print(f"Binary {options.binary} ({desk.digest}), private desktop {desk.root}", flush=True)
        for function in tests:
            name = function.__name__
            began = time.monotonic()
            try:
                function(desk)
                for app in desk.apps:
                    check(not (p := app.panicked()), p and p.group(0))
            except Exception:
                failed.append(name)
                print(f"FAIL  {name}", flush=True)
                report_failure(desk, name, artifacts)
            else:
                print(f"ok    {name}  {time.monotonic() - began:.1f}s", flush=True)
            desk.finish_test()
    finally:
        desk.close(keep=options.keep)
        if options.keep:
            print(f"Kept {desk.root}")
    return failed


def main():
    parser = argparse.ArgumentParser(prog="test-wayland", description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path, default=DEFAULT_BINARY)
    parser.add_argument("-k", metavar="TEXT", action="append", help="only run tests whose name contains TEXT")
    parser.add_argument("-r", "--repeat", type=int, default=1, help="run again, each time on a new desktop")
    parser.add_argument("-t", "--timeout", type=float, default=15, help="seconds to wait for each condition")
    parser.add_argument("-l", "--list", action="store_true", help="list the tests")
    parser.add_argument("--keep", action="store_true", help="keep the temporary directory")
    parser.add_argument("--large", action="store_true", help="include the 128-shell stress test")
    options = parser.parse_args()
    available = TESTS + ([many_terminals] if options.large else [])
    tests = [t for t in available if not options.k or any(k in t.__name__ for k in options.k)]
    if options.list:
        for t in tests:
            print(f"{t.__name__}: {t.__doc__}")
        return 0
    if not tests:
        parser.error("no test has such a name")
    if not options.binary.is_file():
        parser.error(f"{options.binary} does not exist. Build it, or pass a path")
    options.binary = options.binary.resolve()

    def stop(number, _frame):
        raise SystemExit(128 + number)

    # Turn signals into exceptions so that cleanup always runs.
    for number in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, stop)

    artifacts = Path(tempfile.gettempdir()) / f"mt-wayland-failures-{os.getpid()}"
    failed = []
    began = time.monotonic()
    for i in range(options.repeat):
        if options.repeat > 1:
            print(f"Run {i + 1} of {options.repeat}")
        failed += run_once(options, tests, artifacts)
    total = len(tests) * options.repeat
    print(f"{total - len(failed)} of {total} passed in {time.monotonic() - began:.0f}s")
    if failed:
        print("Failed: " + ", ".join(failed))
    return bool(failed)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
    except RuntimeError as error:
        sys.exit(f"Could not run the tests: {error}")
