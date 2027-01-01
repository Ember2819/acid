"""Integration tests for the command line that controls a running session.

They use the private desktop in harness.py. Commands run as separate programs, the
way a script or an agent runs them, and results are checked where possible in the
shells themselves and in the compositor's window tree.
"""
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path
from unittest.mock import patch

import suite
from harness import check, equal

TESTS = []


def test(function):
    TESTS.append(function)
    return function


class Control:
    """Runs `multi-term COMMAND` for one session."""

    def __init__(self, app, env=None):
        self.app = app
        self.desk = app.desk
        self.env = self.desk.env | (env or {})

    def run(self, *args, code=0, stdin=None):
        args = [str(a) for a in args]
        result = subprocess.run(
            [self.desk.binary, *args],
            env=self.env,
            cwd=self.desk.dirs["home"],
            input=stdin,
            stdin=subprocess.DEVNULL if stdin is None else None,
            capture_output=True,
            text=True,
            timeout=40,
        )
        equal(result.returncode, code, f"Exit code of {args} ({result.stderr.strip()})")
        check((code == 0) or args[0] in ("run", "wait", "find") or result.stderr, f"{args} failed silently")
        return result.stdout.removesuffix("\n")

    def json(self, *args):
        return json.loads(self.run(*args, "--json"))

    def panes(self):
        return {p["id"]: p for tab in self.json("ls")["tabs"] for p in tab["panes"]}

    def tabs(self):
        return [[p["id"] for p in tab["panes"]] for tab in self.json("ls")["tabs"]]

    def refs(self, *args):
        return {e["ref"]: e for e in self.json("ui", *args)["elements"]}


def start(desk, *args, **options):
    app = desk.app(*args, **options)
    shells = app.launch()
    return app, Control(app), shells


@test
def panes_open_where_asked(desk):
    """Splits, tabs, focus, movement, sizes and names."""
    app, mt, [one] = start(desk)
    equal(mt.run("split", "--no-focus"), "2", "New pane")
    app.wait_shells(2)
    app.expect_shell(one, where="after a split that leaves the focus alone")
    equal(mt.run("split", "-p", 2, "--below", "--ratio", "0.25"), "3", "New pane")
    _, two, three = app.wait_shells(3)
    app.expect_shell(three, where="after a split that takes the focus")
    check(three.size()[1] < two.size()[1] / 2, f"Rows {two.size()} and {three.size()}")
    equal(mt.run("tab", "new", "-d", "/usr", "-n", "tools", "-E", "MARK=x y"), "4", "New tab")
    four = app.wait_shells(4)[3]
    info = app.expect_shell(four, "x y", "in a new tab")
    equal(info["cwd"], "/usr", "Folder of a new tab")
    equal(mt.tabs(), [[1, 2, 3], [4]], "Tabs")

    mt.run("tab", "move", "-t", "tools", 1)
    mt.run("tab", "rename", "-t", 2, "first")
    mt.run("tab", "focus", "first")
    app.expect_shell(three, where="after going to a tab by name")
    equal(mt.run("focus", "--left"), "1", "Pane to the left")
    app.expect_shell(one, where="after moving left")
    mt.run("focus", "--left", code=3)
    equal(mt.run("focus", "--left", "--wrap"), "2", "Pane at the far side")

    mt.run("move", "-p", 1, "--above", 4)
    equal(mt.tabs(), [[1, 4], [2, 3]], "Tabs after a move")
    mt.run("swap", "-p", 4, 2)
    equal(mt.tabs(), [[1, 2], [4, 3]], "Tabs after a swap")
    mt.run("move", "-p", 3, "--new-tab")
    equal(sorted(map(sorted, mt.tabs())), [[1, 2], [3], [4]], "Tabs after a break")
    before = one.size()
    mt.run("tab", "focus", "pane:1")
    mt.run("resize", "-p", 1, "--below", 20)
    desk.until("a taller pane", lambda: one.size()[1] > before[1])
    mt.run("balance", "-t", "pane:1")
    desk.until("equal panes", lambda: abs(one.size()[1] - two.size()[1]) <= 1)
    mt.run("zoom", 2, "--on")
    desk.until("a zoomed pane", lambda: two.size()[1] > one.size()[1] * 1.5)
    mt.run("zoom", 2, "--off")
    desk.until("both panes", lambda: abs(one.size()[1] - two.size()[1]) <= 1)
    mt.run("close", 4)
    mt.run("tab", "close", "pane:1")
    equal(app.wait_shells(1), [three], "Shells left")


