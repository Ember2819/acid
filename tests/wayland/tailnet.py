"""Run via bin/test-tailnet. Only the Tailscale directory and whois are fixtures."""
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from unittest.mock import patch

from harness import Desktop, check

TAILSCALE = """#!/usr/bin/python3 -I
import json, os, sys

nodes = [
    dict(ID=key, DNSName=name+'.test.ts.net.', UserID=71, Online=True, OS="linux", TailscaleIPs=[ip])
    for key, name, ip in [('nClient', 'laptop', '100.64.0.2'), ('nHost', 'studio', '100.64.0.3')]
]
if sys.argv[1] == 'status':
    i = int(os.getenv('HOST_NODE', '0'))
    print(json.dumps(dict(BackendState='Running', Self=nodes[i], Peer={'x': nodes[1-i]})))
elif sys.argv[1] == 'whois':
    n = next(n for n in nodes if sys.argv[-1].split(':')[0] in n['TailscaleIPs'])
    print(json.dumps(dict(Node=dict(StableID=n['ID'], User=71), UserProfile=dict(ID=71))))
"""


def exercise(desk, server):
    ts = desk.root / 'tailscale'
    ts.write_text(TAILSCALE)
    ts.chmod(0o700)
    desk.env["PATH"] = str(desk.root) + ":" + desk.env["PATH"]
    desk.env["MULTI_TERM_SSH"] = "/usr/bin/false"
    far = desk.root / "remote"
    far.mkdir()
    (far / 'mt').mkdir()
    shutil.copy2(desk.dirs["home"] / ".bashrc", far / ".bashrc")
    env = desk.env | dict(HOST_NODE="1", HOME=str(far), MT_DIR=str(far / 'mt'),
                          XDG_CONFIG_HOME=str(far / 'cfg'), XDG_STATE_HOME=str(far / 'state'))

    def host(*cmd):
        return subprocess.check_output([server, *cmd], env=env, text=True, timeout=8)

    def here(*args):
        return desk.run([desk.binary, *args]).decode()

    def start():
        return desk.spawn([server, 'tailnet'], log="tailnet.log", env=env)

    proc = start()
    desk.until("discover server", lambda: "ts:nHost" in here("machines"))
    # Use a release bundle when testing the installer. Only the simulated
    # Tailscale interface exists in this private network namespace.
    if dist := os.environ.get("MT_TEST_BUNDLES"):
        from pointer import Mouse, W, H

        version = host("--version").split()[-1]
        bundle = Path(env["XDG_DATA_HOME"]) / "multi-term" / "servers" / version
        shutil.copytree(dist, bundle)
        mouse = Mouse(desk)
        with patch.dict(desk.env, env):
            sharing = desk.app()
            sharing.wait_main()
            sharing.press("ctrl+shift+n", "Tab")
            time.sleep(1)
            mouse.click(W / 2 + 275, H / 2 + 252)  # Copy install command
            desk.until("tailnet installer on clipboard", lambda: "tailscale0" in desk.clipboard())
            command = desk.clipboard()
            check("sha256sum -c" in command, "Missing installer checksum check")
            sharing.press("Escape", "ctrl+shift+q", "Return")
            sharing.wait_exit()
        desk.run(["sh", "-c", command])
        binary = desk.dirs["home"] / ".local" / "bin" / "multi-term-server"
        check(version in desk.run([binary, "--version"]).decode(), "Installed a different server")
        host("machines", "install-command")  # Replaces the previous offer.
        desk.run(["sh", "-c", command], ok=(22,))
        print("Tailnet installation and offer rotation passed")
    check("Requests shell" not in host("machines"), "Discovery requested access")
    remote = far / 'state' / 'multi-term' / 'tailnet'
    app = desk.app()
    app.launch()
    app.press("ctrl+shift+n", "Tab")
    time.sleep(1)
    app.press("Return")
    desk.until("pair", lambda: (remote / 'request-nClient').is_file())
    code = json.loads((remote / 'request-nClient').read_text())['key'][:12]
    check(code in host("machines") and code in here("machines"), "Pairing codes differ")
    with patch.dict(desk.env, env):
        approval = desk.app()
        approval.wait_main()
        approval.press("ctrl+shift+n", "Tab")
        time.sleep(1)
        approval.press("Return")
        check(not (remote / 'allow-nClient').exists(), "Approved without confirmation")
        approval.press("Return")
        desk.until("approval", lambda: (remote / 'allow-nClient').is_file())
        approval.press("Escape", "ctrl+shift+q", "Return")
        approval.wait_exit()
    desk.until("discover approval", lambda: "connect" in here("machines"))
    time.sleep(4.8)  # The client refreshes without closing and reopening Machines.
    app.press("Return")
    desk.until("remote window", lambda: any(
        w['pid'] != app.process.pid and w['focused'] for w in desk.windows()
    ))
    time.sleep(0.4)
    desk.wtype(*app.chords("ctrl+shift+d"))

    def remote_panes():
        boards = json.loads(here('activity', '--json'))
        if 'ts:nHost' in boards:
            return next((len(s['items']) for s in boards['ts:nHost']['sessions'] if s['name'] == 'main'), 0)

    desk.until("two remote panes", lambda: remote_panes() == 2)
    print("Discovery, pairing, approval, connect, remote split and activity passed")
    proc.terminate()
    proc.wait(timeout=4)
    time.sleep(0.6)
    start()
    desk.until("listener restarted", lambda: remote_panes() == 2)
    time.sleep(1.5)
    desk.wtype(*app.chords("ctrl+shift+d"))
    desk.until("reattach and third remote pane", lambda: remote_panes() == 3)
    desk.wtype(*app.chords("ctrl+shift+q", "Return"))
    desk.until("ended session", lambda: remote_panes() == 0)
    host("machines", "revoke", "ts:nClient")
    check("ts:nHost" not in json.loads(here("activity", "--json")), "Revoked client still has access")
    print("Reconnect and revoke passed")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    desktop = Desktop(binary, 15)
    try:
        desktop.start()
        exercise(desktop, binary.with_name("multi-term-server"))
    except Exception:
        print(desktop.log("tailnet.log", 12))
        for app in desktop.apps:
            print(desktop.log(app.log, 12))
        raise
    finally:
        desktop.close()
