"""A private headless Wayland session for driving one Acid binary.

Safety rules, in order of importance:

* Children never inherit the caller's environment. `Desktop.env` is built from
  nothing, so no DISPLAY, WAYLAND_DISPLAY, SWAYSOCK or bus address can leak in.
* Acid's single-instance socket is *abstract*: a private runtime directory
  does not isolate it. Its name depends on the user, WAYLAND_DISPLAY and session
  name, so WAYLAND_DISPLAY is always an absolute path in our own directory (no
  other session can have it). Only first-run tests use the default name.
* The compositor's sockets must lie in our directory and be served by our own
  child before anything is sent to them.
* Only descendants of this process are ever signalled. As a child subreaper it
  also adopts any that are orphaned, so none escape.
"""
import ctypes
import fcntl
import hashlib
import json
import os
import re
import secrets
import shutil
import signal
import socket
import stat
import struct
import subprocess
import tempfile
import termios
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOLS = ("sway", "swaymsg", "wtype", "wl-copy", "wl-paste", "dbus-run-session", "dbus-daemon", "bash")
# wtype's keyboard is new each time. Give clients time to receive its keymap.
KEYBOARD_DELAY_MS = 200
PR_SET_CHILD_SUBREAPER = 36
# A line libwayland prints for WAYLAND_DEBUG. See App.hotplug.
WAYLAND_TRACE = re.compile(r"\[[\d:. ]+\] ")
SEAT_KEYBOARD = 2

SWAY_CONFIG = """\
xwayland disable
output * resolution 1400x900 position 0 0
focus_follows_mouse no
default_border none
default_floating_border none
"""

