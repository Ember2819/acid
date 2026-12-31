"""Real file drops from a separate GTK 4 process on a private Wayland display.

Run with bin/test-files. Requires PyGObject and GTK 4 for the test client only.
"""
import os
import signal
import sys
import time
from contextlib import contextmanager
from pathlib import Path

import pointer
import suite
from harness import check, equal, peer_pid


def offer(pid, paths):
    """Run as a separate file manager, without touching the real desktop."""
    socket = Path(os.environ["WAYLAND_DISPLAY"])
    if not socket.is_absolute() or peer_pid(socket) != pid:
        raise RuntimeError("Not the test compositor")
    import gi
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk, GLib, Gdk

    Gtk.init()
    window = Gtk.Window(decorated=False, title="Test drop source")
    window.set_default_size(180, 120)
    label = Gtk.Label(label="Drag files")
    window.set_child(label)
    uris = "".join(f"{Path(p).as_uri()}\r\n" for p in paths)
    source = Gtk.DragSource.new()
    source.set_actions(Gdk.DragAction.COPY)
    source.set_content(Gdk.ContentProvider.new_for_bytes("text/uri-list", GLib.Bytes.new(uris.encode())))
    source.connect("drag-begin", lambda *_: print("began", flush=True))
    source.connect("drag-end", lambda *_: print("ended", flush=True))
    label.add_controller(source)
    window.present()
    GLib.MainLoop().run()


class Files:
    def __init__(self, app, mouse):
        self.app = app
        self.mouse = mouse
        desk = self.desk = app.desk
        self.log = f"{app.name}-files.log"
        names = ["file name 💬.txt", "O'Brien $(printf WRONG) $USER.txt", "\\ # ! [ç] ; (a)"]
        paths = [desk.dirs["home"] / name for name in names]
        for path in paths:
            path.touch()
        self.expected = b"".join(os.fsencode(p) + b"\0" for p in paths)
        env = desk.env | {"GDK_BACKEND": "wayland", "GSK_RENDERER": "cairo", "GTK_A11Y": "none"}
        self.process = desk.spawn([sys.executable, "-B", __file__, "--source", desk.sway, *paths], log=self.log, env=env)

        def find_window():
            check(self.process.poll() is None, f"GTK 4 failed: {desk.log(self.log)}")
            todo = [desk.swaymsg("-t", "get_tree")]
            while todo:
                node = todo.pop()
                if node.get("pid") == self.process.pid:
                    return node
                todo.extend(node["nodes"] + node["floating_nodes"])

        def small():
            """Until GTK has drawn the new size, its window still covers the app and takes the clicks."""
            desk.swaymsg(f"[pid={self.process.pid}] floating enable, resize set width 180 px height 120 px, move position 16 70")
            window = find_window()
            return all((window[r]["width"], window[r]["height"]) == (180, 120) for r in ("rect", "geometry"))

        desk.until("the file manager", find_window)
        desk.until("the file manager to become small", small)
        pointer.settle(desk)
        self.focus()

    def focus(self, window=None):
        # Focus after a drop is compositor policy. Select the window but
        # leave the choice of pane entirely to the app.
        ident = (window or self.app.main())["id"]
        self.desk.swaymsg(f"[con_id={ident}] focus")
        self.desk.until("the window to take focus", lambda: any(
            w["id"] == ident and w["focused"] for w in self.app.windows()
        ))

    def drop(self, x, y, *, cancel=False, pause=False, window=None):
        def count(name):
            return self.desk.log(self.log, lines=1000).splitlines().count(name)

        n = count("began")
        m = self.mouse
        # Right after another drag GTK sometimes ignores this gesture, although it gets every event.
        for _ in range(3):
            m.move(78, 120)
            time.sleep(0.06)
            m.press()
            time.sleep(0.05)
            m.move(130, 125)
            time.sleep(0.06)
            m.move(155, 135)
            end = time.monotonic() + 2
            while count("began") == n and time.monotonic() < end:
                time.sleep(0.02)
            if count("began") > n:
                break
            m.release()
            pointer.settle(self.desk)
        check(count("began") > n, "GTK never began to drag the files")
        time.sleep(0.08)
        if pause:
            self.process.send_signal(signal.SIGSTOP)
        m.move(x, y)
        if cancel:
            time.sleep(0.12)
            m.move(118, 125)
        time.sleep(0.15)
        m.release()
        if not pause:
            self.desk.until("the drag to end", lambda: count("ended") > n)
        self.focus(window)

    def finish(self, name, expect=True):
        self.app.type(f' > "$MT_DIR/{name}"', enter=True)
        self.check_result(name, expect)

    def check_result(self, name, expect=True):
        path = self.app.dir / name
        self.desk.until("the list of arguments received by the shell", lambda: path.exists() and path.stat().st_size)
        equal(path.read_bytes(), self.expected if expect else b"\0", f"Arguments after {name}")


@contextmanager
def workspace(desk):
    app, mouse, shells = pointer.start(desk, "--tabs", "2")
    files = Files(app, mouse)
    try:
        yield app, files, shells
    finally:
        files.process.kill()
        files.process.wait()


def drop_after_typing(desk):
    """Escape each path as one argument. A cancelled drag inserts nothing and leaves the clipboard alone."""
    with workspace(desk) as (app, files, (one, _)):
        desk.copy("rec retained")
        for cancel in (False, True, False):
            app.type("printf '%s\\0' ")
            files.drop(960, 420, cancel=cancel)
            files.finish(f"args-{int(cancel)}-{time.monotonic_ns()}", not cancel)
            app.expect_shell(one)
        app.press("ctrl+shift+v", "Return")
        app.wait_file("rec-retained")


def slow_drop(desk):
    """Return and the keys after a slow drop cannot overtake the paths or reach a different tab."""
    with workspace(desk) as (app, files, (one, two)):
        app.type("printf '%s\\0' ")
        files.drop(960, 420, pause=True)
        app.type(' > "$MT_DIR/later"', enter=True)
        app.press("alt+2")
        app.expect_shell(two, where="while a file manager is stalled")
        check(not (app.dir / "later").exists(), "Return overtook the paths")
        files.process.send_signal(signal.SIGCONT)
        files.check_result("later")
        app.press("alt+1")
        app.expect_shell(one, where="after a delayed file drop")


def drop_target(desk):
    """A split, an overview tile and the same shell in a native window can each accept a drop."""
    with workspace(desk) as (app, files, (one, two)):
        app.press("ctrl+shift+d")
        _, _, right = app.wait_shells(3)
        app.wait_selected(right)
        app.type("printf '%s\\0' ")
        files.mouse.click(330, 430)
        app.wait_selected(one)
        files.drop(1100, 430)
        app.wait_selected(right)
        files.finish("split")
        app.expect_shell(right)
        app.press("alt+2")
        app.wait_selected(two)
        app.type("printf '%s\\0' ")
        app.press("alt+1", "ctrl+shift+o")
        pointer.settle(desk)
        files.drop(320, 620)
        app.wait_selected(two)
        files.finish("overview")
        app.expect_shell(two)
        app.press("ctrl+alt+Return")
        pop = app.wait_floating()
        app.type("printf '%s\\0' ")
        files.drop(700, 425, window=pop)
        files.finish("popout")
        app.expect_shell(two)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--source"]:
        offer(int(sys.argv[2]), sys.argv[3:])
    else:
        suite.TESTS[:] = [drop_after_typing, slow_drop, drop_target]
        suite.__doc__ = __doc__
        sys.exit(suite.main())
