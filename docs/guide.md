# Getting started

Run your coding agents together in one terminal. Start with a shell, give a team a task, then come back to the same project later.

## Install Acid

**Mac** · [Download Acid for Apple silicon](https://github.com/Ember2819/acid/releases/latest/download/Acid-macOS-arm64.zip) on macOS 14 or later. Unzip the download and drag **Acid.app** to **Applications**. The build is ad hoc signed and unnotarized. Follow the [Mac guide](macos.md#install) for first launch and to add `acid` to your shell.

**Linux** · On x86-64 with glibc 2.39 or newer, Vulkan and either Wayland or X11, run the installer and start Acid.

```sh
curl -fsSL https://github.com/Ember2819/acid/releases/latest/download/install-desktop.sh | sh
~/.local/bin/acid
```

The examples below assume `~/.local/bin` is on your `PATH`. For other setups, see [building from source](#build-and-install) or [setting up a remote server](server.md).

## First run

1. Open Acid without arguments. Choose a [theme](settings.md) with the arrow keys. Press **Tab** if you prefer tabs on the left.
2. Press **Enter** to [check your agents](setup.png). Install and sign in to each CLI separately. The optional Acid skill teaches agents how to exchange messages and work with terminals.
3. Open a shell and use **Ctrl+Shift+L** to launch an agent in the current directory. Press **F1** whenever you need a command.

**Esc** skips setup. Choose **F1 → Welcome to Acid** to run it again. A named session, command or remote connection skips setup. If `main` is running, Acid opens setup separately to preserve your shells.

![Acid showing a project with tests, a server and a Git diff](workspace.png)

## Start your first team

With Codex and Claude Code signed in, open a Git repository with at least one commit. Start a manager and two workers in a named session.

```sh
acid --team codex --worker claude --worker codex --worktrees --managed -s review
```

1. Open **Tasks** in the team panel, or press **Ctrl+Shift+L** and then **T**.
2. Try “Find one slow operation and one missing test. Give each worker one investigation and ask for file paths.”
3. Check the assignments. Choose **Approve plan** to start the workers. Planning and execution can both incur provider charges.

This example runs read-only batch jobs. To let workers edit their own checkouts, start a new session with `--allow-edits` in place of `--managed`. Press **Ctrl+Shift+Z** to [review changes](review.md) before applying them.

## Keep your workspace

Press **Ctrl+Alt+P** and choose **Pin this session** to keep the layout and roster. To leave work running, detach with **Ctrl+Shift+B**. Reconnect to the example with `acid -s review`.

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
| Diagnose an agent or connection | [Troubleshooting](troubleshooting.md) |

## Everyday controls

Use **Ctrl+Shift+T** for a new tab, **Ctrl+Shift+D** to split right and **Ctrl+Shift+O** for an overview. See [all keyboard shortcuts](shortcuts.md).

## Build and install

On Apple silicon, follow the [macOS guide](macos.md) for the app download, Command shortcuts, CLI setup and source build.

### Linux

On Debian or Ubuntu, install `libxcb1`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libfontconfig1` and a Vulkan driver. To install offline, extract the [desktop archive](https://github.com/Ember2819/acid/releases/latest) in an empty directory and run `sh install.sh`. The installer checks the executable before replacing an existing copy. Set `PREFIX` to an absolute directory to change the destination.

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