# No service directories: nothing from the host, such as a desktop portal, can be
# started by a D-Bus call.
DBUS_CONFIG = """\
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={bus}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""


class Failure(AssertionError):
    """An expectation about the app was not met."""


def check(condition, message):
    if not condition:
        raise Failure(message)


def equal(actual, expected, what):
    check(actual == expected, f"{what}: expected {expected!r}, got {actual!r}")


# Processes -----------------------------------------------------------------


def proc_stat(pid):
    """(state, parent, start time), or None if there is no such process."""
    try:
        text = Path(f"/proc/{pid}/stat").read_text()
    except (FileNotFoundError, ProcessLookupError):
        return None
    fields = text.rpartition(")")[2].split()
    return fields[0], int(fields[1]), int(fields[19])


class Process:
    """A process identified by PID and start time, so a reused PID never matches."""

    def __init__(self, pid):
        self.pid = pid
        info = proc_stat(pid)
        self.start = info and info[2]

    def alive(self):
        info = proc_stat(self.pid)
        return bool(info and info[2] == self.start and info[0] not in "ZX")

    def __eq__(self, other):
        return (self.pid, self.start) == (other.pid, other.start)

    def __hash__(self):
        return hash((self.pid, self.start))


def descendants(root):
    children = {}
    for entry in os.listdir("/proc"):
        if entry.isdigit() and (info := proc_stat(entry)):
            children.setdefault(info[1], []).append(int(entry))
    found, todo = [], [root]
    while todo:
        for pid in children.get(todo.pop(), []):
            found.append(pid)
            todo.append(pid)
    return found


def peer_pid(path):
    """The process serving a Unix socket."""
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(2)
        s.connect(str(path))
        cred = s.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
    return struct.unpack("3i", cred)[0]


class Shell(Process):
    """A shell under test, found through the file its bashrc writes."""

    def __init__(self, pane, pid):
        super().__init__(pid)
        self.pane = pane

    def __repr__(self):
        return f"<pane {self.pane}, shell {self.pid}>"

    def emit(self, text):
        """Print to a test shell's PTY without focusing it or sending it input."""
        data = text.encode()
        fd = os.open(f"/proc/{self.pid}/fd/0", os.O_WRONLY | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            check(self.alive() and os.isatty(fd), f"No live test terminal for {self}")
            equal(os.write(fd, data), len(data), "PTY output")
        finally:
            os.close(fd)

    def size(self):
        """(columns, rows) as the kernel reports them for this shell's terminal."""
        fd = os.open(f"/proc/{self.pid}/fd/0", os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            data = fcntl.ioctl(fd, termios.TIOCGWINSZ, bytes(8))
        finally:
            os.close(fd)
        rows, columns = struct.unpack("4H", data)[:2]
        return columns, rows


# The desktop ---------------------------------------------------------------


class Desktop:
    def __init__(self, binary, timeout):
        self.timeout = timeout
        self.started = []
        self.apps = []
        self.sway = None
        self.keyboard = None
        self.tools = {name: shutil.which(name) for name in TOOLS}
        missing = [name for name, path in self.tools.items() if not path]
        if missing:
            raise SystemExit(f"Missing required programs: {', '.join(missing)}")
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
            raise OSError(ctypes.get_errno(), "Could not become a child subreaper")

        self.root = Path(tempfile.mkdtemp(prefix="mt-wayland-")).resolve()
        if stat.S_IMODE(self.root.stat().st_mode) != 0o700:
            raise RuntimeError(f"{self.root} is not private")
        self.dirs = {}
        for name in ("home", "run", "config", "state", "data", "cache", "tmp"):
            self.dirs[name] = self.root / name
            self.dirs[name].mkdir(mode=0o700)
        shutil.copy(HERE / "bashrc", self.dirs["home"] / ".bashrc")
        self.env = {
            "PATH": "/usr/local/bin:/usr/bin:/bin",
            "LANG": "C.UTF-8",
            "USER": "tester",
            "SHELL": self.tools["bash"],
            "HOME": str(self.dirs["home"]),
            "TMPDIR": str(self.dirs["tmp"]),
            "XDG_RUNTIME_DIR": str(self.dirs["run"]),
            "XDG_CONFIG_HOME": str(self.dirs["config"]),
            "XDG_STATE_HOME": str(self.dirs["state"]),
            "XDG_DATA_HOME": str(self.dirs["data"]),
            "XDG_CACHE_HOME": str(self.dirs["cache"]),
        }
        self.binary = self.root / "acid"
        self.digest = self._copy_binary(Path(binary))

    def _copy_binary(self, source):
        """Snapshot the binary, which a build may be replacing right now."""
        for _ in range(20):
            before = source.stat()
            shutil.copyfile(source, self.binary)
            after = source.stat()
            unchanged = all(
                getattr(before, f) == getattr(after, f) for f in ("st_ino", "st_size", "st_mtime_ns")
            )
            if unchanged and self.binary.stat().st_size == after.st_size:
                self.binary.chmod(0o700)
                with self.binary.open("rb") as f:
                    return hashlib.file_digest(f, "sha256").hexdigest()[:12]
            time.sleep(0.5)
        raise RuntimeError(f"{source} keeps changing")

    def until(self, what, probe, timeout=None):
        """Poll until `probe` returns something truthy, and return it."""
        deadline = time.monotonic() + (timeout or self.timeout)
        while True:
            if value := probe():
                return value
            if time.monotonic() > deadline:
                raise Failure(f"Timed out waiting for {what}")
            time.sleep(0.015)

    def spawn(self, args, log=None, env=None, stdin=subprocess.DEVNULL, **options):
        out = open(self.root / log, "ab") if log else subprocess.DEVNULL
        try:
            process = subprocess.Popen(
                [str(a) for a in args],
                env=env or self.env,
                cwd=self.dirs["home"],
                stdin=stdin,
                stdout=out,
                stderr=out,
                start_new_session=True,
                **options,
            )
        finally:
            if log:
                out.close()
        self.started.append(process)
        return process

    def run(self, args, input=None, ok=(0,)):
        """Run a short command inside this desktop and return its output."""
        result = subprocess.run(
            [str(a) for a in args],
            env=self.env,
            cwd=self.dirs["home"],
            input=input,
            stdin=subprocess.DEVNULL if input is None else None,
            capture_output=True,
            timeout=self.timeout,
        )
        if result.returncode not in ok:
            error = result.stderr.decode(errors="replace").strip()
            raise Failure(f"{Path(args[0]).name} exited with {result.returncode}: {error}")
        return result.stdout

    def start(self):
        config = self.root / "sway.conf"
        config.write_text(SWAY_CONFIG)
        bus = self.root / "dbus.conf"
        bus.write_text(DBUS_CONFIG.format(bus=self.dirs["run"] / "bus"))
        env = self.env | {
            "WLR_BACKENDS": "headless",
            "WLR_RENDERER": "pixman",
            "WLR_LIBINPUT_NO_DEVICES": "1",
        }
        # Opt in explicitly. A pixman compositor can force the client onto
        # llvmpipe even when the host has a GPU. A render node only exposes the
        # rendering API, not a physical display or a seat.
        if gpu := os.getenv("MT_TEST_GPU"):
            if not re.fullmatch(r"/dev/dri/renderD[0-9]+", gpu) or not Path(gpu).is_char_device():
                raise RuntimeError("MT_TEST_GPU must name a DRM render node")
            env.update(WLR_RENDERER="gles2", WLR_RENDER_DRM_DEVICE=gpu)
        leader = self.spawn(
            [
                self.tools["dbus-run-session"], f"--config-file={bus}",
                f"--dbus-daemon={self.tools['dbus-daemon']}",
                "--", self.tools["sway"], "-c", config,
            ],
            log="sway.log",
            env=env,
        )
        run = self.dirs["run"]

        def sockets():
            if leader.poll() is not None:
                raise RuntimeError(f"Sway exited with {leader.returncode}\n{self.log('sway.log')}")
            ipc = list(run.glob("sway-ipc.*.sock"))
            display = [p for p in run.glob("wayland-*") if p.is_socket()]
            return ipc and display and (ipc, display)

        ipc, display = self.until("Sway to start", sockets)
        if len(ipc) != 1 or len(display) != 1:
            raise RuntimeError(f"Expected one compositor, found {ipc + display}")
        self.ipc, self.display = ipc[0], display[0]
        self.sway = peer_pid(self.ipc)
        # Refuse to continue unless both sockets lead to the Sway started above.
        if (
            self.sway != peer_pid(self.display)
            or self.sway not in descendants(leader.pid)
            or Path(f"/proc/{self.sway}/comm").read_text().strip() != "sway"
        ):
            raise RuntimeError("The compositor's sockets do not belong to this test")
        self.env["WAYLAND_DISPLAY"] = str(self.display)
        self.env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={run / 'bus'}"

    def attach_keyboard(self):
        """Attach an idle keyboard, as on a real desktop, for the next app to bind.

        If wtype's were the only one, each use would take the focus away and make
        clients bind a keyboard again, losing any keys sent before they are done.
        A dedicated hotplug test exercises the out-of-order modifier case in
        which the most recently used keyboard has already disappeared.
        """
        if self.keyboard:
            self.keyboard.kill()
            self.keyboard.wait()
            self.until("the old keyboard to be removed", lambda: not self.keyboards())
        self.keyboard = self.spawn([self.tools["wtype"], "-s", "3600000", "-k", "a"])
        self.until("a keyboard", self.keyboards)

    def keyboards(self):
        return [i for i in self.swaymsg("-t", "get_inputs") if i["type"] == "keyboard"]

    def swaymsg(self, *args):
        return json.loads(self.run([self.tools["swaymsg"], "-s", self.ipc, "-r", *args]))

    def windows(self):
        """Every Acid window known to the compositor."""
        found, todo = [], [self.swaymsg("-t", "get_tree")]
        while todo:
            node = todo.pop()
            if node.get("app_id") == "acid":
                node["is_floating"] = node["type"] == "floating_con"
                found.append(node)
            todo += node["nodes"] + node["floating_nodes"]
        return found

    def wtype(self, *args):
        self.run([self.tools["wtype"], "-s", KEYBOARD_DELAY_MS, *args])

    def copy(self, text):
        """Offer text on this desktop's clipboard, as another application would."""
        source = self.spawn([self.tools["wl-copy"], "--foreground", "--type", "text/plain;charset=utf-8", "--", text])
        self.until("the clipboard to be set", lambda: self.clipboard() == text)
        return source

    def clipboard(self):
        out = self.run([self.tools["wl-paste"], "--no-newline"], ok=(0, 1))
        return out.decode(errors="replace")

    def log(self, name, lines=25):
        try:
            text = (self.root / name).read_text(errors="replace")
        except FileNotFoundError:
            return ""
        kept = [line for line in text.splitlines() if not WAYLAND_TRACE.match(line)]
        return "\n".join(kept[-lines:])

    def screenshot(self, path):
        if grim := shutil.which("grim"):
            self.run([grim, path])

    def app(self, *args, **options):
        app = App(self, *args, **options)
        self.apps.append(app)
        return app

    def finish_test(self):
        """Stop what a test left behind, so that the next one starts clean."""
        for app in self.apps:
            app.stop()
        self.apps.clear()
        # As the test desktop's subreaper we also inherit the app's children
        # when the runner stops a session. Collect them between cases so a run
        # with many tabs doesn't gradually exhaust the cgroup's PID allowance.
        self.started = [p for p in self.started if p.poll() is None]
        managed = {p.pid for p in self.started}
        children = Path(f"/proc/self/task/{os.getpid()}/children")
        if children.exists():
            for pid in set(map(int, children.read_text().split())) - managed:
                try:
                    os.waitpid(pid, os.WNOHANG)
                except ChildProcessError:
                    pass
        shutil.rmtree(self.dirs["config"] / "multi-term", ignore_errors=True)

    def close(self, keep=False):
        # Sway first, so that no client can outlive it unnoticed. Then whatever is
        # left, always among our own descendants.
        me = os.getpid()
        if self.sway in descendants(me):
            os.kill(self.sway, signal.SIGTERM)
        deadline = time.monotonic() + 5
        while pids := descendants(me):
            late = time.monotonic() > deadline - 3
            for pid in pids:
                if late or pid != self.sway:
                    try:
                        os.kill(pid, signal.SIGKILL if late else signal.SIGTERM)
                    except ProcessLookupError:
                        pass
            for process in self.started:
                process.poll()
            try:
                while os.waitpid(-1, os.WNOHANG)[0]:
                    pass
            except ChildProcessError:
                pass
            if time.monotonic() > deadline:
                raise RuntimeError(f"Could not stop processes {pids}")
            time.sleep(0.02)
        if keep:
            return
        mounts = Path("/proc/self/mountinfo").read_text()
        if f" {self.root}/" in mounts:
            raise RuntimeError(f"Something is mounted in {self.root}, so it was not removed")
        shutil.rmtree(self.root)


# The app -------------------------------------------------------------------

MODIFIERS = ("ctrl", "shift", "alt")


class App:
    """One Acid session with a name no other session has."""

    def __init__(self, desktop, *args, command=None, attach_keyboard=True, trace=False, layout_session=None, plain=False):
        self.desk = desktop
        tag = f"test-{secrets.token_hex(6)}"
        self.name = "main" if plain else layout_session or tag
        self.dir = desktop.root / tag
        self.dir.mkdir(mode=0o700)
        self.log = f"{tag}.log"
        self.env = desktop.env | {"MT_DIR": str(self.dir)}
        if trace:
            self.env["WAYLAND_DEBUG"] = "client"
        flag = "--layout" if layout_session else "--session"
        self.args = [desktop.binary] if plain else [desktop.binary, flag, self.name, *args]
        if attach_keyboard:
            desktop.attach_keyboard()
        self.process = desktop.spawn(self.args + (command or []), log=self.log, env=self.env)
        self.identity = Process(self.process.pid)

    # Windows

    def windows(self):
        return [w for w in self.desk.windows() if w["pid"] == self.process.pid]

    def main(self):
        return next((w for w in self.windows() if not w["is_floating"]), None)

    def floating(self):
        return next((w for w in self.windows() if w["is_floating"]), None)

    def wait_floating(self):
        def ready():
            w = self.floating()
            return w and w["focused"] and w

        return self.desk.until("a focused floating window", ready)

    def wait_main(self):
        def ready():
            if self.process.poll() is not None:
                raise Failure(f"The app exited with {self.process.returncode}")
            w = self.main()
            return w and w["focused"] and w["name"] and w

        return self.desk.until("a focused main window", ready)

    def wait_selected(self, shell):
        """Wait until the focused window's title names this shell."""
        self.desk.until(
            f"the focused window to show {shell}",
            lambda: any(
                w["focused"] and (w["name"] or "").startswith(f"pane-{shell.pane} ")
                for w in self.windows()
            ),
        )

    # Shells

    def shells(self):
        """Live shells that have reached a prompt, in creation order."""
        found = []
        for path in self.dir.glob("shell-*"):
            _, pane, pid = path.name.split("-")
            shell = Shell(int(pane), int(pid))
            if shell.alive():
                found.append(shell)
        return sorted(found, key=lambda s: s.pane)

    def wait_shells(self, count):
        return self.desk.until(
            f"{count} running shells",
            lambda: len(s := self.shells()) == count and s,
        )

    def launch(self, *args):
        """Wait for the first window and its shells. Returns the shells."""
        self.wait_main()
        count = int(self.args[self.args.index("--tabs") + 1]) if "--tabs" in self.args else 1
        shells = self.wait_shells(count)
        self.wait_selected(shells[0])
        return shells

    # Input

    def _focused(self):
        check(any(w["focused"] for w in self.windows()), "No window of the app has keyboard focus")

    def press(self, *chords):
        """Press chords such as "ctrl+shift+t" or "Return"."""
        self._focused()
        self.desk.wtype(*self.chords(*chords))

    @staticmethod
    def chords(*chords):
        """wtype's arguments for chords."""
        args = []
        for chord in chords:
            *mods, key = chord.split("+")
            check(all(m in MODIFIERS for m in mods), f"Bad chord {chord}")
            for m in mods:
                args += ["-M", m]
            args += ["-k", key]
            for m in reversed(mods):
                args += ["-m", m]
        return args

    def type(self, text, enter=False):
        self._focused()
        self.desk.wtype(text, *(["-k", "Return"] if enter else []))

    def wayland_events(self, start=0):
        """Complete lines of the app's own Wayland trace, and where they end."""
        data = (self.desk.root / self.log).read_bytes()[start:]
        data = data[: data.rfind(b"\n") + 1]
        lines = data.decode(errors="replace").splitlines()
        return [line for line in lines if WAYLAND_TRACE.match(line)], start + len(data)

    def hotplug(self, *args, unplug_first=False):
        """Plug in the seat's only keyboard, send wtype's keys once, and unplug it.

        No client can receive keys sent before it has bound a new keyboard, and
        how long that takes depends on the machine. So instead of sleeping, wait
        until the compositor has given the app's new keyboard the focus. From then
        on every key must arrive, including the first, which follows at once.
        Needs an app started with trace=True.

        With `unplug_first`, the app finds the keys and the loss of the keyboard
        waiting together, so it has no focus by the time it acts on the keys.
        """
        self._focused()
        self.desk.until("no keyboards", lambda: not self.desk.keyboards())

        def unplugged():
            # Otherwise the previous keyboard's focus could be taken for the new one's.
            events, end = self.wayland_events()
            seat = [m for e in events if (m := re.search(r" wl_seat#\d+\.capabilities\((\d+)\)", e))]
            return seat and not int(seat[-1][1]) & SEAT_KEYBOARD and end

        start = self.desk.until("the app to notice that the keyboard is gone", unplugged)
        # With "-", wtype creates its keyboard, then reads text to type until the
        # end of its input, and only then follows its other arguments.
        wtype = self.desk.spawn([self.desk.tools["wtype"], "-", *args], stdin=subprocess.PIPE)
        self.desk.until(
            "the app to bind the new keyboard",
            lambda: any(re.search(r" wl_keyboard#\d+\.enter\(", e) for e in self.wayland_events(start)[0]),
        )
        if unplug_first:
            self.process.send_signal(signal.SIGSTOP)
        try:
            wtype.stdin.close()
            equal(wtype.wait(self.desk.timeout), 0, "Exit status of wtype")
            self.desk.until("the keyboard to be removed", lambda: not self.desk.keyboards())
        finally:
            if unplug_first:
                self.process.send_signal(signal.SIGCONT)

    def run(self, command):
        self.type(command, enter=True)

    def file(self, name):
        try:
            return (self.dir / name).read_text()
        except FileNotFoundError:
            return None

    def wait_file(self, name):
        return self.desk.until(f"the terminal to write {name}", lambda: self.file(name))

    def record(self, prefix="", hotplug=False):
        """Ask whichever shell has the keyboard to describe itself."""
        name = secrets.token_hex(3)
        if hotplug:
            self.hotplug(f"{prefix}rec {name}", "-k", "Return")
        else:
            self.run(f"{prefix}rec {name}")
        text = self.wait_file(f"rec-{name}")
        return dict(line.split("=", 1) for line in text.splitlines())

    def expect_shell(self, shell, mark=None, where="", hotplug=False):
        """The keyboard must reach exactly this shell, with its state intact."""
        info = self.record(hotplug=hotplug)
        equal((int(info["pid"]), int(info["pane"])), (shell.pid, shell.pane), f"Shell with the keyboard {where}")
        check(shell.alive(), f"{shell} was restarted")
        if mark is not None:
            equal(info["mark"], mark, f"Variable set earlier in {shell}")
        return info

    def count(self, name):
        text = self.file(f"count-{name}")
        return int(text) if text else 0

    def wait_progress(self, name, by=3):
        start = self.count(name)
        self.desk.until(f"job {name} to continue past {start}", lambda: self.count(name) >= start + by)

    # Ending

    def wait_exit(self):
        self.desk.until("the app to exit", lambda: self.process.poll() is not None)
        return self.process.returncode

    def stop(self):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(3)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()

    def panicked(self):
        return re.search(r"panicked at .*(\n.*)?", self.desk.log(self.log, 1000))
