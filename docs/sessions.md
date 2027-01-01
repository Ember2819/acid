# Sessions and recovery

[Guide](guide.md) · [Teams](agents.md) · [CLI](cli.md) · [Servers](server.md) · [Settings](settings.md)

Pin a project to save its layout, detach to leave processes running or restore a checkpoint after an interruption.

## Projects

Open **Ctrl+Alt+P** in a local named session. Choose **Pin this session** to keep the layout, agent roster and worktrees across quits. Type a full folder path or `~/project` to open another folder in a named session. Filter saved projects here or by name in **F1**. **Esc** closes the sidebar.

![Pinned projects in an example workspace](projects.png)

After onboarding, launching Acid without arguments opens the most recently active pinned project with an available folder. Use `acid -s main` to go straight to the default session. **Ctrl+Alt+U** reopens a recently closed terminal as a new tab in its old directory. The session remembers up to 16 closed terminals. Each opens a fresh shell and leaves previous commands alone.

### Background work

Press **Ctrl+Shift+B** to detach and let the agents keep running. Use **F1 → Toggle background notifications and tray indicator** before detaching to receive team decisions, failures and manager completions. Click the Linux tray item or macOS menu bar item to return. Linux needs a StatusNotifier host for the indicator and `notify-send` for alerts. macOS uses AppleScript notifications. Availability depends on your desktop settings.

**Ctrl+Shift+N** opens the activity inbox across sessions and machines. Open an item to jump to its terminal.

## Sessions and layouts

```sh
acid -s work -d "$HOME" -t 3    # Start work or reconnect to it
acid --list-sessions
acid -s work                     # Return after detaching
acid --list-layouts
acid --layout studio             # Open a layout saved as studio
acid --hold -- cargo test        # Keep this command's output open
```

Closing the main window of a regular session detaches it. The app keeps the shells and their scrollback in memory. Reopen the same session on the same display to reconnect. Startup options such as `-t` and `-d` apply when creating a session. A running session continues to use the version that started it.

Use **F1 → Save current layout** for a workspace you can reopen after restarting Linux. **Open saved layout** restores tab names, directories, split ratios and focus with fresh shells. Layouts live under `~/.local/state/multi-term/layouts/` by default. They contain no command history or terminal output. Live processes end when the session process exits or the machine restarts.

## LAN and tailnet machines

For one-command installation on a Linux server, follow the [server setup guide](server.md). Use the same release on the server and desktop.

**On the computer with the project**, open **Ctrl+Shift+N → Machines** (or press **Tab** in the inbox). Choose **Share this machine** and confirm. For a headless Linux host, install the matching server with `make install-server` and run `acid-server machines enable`. This starts a systemd user service now and at login. For another machine with a compatible Linux build, you can also copy just the `acid-server` executable to a permanent location there and run it with `machines enable`. To run it in a terminal instead, use `acid-server tailnet`.

**On your laptop**, open **Machines**. Select **Pair** next to the discovered server. On the host, open the incoming request, compare the code with your laptop and choose **Allow**. The request lasts ten minutes. Choose **Connect** on the laptop to open the main session. The activity inbox now includes this host. **Ctrl+Shift+G** switches sessions on it.

The direct connection needs no SSH setup, router changes or port forwarding. Both computers need the Tailscale CLI and a Linux `tailscale0` interface with IPv4. The list refreshes automatically while open. It checks the Acid service on online Linux devices owned by your Tailscale user. Tagged devices and other users are excluded. Tailnet policy and the host firewall must allow TCP 47823 from the client. Discovery does not broadcast on your physical LAN.

**Allow grants full shell access as your account.** The host checks the Tailscale identity and the paired installation key. Keep `$XDG_STATE_HOME/multi-term/tailnet` (normally `~/.local/state/multi-term/tailnet`) private. **Revoke** on the host cuts off a client, including active connections. **Stop sharing** disables the listener and retains approvals. **Forget** on the client removes a saved destination and its server key. Sessions continue on the host. Only pair trusted computers.

For a host without a display, run `acid-server machines` there to see the incoming device ID and code. Verify them against the requesting device before approving.

