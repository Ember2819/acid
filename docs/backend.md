# Where a session runs

The desktop can embed a session or connect to a separate process. Both paths use the same [session code](../crates/backend/src/session.rs). The default stays embedded so existing launchers, display-scoped session names, command exit codes and ephemeral windows keep their behavior.

| Responsibility | Owner |
| --- | --- |
| Windows, drawing, input methods, keyboard shortcuts, clipboard, selections, search and previews | [Desktop](../src/workspace.rs) |
| PTYs, process lifetime, terminal state, scrollback, active pane and split tree | [Session host](../crates/backend/src/session.rs) |
| Agent launches, delegation, inboxes, task state and pending turns | [Session host](../crates/backend/src/session/control.rs) |
| Layout files, project paths, agent log readers and token cache | [Session host](../crates/backend/src/session/far.rs) |
| Fonts, key bindings and preferences | Desktop. It sends terminal settings such as scrollback capacity and cursor style to the host. |

## Session and desktop commands

The [session host](../crates/backend/src/session/control.rs) handles `acid team` on the machine running the terminals. CLI and MCP requests use the same mailbox. Dispatch resolves names and checks capacity before changing any task or waking a reader. This runs in the session event loop, so another sender cannot fill an inbox between the check and the write.

The [desktop listener](../src/control/server.rs) handles `acid ctl` separately. The desktop sets `ACID_UI_SOCKET` in local shells and checks the connecting user. The host socket stays in `MULTI_TERM_SOCKET` for compatibility. An attached desktop does not publish a UI socket for the remote session.

## Where to run

| Launch | Session owner | Reconnect |
| --- | --- | --- |
| `acid -s work` | Desktop process | Activate the same session on the same display |
| `acid --host local -s work` | Separate process, same Linux account | Repeat the launch from any local display |
| `acid --host ts:studio -s work` | Separate process on a paired tailnet device | Open the server in Machines or repeat the launch |
| `acid --host devbox -s work` | Separate process on devbox | Repeat the launch from a computer with SSH access |

The [server executable](../crates/backend/src/bin/acid-server.rs) depends only on the backend crate. Build it with `make server`. The desktop executable also understands the server commands. This lets `--host local` use the same protocol even when only the desktop executable is present.

## Connecting