@test
def programs_report_their_status(desk):
    """Launched programs return output and exit codes, and end when they should."""
    app, mt, [one] = start(desk)
    mt.run("run", "--wait", "--", "sh", "-c", "exit 7", code=7)
    mt.run("run", "--wait", "true")
    mt.run("run", "--wait", "sh", "-c", "kill -TERM $$", code=143)
    equal(list(mt.panes()), [1], "Panes after programs that ended")
    pane = mt.run("run", "--keep-open", "--no-focus", "--below", "--", "sh", "-c", "pwd; echo done; exit 3")
    mt.run("wait", pane, code=3)
    equal(mt.run("capture", "-p", pane), f"{desk.dirs['home']}\ndone", "Output of an ended program")
    equal(mt.panes()[int(pane)]["exited"], 3, "Status of an ended program")
    mt.run("send", "-p", pane, "x", code=1)
    # However the pane is named, its program has already ended.
    mt.run("focus", pane)
    mt.run("wait", "focused", "--timeout", 10, code=3)
    mt.run("wait", "1.2", "--timeout", 10, code=3)
    mt.run("close", pane)

    # A status can be asked for after the pane has gone.
    pane = mt.run("run", "--no-focus", "sh", "-c", "exit 9")
    desk.until("the pane to close", lambda: int(pane) not in mt.panes())
    mt.run("wait", pane, code=9)

    busy = mt.run("run", "--no-focus", "sleep", "60")
    mt.run("wait", busy, "--timeout", "0.3", code=1)
    mt.run("close", busy, code=1)
    mt.run("kill", code=1)
    check(int(busy) in mt.panes(), "A refused close ended the program")
    mt.run("close", busy, "--force")
    mt.run("wait", busy, code=1)
    # The session outlives them, whatever they returned.
    app.expect_shell(one)


