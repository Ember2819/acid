# Changelog

## [0.3.0](https://github.com/Ember2819/acid/releases/tag/v0.3.0) · 2027-01-01

- Acid now runs on Apple silicon Macs with macOS 14 or later. The app includes the CLI and session server, native menus, Command shortcuts and Dock support. This first Mac build is ad hoc signed and unnotarized.
- Linux and macOS now run SSH activity checks, Tailscale discovery and automation hooks without requiring GNU `timeout`.
- Protocol 9 is unchanged. Existing 0.2.x servers remain compatible.

## [0.2.1](https://github.com/Ember2819/acid/releases/tag/v0.2.1) · 2026-12-31

- The new Melt logo appears in the desktop launcher, onboarding, command palette and agent launcher. Inside Acid, the mark follows your theme.
- The remote protocol stays at version 9. Existing 0.2.0 servers remain compatible.

## [0.2.0](https://github.com/Ember2819/acid/releases/tag/v0.2.0) · 2026-12-31

- Install a prebuilt x86-64 desktop and check the setup with `acid doctor`. Pick a theme, tab position and optional skill on first launch.
- Use Grok Build and Factory Droid in interactive teams. Assign independent tasks together with `acid team dispatch` or `team_dispatch`.
- Control a local desktop from scripts with `acid ctl`, including named actions, split placement, search and layouts. Adapted from [#1](https://github.com/Ember2819/acid/pull/1).
- Find questions and failures in the activity inbox. Popup highlights now span the full usable row without an overlapping scrollbar.
- Multi Term is now **Acid**. The desktop, server, agent skill and team MCP server use the new name. The installers keep the previous command names for scripts and existing services.
- Type directly into the native CLI in every team tab. Open a member with Enter on the team map.
- Read shared updates, track tasks and coordinate advisory file claims in a collapsible team panel.
- Keep batch jobs separate with `acid team run ID TEXT`, `team result ID` and `team stop ID`.
- Save explicit project notes, add workers between runs and recover unfinished plans after interruption.
- Ask teammates for independent checks, exchange bounded peer replies and transfer prerequisite changes between editable worktrees.
- Limit calls, peer rounds, automatic read-only retries and time per call. Pass `/help` as the batch brief for a list of commands.
- Share native folder trust decisions during Codex and Claude Code startup. Use **Auto-approve** or `--auto-approve` for per-team Codex worker folder trust.
- Browse skills and MCP servers on the selected terminal’s host with **Ctrl+Alt+S**. Enable or disable entries in Codex user settings after confirmation.
- Upgrade both the desktop and server. Protocol 9 adds the new provider identifiers and requires matching builds.

## [0.1.0](https://github.com/Ember2819/acid/releases/tag/v0.1.0) · 2026-12-31

First packaged Linux server release. Use the desktop from this tag for protocol version 4.

- Install a portable x86-64 or ARM64 server from a private release or a one-hour link copied from Machines.
- Pair personal Tailscale devices, resume remote terminals and revoke clients from the host. Local sockets and explicit SSH destinations remain available.
- Open an activity inbox across machines, inspect agent usage and restore named sessions after an interruption.
- Coordinate agent teams through messages, dependency-aware assignments, reports and selective retries.
- Isolate workers in Git worktrees, inspect their patches and confirm changes before applying them.
- Use live previews, detachable sessions, configurable shortcuts, optional prompt integration and a bundled agent skill.
