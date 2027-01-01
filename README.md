<img src="assets/icon.svg" width="52" height="52" alt="">

# Acid

A native terminal for coding agents on Linux and macOS. Approve a plan, run workers in separate Git worktrees and test the changes you want to keep.

[Website](https://olenthompson.me/acid/) · [Guide](docs/guide.md) · [Agent teams](docs/agents.md) · [CLI](docs/cli.md) · [Servers](docs/server.md) · [Releases](https://github.com/Ember2819/acid/releases)

![Acid workspace with tests, a development server and a Git diff](docs/workspace.png)

## Install

**macOS 14+ · Apple silicon** — [Download Acid for Mac](https://github.com/Ember2819/acid/releases/latest/download/Acid-macOS-arm64.zip), unzip it and drag **Acid.app** to **Applications**. This build is ad hoc signed and unnotarized. See the [Mac guide](docs/macos.md) for first launch, shortcuts and CLI setup.

**Linux · x86-64** — Requires glibc 2.39+, Vulkan and Wayland or X11. Use the [desktop archive](https://github.com/Ember2819/acid/releases/latest/download/acid-desktop-linux-x86_64.tar.gz) or run

```sh
curl -fsSL https://github.com/Ember2819/acid/releases/latest/download/install-desktop.sh | sh
~/.local/bin/acid
```

First launch lets you pick a theme, check detected agents and install the Acid skill. Use `acid doctor` to check your setup. [Build from source or uninstall](docs/guide.md#build-and-install).

## Start a team

In a Git repository with at least one commit, try

```sh
acid --team codex --worker claude --worker codex --worktrees --allow-edits -s review
```

Open **Tasks**, describe a goal and approve the proposed plan. Press **Ctrl+Shift+Z** to [review the patch](docs/agents.md#isolate-and-review-worker-changes). This example lets workers edit their own checkouts. Use `--managed` in place of `--allow-edits` for read-only work.

Acid uses your installed CLIs and their existing sign-ins. [Supported agents](docs/agents.md) include Codex, Claude Code, OpenCode, Copilot, Pi, Antigravity, Grok Build and Factory Droid.

| Open | Shortcut |
| --- | --- |
| Commands | **F1** |
| Agents or team map | **Ctrl+Shift+L** |
| Activity inbox | **Ctrl+Shift+N** |
| [Projects](docs/sessions.md#projects) | **Ctrl+Alt+P** |
| Reopen terminal | **Ctrl+Alt+U** |

[Contributing](CONTRIBUTING.md) · [Design](docs/design.md) · [Security](SECURITY.md) · [MIT](LICENSE) · [Third-party notices](THIRD_PARTY.md)