@test
def input_and_output(desk):
    """Text, keys and pastes arrive exactly, and output can be awaited and read."""
    app, mt, [one] = start(desk)
    mt.run("send", "-p", 1, "--enter", "rec 'a  b'")
    app.wait_file("rec-a  b")
    mt.run("send", "-p", 1, "--enter", stdin="printf '%s|' é \"tab\there\" > $MT_DIR/sent")
    # A tab asks Bash to complete a word, and is not text.
    equal(app.wait_file("sent").count("|"), 2, "Words sent on standard input")
    mt.run("paste", "-p", 1, stdin="echo one\necho two")
    mt.run("key", "-p", 1, "enter")
    mt.run("wait", 1, "--text", "^two$", "--timeout", 10)

    mt.run("send", "-p", 1, "--enter", "sleep 0.7; echo slow-$((40+2))")
    equal(mt.run("wait", 1, "--text", r"slow-\d+", "--timeout", 10), "slow-42", "Awaited text")
    mt.run("send", "-p", 1, "--enter", "echo start-$((1+1)); sleep 0.7; echo end-$((40+3))")
    # The line is running once its first command has printed.
    mt.run("wait", 1, "--text", "^start-2$", "--timeout", 10)
    mt.run("wait", 1, "--for", "idle", "--timeout", 10)
    check("end-43" in mt.run("capture", "-p", 1), "Idle was reported too early")
    mt.run("wait", 1, "--text", "never-printed-$", "--timeout", "0.4", code=1)
    mt.run("wait", 1, "--text", "(", code=2)

    mt.run("send", "-p", 1, "--enter", "clear; seq 300")
    mt.run("wait", 1, "--text", "^300$", "--timeout", 10)
    check("\n12\n" not in mt.run("capture", "-p", 1), "The screen includes scrollback")
    check("\n12\n13\n" in mt.run("capture", "-p", 1, "--history"), "Scrollback is missing")
    equal(mt.run("capture", "-p", 1, "--lines", 3).splitlines()[:2], ["299", "300"], "Last lines")
    equal(mt.json("find", "^29[0-4]$", "--regex")["total"], 5, "Matches")
    mt.run("find", "no such text", code=1)
    mt.run("scroll", "-p", 1, "top")
    check(mt.json("status", 1)["scroll"]["offset"] > 200, "The pane did not scroll")
    mt.run("scroll", "-p", 1, "bottom")
    check("299\n300" in mt.run("select", "all", "-p", 1), "Selected text")
    equal(mt.run("select", "none", "-p", 1), "", "Cleared selection")

    mt.run("scroll", "-p", 1, "top")
    mt.run("scroll", "-p", 1, "2147483647")
    check(mt.json("status", 1)["scroll"]["offset"] > 200, "An enormous scroll wrapped around")
    mt.run("scroll", "-p", 1, "bottom")

    # A paste cannot leave its brackets and run a command.
    mt.run("paste", "-p", 1, stdin="true\x1b[201~\nrec broke\r")
    time.sleep(0.5)
    check(not (app.dir / "rec-broke").exists(), "Pasted text ran")
    mt.run("key", "-p", 1, "ctrl+c")

    mt.run("split", "--no-focus")
    app.wait_shells(2)
    mt.run("send", "-p", 2, "--enter", "clear; seq 300")
    mt.run("wait", 2, "--text", "^300$", "--timeout", 10)
    found = mt.json("find", "^29[0-4]$", "--regex", "--limit", 7)
    equal((found["total"], len(found["matches"])), (10, 7), "A limit for the whole reply")
    mt.run("close", 2)

    mt.run("send", "-p", 1, "--enter", "clear; echo https://example.com/a?b=c")
    mt.run("wait", 1, "--text", "^https", "--timeout", 10)
    check("https://example.com/a?b=c" in mt.run("links", "-p", 1).splitlines(), "Link on screen")
    mt.run("links", "-p", 1, "--open", 9, code=3)

    mt.run("send", "-p", 1, "--enter", "count loop")
    app.wait_progress("loop")
    check(mt.json("status", 1)["busy"], "A running program is not reported")
    mt.run("key", "-p", 1, "ctrl+c")
    mt.run("wait", 1, "--for", "idle", "--timeout", 10)
    app.expect_shell(one)


@test
def commands_inside_a_session_use_it(desk):
    """A shell's own commands default to its session and pane, even with another session open."""
    app, mt, [one] = start(desk)
    mt.run("split", "--no-focus")
    app.wait_shells(2)
    mt.run("send", "-p", 1, "--enter", '"$MULTI_TERM_BIN" status --json > "$MT_DIR/own"; "$MULTI_TERM_BIN" split --below --no-focus; rec split')
    app.wait_file("rec-split")
    equal(json.loads(app.wait_file("own"))["id"], 1, "Pane of the caller")
    equal(mt.tabs(), [[1, 3, 2]], "Panes after a shell split its own")

    other = desk.app()
    other.wait_main()
    other.wait_shells(1)
    mt.run("ls", code=3)
    equal(mt.json("ls", "-s", app.name)["pid"], app.process.pid, "Named session")
    equal(mt.json("-s", f"pid:{other.process.pid}", "ls")["name"], other.name, "Session by process")
    equal({s["name"] for s in mt.json("sessions")}, {app.name, other.name}, "Sessions")
    # The shell still reaches its own.
    mt.run("send", "-s", app.name, "-p", 1, "--enter", '"$MULTI_TERM_BIN" ls --json > "$MT_DIR/ls"; rec ls')
    app.wait_file("rec-ls")
    equal(json.loads(app.wait_file("ls"))["name"], app.name, "Session of the caller")
    socket = desk.dirs["run"] / "multi-term"
    equal(socket.stat().st_mode & 0o777, 0o700, "Access to the control sockets")

    # Asking for help never runs anything, and options can come first.
    for line in (("help", "run", "sleep", "60"), ("help", "tab", "new", "sh"), ("help", "split", "sh")):
        check(mt.run(*line, "-s", app.name).count("Usage: multi-term") == 1, f"No help from {line}")
    equal(len(mt.json("-s", app.name, "ls")["tabs"][0]["panes"]), 3, "Panes after help")
    check("multi-term tab rename" in mt.run("tab", "--help"), "Help for a group")
    equal(mt.run("help", "tab"), mt.run("tab", "-h"), "Help for a group, either way")
    equal(mt.run("-s", app.name, "help", "ls"), mt.run("ls", "--help"), "Help after a session")
    equal(mt.run("--json", "-s", app.name, "layout", "ls"), "[]", "JSON asked for first")


