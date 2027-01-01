<img src="assets/icon.svg" width="52" height="52" alt="">

# Acid

A native terminal for coding agents. Give each worker a Git worktree, follow the conversation across terminals, and review each patch before applying it.

[Website](https://olenthompson.me/acid/) · [Guide](docs/guide.md) · [Agent teams](docs/agents.md) · [CLI](docs/cli.md) · [Servers](docs/server.md) · [Releases](https://github.com/Ember2819/acid/releases)

![Acid workspace with tests, a development server and a Git diff](docs/workspace.png)

## Install

[macOS preview](docs/macos.md) for Apple silicon on macOS 14 or later.

On x86-64 Linux with glibc 2.39+, Wayland or X11, and Vulkan, use the [desktop release](https://github.com/Ember2819/acid/releases/latest). With GitHub CLI signed in, run

```sh
gh release download -R Ember2819/acid -p install-desktop.sh -O - | sh
~/.local/bin/acid
```

First launch lets you pick a theme, check detected agents and install the Acid skill. Use `acid doctor` to check your setup. [Build from source or uninstall](docs/guide.md#build-and-install).

## Start a team

In a Git repository with at least one commit, try

```sh
acid --team codex --worker claude --worker opencode --worktrees -s review
```

Acid uses your installed CLIs and their existing sign-ins. [Supported agents](docs/agents.md) include Codex, Claude Code, OpenCode, Copilot, Pi, Antigravity, Grok Build and Factory Droid.

| Open | Shortcut |
| --- | --- |
| Commands | **F1** |
| Agents or team map | **Ctrl+Shift+L** |
| Activity inbox | **Ctrl+Shift+N** |
| Review worker changes | **Ctrl+Shift+Z** |

[Contributing](CONTRIBUTING.md) · [Design](docs/design.md) · [Security](SECURITY.md) · [MIT](LICENSE) · [Third-party notices](THIRD_PARTY.md)