[Direct tailnet connections](../crates/backend/src/remote/tailnet.rs) use the local [Tailscale CLI](https://tailscale.com/docs/reference/tailscale-cli) to discover same-owner, untagged devices and verify the identity of the peer with `whois`. Both sockets bind to `tailscale0` and the local Tailscale IPv4 address. The opt-in service listens on TCP 47823. Only an application handshake identifies a discoverable server. A handshake cannot list sessions or create a pairing request on its own.

The [stream](../crates/backend/src/remote/tailnet/stream.rs) uses the [snow](https://docs.rs/snow/latest/snow/) implementation of Noise XX for a separate key per installation. The client remembers the server key on explicit pairing. The host approves the requesting key and stable device ID independently. Incoming requests expire after ten minutes. The [access lists](../crates/backend/src/remote/tailnet/access.rs) are directional. Revocation ends attached connections and leaves the session processes intact. No unpaired connection can reach the session protocol.

1. The [client](../crates/backend/src/remote/link.rs) runs `attach` locally or through the system SSH client. It requests a session by name. The attach process starts a detached server if needed and forwards bytes between standard input/output and a Linux abstract Unix socket. Both ends check peer ownership. The tailnet listener reaches the same local session socket after authorization.
2. The peers check a magic string and protocol version. The server returns a session identifier, working directory, installed agent CLIs and skill availability. The window sends its terminal preferences. Changes to the types in the [wire protocol](../crates/backend/src/remote.rs) require a protocol version bump.
3. The [server](../crates/backend/src/remote/serve.rs) sends each terminal's process information and a snapshot of both grids, scrollback, cursor, modes and colors. It then publishes output bytes, resizes and synchronized flushes in order. A [mirror](../crates/backend/src/terminal/mirror.rs) parses these locally so scrolling and selection work without a round trip. Only the PTY owner answers terminal queries.
4. Layout changes appear immediately in the window. The host echoes a sequence number so a delayed reply cannot undo a more recent drag or focus change. Opening a terminal or starting an agent requires a server reply. Usage scans and layout file reads run on workers.
5. A slow reader can fall behind the output budget. The server stops forwarding that terminal's output to the reader, then resynchronizes it from a snapshot. A PTY recovery also triggers a snapshot. Snapshot capture prefers a complete parser sequence and has a bounded wait for a stalled program.

## Disconnects and trust

After a disconnect the window keeps the last screen, cancels pending pastes and retries with `attach --running`. It does not start a replacement session. A different instance under the same name ends the old attachment. Tailnet reconnects repeat device and installation checks. SSH reconnects need noninteractive SSH authentication. A host that kills user processes at logout may also need a supervised foreground `serve` process.

All attached windows operate the same terminals. Layout, active tab and terminal geometry are shared. Do not use this as a read-only viewer or a boundary between users. Programs running as the host account can use the session's control socket. Only connect to trusted hosts and keep the client and server on matching revisions.

The server keeps live state in memory. A saved layout is a template for new shells. It contains no running process, conversation or terminal output. The usage cache is independent of session lifetime.

## Activity and recovery

The [inbox](../src/view/hub.rs) uses [control queries](../crates/backend/src/hub.rs) to read per-pane state. It polls the local machine every two seconds and saved machines independently every six seconds while open. Remote queries request only headless sessions. Selecting a row activates a desktop session or opens an attached client with the pane ID. GUI updates, credentials and host discovery remain on the client.

The [session monitor](../crates/backend/src/session/automation.rs) dispatches status transitions to user-defined programs on a bounded queue. [Recovery](../crates/backend/src/session/recovery.rs) periodically writes changed metadata to a private file using an atomic rename. The next launch can restore that layout and resume managed CLI conversations. A live connection always wins over a checkpoint.

The [task runner](../crates/backend/src/agents/workflow.rs) owns the worker futures and one shared call budget per submission. A private retry record stores the validated plan, completed reports, worker tree IDs, delivered handoffs and pending peer requests. The remote UI receives the team board without the retry record. A restored plan stays paused. [Project notes](../crates/backend/src/agents/project.rs) live separately on the host and are loaded by canonical directory. Protocol 10 carries task briefs, approval state, worker usage, terminal reopening and review selections. Every member owns a real PTY. [Team coordination](../crates/backend/src/agents/collaboration.rs) runs in the session event loop so concurrent claims are checked and recorded in one step. Updates and claims are published in the remote state and cleared before writing a checkpoint. The separate batch runner never appends output to a member’s terminal. Use matching client and server builds.

The [agent inventory](../crates/backend/src/inventory.rs) runs on demand off the session event loop. The client sends a pane ID and provider. The host resolves the directory from the live pane, scans the checkout and user settings, and returns display metadata. A Codex toggle must still match an eligible entry and the observed file revision when the host applies it. User settings are updated atomically. Session snapshots and recovery files omit the inventory.

The [join wrapper](../crates/backend/src/control/join.rs) coordinates Codex and Claude Code startup through the host control socket. Workers wait for the first instance of their provider to join or report readiness. A timeout or exit leaves trust to the provider. The explicit Codex option uses a one-time grant for the worker’s assigned directory. The wrapper compares the actual working directory and passes a process-local project override. The host queues messages during setup. It never sends approval keys or persists the grant in recovery.

[Worktree review](../crates/backend/src/worktree.rs) runs on the session host. The server resolves a member by ID and uses its recorded checkout paths. Git builds the comparison in a temporary index. The host regenerates the full diff, checks the requested offsets against file and hunk boundaries, and applies only the selected parts. Local verification and branch creation use a separate temporary Git index.

## Verifying changes

* `bin/test-tailnet` exercises discovery, UI pairing on both ends, a real remote shell, reconnects and revocation inside a private Linux network namespace. It needs unprivileged user namespaces, iproute2 and the Wayland test dependencies. The fixture supplies Tailscale status and identity data, with SSH disabled.
* `bin/test` runs both workspace packages. [Transport tests](../crates/backend/src/remote/tests.rs) cover multiple windows, connection loss, delayed readers, paste failure and protocol errors.
* `bin/test --terminal` includes [snapshot tests](../vendor/alacritty_terminal/tests/snapshot.rs) that restore a terminal and check subsequent output and resizes.
* After `make build`, run `bin/test-wayland target/release/acid -k another_computer -k server_team -k server_layout -k token_usage -k review_workers -k recover_`. The SSH fixture uses a local process with no display. The team fixture runs offline.

## Private installation offers

The [offer handler](../crates/backend/src/remote/tailnet/offer.rs) shares the same Tailscale-bound listener and device ownership checks. A GET request can retrieve only the installer and the two named archives, with a locally generated, time-limited path. The download path does not open sessions, accept commands or expose a general filesystem. The copied command pins the installer digest. The release script pins the architecture-specific archive digest. Clients still need a separate pairing approval.
