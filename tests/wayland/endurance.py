"""Opt-in endurance test for Multi Term on a private headless Wayland desktop.

Runs in the foreground until --duration has passed, a check fails, or a signal
arrives. One session keeps several shells alive: the first prints a line every
second, some print bursts of history, and the rest stay idle. Every --interval
seconds one of these scenarios runs, on a different shell each time:

  overview  lift a terminal over the overview, type in it, and return
  splits    split a tab twice, type in the new shells, and close them
  popout    move a shell to a native window, change tabs in main, and dock
  reattach  detach, reopen through the command line, and find the same shells

Each cycle also types in two more shells, then compares processes and resources
at rest with those measured after warming up. Results are JSON lines.

A duration is a number of seconds, or a number followed by s, m or h.
"""
import argparse
import datetime
import itertools
import json
import math
import os
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

from harness import Desktop, Failure, Process, check, descendants, equal

DEFAULT_BINARY = Path(__file__).resolve().parents[2] / "target/debug/multi-term"
SCROLLBACK = 10_000  # The app's default, which warming up fills.
BURST_LINES = 1_500
BURSTING = 3  # Shells after the first that print bursts.
SETTLE_SECONDS = 3
LOG_LIMIT = 1 << 20
TICKS_PER_SECOND = os.sysconf("SC_CLK_TCK")
SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)

# Appended to the .bashrc in the private home directory only.
SHELL_FUNCTIONS = r"""
# tick: print a line every second, and leave the count where the test can read it.
tick() {
    local i=0
    while :; do
        printf 'tick %s\n' "$((i += 1))"
        printf '%s\n' "$i" > "$MT_DIR/tick"
        sleep 1
    done
}

# burst LINES NAME: print history, then say so.
burst() {
    seq -f "$2 %.0f the quick brown fox jumps over the lazy dog" "$1"
    : > "$MT_DIR/burst-$2"
}
"""


class Stopped(BaseException):
    """A signal asked the test to end."""

    def __init__(self, number):
        super().__init__(number)
        self.number = number


def seconds(text):
    match = re.fullmatch(r"(\d+(?:\.\d+)?)([smh]?)", text)
    value = match and float(match[1]) * {"": 1, "s": 1, "m": 60, "h": 3600}[match[2]]
    if not value:
        raise argparse.ArgumentTypeError(f"{text!r} is not a duration such as 90, 30m or 4h")
    return value


class Report:
    """JSON lines, each written at once so that a crash loses nothing."""

    def __init__(self, path):
        # Never replace the results of an earlier run.
        self.file = open(path, "x") if path else sys.stdout
        self.began = time.monotonic()

    def elapsed(self):
        return time.monotonic() - self.began

    def write(self, event, **fields):
        now = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")
        record = {"event": event, "elapsed_s": round(self.elapsed(), 2), "time": now, **fields}
        print(json.dumps(record), file=self.file, flush=True)


# Resources -------------------------------------------------------------------


