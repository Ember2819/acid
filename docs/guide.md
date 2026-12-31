# Multi Term user guide

[Quick start](../README.md) · [Agent teams](#teams) · [Keyboard shortcuts](#everyday-controls) · [Sessions](#sessions-and-layouts) · [Remote servers](server.md) · [Configuration](#appearance-and-input)

## First run

Open **Multi Term** from the launcher or run `multi-term`. To explore without changing your main session, open six fresh shells in an independent window.

```sh
multi-term --ephemeral -t 6 -o
```

Use the **arrow keys** to choose a terminal. Press **Space** to enlarge it and type directly into it. **Ctrl+Shift+Space** returns to the grid, including from a full-screen editor that needs Escape. **Enter** in the grid opens the selected tab. Type a name to filter the grid.

Use **Ctrl+Alt+Enter** or **Shift+click** on a tile to give the terminal its own native window. Press **Ctrl+Alt+Enter** again there to dock it. If the compositor prevents a focus change, focus the main window to complete the move. Placement and floating behavior follow the window manager.

## AI agents

Press **Ctrl+Shift+L** or right-click **+**. In **Open agent**, choose Codex, Claude Code, OpenCode, Copilot, Pi or Antigravity (`agy`). Multi Term starts your usual shell in the project directory and runs the CLI command. Exiting the CLI returns you to the same shell. Installed tools use your existing sign-ins and their own permission settings.

Tabs, tiles and the map show what each agent is doing. An amber mark means that it needs your permission or an answer. This works for agents that support the [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status): Claude Code, Codex, Copilot, Pi and Antigravity on their own, and OpenCode in a team.

### Teams

Choose **New team** to open a manager and one to four workers. Every member can have a different CLI, so OpenCode can lead a team of Codex and Claude Code, for example. Use the arrow keys to choose a member and its CLI, **+** to add a worker, **Delete** to remove one and **Enter** to open the team.

```sh
multi-term --agent claude
multi-term --team opencode --worker codex --worker claude -s review
multi-term -s review
```

Give the manager a task. It can brief its workers, they can ask each other questions, and their reports come back to it. A message arrives as the next prompt of an agent once it is idle. It never interrupts a turn, joins text that you have not sent, or answers a permission question. If a worker stops without reporting back, its manager is told. Each message starts a turn that your provider may charge for. After 100 messages without a prompt from you, delivery pauses.

Press **Ctrl+Shift+L** in a team to open the [team map](team-map.png). Workers appear under their manager with their assignment, status and time in that state. Select a worker to read its messages or the manager to read the whole conversation. Type a message and press **Enter** to deliver it after the selected agent’s current turn. With an empty message, **Enter** opens the terminal. **Ctrl+C** interrupts the agent. **Add a worker** expands the team to as many as four workers and tells the manager who joined.

Press **Ctrl+Shift+O** for the [grouped overview](team-overview.png). Each team has its own frame with the manager first and a count of finished tasks at the top. Click the heading to open the map. A terminal lights up briefly when it receives a message. Team tabs share one background. The screenshots use offline example agents.

Team members get their messaging tools through command-line options and environment variables. Multi Term does not change the configuration of any CLI. It starts the program on your `PATH`, so shell aliases for it don't apply. OpenCode runs with `--standalone` in a team. Each agent keeps its own permission settings.

### Isolate and review worker changes

In a project with at least one Git commit, open **New team** and choose **Git worktrees** (or press **W**). The manager stays in the original checkout. Each worker gets a new branch and folder at the current commit. Your uncommitted edits stay in the original checkout. This works for both live terminals and the task runner. **Shared folder** remains the default.

```sh
multi-term --team codex --worker claude --worker codex --worktrees -s review
```

Press **Ctrl+Shift+Z** or select **Review** on the team map. The [review view](worker-review.png) pairs the worker's latest report with its changes. Test results in a report come from the worker. **Tab** switches workers, arrow keys scroll, and **R** refreshes. **Apply changes** asks for confirmation and then checks that the patch still matches the worker's files. A successful apply leaves unstaged edits in the original checkout. It never commits, pushes or merges branches.

The comparison includes commits, staged edits, working files and new non-ignored files relative to the starting commit. Review binary files, submodules, non-UTF-8 content and diffs over 2 MiB with Git. Worker branches and directories survive session end. Use `git worktree list` to find them. Worktrees share Git metadata and the same OS account. Use them for coordinating changes in trusted repositories.

### Activity across projects

**Ctrl+Shift+N** opens the [activity inbox](activity-inbox.png). It checks named sessions on your display, local server sessions and your saved machines while open. Requests for permission or answers come first, followed by failures and worker reports. Type a project, machine, session, task or status to filter. **Enter** opens the selected terminal. Use **Tab** for **Machines**. Each session opens in its own window.

```sh
multi-term activity
multi-term activity --json
```

### Event rules

Rules run on the machine that owns the session, even while detached. To enable them, create `~/.config/multi-term/automations.toml` there. For example, on a desktop with `notify-send` and a notification service, this rule sends a notification when an agent needs your input.

```toml
[[on]]
event = "blocked"
run = ["/usr/bin/notify-send", "Multi Term", "An agent needs your attention"]
```

Run `multi-term automations check` to validate the file. Named sessions reload rules on changes. Add `session = "review"` to restrict a rule. Events are `blocked`, `failed`, `reported`, `complete`, `working`, `command_succeeded`, `command_failed` and `restored`. The two command events require [shell integration](#shell-integration) that reports exit codes.

Use an absolute executable path and separate arguments. The host runs each rule as your user from the pane's working directory with a 60-second timeout. It sets `MULTI_TERM_EVENT`, `MULTI_TERM_SESSION`, `MULTI_TERM_PANE`, `MULTI_TERM_SOCKET` and `MULTI_TERM_EXIT_CODE` (empty for non-command events). Output is discarded. A hook can write results to a file or call the CLI. Avoid triggering the same event recursively. Only configure programs you trust.

### Agent skill and commands

```sh
multi-term skill install
```

The skill teaches agents outside a team to use your other terminals: run a dev server in a tab you can see, wait for its output, read a log, or hand work to another agent. It is written to `~/.claude/skills` and `~/.agents/skills`. Updates of Multi Term keep it current, and `multi-term skill remove` deletes it. You can also press **S** in **Open agent**.

The same commands work in your own scripts:

```sh
multi-term ls
multi-term run --name dev -- npm run dev
multi-term wait dev --text "ready in" --timeout 1m
multi-term read dev -n 100
multi-term team ask Reviewer "Is the parser change safe?"
```

`multi-term ls --help` lists all of them. Agents can only close terminals that they opened, and can't type into other agents. Only programs of your own user can connect.

### Token usage

Press **Ctrl+Shift+U** to open the [token dashboard](token-usage.png) (shown with sample data). **Left** and **Right** switch between today, the last 7 or 30 days and all recorded history. **Tab** groups usage by agent, model or project. **Up** and **Down** highlight the selected row’s share of the chart. The footer shows the last plan usage and reset times reported by Claude Code and Codex.

```sh
multi-term stats
multi-term stats --period month --by project
multi-term stats --period today --by model --json
```

The dashboard reads usage recorded by Claude Code, Codex, OpenCode, Copilot and Pi **on the session host**, including work outside Multi Term. The CLI reads the machine where you run it. Subdirectories and worktrees count toward their repository. Antigravity is excluded because the reader has no supported usage source for it. A cost appears only when the CLI records it.

Total tokens include new input, cached input and output. Cached input can dominate the total, so token share is a poor proxy for cost. The dashboard refreshes every four seconds. Claude Code can revise a response as it streams, so the last response may take a minute to appear.

The host caches counts, timestamps, project and model names, log locations and deduplication data under `$XDG_STATE_HOME/multi-term/usage` (default `~/.local/state/multi-term/usage`). This preserves counts after a CLI rotates its logs. Opening the dashboard on a remote session transfers the aggregated report and plan limits to your window. The usage reader keeps no prompts or response text and makes no provider requests.

### Automated task runner

If every member is Codex or Claude Code, you can choose **Task runner** in **New team**, or run `multi-term --team codex --worker claude --managed -s plan`, to send one task to a manager that can delegate it. In this mode each tab shows a transcript. Press **Enter** to send, **Shift+Enter** for another line and **Ctrl+Shift+L** to open **Team map**. Select a worker for a direct follow-up. **Ctrl+C** or the stop button interrupts the current round.

The manager can specify prerequisites between workers. Independent tasks run in parallel. A dependent worker starts when all its prerequisites succeed and receives their reports. Each worker still uses its own checkout in worktree mode. Team map shows assignments, prerequisites and reports. Invalid or cyclic plans stop before any worker starts.

A worker that needs input appears under **Needs you**. If a task fails or needs input, dependent tasks are marked **Skipped**. Other tasks continue. Use **Retry unfinished** on the manager in Team map or send `/retry` to the manager after resolving the blocker to run unfinished assignments again. Include an answer in the same message, such as `/retry use staging`. Successful assignments contribute their existing reports. Retrying can make more provider calls and repeat partial edits from a failed attempt. The retry plan lives in the current session until another manager brief or a server restart.

Automated teams start read-only. **Edit files** or `--allow-edits` enables the automated runner with worker write access in the same project. The manager stays read-only. Use trusted projects and CLI configurations. A submitted brief can use up to two CLI turns per worker and two manager turns, including one exchange of peer notes and a final summary. Each turn has a 30-minute limit. Provider charges may apply.

**Ctrl+Shift+B** detaches a named session. Reconnect with `multi-term -s NAME` to keep the same threads and work in progress. The default session for `--agent claude` is `claude`, and for `--team codex` it is `team-codex`. An existing session always reopens as it was. Use another name or the in-app launcher for a new team. After an interruption, [session recovery](#recover-after-a-restart) can reopen a team.

## Everyday controls

Hover over a top tab to [preview the visible terminals](previews.png). Click a preview to switch to it. You can adjust the delay or turn previews off in Preferences.

Hover over a tab and click **×**, middle-click it or choose **Close tab** from its right-click menu. Multi Term asks before closing a busy tab or a group of split panes. **Ctrl+Shift+W** ends just the focused terminal.

Press **F1** to search commands and see the current shortcuts. Open **Keyboard shortcuts** there to change bindings.

| Action | Default shortcut |
| --- | --- |
| Show all terminals | Ctrl+Shift+O |
| Agent launcher · Team map | Ctrl+Shift+L |
| Activity inbox · Machines | Ctrl+Shift+N · Tab |
| Review worker changes | Ctrl+Shift+Z |
| Token usage | Ctrl+Shift+U |
| Jump to a terminal | Ctrl+Shift+K |
| New tab · Rename tab | Ctrl+Shift+T · Ctrl+Shift+R |
| Next tab · Previous tab | Ctrl+Tab · Ctrl+Shift+Tab |
| Go to tabs 1–9 | Alt+1 through Alt+9 |
| Switch between top tabs and sidebar | Ctrl+Shift+S |
| Split right · Split down | Ctrl+Shift+D · Ctrl+Shift+E |
| Zoom a split · Balance splits | Ctrl+Shift+Enter · Ctrl+Shift+I |
| Find in one terminal · Search all terminals | Ctrl+Shift+F · Ctrl+Shift+H |
| Copy · Paste · Keyboard copy mode | Ctrl+Shift+C · Ctrl+Shift+V · Ctrl+Shift+M |
| Preferences | Ctrl+, |
| Switch sessions · Detach | Ctrl+Shift+G · Ctrl+Shift+B |
| End terminal · End session | Ctrl+Shift+W · Ctrl+Shift+Q |

If a crashed editor leaves the shell in an unusual input mode, use **F1 → Reset terminal input**. If input pauses after a terminal exits unexpectedly, press **Esc** or click the intended terminal before continuing.

## Sessions and layouts

```sh
multi-term -s work -d "$HOME" -t 3    # Start work or reconnect to it
multi-term --list-sessions
multi-term -s work                     # Return after detaching
multi-term --list-layouts
multi-term --layout studio             # Open a layout saved as studio
multi-term --hold -- cargo test        # Keep this command's output open
```

Closing the main window of a regular session detaches it. The app keeps the shells and their scrollback in memory. Reopen the same session on the same display to reconnect. Startup options such as `-t` and `-d` apply when creating a session. A running session continues to use the version that started it.

Use **F1 → Save current layout** for a workspace you can reopen after restarting Linux. **Open saved layout** restores tab names, directories, split ratios and focus with fresh shells. Layouts live under `~/.local/state/multi-term/layouts/` by default. They contain no command history or terminal output. Live processes end when the session process exits or the machine restarts.

### LAN and tailnet machines

For one-command installation on a Linux server, follow the [server setup guide](server.md). Use the same release on the server and desktop.

**On the computer with the project**, open **Ctrl+Shift+N → Machines** (or press **Tab** in the inbox). Choose **Share this machine** and confirm. For a headless Linux host, install the matching server with `make install-server` and run `multi-term-server machines enable`. This starts a systemd user service now and at login. For another machine with a compatible Linux build, you can also copy just the `multi-term-server` executable to a permanent location there and run it with `machines enable`. To run it in a terminal instead, use `multi-term-server tailnet`.

**On your laptop**, open **Machines**. Select **Pair** next to the discovered server. On the host, open the incoming request, compare the code with your laptop and choose **Allow**. The request lasts ten minutes. Choose **Connect** on the laptop to open the main session. The activity inbox now includes this host. **Ctrl+Shift+G** switches sessions on it.

The direct connection needs no SSH setup, router changes or port forwarding. Both computers need the Tailscale CLI and a Linux `tailscale0` interface with IPv4. The list refreshes automatically while open. It checks the Multi Term service on online Linux devices owned by your Tailscale user. Tagged devices and other users are excluded. Tailnet policy and the host firewall must allow TCP 47823 from the client. Discovery does not broadcast on your physical LAN.

**Allow grants full shell access as your account.** The host checks the Tailscale identity and the paired installation key. Keep `$XDG_STATE_HOME/multi-term/tailnet` (normally `~/.local/state/multi-term/tailnet`) private. **Revoke** on the host cuts off a client, including active connections. **Stop sharing** disables the listener and retains approvals. **Forget** on the client removes a saved destination and its server key. Sessions continue on the host. Only pair trusted computers.

For a host without a display, run `multi-term-server machines` there to see the incoming device ID and code. Verify them against the requesting device before approving.

```sh
multi-term machines                         # Servers, pending requests and grants
multi-term machines pair studio             # On the client
multi-term-server machines allow ts:ID CODE # On the host, using the listed client ID
multi-term --host ts:studio -s review       # On the client, once approved
multi-term-server machines revoke ts:ID     # On the host
multi-term-server machines disable          # Stop the user service
```

**Optional SSH connections** work with an SSH alias, a LAN address or `user@host`. Type the destination in the manual field, optionally followed by a space and a session name. **Ctrl+S** offers to install the server over SSH after confirmation. The command-line equivalent is `multi-term machines setup devbox`. SSH activity checks and reconnects require noninteractive authentication. A tailnet connection never falls back to SSH.

### Recover after a restart

Named sessions checkpoint the layout, directories, team membership, worktree locations and managed conversation IDs under `$XDG_STATE_HOME/multi-term/recovery` (default `~/.local/state/multi-term/recovery`). A checkpoint can lag by about a second. After an interruption, choose **Restore** in the activity inbox or reopen with `multi-term -s NAME` or `multi-term --host HOST -s NAME`. Desktop checkpoints are scoped to the display. Server checkpoints are independent of the display.

Recovered panes start fresh shells. Interactive CLIs launched by Multi Term start fresh when installed. The managed runner passes each saved CLI conversation ID on your next message. Recovery never replays shell commands or pending prompts. Running processes, terminal output and message history are not saved. Restoring a team does not automatically submit new work.

**Ctrl+Shift+Q** or closing the last terminal ends the session and removes its checkpoint. Ephemeral sessions do not checkpoint. Run `multi-term recovery` on the host to list checkpoints. If a saved directory is gone, restore the folder or use `multi-term recovery forget NAME` for a stopped desktop session or `multi-term recovery forget --server NAME` for a stopped server session.

### Separate server and SSH

Use `--host local` to put the session and window in separate processes on one Linux machine. Use a paired `ts:DEVICE` or an SSH destination to keep the session on another Linux machine. An ordinary launch still embeds the backend in the desktop process. Each mode has its own session names.

```sh
multi-term --host local -s work
multi-term sessions                      # Local server sessions
multi-term --host devbox -s work -d /srv/project
multi-term --host devbox -s work         # Reattach to that session
```

Install the same revision on both machines. Run `make install` on the desktop. The remote host only needs `make install-server`, which builds without the graphics stack. It installs `multi-term-server` and, if available, the name `multi-term` for scripts. It leaves an existing desktop executable in place. Use `make uninstall-server` to remove the server-only installation.

The first connection starts the session if needed. For SSH, Multi Term uses your SSH configuration, searches `~/.local/bin`, `~/.cargo/bin` and the remote `PATH`, and opens no additional network port. Use an SSH alias for a custom port or jump host. The remote shell must leave standard output clean for the connection. Use only hosts and accounts you trust with terminal input and output.

* **Ctrl+Shift+G** lists and creates sessions on the connected host. Run `multi-term-server sessions` there to list them from a shell. The host owns the processes, project files, saved layouts, agent installations, sign-ins and usage logs. Fonts, shortcuts and the clipboard belong to your window. Dropping local files into a remote window does not upload them.
* **Ctrl+Shift+B** or closing the window leaves the server running. After a dropped connection the window retries without a password prompt. Input typed while offline is discarded. If the login requires interaction, reopen with the same command.
* **Ctrl+Shift+Q** ends the session after confirmation, including its programs and other attached windows. Windows share the session's layout, focus and terminal sizes. A server restart or host reboot ends the live session.

To supervise a session yourself, run `multi-term-server serve -s work -d /srv/project` in the foreground on the host. The `attach` command speaks a binary protocol and is intended for the client. See the [backend design](backend.md) and [Rex feature comparison](rex-comparison.md).

## Appearance and input

**Ctrl+,** opens [Preferences](preferences.png). The System theme follows the current Omarchy palette when available. Choose **Graphite** for the look in the demo. You can also edit `~/.config/multi-term/config.toml` while the app runs.

```toml
theme = "graphite"
contrast = "auto"     # original, auto, high
motion = "full"       # full, quick, off
font_size = 15
line_height = 1.4
padding = 16
cursor = "block"      # block, beam, underline
vertical_tabs = false
scrollback = 10000
```

For custom colors, set `theme = "studio.toml"` and save the following next to the configuration file. Add `color0` through `color15` to override individual ANSI colors.

```toml
background = "#191a1c"
foreground = "#e0dfdb"
accent = "#d4c6ac"
selection_background = "#494740"
```

Shortcut overrides live in `~/.config/multi-term/keys.toml`. An omitted shortcut keeps its default action. See the [full list of actions](../src/bindings.rs).

```toml
ctrl-alt-t = "new-tab"
f1 = "passthrough"   # Let the running program handle F1
```

### Shell integration

For optional prompt navigation, source the matching file at the end of your shell startup file. Installation leaves your shell configuration alone.

```sh
# Bash, in ~/.bashrc
source "$HOME/.local/share/multi-term/shell-integration/multi-term.bash"

# Zsh, in ~/.zshrc
source "$HOME/.local/share/multi-term/shell-integration/multi-term.zsh"
```

With prompt marks enabled, **Ctrl+Shift+Up/Down** walks between prompts and **Ctrl+Shift+X** selects command output.

## Build and install

Use a current stable Rust toolchain, a C toolchain, Make and pkg-config. The desktop uses Wayland or X11, XKB, fontconfig and a GPU driver with Vulkan support. The patched [Linux platform](../vendor/gpui_platform_linux/README.md), [terminal](../vendor/alacritty_terminal/README.md) and [parser](../vendor/vte/README.md) are included.

```sh
make build                # Locked release build of desktop and server
make server               # Only the headless server
target/release/multi-term --help
make install              # Installs under ~/.local by default
make uninstall            # Removes installed files, preserves preferences and layouts
```

Use `PREFIX` for another install location. The configuration and state directories respect `XDG_CONFIG_HOME` and `XDG_STATE_HOME`.

## Tests

Run `bin/test` for the application tests. The `--terminal`, `--platform`, `--shell` and `--install` groups check the terminal engine, Linux backend, prompt integration and installer. `bin/test --wayland` exercises the release build inside a private headless Sway session. It includes window, keyboard, pointer and text-input tests. See [the test harness](../tests/wayland/harness.py) for the isolation checks and dependencies. Use `bin/test-endurance --help` for longer session tests.
