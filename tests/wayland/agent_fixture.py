#!/usr/bin/python3 -I
"""Offline stand-ins. No model access, credentials, shell or network."""
import json
import os
import re
import subprocess
import sys
import termios
import time
import tomllib
import tty
from pathlib import Path

root = Path(os.environ["MT_DIR"])
pane = os.environ["MULTI_TERM_PANE"]
provider = Path(sys.argv[0]).name
args = sys.argv[1:]


def record(name, data):
    path = root / name
    temp = root / f".{name}.{os.getpid()}"
    temp.write_text(json.dumps(data))
    temp.replace(path)


def event(**value):
    print(json.dumps(value), flush=True)


class Tools:
    """The messaging tools, set up the way each CLI expects them on its command line."""

    def __init__(self):
        if provider in ("grok", "droid"):
            assert not args
            self.brief = "acid team"
            return
        if provider == "claude":
            config = next(a for a in args if a.startswith("--mcp-config=")).split("=", 1)[1]
            entry = json.loads(config)["mcpServers"]["acid"]
            command, env = [entry["command"], *entry["args"]], entry["env"]
        elif provider == "codex":
            pairs = [a.removeprefix("mcp_servers.acid.") for a in args if a.startswith("mcp_servers.acid.")]
            entry = tomllib.loads("\n".join(pairs))
            command, env = [entry["command"], *entry["args"]], entry["env"]
        elif provider == "copilot":
            config = next(a for a in args if a.startswith("--additional-mcp-config=")).split("=", 1)[1]
            entry = json.loads(config)["mcpServers"]["acid"]
            command, env = [entry["command"], *entry["args"]], entry["env"]
        elif provider == "agy":
            assert args[0] == "--no-server" and "mcp(acid/*)" in args[2]
            folder = Path(args[1].removeprefix("--add-dir="))
            assert "Never work in it" in (folder / "AGENTS.md").read_text()
            entry = json.loads((folder / ".agents/mcp_config.json").read_text())["mcpServers"]["acid"]
            assert entry["tools"]["team_send"] == {"eager": True}
            command, env = [entry["command"], *entry["args"]], dict(os.environ)
        elif provider == "pi":
            # Its extension reads the same variables.
            assert args[0] == "-e" and Path(args[1]).is_file() and args[2] == "--append-system-prompt"
            command, env = [os.environ["MULTI_TERM_PROGRAM"], "mcp"], dict(os.environ)
        else:
            assert provider == "opencode" and args == ["--standalone"]
            config = json.loads(os.environ["OPENCODE_CONFIG_CONTENT"])
            entry = config["mcp"]["servers"]["acid"]
            command, env = entry["command"], entry["environment"]
        # Agents pass on no other variables.
        self.server = subprocess.Popen(command, env=env, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.last = 0
        self.brief = self.request("initialize", protocolVersion="2025-06-18")["instructions"]

    def request(self, method, **params):
        self.last += 1
        line = json.dumps({"jsonrpc": "2.0", "id": self.last, "method": method, "params": params})
        self.server.stdin.write(line + "\n")
        self.server.stdin.flush()
        return json.loads(self.server.stdout.readline())["result"]

    def __call__(self, name, **arguments):
        if provider in ("grok", "droid"):
            assert name == "team_send"
            reply = subprocess.run([os.environ["MULTI_TERM_PROGRAM"], "team", "send",
                                    arguments["to"], arguments["text"]], text=True, capture_output=True)
            return [reply.stdout or reply.stderr, bool(reply.returncode)]
        result = self.request("tools/call", name=name, arguments=arguments)
        return [result["content"][0]["text"], result.get("isError", False)]


def interactive():
    """Reports what it does with OSC 7501 and obeys a few words, also from other agents."""
    def state(value):
        os.write(1, f"\033]7501;state={value}\007".encode())

    def show(text):
        os.write(1, text.replace("\n", "\r\n").encode())

    def read_key():
        data = os.read(0, 65536)
        if not data:
            sys.exit(0)
        return data

    def obey(text):
        sender = None
        if text.startswith("Message from "):
            head, text = text.split("\n", 1)
            text = re.split(r"\n\n\[(?:To answer|Still open|No other task) ", text)[0]  # How to reply.
            sender = head.removeprefix("Message from ").split(" (")[0].rstrip(":")
            count = len(list(root.glob(f"got-{pane}-*"))) + 1
            record(f"got-{pane}-{count}", [sender, text.strip()])
            text = text.strip()
        verb, _, rest = text.partition(" ")
        to, _, body = rest.partition(": ")
        if verb == "dispatch":
            record(f"dispatch-{pane}", tools("team_dispatch", assignments=json.loads(rest)))
        elif verb == "hire":
            record(f"hire-{pane}-{rest}", tools("team_hire", provider=rest, task="hold"))
        elif verb == "post":
            record(f"posted-{pane}", tools("team_post", text=rest))
        elif verb == "claim":
            record(f"claim-{pane}", tools("team_claim", path=rest))
        elif verb == "feed":
            record(f"feed-{pane}", tools("team_feed"))
        elif verb == "tell":
            title, _, rest = body.rpartition(" | ")
            named = {"title": title} if title else {}
            record(f"told-{pane}", tools("team_send", to=to, text=rest, **named))
        elif verb == "ask":
            reply = tools("team_ask", to=to, text=body)
            record(f"reply-{pane}", reply)
            if sender:
                tools("team_send", to=sender, text="It is " + reply[0].splitlines()[-1])
        elif verb == "say" and sender:
            tools("team_send", to=sender, text=rest)
        elif verb == "hold":
            while not (root / f"release-{pane}").exists():
                time.sleep(0.02)
        elif verb == "permission":
            state("blocked:kind=permission")
            show("\nAllow this? ")
            while b"\r" not in read_key():
                pass
            record(f"allowed-{pane}", True)
        elif verb == "dialog":
            # Some questions come without a report and swallow a pasted prompt.
            state("idle")
            show("\nTrust this folder? ")
            while read_key() != b"\r":
                pass
            record(f"trusted-{pane}", True)
        elif text == "quit":
            sys.exit(0)
        elif text == "fail":
            sys.exit(42)

    tools = None
    before = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        show("\033]2;Foreground agent\007\033[?2004hInteractive test agent\n> ")
        if "MT_TRUST_STARTUP" in os.environ:
            record(f"startup-{pane}", True)
            trusted = root / f"trust-{provider}"
            if not trusted.exists() and not any(a.startswith("projects=") for a in args):
                state("blocked:kind=permission")
                show("Trust this folder? ")
                while b"\r" not in read_key():
                    pass
                trusted.touch()
        if "MULTI_TERM_PROGRAM" in os.environ:
            tools = Tools()
            record(f"brief-{pane}", tools.brief)
        state("idle")
        record(f"options-{pane}", args)
        record(f"pty-{pane}", [provider, tools is not None, str(Path.cwd()), sys.stdout.isatty()])
        draft, pasting = "", False
        while True:
            data = read_key().decode()
            for part in re.split("(\033\\[20[01]~|[\r\x03\x7f])", data):
                if part in ("\033[200~", "\033[201~"):
                    pasting = part == "\033[200~"
                elif part == "\r" and not pasting:
                    text, draft = draft.strip(), ""
                    record(f"typed-{pane}", text)
                    show("\n")
                    state("working")
                    obey(text)
                    show("> ")
                    state("done")
                elif part == "\x03":
                    draft = ""
                    show("^C\n> ")
                elif part == "\x7f":
                    draft = draft[:-1]
                    show("\b \b")
                else:
                    part = part.replace("\r", "\n")
                    draft += part
                    show(part)
    finally:
        show("\033[?2004l")
        termios.tcsetattr(0, termios.TCSADRAIN, before)


if sys.stdin.isatty():
    interactive()

member = int(os.environ["MULTI_TERM_MEMBER"])
session = f"01234567-89ab-4def-8123-{int(pane):012d}"
schema = None
if "--output-schema" in args:
    schema = json.loads(Path(args[args.index("--output-schema") + 1]).read_text())
elif "--json-schema" in args:
    schema = json.loads(args[args.index("--json-schema") + 1])
raw = sys.stdin.read()
role, _, payload = raw.split("\n", 2)
data = json.loads(payload)
brief = data.get("user", data.get("message", data.get("original_request", "")))
if member == 0:
    step = "summary" if "reports" in data else "plan"
else:
    step = "peer" if "notes" in data else ("worker" if "task" in data else "direct")
index = len(list(root.glob(f"call-{pane}-*"))) + 1
call = f"{pane}-{index}"
record("call-" + call, {
    "cmd": provider, "argv": args, "role": role, "input": data, "cwd": str(Path.cwd()),
    "step": step, "session": session, "member": member, "schema": schema, "pid": os.getpid()
})
if provider == "codex":
    event(type="thread.started", thread_id=session)
    event(type="item.started", item={"type": "command_execution"})
else:
    assert provider == "claude"
    event(type="system", subtype="init", session_id=session)
    event(type="assistant", message={"content": [{"type": "tool_use", "name": "Read"}]})

if "pause here" in brief and step in ("worker", "direct"):
    child = subprocess.Popen(["/usr/bin/sleep", "60"])
    record("blocked-" + call, [os.getpid(), child.pid])
    child.wait()
if "oversize" in brief:
    print("!" * 4200000, flush=True)
    time.sleep(60)
if "context full" in brief and member == 1 and index == 2:
    sys.exit("context_length_exceeded")
if "peer outage" in brief and step == "peer" and index == 2:
    sys.exit("Peer unavailable")
if "transient" in brief and member == 2 and index == 1:
    sys.exit("Connection reset by peer")
if "fail once" in brief and member == 2 and index == 1:
    sys.exit("Temporary worker outage")
if "bad login" in brief and member == 2:
    sys.exit("Sign in before continuing")
delay = float(os.environ.get("MT_AGENT_DELAY", "0.01"))
time.sleep(delay)
if step == "plan":
    if "hello" in brief:
        answer = {"message": "Yes, I still have the earlier findings.", "assignments": []}
    else:
        assignments = [
            {"worker": 1, "title": "Cache policy", "task": "Check when stale previews are discarded."},
            {"worker": 2, "title": "Frame timing", "task": "Check the redraw schedule and report any gaps."},
            {"worker": 3, "title": "Memory", "task": "Check the preview memory budget."},
            {"worker": 4, "title": "Tests", "task": "Find coverage for resizing the overview."},
        ][:len(data["workers"])]
        if "dependencies" in brief:
            assignments[0]["depends_on"] = [2]
        if "cycle" in brief:
            assignments[1]["depends_on"] = [1]
        if "bad plan" in brief:
            assignments[-1]["worker"] = 99
        answer = {"message": "I’ll check the preview cache and how often the overview redraws.",
                  "assignments": assignments}
elif step == "worker":
    if "parallel" in brief:
        # Both workers must start before either can return.
        for attempt in range(500):
            if len(list(root.glob("call-*-1"))) >= 3:
                break
            time.sleep(0.01)
        else:
            sys.exit("Second worker never started")
    if "handoff" in brief:
        if member == 2:
            Path("example").write_text("changed\n")
            Path("upstream").write_text("passed on\n")
        if member == 1:
            if "partial" in brief and index == 1:
                Path("example").write_text("partial edit\n")
                sys.exit("Work interrupted")
            expected = "partial edit\n" if "partial" in brief else "changed\n"
            assert Path("example").read_text() == expected
            assert Path("upstream").read_text() == "passed on\n"
    findings = [
        "Unchanged previews stay cached. A resize invalidates the old image.",
        "Only the terminals producing output need a new frame.",
        "Idle previews reuse their backing storage.",
        "Resize tests cover narrow and wide windows.",
    ]
    notes = []
    if member == 1 and len(data["assignments"]) >= 2:
        notes = [{"to": 2, "text": "Check a resize while a preview is still in flight."}]
    answer = {"status": "complete", "report": findings[member - 1], "messages": notes}
    if "user input" in brief and member == 2 and index == 1:
        answer.update(status="blocked", report="Choose a deployment target.")
    if "consultation" in brief and member == 2:
        answer.update(status="consult", messages=[{"to": 1, "text": "Check my changes please."}])
elif "consultation" in data:
    answer = "Use a second frame."
elif "consultation_answer" in data:
    answer = {"status": "complete", "report": "Checked two frames.", "messages": []}
elif step == "peer":
    notes = []
    if "two rounds" in brief and member == 2:
        notes.append({"to": 1, "text": "The pending preview was cancelled."})
    answer = {"status": "complete", "report": "The resize cancels the pending preview before the next frame.", "messages": notes}
elif step == "summary":
    answer = "The cache is reused while idle. Resizing cancels pending previews and only changed terminals redraw."
else:
    answer = "The follow-up reached this worker only."

if provider == "codex":
    text = json.dumps(answer) if isinstance(answer, dict) else answer
    event(type="item.completed", item={"type": "agent_message", "text": text})
    event(type="turn.completed", usage={"input_tokens": 20, "cached_input_tokens": 12, "output_tokens": 5})
else:
    event(type="result", subtype="success", is_error=False, session_id=session,
          usage={"input_tokens": 30, "cache_read_input_tokens": 3, "output_tokens": 7}, total_cost_usd=0.002,
          **({"structured_output": answer} if isinstance(answer, dict) else {"result": answer}))
record("done-" + call, step)
