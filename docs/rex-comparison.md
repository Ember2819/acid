# Multi Term and Rex

Comparison against the Rex documentation on December 31, 2026. Features of Rex for Mac are marked separately from server capabilities.

Multi Term already provides live split terminals, detached sessions, program status, a command palette and an agent skill. The skill and CLI let agents launch work, wait for results and read other terminals. [Rex also supports these agent workflows](https://www.superlogical.com/rex/docs/automate/agent-skill). In Multi Term, the team map adds named assignments, peer questions, reports and direct user messages. The token dashboard is a separate view of usage across the session host.

## How the workflows compare

| Workflow | Rex | Multi Term |
| --- | --- | --- |
| Find blocked work | [Activity by urgency or session on Mac](https://www.superlogical.com/rex/docs/reference/mac-actions#action-client-sidebar-activity-by-priority) | The [inbox](guide.md#activity-across-projects) combines named local and remote sessions. Filter by project, task or status and open the pane. |
| Recover a project | [Session restore](https://www.superlogical.com/rex/docs/features/session-restore) and [program resume rules](https://www.superlogical.com/rex/docs/customize/resume-rules) | [Checkpoints](guide.md#recover-after-a-restart) restore directories, splits, teams and managed conversation IDs on next launch. Shells and interactive CLIs start fresh. |
| Use several machines | [Several connected servers](https://www.superlogical.com/rex/docs/what-is-rex) | [Machines](guide.md#lan-and-tailnet-machines) discovers personal Multi Term servers over Tailscale. Pair once for direct access or enter an SSH host manually. Sessions open in their own windows. |
| Automate work | [Lua events](https://www.superlogical.com/rex/docs/automate/lua-events), [interactive actions](https://www.superlogical.com/rex/docs/customize/custom-ui) and [API discovery](https://www.superlogical.com/rex/docs/automate/server-api) | [Event rules](guide.md#event-rules) invoke local programs with pane and session details. The CLI supports JSON and wait commands. The window protocol is internal. |

Rex restores supported programs individually. Its docs describe Claude Code resuming with a hook and trust rule. Support varies by CLI. A restored conversation and a still-running shell have different guarantees.

## Other differences

* Rex for Mac has [Undo Close, Quick Terminal and path previews](https://www.superlogical.com/rex/docs/reference/mac-actions). Multi Term supports tab previews, pop-out windows and layout previews.
* Rex supports [multi-key sequences](https://www.superlogical.com/rex/docs/customize/key-sequences) and [user-defined key modes](https://www.superlogical.com/rex/docs/customize/key-modes). Multi Term supports rebinding individual shortcuts and has a built-in copy mode.
* Rex has [Mac, iOS and Windows clients](https://www.superlogical.com/rex/docs/what-is-rex), [Tailscale options](https://www.superlogical.com/rex/docs/linux/remote-access) and [shared and login server modes](https://www.superlogical.com/rex/docs/linux/server-modes). Multi Term targets Linux and uses a personal server over a local socket, a paired Tailscale connection or SSH.

## Worker isolation

Multi Term offers [one Git worktree per worker](guide.md#isolate-and-review-worker-changes) with a report, diff and confirmation before applying changes. The usage dashboard still measures the whole host. Per-task costs would require a reliable link between provider response IDs and assignments.