```sh
acid machines                         # Servers, pending requests and grants
acid machines pair studio             # On the client
acid-server machines allow ts:ID CODE # On the host, using the listed client ID
acid --host ts:studio -s review       # On the client, once approved
acid-server machines revoke ts:ID     # On the host
acid-server machines disable          # Stop the user service
```

**Optional SSH connections** work with an SSH alias, a LAN address or `user@host`. Type the destination in the manual field, optionally followed by a space and a session name. **Ctrl+S** offers to install the server over SSH after confirmation. The command-line equivalent is `acid machines setup devbox`. SSH activity checks and reconnects require noninteractive authentication. A tailnet connection never falls back to SSH.

## Recover after a restart

Named sessions checkpoint the layout, directories, team membership, worktree locations and managed conversation IDs under `$XDG_STATE_HOME/multi-term/recovery` (default `~/.local/state/multi-term/recovery`). Managed checkpoints also contain unfinished briefs, plan details, queued tasks, pending peer notes, limited reports and recent run summaries. The host writes them as private files. A checkpoint can lag by about a second. After an interruption, choose **Restore** in the activity inbox or reopen with `acid -s NAME` or `acid --host HOST -s NAME`. You can also repeat a managed launch with the same team, folder and session name. Desktop checkpoints are scoped to the display. Server checkpoints are independent of the display.

Recovered panes start fresh shells. Acid asks Claude Code to resume its saved session ID when available. Interactive Codex opens its session picker so you can choose the correct conversation. This depends on the provider retaining local history. Other interactive agents start fresh. The batch runner passes each saved batch conversation ID on your next explicit job. Recovery never replays shell commands or pending prompts. Running processes, raw terminal output and full message histories are not saved. Read the saved reports with `acid team result ID`. Restoring a team does not automatically submit new work.

**Ctrl+Shift+Q** stops live programs and keeps the checkpoint for a pinned local session. Unpin before quitting to remove it. Closing the last terminal also removes the checkpoint. Ephemeral sessions do not checkpoint. Run `acid recovery` on the host to list checkpoints. If a saved directory is gone, restore the folder or use `acid recovery forget NAME` for a stopped desktop session or `acid recovery forget --server NAME` for a stopped server session.

## Separate server and SSH

Use `--host local` to put the session and window in separate processes on one Linux machine. Use a paired `ts:DEVICE` or an SSH destination to keep the session on another Linux machine. An ordinary launch still embeds the backend in the desktop process. Each mode has its own session names.

```sh
acid --host local -s work
acid sessions                      # Local server sessions
acid --host devbox -s work -d /srv/project
acid --host devbox -s work         # Reattach to that session
```

Install the same revision on both machines. Run `make install` on the desktop. The remote host only needs `make install-server`, which builds without the graphics stack. It installs `acid-server` and, if available, the name `acid` for scripts. It leaves an existing desktop executable in place. Use `make uninstall-server` to remove the server-only installation.

The first connection starts the session if needed. For SSH, Acid uses your SSH configuration, searches `~/.local/bin`, `~/.cargo/bin` and the remote `PATH`, and opens no additional network port. Use an SSH alias for a custom port or jump host. The remote shell must leave standard output clean for the connection. Use only hosts and accounts you trust with terminal input and output.

* **Ctrl+Shift+G** lists and creates sessions on the connected host. Run `acid-server sessions` there to list them from a shell. The host owns the processes, project files, saved layouts, agent installations, sign-ins and usage logs. Fonts, shortcuts and the clipboard belong to your window. Dropping local files into a remote window does not upload them.
* **Ctrl+Shift+B** or closing the window leaves the server running. After a dropped connection the window retries without a password prompt. Input typed while offline is discarded. If the login requires interaction, reopen with the same command.
* **Ctrl+Shift+Q** ends the session after confirmation, including its programs and other attached windows. Windows share the session's layout, focus and terminal sizes. A server restart or host reboot ends the live session.

To supervise a session yourself, run `acid-server serve -s work -d /srv/project` in the foreground on the host. The `attach` command speaks a binary protocol and is intended for the client. See the [backend design](backend.md) and [Rex feature comparison](rex-comparison.md).