@test
def sessions_start_detach_and_end(desk):
    """`new`, `detach`, `show` and `kill` work without a window or a terminal."""
    desk.attach_keyboard()
    environment = desk.env | {"MT_DIR": str(desk.root / "new-session")}
    Path(environment["MT_DIR"]).mkdir()
    run = lambda *args: subprocess.run([desk.binary, *args], env=environment, capture_output=True, text=True, timeout=40)
    equal(run("ls").returncode, 4, "Exit code without a session")
    made = run("new", "fresh", "-d", "/usr", "--json")
    equal(made.returncode, 0, made.stderr)
    pid = json.loads(made.stdout)["pid"]
    windows = lambda: [w for w in desk.windows() if w["pid"] == pid]
    try:
        desk.until("the window", windows)
        equal(run("new", "fresh").returncode, 1, "Exit code for a name in use")
        equal(json.loads(run("status", "--json").stdout)["directory"], "/usr", "Folder")
        equal(run("detach").returncode, 0, "Exit code of detach")
        desk.until("the window to close", lambda: not windows())
        equal(run("ui").returncode, 1, "Exit code of ui without a window")
        # Everything about terminals still works.
        pane = run("split", "-p", "1", "--below").stdout.strip()
        equal(pane, "2", "Pane split without a window")
        run("send", "-p", pane, "--enter", "echo still-$((1+1))")
        equal(run("wait", pane, "--text", "^still-2", "--timeout", "10").returncode, 0, "Exit code of wait")
        equal(run("show").returncode, 0, "Exit code of show")
        desk.until("the window to return", windows)
    finally:
        equal(run("kill", "--force").returncode, 0, "Exit code of kill")
    desk.until("the session to end", lambda: not Path(f"/proc/{pid}").exists() or "Z" in Path(f"/proc/{pid}/stat").read_text())
    equal(run("ls").returncode, 4, "Exit code after the session ended")
    equal(list((desk.dirs["run"] / "multi-term").iterdir()), [], "Sockets left behind")


