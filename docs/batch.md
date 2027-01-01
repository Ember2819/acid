# Batch jobs

[Guide](guide.md) · [Teams](agents.md) · [CLI](cli.md) · [Servers](server.md) · [Settings](settings.md)

For a scripted plan with dependencies, use a Codex or Claude Code team with **CLI + batch** in the builder. The interactive terminals still belong to the native CLIs. Open [Tasks](agents.md#tasks) to propose and approve a plan, or use the commands below from a separate shell.

```sh
acid --team codex --workers 3 --managed --worktrees -s review
```

In another shell on the host, use the pane number from `ls`. In a fresh team the manager is pane 1.

```sh
acid ls -s review
acid team run -s review 1 "/plan Review the parser and renderer in parallel"
acid team result -s review 1
acid team run -s review 1 "/history"
```

Read the proposed assignments in `team result` and run `acid team run -s review 1 "/approve NUMBER"` with the displayed plan number. A stale approval fails. A plain brief without `/plan` starts work immediately for scripts.

The command returns once the job starts. Read reports with `team result ID`. To cancel, use **Stop batch** in the panel or `acid team stop -s review 1`. **Ctrl+C** in a terminal goes to its live program. A worker ID targets a separate direct job on that worker. Native prompts and batch jobs use independent conversation histories. Avoid simultaneous edits in the same checkout.

`--managed` selects a read-only sandbox for Codex and read tools for Claude Code. `--allow-edits` keeps the manager read-only and lets interactive workers use their normal CLI permissions. The batch limits below apply only to batch jobs.

## What runs

- The read-only manager assigns work to the roster you chose. Acid validates the plan before starting any workers. Independent tasks run concurrently. A task starts as soon as its prerequisites succeed.
- A worker can request one independent consultation before handing off its work. The selected teammate’s provider starts a separate read-only conversation in the requesting worker’s folder. The worker receives its answer before dependent tasks can start.
- Workers can send follow-up questions to assigned or idle teammates. The host batches replies by recipient into bounded read-only rounds. The manager gets the reports, addenda and outstanding issues. Each provider call can incur charges.
- **Worker edits** or `--allow-edits` enables worker edits. Use **Git worktrees** or `--worktrees` for isolation. In editable worktree mode the host transfers prerequisite changes into the dependent checkout, including new files and uncommitted edits. Divergent edits to the same file, stale snapshots and unsupported changes stop the handoff. The primary checkout waits for your approval. A dependent’s review is a combined patch, so inspect it before applying overlapping changes separately. In shared-folder mode every worker sees the same files.

## Batch manager commands

Pass these as the text argument to `acid team run -s review 1 "/help"`. A slash command typed inside an interactive agent goes to that provider.

| Command | Effect |
| --- | --- |
| `/plan TEXT` · `/approve NUMBER` | Propose a plan and start only the reviewed version. |
| `/discard` | Drop a paused plan and leave the files alone. |
| `/queue Add regression tests` | Save a brief without starting it. Use `/queue` to list up to eight entries and `/unqueue 2` to remove one. |
| `/next` | Start the first queued brief when the team is idle and the current plan is complete. |
| `/retry use staging` | Supply an optional answer, reuse completed reports and resume unfinished work. |
| `/history` | Show summaries of up to eight previous plans for this team. |
| `/remember Use the staging API` | Append a note shared with managed agents in this project directory on this host. |
| `/memory` · `/forget all` | Read or clear saved project notes. Existing conversations can retain earlier context. |
| `/limits turns=16 rounds=3 retries=1 minutes=30` | Set one or more limits. Use `/limits` alone to inspect them. |
| `/help` | List local controls. |

Limits shown above are the defaults. A turn is a provider invocation, including a retry, consultation or summary. The team shares the call limit per submission. Approving a proposal carries the planning call forward. One call is reserved for the manager’s summary. A manual retry starts a fresh budget. These controls do not cap dollar spend. Set `rounds=0` to disable peer exchanges and consultations. Read-only turns may automatically retry a temporary outage or start a fresh conversation after exhausting context. Editing turns require manual retry.

When a worker needs input, run `acid team run -s review 1 "/retry use staging"` with your answer. Other branches can continue while a dependency is blocked. A retry may repeat partial edits, so inspect unfinished work first. A new immediate manager brief can replace a stopped retry plan. Approve or discard a pending proposal first. Use `/queue` to keep it.

**Ctrl+Shift+B** detaches a named session. Reopen with `acid -s review`. If the host restarts, use [session recovery](sessions.md#recover-after-a-restart). Recovery never submits work automatically.
