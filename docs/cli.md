# Command line

[Guide](guide.md) · [Teams](agents.md) · [CLI](cli.md) · [Servers](server.md) · [Settings](settings.md)

Use `acid --help` for launch options, `acid team --help` for session commands and `acid ctl help` for local desktop controls.

## Dispatch and replies

Send one task with `acid team send`. Use `dispatch` to queue different tasks together. In a team terminal, run

```sh
acid team
acid team dispatch - <<'JSON'
[
  {"to":"Worker 1","title":"Check parsing","text":"Review src/parser.rs and report edge cases."},
  {"to":"Worker 2","title":"Check tests","text":"Run the tests and report failures. Leave source files alone."}
]
JSON
acid team feed
```

Use one to four distinct recipients. Acid resolves names and pane numbers, checks the messages and checks all inboxes before sending. An invalid assignment rejects the entire batch. A queued task can wait for a turn, draft or permission prompt. It has no guarantee of completion.

The MCP tool is `team_dispatch` with an `assignments` array. For a question that blocks your work, use `team_ask`. Otherwise continue working or end your turn. The reply arrives automatically. Use `team_post` to share a finding without starting another turn.

## Desktop controls

The local desktop exposes named controls through `acid ctl`. Run these from a pane in the intended session, or pass `-s NAME` to select one. Discover the current controls before clicking them.

```sh
acid ctl ls --json
acid ctl split --below --ratio 0.3 --no-focus
acid ctl actions
acid ctl do commands
acid ctl ui --json
acid ctl ui key escape
```

`acid ctl help find` covers scrollback search. `acid ctl help layout` lists layout operations. Add `--json` for scripts. The local desktop socket is available to processes running as the same Linux user. It can inspect terminal contents, send input and change settings. Treat access as shell access. Remote and headless sessions use the session commands below.

## Agent skill and commands

```sh
acid skill install
```

The skill teaches agents outside a team to use your other terminals: run a dev server in a tab you can see, wait for its output, read a log, or hand work to another agent. It is written to `~/.claude/skills` and `~/.agents/skills`. Updates of Acid keep it current, and `acid skill remove` deletes it. You can also press **S** in **Agents** on the host that runs the session. Onboarding installs locally. It respects an absolute `CLAUDE_CONFIG_DIR` and leaves unrelated skills named `acid` intact.

You can also use these commands in scripts.

```sh
acid ls
acid run --name dev -- npm run dev
acid wait dev --text "ready in" --timeout 1m
acid read dev -n 100
acid team ask Reviewer "Is the parser change safe?"
```

The portable terminal commands restrict what an agent can type or close. These checks do not isolate processes running as the same user. See [security](../SECURITY.md).

## Event rules

Rules run on the machine that owns the session, even while detached. To enable them, create `~/.config/multi-term/automations.toml` there. For example, on a desktop with `notify-send` and a notification service, this rule sends a notification when an agent needs your input.

```toml
[[on]]
event = "blocked"
run = ["/usr/bin/notify-send", "Acid", "An agent needs your attention"]
```

Run `acid automations check` to validate the file. Named sessions reload rules on changes. Add `session = "review"` to restrict a rule. Events are `blocked`, `failed`, `reported`, `complete`, `working`, `command_succeeded`, `command_failed` and `restored`. The two command events require [shell integration](settings.md#shell-integration) that reports exit codes.

Use an absolute executable path and separate arguments. The host runs each rule as your user from the pane's working directory with a 60-second timeout. It sets `MULTI_TERM_EVENT`, `MULTI_TERM_SESSION`, `MULTI_TERM_PANE`, `MULTI_TERM_SOCKET` and `MULTI_TERM_EXIT_CODE` (empty for non-command events). Output is discarded. A hook can write results to a file or call the CLI. Avoid triggering the same event recursively. Only configure programs you trust.