@test
def the_window_can_be_operated(desk):
    """Clicks, drags, keys and typing reach what `ui` lists."""
    app, mt, [one] = start(desk)
    mt.run("ui", "click", "action:new-tab")
    _, two = app.wait_shells(2)
    mt.run("ui", "click", "tab:1")
    app.expect_shell(one, where="after clicking its tab")
    mt.run("ui", "click", "Split right")
    _, _, three = app.wait_shells(3)
    equal(mt.tabs(), [[1, 3], [2]], "Panes")

    # A button that only appears under the pointer.
    check("pane:1/split-down" not in mt.refs(), "Hidden button is listed")
    mt.run("ui", "click", "pane:1/split-down")
    app.wait_shells(4)
    equal(mt.tabs(), [[1, 4, 3], [2]], "Panes")
    mt.run("ui", "drag", "header:4", "pane:3@right")
    equal(mt.tabs(), [[1, 3, 4], [2]], "Panes after docking one")
    mt.run("ui", "drag", "header:4", "pane:1@center")
    equal(mt.tabs(), [[4, 3, 1], [2]], "Panes after swapping two")
    before = mt.panes()[4]["columns"]
    x = mt.refs()["divider:1"]["x"]
    mt.run("ui", "drag", "divider:1", f"@{x - 200},400")
    desk.until("a narrower pane", lambda: mt.panes()[4]["columns"] < before - 10)
    mt.run("ui", "drag", "tab:2", "tab:1@left")
    equal(mt.tabs(), [[2], [4, 3, 1]], "Tabs after dragging one")

    mt.run("ui", "click", "tab:2", "--button", "right")
    menu = mt.json("ui")["menu"]
    equal(menu["name"], "tab-menu", "Menu")
    rename = next(row for row in menu["rows"] if row["label"].startswith("Rename"))
    mt.run("ui", "click", rename["ref"])
    mt.run("ui", "key", "ctrl+a")
    mt.run("ui", "type", "my tab")
    equal(mt.json("ui")["menu"]["text"], "my tab", "Text field")
    mt.run("ui", "key", "enter")
    equal(mt.json("ls")["tabs"][1]["name"], "my tab", "Tab name")
    mt.run("ui", "type", "lost", code=1)

    # So does a tab's close button. A split asks first.
    mt.run("ui", "click", "tab-close:2")
    menu = mt.json("ui")["menu"]
    equal(menu["name"], "close-tab", "Question before closing a split")
    mt.run("ui", "click", "cancel")
    equal(mt.tabs(), [[2], [4, 3, 1]], "Tabs after cancelling")
    mt.run("tab", "new", "--no-focus")
    mt.run("ui", "click", "tab-close:3")
    desk.until("the tab to close", lambda: mt.tabs() == [[2], [4, 3, 1]])

    mt.run("focus", 1)
    mt.run("send", "-p", 1, "--enter", "clear; echo select-this-word")
    mt.run("wait", 1, "--text", "^select-this", "--timeout", 10)
    row = mt.run("capture", "-p", 1).splitlines().index("select-this-word") + 1
    mt.run("ui", "drag", f"pane:1@1:{row}", f"pane:1@7:{row}")
    equal(mt.run("select", "-p", 1), "select-", "Text selected by dragging")
    mt.run("ui", "drag", f"pane:1@6:{row}", f"pane:1@2:{row}")
    equal(mt.run("select", "-p", 1), "elect", "Text selected backwards")
    mt.run("ui", "click", f"pane:1@9:{row}", "--count", 2)
    equal(mt.run("select", "-p", 1), "select-this-word", "Text selected by a double click")
    mt.run("do", "copy", "-p", 1)
    equal(desk.clipboard(), "select-this-word", "Clipboard")
    mt.run("send", "-p", 1, "--enter", "clear; seq 200")
    mt.run("wait", 1, "--text", "^200$", "--timeout", 10)
    mt.run("ui", "scroll", "pane:1", -20)
    check(mt.json("status", 1)["scroll"]["offset"] > 0, "The wheel did not scroll")
    mt.run("scroll", "-p", 1, "bottom")
    note = desk.dirs["home"] / "a note.txt"
    note.write_text("")
    mt.run("ui", "drop", "pane:1", note)
    desk.until("the dropped path", lambda: "a\\ note.txt" in mt.run("capture", "-p", 1))
    mt.run("ui", "drop", "title-bar", note, code=1)
    mt.run("ui", "click", "nothing", code=3)
    mt.run("key", "-p", 1, "ctrl+c")

    # More than one turn of the wheel can scroll.
    mt.run("send", "-p", 1, "--enter", "clear; seq 900")
    mt.run("wait", 1, "--text", "^900$", "--timeout", 10)
    mt.run("ui", "scroll", "pane:1", -500)
    offset = mt.json("status", 1)["scroll"]["offset"]
    check(offset >= 490, f"Scrolled only {offset} lines")
    mt.run("scroll", "-p", 1, "bottom")

    # A preview that was dismissed can be shown and chosen again.
    mt.run("ui", "click", "tab:2")
    mt.run("ui", "click", "tab:1")
    mt.run("ui", "click", "preview:1")

    # A new split comes into sight even from a zoomed pane.
    mt.run("zoom", 1, "--on")
    mt.run("split", "-p", 1, "--below")
    check(not mt.json("ls")["view"]["zoomed"], "The new pane is hidden behind the zoomed one")


