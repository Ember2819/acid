<img src="assets/icon.svg" width="56" height="56" alt="">

# Multi Term

A Linux terminal multiplexer for working with coding agents. Run a team in separate Git worktrees, see who needs an answer, and review each worker’s patch before applying it. Or use it as a keyboard-driven terminal with live previews, splits and detachable sessions.

[User guide](docs/guide.md) · [Server setup](docs/server.md) · [9-second demo](docs/multi-term.mp4) · [Releases](https://github.com/Ember2819/multi-term/releases) · [Contribute](CONTRIBUTING.md)

![Six live terminals in the overview on Hyprland](docs/overview.png)

## Install the desktop

Build on Linux with stable Rust, a C toolchain, Make and pkg-config. The native GPUI desktop uses Wayland or X11, XKB, fontconfig and a Vulkan-capable driver.

```sh
git clone https://github.com/Ember2819/multi-term.git
cd multi-term
make install
~/.local/bin/multi-term
```

Try `multi-term --ephemeral -t 6 -o` to explore a fresh window. Use the arrow keys to choose a terminal, **Space** to enlarge it and **Enter** to open its tab. [Build options and uninstall](docs/guide.md#build-and-install).

## Install a remote server

On a Linux x86-64 or ARM64 machine with [GitHub CLI](https://cli.github.com/) signed in to this repository, run one command.

```sh
gh release download -R Ember2819/multi-term -p install-server.sh -O - | sh
```

**Without a GitHub login**, choose **Ctrl+Shift+N → Machines → Copy install command** on a desktop sharing the [release bundles](docs/server.md#install-over-your-tailnet). Paste the command on your other machine. The installer verifies its download, installs under `~/.local` and starts a user service when Tailscale and systemd are available. No root access, SSH or port forwarding required.

Select **Pair** on the desktop, compare the code and approve on the host. Approval grants shell access as your account. See [server setup](docs/server.md) for requirements, offline installation, upgrades and revocation.

## Work with agents

Open **Ctrl+Shift+L** in a project to start Codex, Claude Code, OpenCode, Copilot, Pi or Antigravity. Install and sign in to the CLIs you want on the machine running the session. A regular terminal session needs no provider account.

```sh
multi-term --team codex --worker claude --worker codex --worktrees -s review
```

This starts linked CLI terminals in a Git repository with at least one commit. Each worker gets a separate checkout. Give the manager a goal and follow the conversation in **Team map**. The optional [task runner](docs/guide.md#automated-task-runner) supports dependencies, parallel assignments and selective retries with Codex and Claude Code.

| Shortcut | What opens |
| --- | --- |
| **Ctrl+Shift+O** | [Live overview](docs/team-overview.png) of tabs and teams |
| **Ctrl+Shift+L** | [Agent launcher and team map](docs/team-map.png) |
| **Ctrl+Shift+N** | [Activity inbox](docs/activity-inbox.png) across local and remote projects |
| **Ctrl+Shift+Z** | [Worker report and Git diff](docs/worker-review.png) |
| **Ctrl+Shift+U** | [Token usage by agent, model and project](docs/token-usage.png) |
| **Ctrl+Shift+P** | Command palette |

[Agent skill and CLI](docs/guide.md#agent-skill-and-commands) · [Session recovery](docs/guide.md#recover-after-a-restart) · [Event rules](docs/guide.md#event-rules) · [Theme and keys](docs/guide.md#appearance-and-input)

## Project

Multi Term is written in Rust with GPUI and Alacritty’s terminal engine. The [headless backend](docs/backend.md) owns sessions, agent jobs and terminal state. The desktop can embed it or attach from another machine. Use matching desktop and server releases while the protocol evolves.

Read the [contributing guide](CONTRIBUTING.md), [security policy](SECURITY.md) and [changelog](CHANGELOG.md). Multi Term’s own code is [MIT licensed](LICENSE). [Third-party components](THIRD_PARTY.md) retain their original licenses.