def cpu_seconds(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()
    return (int(fields[11]) + int(fields[12])) / TICKS_PER_SECOND


def status(pid):
    lines = Path(f"/proc/{pid}/status").read_text().splitlines()
    fields = dict(line.split(":", 1) for line in lines)
    return {
        "rss_kib": int(fields["VmRSS"].split()[0]),
        "peak_rss_kib": int(fields["VmHWM"].split()[0]),
        "threads": int(fields["Threads"]),
    }


def descriptors(pid):
    """(open files, those that are PTY masters, GPU memory in KiB or None).

    With software rendering GPU memory is 0, and textures count as RSS instead.
    """
    count = masters = 0
    gpu = {}
    for entry in os.scandir(f"/proc/{pid}/fd"):
        try:
            target = os.readlink(entry.path)
            count += 1
            masters += target.endswith("/ptmx")
            if target.startswith("/dev/dri/"):
                text = Path(f"/proc/{pid}/fdinfo/{entry.name}").read_text()
                # Duplicated descriptors describe the same client.
                client = re.search(r"^drm-client-id:\s*(\d+)", text, re.M)
                sizes = re.findall(r"^drm-total-\S+:\s*(\d+) ?(KiB|MiB|)$", text, re.M)
                if client and sizes:
                    unit = {"": 1 / 1024, "KiB": 1, "MiB": 1024}
                    gpu[client[1]] = round(sum(int(n) * unit[u] for n, u in sizes))
        except FileNotFoundError:
            continue  # Closed while listing.
    return count, masters, sum(gpu.values()) if gpu else None


def children(pid):
    """Direct children, including any that were not reaped."""
    found = []
    for task in os.scandir(f"/proc/{pid}/task"):
        try:
            found += Path(task.path, "children").read_text().split()
        except (FileNotFoundError, ProcessLookupError):
            continue
    return found


# The desktop -----------------------------------------------------------------


class LongDesktop(Desktop):
    def __init__(self, binary, timeout, duration):
        super().__init__(binary, timeout)
        self.duration = duration
        with (self.dirs["home"] / ".bashrc").open("a") as f:
            f.write(SHELL_FUNCTIONS)

    def attach_keyboard(self):
        """Attach one idle keyboard that outlasts the test.

        The harness's own ends after an hour, and wtype cannot sleep much longer
        than that at once, so this one sleeps several times. A session is started
        only once here, so it never has to be replaced.
        """
        check(self.keyboard is None, "The keyboard is already attached")
        hours = math.ceil(self.duration / 3600) + 1
        self.keyboard = self.spawn([self.tools["wtype"], *["-s", "3600000"] * hours, "-k", "a"])
        self.until("a keyboard", self.keyboards)


def start_guard(root):
    """Clean up even if this process is killed outright.

    The guard waits for the only writer of a pipe, this process, to disappear. It
    then kills what was started with our random directory in its environment, and
    removes the directory. Normally Desktop.close() ends it with everything else.
    """
    reader, writer = os.pipe()
    if os.fork():
        os.close(reader)
        return writer
    try:
        for number in SIGNALS:
            signal.signal(number, signal.SIG_DFL)
        os.setsid()
        os.close(writer)
        null = os.open(os.devnull, os.O_RDWR)
        for fd in range(3):
            os.dup2(null, fd)
        os.read(reader, 1)
        marker = f"XDG_RUNTIME_DIR={root}/run".encode()
        config = f"{root}/sway.conf".encode()

        def ours(pid):
            try:
                process = Path("/proc", pid)
                # Sway has file capabilities, which hide its environment.
                if (process / "comm").read_bytes() == b"sway\n":
                    return config in (process / "cmdline").read_bytes().split(b"\0")
                return marker in (process / "environ").read_bytes().split(b"\0")
            except OSError:
                return False

        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            left = [pid for pid in os.listdir("/proc") if pid.isdigit() and ours(pid)]
            if not left:
                break
            for pid in left:
                try:
                    os.kill(int(pid), signal.SIGKILL)
                except ProcessLookupError:
                    pass
            time.sleep(0.05)
        shutil.rmtree(root, ignore_errors=True)
    finally:
        os._exit(0)


# The test --------------------------------------------------------------------


class Endurance:
    def __init__(self, desk, options, report):
        self.desk = desk
        self.options = options
        self.report = report
        self.count = options.terminals
        self.app = desk.app("--tabs", str(self.count))
        self.pid = self.app.process.pid
        self.scenarios = [self.overview, self.splits, self.popout, self.reattach]
        self.done = dict.fromkeys((s.__name__ for s in self.scenarios), 0)
        self.samples = []
        self.baseline = None
        self.verified = []
        self.last_tick = 0

    # Shells

    def mark(self, shell):
        return f"kept-{shell.pane}"

    def verify(self, shell, where, mark=None):
        """Type a command, and check that exactly this shell ran it."""
        began = time.monotonic()
        self.app.expect_shell(shell, self.mark(shell) if mark is None else mark, where)
        took = round((time.monotonic() - began) * 1000)
        self.verified.append({"pane": shell.pane, "pid": shell.pid, "where": where, "ms": took})
        for path in self.app.dir.glob("rec-*"):
            path.unlink()

    def select(self, shell):
        self.app.press(f"alt+{self.shells.index(shell) + 1}")
        self.app.wait_selected(shell)

    def ticks(self):
        # Empty if read while being written.
        if text := (self.app.file("tick") or "").strip():
            self.last_tick = int(text)
        return self.last_tick

    def wait_ticks(self, by):
        start = self.ticks()
        self.desk.until("the periodic shell to continue", lambda: self.ticks() >= start + by)

    def burst(self, shell, lines):
        """Print history in the selected shell."""
        name = f"history-{shell.pane}"
        self.app.run(f"burst {lines} {name}")
        self.desk.until("a burst of output", lambda: self.app.file(f"burst-{name}") is not None)
        (self.app.dir / f"burst-{name}").unlink()

    # Scenarios. Each starts and ends in tabs, with the same shells.

    def overview(self, shell):
        self.select(shell)
        before = shell.size()
        self.app.press("ctrl+shift+o", "space")
        self.desk.until("the lifted terminal to shrink", lambda: shell.size() < before)
        self.verify(shell, "lifted")
        # Back to the grid, then open the same terminal in its tab.
        self.app.press("Escape", "Return")
        self.desk.until("the terminal to regain its size", lambda: shell.size() == before)
        self.app.wait_selected(shell)
        self.verify(shell, "returned")

    def splits(self, shell):
        self.select(shell)
        before = shell.size()
        added = []
        for chord in ("ctrl+shift+d", "ctrl+shift+e"):
            self.app.press(chord)
            new = self.app.wait_shells(self.count + len(added) + 1)[-1]
            check(new not in self.shells + added, "Splitting did not start a new shell")
            self.app.wait_selected(new)
            self.verify(new, "split", mark="")
            added.append(new)
        self.desk.until("columns to be shared", lambda: shell.size()[0] < before[0] * 0.6)
        for new, next_shell in zip(reversed(added), [added[0], shell]):
            self.app.press("ctrl+shift+w")
            self.desk.until(f"{new} to end", lambda: not new.alive())
            self.app.wait_selected(next_shell)
        # Otherwise these would accumulate, and match a reused PID.
        for new in added:
            (self.app.dir / f"shell-{new.pane}-{new.pid}").unlink()
        self.desk.until("the terminal to regain its size", lambda: shell.size() == before)
        self.verify(shell, "unsplit")

    def popout(self, shell):
        """Visit another tab while the detached terminal owns a second surface."""
        self.select(shell)
        before = shell.size()
        main = self.app.main()["id"]
        self.app.press("ctrl+alt+Return")
        pop = self.app.wait_floating()["id"]
        self.desk.until("the terminal to fit its window", lambda: shell.size() != before)
        self.verify(shell, "floating")
        self.desk.swaymsg(f"[con_id={main}] focus")
        self.app.wait_main()
        neighbor = self.shells[(self.shells.index(shell) + 1) % self.count]
        self.select(neighbor)
        self.verify(neighbor, "neighbor")
        self.desk.swaymsg(f"[con_id={pop}] focus")
        self.app.wait_floating()
        self.app.press("ctrl+alt+Return")
        self.desk.until("the floating window to close", lambda: not self.app.floating())
        equal(self.app.wait_main()["id"], main, "Dock destination")
        self.app.wait_selected(shell)
        self.desk.until("the docked terminal to regain its size", lambda: shell.size() == before)
        self.verify(shell, "docked")

    def launch_again(self):
        """A second launch must reach the running session and exit."""
        # Not Desktop.spawn, which remembers every process.
        with open(self.desk.root / self.app.log, "ab") as log:
            result = subprocess.run(
                [str(a) for a in self.app.args],
                env=self.app.env,
                cwd=self.desk.dirs["home"],
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                timeout=self.desk.timeout,
            )
        equal(result.returncode, 0, "Exit code of the second launch")
        window = self.app.wait_main()
        equal(len(self.app.windows()), 1, "Windows after a second launch")
        return window

    def reattach(self, shell):
        self.select(shell)
        window = self.app.main()
        equal(self.launch_again()["id"], window["id"], "Window shown by a launch while attached")
        self.app.press("ctrl+shift+b")
        self.desk.until("the window to close", lambda: not self.app.windows())
        self.wait_ticks(2)
        check(self.app.identity.alive(), "Detaching ended the session")
        listed = self.desk.run([self.desk.binary, "--list-sessions"]).decode().split()
        equal(listed, [self.app.name], "Listed sessions")
        check(not self.app.windows(), "Listing sessions opened a window")
        self.launch_again()
        self.app.wait_selected(shell)
        self.verify(shell, "reattached")

    # Measuring

    def sample(self):
        """Resources of the app at rest."""
        files, masters, gpu = descriptors(self.pid)
        sway = status(self.desk.sway)
        return {
            **status(self.pid),
            "gpu_kib": gpu,
            "cpu_s": round(cpu_seconds(self.pid), 2),
            "fds": files,
            "pty_fds": masters,
            "shells": len(self.app.shells()),
            "children": len(children(self.pid)),
            "descendants": len(descendants(self.pid)),
            "app_log_bytes": (self.desk.root / self.app.log).stat().st_size,
            "sway_rss_kib": sway["rss_kib"],
            "sway_cpu_s": round(cpu_seconds(self.desk.sway), 2),
        }

    def check_rest(self):
        """Everything a scenario started must be gone, and nothing else."""
        equal(self.app.shells(), self.shells, "Shells at rest")
        self.desk.until("closed shells to be reaped", lambda: len(children(self.pid)) == self.count)
        check(self.ticker.alive(), "The periodic job ended")
        self.wait_ticks(1)
        if panic := self.app.panicked():
            raise Failure(panic.group(0))
        for name in (self.app.log, "sway.log"):
            check((self.desk.root / name).stat().st_size < LOG_LIMIT, f"{name} is growing without bound")
        if self.baseline:
            self.desk.until(
                "closed terminals to be released",
                lambda: descriptors(self.pid)[1] <= self.baseline["pty_fds"],
            )

    def check_growth(self, now):
        for key, limit in (
            ("fds", self.options.max_fd_growth),
            ("threads", self.options.max_thread_growth),
            ("rss_kib", self.options.max_rss_growth * 1024),
        ):
            grown = now[key] - self.baseline[key]
            check(grown <= limit, f"{key} grew by {grown} since the baseline, more than {limit}")

    def rest(self, until):
        """Wait without disturbing the app. Returns its settled CPU use in percent."""

        def wait(until):
            while (left := until - time.monotonic()) > 0:
                time.sleep(min(left, 1))
                check(self.app.identity.alive(), "The app ended while idle")

        # Transitions and previews go on for a moment after a scenario.
        wait(min(until, time.monotonic() + SETTLE_SECONDS))
        began, cpu = time.monotonic(), cpu_seconds(self.pid)
        wait(until)
        took = time.monotonic() - began
        return round(100 * (cpu_seconds(self.pid) - cpu) / took, 2) if took > 1 else None

    # Running

    def limited(self, function, *args):
        """Fail if this takes far longer than its own timeouts should allow."""

        def expired(*_):
            raise Failure(f"{function.__name__} did not finish")

        signal.signal(signal.SIGALRM, expired)
        signal.setitimer(signal.ITIMER_REAL, self.desk.timeout * 10)
        try:
            return function(*args)
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)

    def warm_up(self):
        self.shells = self.app.launch()
        for shell in self.shells:
            self.select(shell)
            self.app.run(f"MARK={self.mark(shell)}")
            if shell in self.bursting():
                self.burst(shell, SCROLLBACK + 100)
            self.verify(shell, "started")
        self.select(self.shells[0])
        self.app.run("tick & echo $! > $MT_DIR/tick-pid")
        text = self.desk.until("the periodic job", lambda: (self.app.file("tick-pid") or "").strip())
        self.ticker = Process(int(text))
        # Let each scenario allocate what it keeps before measuring growth.
        for scenario in self.scenarios:
            scenario(self.shells[-1])
        self.select(self.shells[0])
        self.check_rest()

    def bursting(self):
        return self.shells[1 : 1 + BURSTING]

    def cycle(self, number):
        scenario = self.scenarios[number % len(self.scenarios)]
        # Every scenario meets every shell, whatever their numbers.
        shell = self.shells[number // len(self.scenarios) % self.count]
        source = self.bursting()[number % BURSTING]
        self.select(source)
        self.burst(source, BURST_LINES)
        for i in range(2):
            other = self.shells[(number * 2 + i) % self.count]
            self.select(other)
            self.verify(other, "tab")
        scenario(shell)
        # Rest where output is visible, and always in the same state.
        self.select(self.shells[0])
        self.check_rest()
        self.done[scenario.__name__] += 1
        return scenario.__name__, shell

    def finish(self):
        """Every shell must still answer. Then end the session."""
        for shell in self.shells:
            self.select(shell)
            self.verify(shell, "final")
        self.app.press("ctrl+shift+q", "Return")
        equal(self.app.wait_exit(), 0, "Exit code")
        for process in (*self.shells, self.ticker):
            self.desk.until("every shell and job to end", lambda: not process.alive())
        equal(self.desk.run([self.desk.binary, "--list-sessions"]), b"", "Sessions left")

    def take_verified(self):
        verified, self.verified = self.verified, []
        return verified

    def run(self):
        self.limited(self.warm_up)
        self.baseline = self.sample()
        self.samples.append((self.report.elapsed(), self.baseline))
        self.report.write("baseline", metrics=self.baseline, verified=self.take_verified())
        began = time.monotonic()
        end = began + self.options.duration
        previous, before = began, self.baseline
        for number in itertools.count():
            # Skip any turns missed because a cycle took longer than the interval.
            turn = began + math.ceil((time.monotonic() - began) / self.options.interval) * self.options.interval
            idle = self.rest(min(turn, end))
            started = time.monotonic()
            if started >= end:
                break
            ticks = self.ticks()
            name, shell = self.limited(self.cycle, number)
            now, sampled = self.sample(), time.monotonic()
            self.samples.append((self.report.elapsed(), now))
            self.report.write(
                "cycle",
                cycle=number + 1,
                scenario=name,
                pane=shell.pane,
                active_s=round(sampled - started, 2),
                cpu_percent=round(100 * (now["cpu_s"] - before["cpu_s"]) / (sampled - previous), 2),
                idle_cpu_percent=idle,
                ticks=self.ticks(),
                ticks_during_cycle=self.ticks() - ticks,
                metrics=now,
                verified=self.take_verified(),
            )
            self.check_growth(now)
            previous, before = sampled, now
        self.limited(self.finish)

    def summary(self):
        if not self.baseline:
            return {}
        first, last = self.baseline, self.samples[-1][1]
        keys = ("rss_kib", "gpu_kib", "fds", "threads", "sway_rss_kib")
        result = {
            "cycles": len(self.samples) - 1,
            "scenarios": self.done,
            "growth": {k: last[k] - first[k] for k in keys if first[k] is not None and last[k] is not None},
        }
        # A trend is meaningful only after caches have filled, over some minutes.
        later = self.samples[len(self.samples) // 2 :]
        if len(later) >= 10 and later[-1][0] - later[0][0] >= 300:
            hours = [t / 3600 for t, _ in later]
            result["trend_per_hour"] = {
                k: round(statistics.linear_regression(hours, [s[k] for _, s in later]).slope, 2)
                for k in result["growth"]
                if all(s[k] is not None for _, s in later)
            }
        return result


def save_failure(desk, artifacts):
    """Keep what is needed to diagnose a failure after the desktop is removed."""
    artifacts.mkdir(parents=True, exist_ok=True)
    for name in ["sway.log", *(app.log for app in desk.apps)]:
        if text := desk.log(name, 1000):
            (artifacts / name).write_text(text)
    try:
        desk.screenshot(artifacts / "screen.png")
    except Exception as error:  # The compositor may be what failed.
        print(f"No screenshot: {error}", file=sys.stderr)


def run(options, report):
    status, extra, code, test = "passed", {}, 0, None
    desk = LongDesktop(options.binary, options.timeout, options.duration)
    guard = start_guard(desk.root)
    try:
        report.write(
            "start",
            binary=str(options.binary),
            digest=desk.digest,
            pid=os.getpid(),
            desktop=str(desk.root),
            duration_s=options.duration,
            interval_s=options.interval,
            terminals=options.terminals,
        )
        desk.start()
        test = Endurance(desk, options, report)
        test.run()
    except Stopped as stop:
        status, code = "interrupted", 128 + stop.number
        extra["signal"] = signal.Signals(stop.number).name
    except Exception as error:
        status, code = "failed", 1
        extra["error"] = f"{type(error).__name__}: {error}"
        traceback.print_exc()
        if test:
            extra["exit_code"] = test.app.process.poll()
            extra["verified"] = test.verified
        try:
            save_failure(desk, options.artifacts)
            extra["artifacts"] = str(options.artifacts)
        except (OSError, Stopped) as problem:
            print(f"Could not save everything: {problem!r}", file=sys.stderr)
    finally:
        # Cleanup takes seconds at most. Do not let another signal cut it short.
        for number in SIGNALS:
            signal.signal(number, signal.SIG_IGN)
        try:
            desk.close(keep=options.keep)
        except Exception as error:
            status, code = "failed", 1
            extra["cleanup_error"] = str(error)
        os.close(guard)
    report.write("end", status=status, **extra, **(test.summary() if test else {}))
    return code


def main():
    parser = argparse.ArgumentParser(
        prog="test-endurance", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("binary", nargs="?", type=Path, default=DEFAULT_BINARY)
    parser.add_argument("-d", "--duration", type=seconds, default="1h", help="how long to run after warming up (default 1h)")
    parser.add_argument("-i", "--interval", type=seconds, default="30s", help="time between cycles (default 30s)")
    parser.add_argument("-n", "--terminals", type=int, choices=range(6, 10), default=8,
                        help="shells to keep (default 8). Splitting briefly adds two")
    parser.add_argument("-o", "--output", type=Path, help="write results to this new file, not standard output")
    parser.add_argument("-t", "--timeout", type=float, default=15, help="seconds to wait for each condition (default 15)")
    parser.add_argument("--max-rss-growth", type=float, default=256, metavar="MIB", help="default 256")
    parser.add_argument("--max-fd-growth", type=int, default=16, metavar="N", help="default 16")
    parser.add_argument("--max-thread-growth", type=int, default=16, metavar="N", help="default 16")
    parser.add_argument("--artifacts", type=Path, help="where to save logs and a screenshot after a failure",
                        default=Path(tempfile.gettempdir()) / f"mt-endurance-failure-{os.getpid()}")
    parser.add_argument("--keep", action="store_true", help="keep the temporary directory")
    options = parser.parse_args()
    if not options.binary.is_file():
        parser.error(f"{options.binary} does not exist. Build it, or pass a path")
    options.binary = options.binary.resolve()
    try:
        report = Report(options.output)
    except OSError as error:
        parser.error(f"cannot write results: {error}")

    def stop(number, _frame):
        raise Stopped(number)

    for number in SIGNALS:
        signal.signal(number, stop)
    return run(options, report)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Stopped as stop:
        sys.exit(128 + stop.number)