@test
def every_action_runs_by_name(desk):
    """Each palette command can be run, and dialogs open and close, without a crash."""
    app, mt, [one, _] = start(desk, "--tabs", "2")
    skip = {"end-session", "detach", "end-terminal", "close-tab", "fullscreen"}
    names = [a["name"] for a in mt.json("actions")]
    check(len(names) > 50, f"Only {len(names)} actions")
    agents = {"codex", "claude", "opencode", "copilot", "pi", "gemini"}
    for name in names:
        if name in skip:
            continue
        # Agent programs are not installed here, and say so.
        code = 1 if name in agents else 0
        result = json.loads(mt.run("do", name, "--json")) if code == 0 else mt.run("do", name, code=1)
        if code == 0 and result["menu"]:
            equal(mt.json("ui")["menu"]["name"], result["menu"], f"Menu opened by {name}")
        for _ in range(4):
            state = mt.json("ls")["view"]
            if state["menu"] is None and state["mode"] == "tabs":
                break
            mt.run("ui", "key", "escape")
        else:
            raise AssertionError(f"Could not leave {name}: {mt.json('ls')['view']}")
        if any(p["floating"] for p in mt.panes().values()):
            for pane, info in mt.panes().items():
                if info["floating"]:
                    mt.run("do", "dock", "-p", pane)
        mt.run("do", "reset-input")
    check(one.alive(), "A shell ended")
    # The same complaint twice is still a failure both times.
    mt.run("do", "codex", code=1)
    mt.run("do", "codex", code=1)
    result = mt.json("do", "end-session")
    equal(result["menu"], "end-session", "Confirmation")
    mt.run("ui", "click", "cancel")
    check(one.alive(), "Cancel ended the session")
    mt.run("do", "no-such-action", code=2)


@test
def floating_windows_are_reachable(desk):
    """A pane in its own window can be listed, typed into and docked."""
    app, mt, [one] = start(desk)
    mt.run("split")
    _, two = app.wait_shells(2)
    mt.run("do", "pop-out", "-p", 2)
    app.wait_floating()
    equal(mt.json("ui", "-w", 2)["window"], 2, "Window")
    mt.run("ui", "key", "-w", 2, "ctrl+shift+f")
    mt.run("ui", "type", "-w", 2, "abc")
    menu = mt.json("ui", "-w", 2)["menu"]
    equal((menu["name"], menu["text"]), ("find", "abc"), "Find bar")
    equal(mt.json("ui")["menu"], None, "Menu of the main window")
    mt.run("ui", "key", "-w", 2, "escape")
    mt.run("ui", "-w", 1, code=3)
    mt.run("ui", "click", "-w", 2, "pane:2/dock")
    desk.until("the pane to dock", lambda: not app.floating())
    equal(mt.tabs(), [[1, 2]], "Panes after docking")

    # Docking brings the main window back if it was detached.
    mt.run("do", "pop-out", "-p", 2)
    app.wait_floating()
    mt.run("detach")
    desk.until("the main window to close", lambda: not app.main())
    mt.run("do", "dock", "-p", 2)
    desk.until("both panes in one window", lambda: app.main() and not app.floating())

    # A key that closes its window reports that, and is not a failure.
    mt.run("do", "pop-out", "-p", 2)
    app.wait_floating()
    equal(mt.json("ui", "key", "-w", 2, "ctrl+shift+w"), {"closed": True}, "Closing a floating window")
    equal(mt.tabs(), [[1]], "Panes left")


@test
def the_last_pane_can_be_closed_from_the_window(desk):
    """Closing everything by gesture ends the session without a crash."""
    for gesture in (("click", "tab-close:1"), ("key", "ctrl+shift+w")):
        app, mt, _ = start(desk)
        equal(mt.json("ui", *gesture), {"closed": True}, f"Reply to {gesture}")
        desk.until("the session to end", lambda: app.process.poll() is not None)
        equal(app.process.returncode, 0, "Exit status of the session")


