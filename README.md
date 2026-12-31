<img src="assets/icon.svg" width="56" height="56" alt="">

# Multi Term

A native Linux terminal multiplexer built with Rust, GPUI and Alacritty's terminal engine. Keep an editor in one tab, tests in another and logs in a split. Pull back to see every running terminal, enlarge one in place or move it into its own window. Each view uses the same live shell.

[Watch the 9-second demo](docs/multi-term.mp4) · [Enlarged terminal](docs/enlarged.png) · [Floating window](docs/floating.png)

![The Graphite theme on Hyprland, with six live terminals in the overview](docs/overview.png)

## First run

Open **Multi Term** from the launcher or run `multi-term`. To explore without changing your main session, open six fresh shells in an independent window.

```sh
multi-term --ephemeral -t 6 -o
```

Use the **arrow keys** to choose a terminal. Press **Space** to enlarge it and type directly into it. **Ctrl+Shift+Space** returns to the grid, including from a full-screen editor that needs Escape. **Enter** in the grid opens the selected tab. Type a name to filter the grid.

Use **Ctrl+Alt+Enter** or **Shift+click** on a tile to give the terminal its own native window. Press **Ctrl+Alt+Enter** again there to dock it. If the compositor prevents a focus change, focus the main window to complete the move. Placement and floating behavior follow the window manager.

## AI agents

Press **Ctrl+Shift+L** or right-click **+**. In **Open CLI**, choose Codex, Claude Code, OpenCode, Copilot, Pi or Gemini CLI. Multi Term starts your usual shell in the project directory and runs the CLI command. Exiting the CLI returns you to the same shell. Installed tools use your existing sign-ins and their own permission settings.

Choose **New team** to open a manager and one to four workers. Pick Codex or Claude Code for each role, leave **CLI tabs** selected and press **Ctrl+Enter**. Each terminal takes its own input. In **Ctrl+Shift+O** overview, curves connect the manager to its workers. Opening an additional CLI from an agent tab also links the two. These links show how you opened the tabs. They don't forward keystrokes, screen contents or clipboard data.

```sh
multi-term --agent claude
multi-term --team codex --worker claude --workers 2 -s review
multi-term -s review
```

### Optional automated teams

Choose **Automated** in **New team**, or run `multi-term --team codex --worker claude --managed -s plan`, to send one task to a manager that can delegate it. In this mode each tab shows a transcript. Press **Enter** to send, **Shift+Enter** for another line and **Ctrl+Shift+L** to open **Team map**. Select a worker for a direct follow-up. **Ctrl+C** or the stop button interrupts the current round.

Automated teams start read-only. **Edit files** or `--allow-edits` enables the automated runner with worker write access in the same project. The manager stays read-only. Use trusted projects and CLI configurations. A submitted brief can use up to two CLI turns per worker and two manager turns, including one exchange of peer notes and a final summary. Each turn has a 30-minute limit. Provider charges may apply.

**Ctrl+Shift+B** detaches a named session. Reconnect with `multi-term -s NAME` to keep the same threads and work in progress. The default session for `--agent claude` is `claude`, and for `--team codex` it is `team-codex`. An existing session always reopens as it was. Use another name or the in-app launcher for a new team. Ending the session or rebooting clears the in-memory team. Each CLI may keep its own history.

## Everyday controls

Hover over a top tab to [preview the visible terminals](docs/previews.png). Click a preview to switch to it. You can adjust the delay or turn previews off in Preferences.

Hover over a tab and click **×**, middle-click it or choose **Close tab** from its right-click menu. Multi Term asks before closing a busy tab or a group of split panes. **Ctrl+Shift+W** ends just the focused terminal.

Press **F1** to search commands and see the current shortcuts. Open **Keyboard shortcuts** there to change bindings.

| Action | Default shortcut |
| --- | --- |
| Show all terminals | Ctrl+Shift+O |
| Agent launcher · Team map | Ctrl+Shift+L |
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

## Command line

`multi-term COMMAND` controls a running session. Everything in the window is available to scripts and agents.

```sh
multi-term ls                                 # Tabs, panes and what runs in them
pane=$(multi-term split --below --no-focus)   # Prints the new pane's ID
multi-term send -p "$pane" --enter 'cargo test'
multi-term wait "$pane" --for idle && multi-term capture -p "$pane"
multi-term run --wait -- make check           # Exits with the program's status
multi-term do overview                        # Any command from the palette
multi-term config set theme graphite
```

`multi-term ui` lists every element on screen. `ui click`, `hover`, `drag`, `scroll`, `drop`, `key` and `type` operate them, including in dialogs and floating windows. Moving or resizing a window itself stays with the compositor.

Run `multi-term help` for all commands and `multi-term COMMAND --help` for one. Add `--json` for complete replies and `-s NAME` to choose a session. Inside a session, commands default to that session and pane. Commands refuse to end a running program without `--force`.

An [agent skill](share/skill/multi-term/SKILL.md) is included. `multi-term skill setup` installs it for the Codex, Claude Code and Antigravity CLIs you use. `multi-term skill remove` takes it out again.

Sessions listen on a socket in `$XDG_RUNTIME_DIR/multi-term`, which only your user account can open. Any program you run as that user can control your sessions, much as with tmux.

## Appearance and input

**Ctrl+,** opens [Preferences](docs/preferences.png). The System theme follows the current Omarchy palette when available. Choose **Graphite** for the look in the demo. You can also edit `~/.config/multi-term/config.toml` while the app runs.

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

Shortcut overrides live in `~/.config/multi-term/keys.toml`. An omitted shortcut keeps its default action. See the [full list of actions](src/bindings.rs).

```toml
ctrl-shift-n = "new-tab"
f1 = "passthrough"   # Let the running program handle F1
```

For optional prompt navigation, source the matching file at the end of your shell startup file. Installation leaves your shell configuration alone.

```sh
# Bash, in ~/.bashrc
source "$HOME/.local/share/multi-term/shell-integration/multi-term.bash"

# Zsh, in ~/.zshrc
source "$HOME/.local/share/multi-term/shell-integration/multi-term.zsh"
```

With prompt marks enabled, **Ctrl+Shift+Up/Down** walks between prompts and **Ctrl+Shift+X** selects command output.

## Build and install

Use a current stable Rust toolchain, a C toolchain, Make and pkg-config. The Linux backend uses Wayland or X11, XKB, fontconfig and a GPU driver with Vulkan support. The patched [Linux platform](vendor/gpui_platform_linux/README.md), [terminal](vendor/alacritty_terminal/README.md) and [parser](vendor/vte/README.md) are included.

```sh
bin/build                 # Locked release build
target/release/multi-term --help
make install              # Installs under ~/.local by default
make uninstall            # Removes installed files, preserves preferences and layouts
```

Use `PREFIX` for another install location. The configuration and state directories respect `XDG_CONFIG_HOME` and `XDG_STATE_HOME`.

## Tests

Run `bin/test` for the application tests. The `--terminal`, `--platform`, `--shell` and `--install` groups check the terminal engine, Linux backend, prompt integration and installer. `bin/test --wayland` exercises the release build inside a private headless Sway session. It includes window, keyboard, pointer, text-input and command-line tests. See [the test harness](tests/wayland/harness.py) for the isolation checks and dependencies. Use `bin/test-endurance --help` for longer session tests.
