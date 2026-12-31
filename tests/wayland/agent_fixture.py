#!/usr/bin/python3 -I
"""Offline stand-ins. No model access, credentials, shell or network."""
import json
import os
import subprocess
import sys
import time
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


if sys.stdin.isatty():
    record(f"pty-{pane}", [provider, args, str(Path.cwd()), sys.stdout.isatty()])
    print("\033]2;Foreground agent\007Interactive test agent", flush=True)
    for text in sys.stdin:
        record(f"typed-{pane}", text.strip())
        if text.strip() == "quit":
            sys.exit(0)
        if text.strip() == "fail":
            sys.exit(42)
    sys.exit(0)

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
    findings = [
        "Unchanged previews stay cached. A resize invalidates the old image.",
        "Only the terminals producing output need a new frame.",
        "Idle previews reuse their backing storage.",
        "Resize tests cover narrow and wide windows.",
    ]
    notes = []
    if member == 1 and len(data["assignments"]) >= 2:
        notes = [{"to": 2, "text": "Check a resize while a preview is still in flight."}]
    answer = {"report": findings[member - 1], "messages": notes}
elif step == "peer":
    answer = "The resize cancels the pending preview before the next frame."
elif step == "summary":
    answer = "The cache is reused while idle. Resizing cancels pending previews and only changed terminals redraw."
else:
    answer = "The follow-up reached this worker only."

if provider == "codex":
    text = json.dumps(answer) if isinstance(answer, dict) else answer
    event(type="item.completed", item={"type": "agent_message", "text": text})
    event(type="turn.completed")
else:
    event(type="result", subtype="success", is_error=False, session_id=session,
          **({"structured_output": answer} if isinstance(answer, dict) else {"result": answer}))
record("done-" + call, step)