@test
def an_ephemeral_session_can_show_its_window_again(desk):
    """Its name is not its own, so `show` cannot look it up by name."""
    app, mt, _ = start(desk)
    other = desk.app("--ephemeral")
    other.wait_main()
    other.wait_shells(1)
    target = ("-s", f"pid:{other.process.pid}")
    mt.run("split", *target, "-p", 1)
    other.wait_shells(2)
    mt.run("do", "pop-out", *target, "-p", 2)
    other.wait_floating()
    desk.swaymsg(f"[con_id={other.main()['id']}]", "kill")
    desk.until("the main window to close", lambda: not other.main())
    mt.run("show", *target)
    desk.until("the main window to return", other.main)


@test
def a_drag_never_lands_on_another_tab(desk):
    """If both ends cannot be in view at once, nothing moves."""
    app, mt, _ = start(desk, "--tabs", "30")
    before = mt.tabs()
    mt.run("tab", "focus", 30)
    mt.run("ui", "drag", "tab:30", "tab:1", code=1)
    equal(mt.tabs(), before, "Tabs after a drag that cannot be done")


@test
def shells_never_inherit_another_sessions_address(desk):
    """A session that cannot be reached must not point at one that can."""
    blocked = desk.dirs["run"] / "multi-term"
    shutil.rmtree(blocked, ignore_errors=True)
    blocked.write_text("")
    try:
        with patch.dict(desk.env, MULTI_TERM_SOCKET="/outer.sock", MULTI_TERM_BIN="/outer"):
            app = desk.app()
        app.launch()
        app.run('echo "${MULTI_TERM_SOCKET-unset} ${MULTI_TERM_BIN-unset}" > "$MT_DIR/address"')
        equal(app.wait_file("address").strip(), "unset unset", "Inherited address")
    finally:
        blocked.unlink()


@test
def a_hidden_window_still_responds(desk):
    """The compositor sends no frames to another workspace. Commands must not wait for them."""
    app, mt, _ = start(desk, "--tabs", "3")
    desk.swaymsg("workspace", "elsewhere")
    try:
        mt.run("ui", "click", "tab:1")
        mt.run("do", "overview")
        began = time.monotonic()
        equal(mt.json("ui")["mode"], "overview", "View")
        mt.run("ui", "click", "tile:2", "--count", 2)
        equal(mt.json("ui")["mode"], "tabs", "View after a double click on a tile")
        check(time.monotonic() - began < 8, "A hidden window is slow to answer")
        equal(mt.json("ls")["focused_pane"], 2, "Pane chosen while hidden")
    finally:
        desk.swaymsg("workspace", "1")


@test
def preferences_and_shortcuts(desk):
    """Changes reach the files and the running session."""
    app, mt, [one] = start(desk)
    config = desk.dirs["config"] / "multi-term"
    columns = one.size()[0]
    mt.run("config", "set", "font-size", 24)
    desk.until("larger text", lambda: one.size()[0] < columns * 0.8)
    mt.run("config", "set", "line_height", 1.4)
    check("font_size = 24" in (config / "config.toml").read_text(), "Saved preference")
    mt.run("config", "reset", "font_size")
    desk.until("the first size", lambda: one.size()[0] == columns)
    mt.run("config", "set", "font_size", 99, code=2)
    mt.run("config", "set", "nope", 1, code=2)
    mt.run("do", "preferences")
    mt.run("ui", "click", "pref:motion/+2")
    mt.run("ui", "click", "pref:focus-follows-mouse/+1")
    mt.run("ui", "click", "confirm")
    equal((mt.run("config", "get", "motion"), mt.json("config", "get", "focus_follows_mouse")), ("off", True), "Saved")

    mt.run("keys", "set", "new-tab", "ctrl+shift+e", code=1)
    mt.run("keys", "set", "new-tab", "ctrl+shift+u")
    desk.until("the new shortcut", lambda: _pressed(app, mt, "ctrl+shift+u"))
    mt.run("keys", "reset", "new-tab")
    keys = next(a["keys"] for a in mt.json("actions") if a["name"] == "new-tab")
    equal(keys, ["ctrl-shift-t"], "Default shortcut")


def _pressed(app, mt, chord):
    before = len(mt.panes())
    app.press(chord)
    time.sleep(0.2)
    # Remove what the shell read if the shortcut was not active yet.
    if len(mt.panes()) == before:
        mt.run("key", "-p", 1, "ctrl+u")
        return False
    return True


