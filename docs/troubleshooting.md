# Troubleshooting

Start on the machine that runs your shell. These checks report display, configuration, agent discovery and skill locations without starting a model turn.

```sh
acid doctor
acid skill status
```

## Acid or an agent is missing

- **Linux** · Try `~/.local/bin/acid doctor`. If it works, include `~/.local/bin` in your shell’s `PATH`.
- **macOS** · Follow the [CLI setup](macos.md#install) to use the copy inside **Acid.app**. For a custom CLI path, launch Acid from the shell where that path works.
- **Remote sessions** · Install the agent CLI and sign in on the remote host. A local install only covers local sessions.

Open the agent directly in a shell to finish its own setup. Acid launches executables from `PATH`. A shell alias alone won’t appear in the launcher. To add the optional skill later, run `acid skill install` and start a fresh agent.

## A team is waiting

Open the team map with **Ctrl+Shift+L**. Check the manager and first worker for sign-in, folder trust or permission prompts. A draft in the receiving terminal can also hold a message.

For a [batch plan](batch.md), open **Tasks** and check whether the plan needs approval. If a worker is blocked, read its report and inspect any partial edits before choosing **Retry unfinished**. Retrying may start another paid turn.

## A patch is missing or a test fails

Choose the worker with **Tab** in [Review](review.md) and press **R** to reload. Use `git worktree list` to find the worker’s folder. Check `git status` there for local changes and `git log -1` for the latest commit.

Tests run on the selected changes in a temporary folder. If a test needs Git metadata, ignored dependencies or other excluded files, verify the selection and run the project’s test command in a prepared checkout.

## A workspace disappeared

Use **Ctrl+Alt+P** to find a pinned project or **Ctrl+Shift+N** to look for a recoverable session. Check that its folder is mounted. To reconnect by name, use the same host and session as before.

[Recovery](sessions.md#recover-after-a-restart) restores the layout and starts fresh shells. For work that must keep running while you’re away, detach with **Ctrl+Shift+B**.

## A remote server won’t connect

Use matching Acid versions on the desktop and server. For SSH, check that the same destination works without an interactive password and that shell startup files leave standard output clean. For a missing tailnet machine, follow the [server checks](server.md#troubleshooting).
