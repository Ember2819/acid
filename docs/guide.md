# Acid guide

[Guide](guide.md) · [Teams](agents.md) · [CLI](cli.md) · [Servers](server.md) · [Settings](settings.md)

## First run

Launch **Acid** without arguments to open [Welcome](welcome.png). Choose a theme with the arrow keys and press **Tab** to move the tabs to the left. Press **Enter** to [check agent availability](setup.png). The optional Acid skill lets them send messages and use your other terminals.

**Esc** skips setup. **F1 → Welcome to Acid** opens it again. Starting a command, a named session or a remote connection skips setup. If `main` is already running, Acid opens setup separately to preserve the existing shells.

Run `acid doctor` to check CLI discovery, display, settings and skill status without starting an agent. Use `acid skill status` for the exact locations.

## Pick a workflow

| Goal | Start here |
| --- | --- |
| Divide a task and review the result | [Start a team](agents.md#teams) |
| Send tasks to several workers | [Dispatch and replies](cli.md#dispatch-and-replies) |
| Script a layout or inspect a running window | [Desktop controls](cli.md#desktop-controls) |
| Restore a workspace or connect over SSH | [Sessions](sessions.md) |
| Set up a remote machine | [Server installation](server.md) |
| Customize themes, shortcuts and shell integration | [Settings](settings.md) |
| Run a plan with dependencies | [Batch jobs](batch.md) |

## Everyday controls

Hover over a top tab to [preview the visible terminals](previews.png). Click a preview to switch to it. You can adjust the delay or turn previews off in Preferences.

Hover over a tab and click **×**, middle-click it or choose **Close tab** from its right-click menu. Acid asks before closing a busy tab or a group of split panes. **Ctrl+Shift+W** ends just the focused terminal.

Press **F1** to search commands and see the current shortcuts. Open **Keyboard shortcuts** there to change bindings.

| Action | Default shortcut |
| --- | --- |
| [Projects](sessions.md#projects) · Reopen closed terminal | Ctrl+Alt+P · Ctrl+Alt+U |
| Show all terminals | Ctrl+Shift+O |
| Agent launcher · Team map | Ctrl+Shift+L |
| [Tasks](agents.md#tasks) · Saved teams | T in the map · P in New team |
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

## Build and install

On Apple silicon, follow the [macOS guide](macos.md) for the app download, Command shortcuts, CLI setup and source build.

### Linux

For a packaged x86-64 desktop with glibc 2.39 or newer, follow the [quick start](../README.md#install). On Debian or Ubuntu, install `libxcb1`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libfontconfig1` and a Vulkan driver. To install offline, extract the [desktop archive](https://github.com/Ember2819/acid/releases/latest) in an empty directory and run `sh install.sh`. The installer checks the executable before replacing an existing copy. Set `PREFIX` to an absolute directory to change the destination.

For a source build, install stable Rust, a C toolchain, Make and pkg-config. The [CI workflow](../.github/workflows/ci.yml) lists Ubuntu libraries. A graphical session needs Wayland or X11, XKB, fontconfig and Vulkan.

```sh
git clone https://github.com/Ember2819/acid.git
cd acid
make install
~/.local/bin/acid doctor
```

Use `make server` for the headless binary alone. Run `make uninstall` from the checkout with the same prefix to remove installed files. Settings, layouts and pairings stay in place. See [contributing](../CONTRIBUTING.md) for tests.

### Upgrading from Multi Term

The desktop launcher is now **Acid**. The commands `multi-term` and `multi-term-server` remain available as aliases after installation. Window rules should match the new application ID `acid`. New terminals set `TERM_PROGRAM=acid`. The installed shell integration supports both names and its previous file paths.

Keep your existing settings, shortcuts, layouts and machine pairings in place. Acid still uses the `multi-term` configuration and state directories, the `MULTI_TERM_*` environment variables and the `multi-term-tailnet.service` user unit. An existing managed skill updates in its original folder so per-file preferences still apply. New installations use `skills/acid/SKILL.md`.