@test
def layouts_save_and_open(desk):
    """A saved arrangement comes back as new tabs."""
    app, mt, [one] = start(desk)
    mt.run("split", "-d", "/usr", "--below")
    app.wait_shells(2)
    mt.run("layout", "save", "pair")
    mt.run("layout", "save", "pair", code=1)
    mt.run("layout", "save", "pair", "--replace")
    equal(mt.run("layout", "ls"), "pair", "Saved layouts")
    mt.run("layout", "open", "pair")
    app.wait_shells(4)
    equal([len(tab) for tab in mt.tabs()], [2, 2], "Panes in each tab")
    mt.run("layout", "open", "nope", code=3)


@test
def teams_take_messages(desk):
    """Type to CLI teams, and start, message, await and protect managed ones."""
    with suite.offline_agents(desk), patch.dict(desk.env, MT_AGENT_DELAY="0.2"):
        app, mt, _ = start(desk)
        team = mt.json("agent", "team", "codex", "--worker", "claude", "--workers", 1)
        manager, [worker] = team["pane"], team["workers"]
        for pane, agent in ((manager, "codex"), (worker, "claude")):
            mt.run("wait", pane, "--for", "idle", "--timeout", 20)
            app.wait_file(f"pty-{pane}")
            equal(mt.panes()[pane]["agent"], agent, "Agent in the pane")
        check(not mt.json("status", manager)["team"]["managed"], "A CLI team is managed")
        starting = mt.run("agent", "open", "opencode")
        mt.run("close", starting, code=1)
        mt.run("close", starting, "--force")
        mt.run("send", "-p", worker, "--enter", "hello")
        equal(json.loads(app.wait_file(f"typed-{worker}")), "hello", "Text sent to a CLI")
        mt.run("agent", "send", "-p", worker, "x", code=1)
        mt.run("send", "-p", worker, "--enter", "quit")
        desk.until("the CLI to quit", lambda: mt.panes()[worker]["agent"] is None)
        linked = int(mt.run("agent", "open", "opencode", "-p", manager))
        equal(mt.json("status", linked)["opened_by"], manager, "Link to the agent that opened it")

        team = mt.json("agent", "team", "codex", "--worker", "claude", "--workers", 2, "--managed")
        manager = team["pane"]
        equal(len(team["workers"]), 2, "Workers")
        equal([mt.panes()[p]["kind"] for p in (manager, *team["workers"])], ["manager", "worker", "worker"], "Kinds")
        mt.run("send", "-p", manager, "x", code=1)
        mt.run("agent", "send", "-p", 1, "x", code=1)
        mt.run("agent", "send", "-p", manager, "Check the parser")
        app.wait_file(f"call-{manager}-1")
        mt.run("wait", manager, "--for", "idle", "--timeout", 20)
        check(not mt.json("status", manager)["team"]["working"], "Idle was reported during a round")
        pane = mt.run("agent", "open", "opencode")
        app.wait_file(f"pty-{pane}")
        equal(mt.panes()[int(pane)]["kind"], "agent", "Kind")


@test
def the_skill_installs_for_each_agent(desk):
    """`skill setup` finds the agents in use and never replaces an edited copy."""
    app, mt, _ = start(desk)
    home = desk.dirs["home"]
    mt.run("skill", "setup", code=1)
    (home / ".claude").mkdir()
    mt.run("skill", "setup")
    file = home / ".claude/skills/multi-term/SKILL.md"
    equal(file.read_text(), mt.run("skill", "show") + "\n", "Installed skill")
    check(not (home / ".codex").exists(), "Installed for an agent that is not there")
    file.write_text("mine")
    mt.run("skill", "setup", code=1)
    equal(file.read_text(), "mine", "Edited skill")
    mt.run("skill", "remove", "--force")
    check(not file.parent.exists(), "Skill folder left behind")


if __name__ == "__main__":
    suite.TESTS[:] = TESTS
    suite.__doc__ = __doc__
    try:
        sys.exit(suite.main())
    except KeyboardInterrupt:
        sys.exit(130)
    except RuntimeError as error:
        sys.exit(f"Could not run the tests: {error}")
