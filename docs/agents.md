# Agent teams

[Guide](guide.md) · [Teams](agents.md) · [CLI](cli.md) · [Servers](server.md) · [Settings](settings.md)

Press **Ctrl+Shift+L** or right-click **+** to open the [launcher](agents.png). Each tab runs a native CLI in your project directory. Exit the CLI to return to the shell.

| Agents | How they communicate |
| --- | --- |
| Codex, Claude Code | Team tools, shell commands and optional [batch jobs](batch.md) |
| OpenCode, Copilot, Pi, Antigravity (`agy`) | Team tools and shell commands |
| [Grok Build](https://docs.grok.com/build/overview) (`grok`), [Factory Droid](https://docs.factory.com/droid-cli/quickstart) (`droid`) | Shared Acid skill and `acid team` shell commands |

Install each CLI separately and sign in using its own setup. Run `acid doctor` to check what Acid sees on your PATH. On a remote host, install the tools there. The [Grok](https://docs.grok.com/build/agents-window/skills) and [Droid](https://docs.factory.com/harness/skills) integrations use the shared skill directory. Run `acid skill install` if you skipped that step.

## Teams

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

Give the manager a task. It can brief its workers, they can ask each other questions, and their reports come back to it. By default a message waits until the recipient is idle. Acid holds it while you have an unsent draft or a permission prompt. If a worker stops without reporting back, its manager is told. Each message starts a turn that your provider may charge for. After 100 messages without a prompt from you, delivery pauses.

Every tab runs the provider’s interactive CLI. Click a tab or a member in the [team panel](project-workspace.png) to type directly into that terminal. The panel button in the toolbar gives the full width back to the terminal. Narrow windows and split panes keep the panel hidden.

Press **Ctrl+Shift+L** in a team to open the [team map](team-map.png). Select a worker to read its messages, or the manager to see all exchanges. **Enter** opens the selected terminal. **F** switches between messages and the shared feed. **Page Up** and **Page Down** scroll. **Ctrl+C** interrupts the selected agent. **Add a worker** expands the team to four workers and posts a quiet update. In a wide window the **+** beside the project name opens the worker picker.

### Tasks

Click **Tasks** in the team panel, press **T** in the team map or use **F1 → Team tasks and project notes**. Ask for an outcome, such as “Fix the empty search state, add a regression test and have another worker review the patch.”

- **Native team** sends your brief to the interactive manager. **Allow one hire** lets that manager use `team_hire` once to start another worker, up to four. You can revoke permission before use. It expires on recovery.
- **CLI + batch** uses Codex or Claude Code to propose a [plan](batch.md). Read each assignment and its prerequisites, then choose **Approve plan** or press **Ctrl+Enter**. Planning uses a manager call. Workers wait for approval. **Discard plan** clears the proposal.
- Follow the owner, dependencies and blockers in the sidebar. Check the map for delivery status, unanswered questions and long waits. To resume a blocked batch, type an answer and choose **Retry unfinished**. Check partially edited files before retrying.

Enter `/remember Run pnpm test before handoff` to share a project convention across sessions. Read notes with `/memory` or clear them with `/forget all`. The host includes notes in managed work and the interactive team feed. Keep secrets out of them.

Use **P** in **New team** to save a named preset or load a roster. Check the CLI, worktree and editing options before launching. Presets omit folder trust. The builder saves them in `teams.json` in the Acid config directory.

### Team updates and file claims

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

Supported tool integrations use command-line options and environment variables for the current session. Launching a team leaves CLI configuration files unchanged. It starts the program on your `PATH`, so shell aliases for it don't apply. OpenCode runs with `--standalone` in a team. Standard teams use each CLI’s configured permissions.

## Isolate and review worker changes

In a project with at least one Git commit, open **New team** and choose **Git worktrees** (or press **W**). The manager stays in the original checkout. Each worker gets a new branch and folder at the current commit. Your uncommitted edits stay in the original checkout. This works for both live terminals and the task runner. **Shared folder** remains the default.

```sh
acid --team codex --worker claude --worker codex --worktrees -s review
```

Press **Ctrl+Shift+Z** or select **Review** in the team map. A **!** marks a path another worker also changed. Review both patches before applying either. A dependent worker’s changes can include its prerequisites.

![Side-by-side review of a search function in an example project](worker-review.png)

| Action | Shortcut |
| --- | --- |
| Switch worker · Reload | **Tab** · **R** |
| Previous or next file · Move through code | **[** or **]** · Arrow keys |
| Switch between split and unified diff | **D** |
| Include or exclude the file · Toggle a hunk | **F** · **Space** |
| Comment on a line and send it to the worker | **C**, then **Enter** |
| Apply selected changes to the original checkout | **Ctrl+Enter**, then confirm |

Changes start selected. New, deleted and mode-changing files stay together. Acid checks the worker’s patch again before applying it and leaves the result unstaged. A comment includes the path and line and can start a paid turn.

**Local worktrees** also offer these actions.

- **T · Run tests** checks out the starting commit plus your selection in a temporary folder. Confirm the detected Cargo, npm, Go, pytest or Make command. It runs under your account with a five-minute timeout. Only test trusted code. The copy excludes Git metadata and ignored dependencies. Acid does no dependency installation.
- **B · Commit** takes a title and creates an `acid/review-…` branch from the worker’s starting commit. Both live checkouts and indexes stay in place.
- **P · Draft PR** asks separately before pushing that branch to `origin` and using the signed-in GitHub CLI to open a draft. A failed PR request can leave the branch on GitHub.

The comparison includes commits, staged changes, working files and new non-ignored files. Use Git directly for binary files, submodules, non-UTF-8 content and diffs over 2 MiB. Worktrees share Git metadata and the same OS account.

Worker directories and branches normally survive closing. Use `git worktree list` to find them. **F1 → Toggle cleanup of merged worktrees on worker close** enables cleanup for the current local session. Acid checks the registered path and branch, requires the worker’s tip to be merged into the source checkout and keeps trees containing edits, untracked or ignored files.

Use [dispatch](cli.md#dispatch-and-replies) to send different assignments in one call. [Desktop commands](cli.md#desktop-controls) can open the team map or move focus.

## Skills and MCP servers

Press **Ctrl+Alt+S** in a terminal or click the book in the team panel. In the agent launcher or team map, highlight a CLI or member and press **M**. The header shows the session host and project. A remote session reads files on that machine, including the selected worker’s own checkout.

![Skills, disabled states and source details in an offline example team](skills-and-mcp.png)

Use **Tab** to switch between skills and MCP servers. Select another CLI along the top or press **Alt+←** or **Alt+→**. Type to filter by name, description, path, scope or transport. Search for `disabled` to see disabled entries. **↑** and **↓** select an entry. **Enter** copies its path. **Ctrl+R** rescans the host.

Skills come from the CLI’s user, shared, project, built-in and plugin folders where applicable. Entries that point to the same file appear once. The MCP list shows configuration found on disk and identifies Acid’s team connection separately. Plugin caches can include inactive entries. A CLI can also supply tools dynamically or restrict access to project settings. Check connection and sign-in status in the native CLI.

**Install Acid skill** adds the [bundled skill](cli.md#agent-skill-and-commands) to the host. For Codex user and shared skills and user MCP servers, choose **Enable** or **Disable** (or **Ctrl+E**) and confirm. This updates the host’s Codex user settings for new sessions across projects. It leaves skill files and project settings intact. If the file has changed since you opened the list, refresh before retrying. Manage other entries in their native CLI or configuration file.

## Activity across projects

**Ctrl+Shift+N** opens the [activity inbox](activity-inbox.png). It checks named sessions on your display, local server sessions and your saved machines while open. Requests for permission or answers come first, followed by failures and worker reports. Idle terminals stay hidden until you choose **Show idle** or press **Ctrl+I** with an empty search. Saved sessions are still available for recovery. Search includes idle terminals, too. Type a project, machine, session, task or status to filter. The footer identifies the selected pane. **Enter** opens it. Use **Tab** for **Machines**. Each session opens in its own window.

```sh
acid activity
acid activity --json
```

## Token usage

**Tasks** shows usage for each batch assignment when successful provider calls report it. Dollar values come directly from the provider. Failed calls, interactive work and unreported usage can affect your bill. Configure call, retry and time limits with [`/limits`](batch.md#batch-manager-commands).

Press **Ctrl+Shift+U** to open the [token dashboard](token-usage.png) (shown with sample data). **Left** and **Right** switch between today, the last 7 or 30 days and all recorded history. **Tab** groups usage by agent, model or project. **Up** and **Down** highlight the selected row’s share of the chart. The footer shows the last plan usage and reset times reported by Claude Code and Codex.

```sh
acid stats
acid stats --period month --by project
acid stats --period today --by model --json
```

The dashboard reads usage recorded by Claude Code, Codex, OpenCode, Copilot and Pi **on the session host**, including work outside Acid. The CLI reads the machine where you run it. Subdirectories and worktrees count toward their repository. Antigravity is excluded because the reader has no supported usage source for it. A cost appears only when the CLI records it.

Total tokens include new input, cached input and output. Cached input can dominate the total, so token share is a poor proxy for cost. The dashboard refreshes every four seconds. Claude Code can revise a response as it streams, so the last response may take a minute to appear.

The host caches counts, timestamps, project and model names, log locations and deduplication data under `$XDG_STATE_HOME/multi-term/usage` (default `~/.local/state/multi-term/usage`). This preserves counts after a CLI rotates its logs. Opening the dashboard on a remote session transfers the aggregated report and plan limits to your window. The usage reader keeps no prompts or response text and makes no provider requests.
