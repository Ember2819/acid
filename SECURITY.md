# Security policy

Please report suspected vulnerabilities privately. Use [GitHub private vulnerability reporting](https://github.com/Ember2819/acid/security/advisories/new) when available. If that form is unavailable, contact the [maintainer](https://github.com/Ember2819) through a private channel. Collaborators without a private contact can open an issue asking only for a secure contact method. Keep technical details out of public issues.

Include the affected release or commit, operating system, transport, expected boundary and a minimal reproduction using test accounts. Remove credentials, terminal contents, logs containing private paths, install commands, tailnet details and pairing material. Security fixes target the latest release. Install matching desktop and server versions.

## Trust boundaries

- A local desktop exposes `acid ctl` to the same local user over a private Unix socket. Clients can inspect panes and drive the UI, including terminal input. Do not share the socket, its directory or the account with untrusted processes. The team MCP tools do not expose desktop controls.
- A paired desktop can drive shells and read terminal output as the server account. Only approve your trusted installations after comparing codes. Interactive agents run with their own CLI permissions. Inspect changes before applying them.
- Tailnet discovery uses the local Tailscale daemon. Incoming sessions require a known peer owned by the same Tailscale user and an approved installation key. The listener binds to the Tailscale IPv4 address on `tailscale0`. See [backend design](docs/backend.md).
- Enable `--auto-approve` only in trusted projects. Codex workers can load project configuration that runs code as the session user, even before the first prompt. This option covers their assigned folders for the current team and leaves sandbox and command policies unchanged.
- The skills manager reads files on the session host. Paired desktops can see skill descriptions, paths, MCP server names, transports and disabled flags. The inventory omits MCP commands, arguments, URLs, environment values and headers. Browsing starts no servers. Confirmed Codex changes affect the host account across projects.
- Copying a tailnet install command enables downloads of three fixed release files for up to one hour. Copying another command rotates the link. The installer checks the SHA-256 digests pinned by the distribution channel. Treat the original command and its source as trusted software.
- Keep the state directory private. The default is `~/.local/state/multi-term`. Its `tailnet` directory holds the installation key and pairing records. Recovery and usage data may include project paths and conversation identifiers. Managed task checkpoints may also contain pending briefs, queued work, assignments, reports and peer questions. Quitting a pinned local project retains its checkpoint. Unpin before quitting to remove it. Unsent drafts, live team posts and file claims are excluded from recovery. Explicit project notes persist separately under `projects/notes.sqlite3` until cleared with `/forget all`. Notes are sent to the providers chosen for that project. Keep secrets out of notes and briefs. Git worktrees may contain uncommitted changes.
- **Run tests** executes repository code with your account’s permissions after confirmation. The temporary copy isolates the selected changes from your live checkout. It provides no security sandbox. Draft PRs push the new branch to `origin` and use your GitHub CLI credentials. Only approve trusted projects.
- **Allow one hire** lets a manager start another CLI and potentially incur charges. Background alerts may show the session and terminal name on the lock screen.
- Automation rules execute local programs on the session host. Review rules and shell integration from other people before using them.

## Lost device

Revoke the client from **Machines** on each host that approved it, or use `acid-server machines revoke ts:DEVICE`. Disable sharing with `acid-server machines disable` or stop a manually started foreground listener. Remove the lost machine from your tailnet. Review open sessions, agent credentials and any secrets that were accessible to that account. Forgetting a server on the client only removes the local saved destination and pin.
