# Acid user guide

[Quick start](../README.md) · [Agent teams](#teams) · [Keyboard shortcuts](#everyday-controls) · [Sessions](#sessions-and-layouts) · [Remote servers](server.md) · [Configuration](#appearance-and-input)

## First run

Open **Acid** from the launcher or run `acid` without arguments. [Welcome to Acid](welcome.png) takes two steps.

1. Preview a theme with **←** and **→**. Use **Tab** to move tabs between the top and left. Press **Enter** to continue.
2. Check which local agents Acid found. The [Acid skill](#agent-skill-and-commands) is selected by default when agents are available and need it. **Space** toggles installation. Choose **Install & finish** or **Finish** to apply your choices.

Choose **Skip** or press **Esc** to keep your previous settings and skip installation. Open **F1 → Welcome to Acid** to run setup again. Launches with arguments, including named sessions, commands and remote connections, bypass setup.

If a running session already owns `main` during the first launch, Acid keeps those shells running and opens setup in a free session named `studio` or `studio-2` and so on. The launcher returns to this session while it runs on the same desktop. Open `acid -s main` to return to the original.

To explore without changing your main session, open six fresh shells in an independent window.

```sh
acid --ephemeral -t 6 -o
```

Use the **arrow keys** to choose a terminal. Press **Space** to enlarge it and type directly into it. **Ctrl+Shift+Space** returns to the grid, including from a full-screen editor that needs Escape. **Enter** in the grid opens the selected tab. Type a name to filter the grid.

Use **Ctrl+Alt+Enter** or **Shift+click** on a tile to give the terminal its own native window. Press **Ctrl+Alt+Enter** again there to dock it. If the compositor prevents a focus change, focus the main window to complete the move. Placement and floating behavior follow the window manager.

### Upgrading from Multi Term

The desktop launcher is now **Acid**. The commands `multi-term` and `multi-term-server` remain available as aliases after installation. Window rules should match the new application ID `acid`. New terminals set `TERM_PROGRAM=acid`. The installed shell integration supports both names and its previous file paths.

Keep your existing settings, shortcuts, layouts and machine pairings in place. Acid still uses the `multi-term` configuration and state directories, the `MULTI_TERM_*` environment variables and the `multi-term-tailnet.service` user unit. An existing managed skill updates in its original folder so per-file preferences still apply. New installations use `skills/acid/SKILL.md`.

## AI agents

Press **Ctrl+Shift+L** or right-click **+**. In [**Agents**](agents.png), choose Codex, Claude Code, OpenCode, Copilot, Pi or Antigravity (`agy`). Acid starts your usual shell in the project directory and runs the CLI command. Exiting the CLI returns you to the same shell. Installed tools use your existing sign-ins and their own permission settings.

Tabs, tiles and the map show what each agent is doing. An amber mark means that it needs your permission or an answer. This works for agents that support the [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status): Claude Code, Codex, Copilot, Pi and Antigravity on their own, and OpenCode in a team.

### Skills and MCP servers

Press **Ctrl+Alt+S** in a terminal or click the book in the team panel. In the agent launcher or team map, highlight a CLI or member and press **M**. The header shows the session host and project. A remote session reads files on that machine, including the selected worker’s own checkout.

![Skills, disabled states and source details in an offline example team](skills-and-mcp.png)

Use **Tab** to switch between skills and MCP servers. Select another CLI along the top or press **Alt+←** or **Alt+→**. Type to filter by name, description, path, scope or transport. Search for `disabled` to see disabled entries. **↑** and **↓** select an entry. **Enter** copies its path. **Ctrl+R** rescans the host.

Skills come from the CLI’s user, shared, project, built-in and plugin folders where applicable. Entries that point to the same file appear once. The MCP list shows configuration found on disk and identifies Acid’s team connection separately. Plugin caches can include inactive entries. A CLI can also supply tools dynamically or restrict access to project settings. Check connection and sign-in status in the native CLI.

**Install Acid skill** adds the [bundled skill](#agent-skill-and-commands) to the host. For Codex user and shared skills and user MCP servers, choose **Enable** or **Disable** (or **Ctrl+E**) and confirm. This updates the host’s Codex user settings for new sessions across projects. It leaves skill files and project settings intact. If the file has changed since you opened the list, refresh before retrying. Manage other entries in their native CLI or configuration file.

### Teams

Choose **New team** to open a manager and one to four workers. Every member can have a different CLI, so OpenCode can lead a team of Codex and Claude Code, for example. Use the arrow keys to choose a member and its CLI, **+** to add a worker, **Delete** to remove one and **Enter** to open the team.

```sh
acid --agent claude
acid --team opencode --worker codex --worker claude -s review
acid -s review
```

**Folder trust.** The first Codex and the first Claude Code terminal in each team finish setup before the other terminals using that CLI start. Approve the folder there once. The workers can reuse the CLI’s saved decision. Each CLI still asks if it considers a directory new. In a mixed team, the first worker using a different CLI may need your attention.

For a trusted project, select **Auto-approve** in **New team** (or press **A**) to start Codex workers immediately. The manager still uses its own settings.

```sh
acid --team codex --workers 3 --auto-approve -s build
```

This grants each Codex worker trust in its assigned folder or Git worktree, including workers added to that team later. Folder settings can run code at startup. Command and edit approvals, sandbox rules, sign-in and other providers are unchanged. Acid does not write to the CLI’s trust list. The option resets for new teams and after recovery. Reconnecting to a running session leaves existing prompts alone.

Give the manager a task. It can brief its workers, they can ask each other questions, and their reports come back to it. A message arrives as the next prompt of an agent once it is idle. It never interrupts a turn, joins text that you have not sent, or answers a permission question. If a worker stops without reporting back, its manager is told. Each message starts a turn that your provider may charge for. After 100 messages without a prompt from you, delivery pauses.

Every tab runs the provider’s interactive CLI. Click a tab or a member in the [team panel](project-workspace.png) to type directly into that terminal. The panel button in the toolbar gives the full width back to the terminal. Narrow windows and split panes keep the panel hidden.

Press **Ctrl+Shift+L** in a team to open the [team map](team-map.png). Select a worker to read its messages, or the manager to see all exchanges. **Enter** opens the selected terminal. **F** switches between messages and the shared feed. **Page Up** and **Page Down** scroll. **Ctrl+C** interrupts the selected agent. **Add a worker** expands the team to four workers and posts a quiet update. In a wide window the **+** beside the project name opens the worker picker.

#### Team updates and file claims

A direct message can start another model turn. Use the shared feed for context that needs no reply. A teammate can use `team_post`, `team_feed`, `team_claim` and `team_release` through the bundled MCP server. Their shell equivalents are

```sh
acid team feed
acid team post "API changes are ready for review"
acid team claim src/parser
acid team release src/parser
```

Posts and claims are scoped to a team. You can read or post from another shell with `acid team feed -s review` or `acid team post -s review "Use the staging API"` if the session contains one team. The host keeps the last 32 posts in memory, up to 1 KiB each. They survive detaching and reconnecting. Restarting the host clears them.

Team members can claim project-relative files and directories. Claims are advisory across worktrees. A claim on `src/parser` conflicts with another member claiming `src` or `src/parser/mod.rs`. It leaves `src/parser_tests` available. Only the owner can release a claim. Acid also drops it when the CLI exits or the pane closes. The host never changes filesystem permissions.

Press **Ctrl+Shift+O** for the [grouped overview](team-overview.png). Each team has its own frame with the manager first and a count of finished tasks at the top. Click the heading to open the map. A terminal lights up briefly when it receives a message. The icon on each tab identifies its CLI. The screenshots use offline example agents.

Team members get their messaging tools through command-line options and environment variables. Launching a team leaves CLI configuration files unchanged. It starts the program on your `PATH`, so shell aliases for it don't apply. OpenCode runs with `--standalone` in a team. Standard teams use each CLI’s configured permissions.

### Isolate and review worker changes

In a project with at least one Git commit, open **New team** and choose **Git worktrees** (or press **W**). The manager stays in the original checkout. Each worker gets a new branch and folder at the current commit. Your uncommitted edits stay in the original checkout. This works for both live terminals and the task runner. **Shared folder** remains the default.

```sh
acid --team codex --worker claude --worker codex --worktrees -s review
```

Press **Ctrl+Shift+Z** or select **Review** on the team map. The [review view](worker-review.png) pairs the worker's latest report with its changes. Test results in a report come from the worker. **Tab** switches workers, arrow keys scroll, and **R** refreshes. **Apply changes** asks for confirmation and then checks that the patch still matches the worker's files. A successful apply leaves unstaged edits in the original checkout. It never commits, pushes or merges branches.

The comparison includes commits, staged edits, working files and new non-ignored files relative to the starting commit. Review binary files, submodules, non-UTF-8 content and diffs over 2 MiB with Git. Worker branches and directories survive session end. Use `git worktree list` to find them. Worktrees share Git metadata and the same OS account. Use them for coordinating changes in trusted repositories.

### Activity across projects

**Ctrl+Shift+N** opens the [activity inbox](activity-inbox.png). It checks named sessions on your display, local server sessions and your saved machines while open. Requests for permission or answers come first, followed by failures and worker reports. Idle terminals stay hidden until you choose **Show idle** or press **Ctrl+I** with an empty search. Saved sessions are still available for recovery. Search includes idle terminals, too. Type a project, machine, session, task or status to filter. The footer identifies the selected pane. **Enter** opens it. Use **Tab** for **Machines**. Each session opens in its own window.

```sh
acid activity
acid activity --json
```

### Event rules

Rules run on the machine that owns the session, even while detached. To enable them, create `~/.config/multi-term/automations.toml` there. For example, on a desktop with `notify-send` and a notification service, this rule sends a notification when an agent needs your input.

```toml
[[on]]
event = "blocked"
run = ["/usr/bin/notify-send", "Acid", "An agent needs your attention"]
```

Run `acid automations check` to validate the file. Named sessions reload rules on changes. Add `session = "review"` to restrict a rule. Events are `blocked`, `failed`, `reported`, `complete`, `working`, `command_succeeded`, `command_failed` and `restored`. The two command events require [shell integration](#shell-integration) that reports exit codes.

Use an absolute executable path and separate arguments. The host runs each rule as your user from the pane's working directory with a 60-second timeout. It sets `MULTI_TERM_EVENT`, `MULTI_TERM_SESSION`, `MULTI_TERM_PANE`, `MULTI_TERM_SOCKET` and `MULTI_TERM_EXIT_CODE` (empty for non-command events). Output is discarded. A hook can write results to a file or call the CLI. Avoid triggering the same event recursively. Only configure programs you trust.

### Agent skill and commands

```sh
acid skill install
```

The skill teaches agents outside a team to use your other terminals: run a dev server in a tab you can see, wait for its output, read a log, or hand work to another agent. It is written to `~/.claude/skills` and `~/.agents/skills`. Updates of Acid keep it current, and `acid skill remove` deletes it. You can also press **S** in **Agents** on the host that runs the session. Onboarding installs locally. It respects an absolute `CLAUDE_CONFIG_DIR` and leaves unrelated skills named `acid` intact.

The same commands work in your own scripts:

```sh
acid ls
acid run --name dev -- npm run dev
acid wait dev --text "ready in" --timeout 1m
acid read dev -n 100
acid team ask Reviewer "Is the parser change safe?"
```

`acid ls --help` lists all of them. Agents can only close terminals that they opened, and can't type into other agents. Only programs of your own user can connect.

### Token usage

Press **Ctrl+Shift+U** to open the [token dashboard](token-usage.png) (shown with sample data). **Left** and **Right** switch between today, the last 7 or 30 days and all recorded history. **Tab** groups usage by agent, model or project. **Up** and **Down** highlight the selected row’s share of the chart. The footer shows the last plan usage and reset times reported by Claude Code and Codex.

```sh
acid stats
acid stats --period month --by project
acid stats --period today --by model --json
```

The dashboard reads usage recorded by Claude Code, Codex, OpenCode, Copilot and Pi **on the session host**, including work outside Acid. The CLI reads the machine where you run it. Subdirectories and worktrees count toward their repository. Antigravity is excluded because the reader has no supported usage source for it. A cost appears only when the CLI records it.

Total tokens include new input, cached input and output. Cached input can dominate the total, so token share is a poor proxy for cost. The dashboard refreshes every four seconds. Claude Code can revise a response as it streams, so the last response may take a minute to appear.

The host caches counts, timestamps, project and model names, log locations and deduplication data under `$XDG_STATE_HOME/multi-term/usage` (default `~/.local/state/multi-term/usage`). This preserves counts after a CLI rotates its logs. Opening the dashboard on a remote session transfers the aggregated report and plan limits to your window. The usage reader keeps no prompts or response text and makes no provider requests.

### Automated task runner

For a scripted plan with dependencies, use a Codex or Claude Code team with **CLI + batch** in the builder. The interactive terminals still belong to the native CLIs. The host starts a separate workflow only when a shell explicitly requests it.

```sh
acid --team codex --workers 3 --managed --worktrees -s review
```

In another shell on the host, use the pane number from `ls`. In a fresh team the manager is pane 1.

```sh
acid ls -s review
acid team run -s review 1 "Review the parser and renderer in parallel"
acid team result -s review 1
acid team run -s review 1 "/history"
```

The command returns once the job starts. Read reports with `team result ID`. To cancel, use **Stop batch** in the panel or `acid team stop -s review 1`. **Ctrl+C** in a terminal goes to its live program. A worker ID targets a separate direct job on that worker. Native prompts and batch jobs use independent conversation histories. Avoid simultaneous edits in the same checkout.

`--managed` selects a read-only sandbox for Codex and read tools for Claude Code. `--allow-edits` keeps the manager read-only and lets interactive workers use their normal CLI permissions. The batch limits below apply only to batch jobs.

#### What runs

- The read-only manager assigns work to the roster you chose. Acid validates the plan before starting any workers. Independent tasks run concurrently. A task starts as soon as its prerequisites succeed.
- A worker can request one independent consultation before handing off its work. The selected teammate’s provider starts a separate read-only conversation in the requesting worker’s folder. The worker receives its answer before dependent tasks can start.
- Workers can send follow-up questions to assigned or idle teammates. The host batches replies by recipient into bounded read-only rounds. The manager gets the reports, addenda and outstanding issues. Each provider call can incur charges.
- **Worker edits** or `--allow-edits` enables worker edits. Use **Git worktrees** or `--worktrees` for isolation. In editable worktree mode the host transfers prerequisite changes into the dependent checkout, including new files and uncommitted edits. Divergent edits to the same file, stale snapshots and unsupported changes stop the handoff. The primary checkout waits for your approval. A dependent’s review is a combined patch, so inspect it before applying overlapping changes separately. In shared-folder mode every worker sees the same files.

#### Batch manager commands

Pass these as the text argument to `acid team run -s review 1 "/help"`. A slash command typed inside an interactive agent goes to that provider.

| Command | Effect |
| --- | --- |
| `/queue Add regression tests` | Save a brief without starting it. Use `/queue` to list up to eight entries and `/unqueue 2` to remove one. |
| `/next` | Start the first queued brief when the team is idle and the current plan is complete. |
| `/retry use staging` | Supply an optional answer, reuse completed reports and resume unfinished work. |
| `/history` | Show summaries of up to eight previous plans for this team. |
| `/remember Use the staging API` | Append a note shared with managed agents in this project directory on this host. |
| `/memory` · `/forget all` | Read or clear saved project notes. Existing conversations can retain earlier context. |
| `/limits turns=16 rounds=3 retries=1 minutes=30` | Set one or more limits. Use `/limits` alone to inspect them. |
| `/help` | List local controls. |

Limits shown above are the defaults. A turn is a provider invocation, including a retry, consultation or summary. The team shares the call limit per submission. One call is reserved for the manager’s summary. A manual retry starts a fresh budget. These controls do not cap dollar spend. Set `rounds=0` to disable peer exchanges and consultations. Read-only turns may automatically retry a temporary outage or start a fresh conversation after exhausting context. Editing turns require manual retry.

When a worker needs input, run `acid team run -s review 1 "/retry use staging"` with your answer. Other branches can continue while a dependency is blocked. A retry may repeat partial edits, so inspect unfinished work first. A new manager brief replaces the current retry plan. Use `/queue` to keep it.

**Ctrl+Shift+B** detaches a named session. Reopen with `acid -s review`. If the host restarts, use [session recovery](#recover-after-a-restart). Recovery never submits work automatically.

## Everyday controls

Hover over a top tab to [preview the visible terminals](previews.png). Click a preview to switch to it. You can adjust the delay or turn previews off in Preferences.

Hover over a tab and click **×**, middle-click it or choose **Close tab** from its right-click menu. Acid asks before closing a busy tab or a group of split panes. **Ctrl+Shift+W** ends just the focused terminal.

Press **F1** to search commands and see the current shortcuts. Open **Keyboard shortcuts** there to change bindings.

| Action | Default shortcut |
| --- | --- |
| Show all terminals | Ctrl+Shift+O |
| Agent launcher · Team map | Ctrl+Shift+L |
| Skills and MCP servers | Ctrl+Alt+S |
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
acid -s work -d "$HOME" -t 3    # Start work or reconnect to it
acid --list-sessions
acid -s work                     # Return after detaching
acid --list-layouts
acid --layout studio             # Open a layout saved as studio
acid --hold -- cargo test        # Keep this command's output open
```

Closing the main window of a regular session detaches it. The app keeps the shells and their scrollback in memory. Reopen the same session on the same display to reconnect. Startup options such as `-t` and `-d` apply when creating a session. A running session continues to use the version that started it.

Use **F1 → Save current layout** for a workspace you can reopen after restarting Linux. **Open saved layout** restores tab names, directories, split ratios and focus with fresh shells. Layouts live under `~/.local/state/multi-term/layouts/` by default. They contain no command history or terminal output. Live processes end when the session process exits or the machine restarts.

### LAN and tailnet machines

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

### Recover after a restart

Named sessions checkpoint the layout, directories, team membership, worktree locations and managed conversation IDs under `$XDG_STATE_HOME/multi-term/recovery` (default `~/.local/state/multi-term/recovery`). Managed checkpoints also contain unfinished briefs, plan details, queued tasks, pending peer notes, limited reports and recent run summaries. The host writes them as private files. A checkpoint can lag by about a second. After an interruption, choose **Restore** in the activity inbox or reopen with `acid -s NAME` or `acid --host HOST -s NAME`. You can also repeat a managed launch with the same team, folder and session name. Desktop checkpoints are scoped to the display. Server checkpoints are independent of the display.

Recovered panes start fresh shells. Interactive CLIs launched by Acid start fresh when installed. The batch runner passes each saved batch conversation ID on your next explicit job. Recovery never replays shell commands or pending prompts. Running processes, raw terminal output and full message histories are not saved. Read the saved reports with `acid team result ID`. Restoring a team does not automatically submit new work.

**Ctrl+Shift+Q** or closing the last terminal ends the session and removes its checkpoint. Ephemeral sessions do not checkpoint. Run `acid recovery` on the host to list checkpoints. If a saved directory is gone, restore the folder or use `acid recovery forget NAME` for a stopped desktop session or `acid recovery forget --server NAME` for a stopped server session.

### Separate server and SSH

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

## Appearance and input

**Ctrl+,** opens [Preferences](preferences.png). **Acid** is the default, with lime accents on graphite. Try **Tide** for cool blues, **Dusk** for warm dark tones or **Linen** for a light background. **System** follows the current Omarchy palette when available. Choose **Graphite** for the look in the demo. You can also edit `~/.config/multi-term/config.toml` while the app runs.

Hover over a long tab or session name to read the entire title as it scrolls back and forth. With **Motion → Off**, the full name appears in a tooltip. See the [design principles](design.md) for how the workspace uses focus, color and motion.

```toml
theme = "acid"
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
source "$HOME/.local/share/acid/shell-integration/acid.bash"

# Zsh, in ~/.zshrc
source "$HOME/.local/share/acid/shell-integration/acid.zsh"
```

With prompt marks enabled, **Ctrl+Shift+Up/Down** walks between prompts and **Ctrl+Shift+X** selects command output.

## Build and install

Use a current stable Rust toolchain, a C toolchain, Make and pkg-config. The desktop uses Wayland or X11, XKB, fontconfig and a GPU driver with Vulkan support. The patched [Linux platform](../vendor/gpui_platform_linux/README.md), [terminal](../vendor/alacritty_terminal/README.md) and [parser](../vendor/vte/README.md) are included.

```sh
make build                # Locked release build of desktop and server
make server               # Only the headless server
target/release/acid --help
make install              # Installs under ~/.local by default
make uninstall            # Removes installed files, preserves preferences and layouts
```

Use `PREFIX` for another install location. The configuration and state directories respect `XDG_CONFIG_HOME` and `XDG_STATE_HOME`.

## Tests

Run `bin/test` for the application tests. The `--terminal`, `--platform`, `--shell` and `--install` groups check the terminal engine, Linux backend, prompt integration and installer. `bin/test --wayland` exercises the release build inside a private headless Sway session. It includes window, keyboard, pointer and text-input tests. See [the test harness](../tests/wayland/harness.py) for the isolation checks and dependencies. Use `bin/test-endurance --help` for longer session tests.
