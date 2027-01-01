<img src="assets/icon.svg" width="56" height="56" alt="">

# Acid

A Linux terminal multiplexer for working with coding agents. Run a team in separate Git worktrees, see who needs an answer, and review each worker’s patch before applying it. Or use it as a keyboard-driven terminal with live previews, splits and detachable sessions.

[User guide](docs/guide.md) · [Design principles](docs/design.md) · [Server setup](docs/server.md) · [9-second demo](docs/multi-term.mp4) · [Releases](https://github.com/Ember2819/acid/releases) · [Contribute](CONTRIBUTING.md)

![Acid with a test runner, development server and Git changes in an example workspace](docs/workspace.png)

## Install the desktop

Build on Linux with stable Rust, a C toolchain, Make and pkg-config. The native GPUI desktop uses Wayland or X11, XKB, fontconfig and a Vulkan-capable driver.

```sh
git clone https://github.com/Ember2819/acid.git
cd acid
make install
~/.local/bin/acid
```

On [first launch](docs/guide.md#first-run), pick a theme and tab position, then choose whether to install the Acid skill for local agents. You can revisit setup from **F1 → Welcome to Acid**.

Try `acid --ephemeral -t 6 -o` to explore a fresh window. Use the arrow keys to choose a terminal, **Space** to enlarge it and **Enter** to open its tab. [Build options and uninstall](docs/guide.md#build-and-install).

**Upgrading from Multi Term** — Run `make install` from the same checkout. Use `acid` for the desktop and `acid-server` for the headless server. Existing commands, settings, named sessions and machine pairings continue to work. Windows already running keep their previous version until their sessions end.

## Install a remote server

On a Linux x86-64 or ARM64 machine with [GitHub CLI](https://cli.github.com/) signed in to this repository, run one command.

```sh
gh release download -R Ember2819/acid -p install-server.sh -O - | sh
```

**Without a GitHub login**, choose **Ctrl+Shift+N → Machines → Copy install command** on a desktop sharing the [release bundles](docs/server.md#install-over-your-tailnet). Paste the command on your other machine. The installer verifies its download, installs under `~/.local` and starts a user service when Tailscale and systemd are available. No root access, SSH or port forwarding required.

Select **Pair** on the desktop, compare the code and approve on the host. Approval grants shell access as your account. See [server setup](docs/server.md) for requirements, offline installation, upgrades and revocation.

## Work with agents

Press **Ctrl+Shift+L**, **T**, then **Enter** to open a team. Type directly in the manager’s native CLI. Each worker has its own terminal, keyboard shortcuts, approval prompts and history. The [team panel](docs/guide.md#teams) shows assignments, file claims and shared updates.

Codex and Claude Code workers can reuse a folder decision from the first instance of their CLI. In a trusted project, choose **Auto-approve** in **New team** or pass `--auto-approve` to [trust Codex worker folders](docs/guide.md#teams) at launch. Command and edit approvals stay with the CLI.

![Acid’s activity inbox showing a permission request and a running task from offline sample agents](docs/activity-inbox.png)

Open **Ctrl+Shift+L** in a project to start Codex, Claude Code, OpenCode, Copilot, Pi or Antigravity. Install and sign in to the CLIs you want on the machine running the session. A regular terminal session needs no provider account.

```sh
acid --team codex --worker claude --worker codex --worktrees -s review
```

This starts linked CLI terminals in a Git repository with at least one commit. Each worker gets a separate checkout. Give the manager a goal and follow the conversation in **Team map**. The optional [task runner](docs/guide.md#automated-task-runner) supports dependencies, parallel assignments and selective retries with Codex and Claude Code.

| Shortcut | What opens |
| --- | --- |
| **Ctrl+Shift+O** | [Live overview](docs/team-overview.png) of tabs and teams |
| **Ctrl+Shift+L** | [Agent launcher and team map](docs/team-map.png) |
| **Ctrl+Alt+S** | [Skills and MCP servers](docs/guide.md#skills-and-mcp-servers) for the selected agent |
| **Ctrl+Shift+N** | [Activity inbox](docs/activity-inbox.png) across local and remote projects |
| **Ctrl+Shift+Z** | [Worker report and Git diff](docs/worker-review.png) |
| **Ctrl+Shift+U** | [Token usage by agent, model and project](docs/token-usage.png) |
| **Ctrl+Shift+P** | Command palette |

[Agent skill and CLI](docs/guide.md#agent-skill-and-commands) · [Session recovery](docs/guide.md#recover-after-a-restart) · [Event rules](docs/guide.md#event-rules) · [Theme and keys](docs/guide.md#appearance-and-input)

## Project

Acid is written in Rust with GPUI and Alacritty’s terminal engine. The [headless backend](docs/backend.md) owns sessions, agent jobs and terminal state. The desktop can embed it or attach from another machine. Use matching desktop and server releases while the protocol evolves.

Read the [contributing guide](CONTRIBUTING.md), [security policy](SECURITY.md) and [changelog](CHANGELOG.md). Acid’s own code is [MIT licensed](LICENSE). [Third-party components](THIRD_PARTY.md) retain their original licenses.
