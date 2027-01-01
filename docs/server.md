# Server setup

The headless server keeps shells, projects and agents on the host. The desktop can discover it on your tailnet. Use matching versions on both ends. For a local session without the network service, use `acid --host local -s work`.

For a local development build, use **Machines → Copy install command** from a desktop sharing matching [locally built server packages](releasing.md#build-locally). The latest GitHub release may use an older protocol.

## Install from GitHub

Use a Linux x86-64 or ARM64 host. For automatic sharing, sign in to Tailscale and run the installer as the ordinary account that should own the shells. On a machine with [GitHub CLI](https://cli.github.com/manual/gh_release_download) authenticated for this repository, run

```sh
gh release download -R Ember2819/acid -p install-server.sh -O - | sh
```

The installer chooses the CPU architecture, verifies the archive with SHA-256, and places `acid-server` in `~/.local/bin`. It creates an `acid` symlink only if that path is unused. It leaves your shell configuration alone. To inspect the script or install without changing the listener, run

```sh
gh release download -R Ember2819/acid -p install-server.sh
less install-server.sh
sh install-server.sh --no-enable
```

The release includes static binaries, so the server does not need Rust, graphics libraries or a desktop. The installer uses a POSIX shell, GNU core utilities, tar and gzip. Put `~/.local/bin` on your PATH or use absolute paths as below.

## Install over your tailnet

This route uses curl and a computer that already has the release bundles. The destination needs no GitHub credentials. Both computers must be signed in to Tailscale under the same user, with untagged Linux devices and a `tailscale0` interface with IPv4. Allow TCP 47823 between them in tailnet policy and the host firewall. No router changes are needed.

1. On the desktop, open **Ctrl+Shift+N → Machines** and enable **Share this machine**.
2. Select **Copy install command**, or run `acid machines install-command`. Paste the single command on the other machine.
3. The link lasts one hour. Copying a new one invalidates the previous link. The command pins the installer checksum. The installer pins both archive checksums. The server checks the requesting device with Tailscale before serving any of the three files.

The button copies the GitHub CLI command if sharing is off or the bundles are missing. To provision another desktop from a matching source checkout, download the release into a clean directory and install its bundles once.

```sh
mkdir -p target/dist
gh release download "v$(target/release/acid --version | cut -d' ' -f2)" -R Ember2819/acid -D target/dist
make install-server-bundles
```

## Connect and approve

Open **Machines** on the desktop. Select the new host and choose **Pair**. On the host, use the same panel or run

```sh
~/.local/bin/acid-server machines
```

Compare the displayed code with the requesting desktop. Use the client ID and code from that specific pending request.

```sh
~/.local/bin/acid-server machines allow ts:DEVICE CODE
```

The desktop refreshes automatically. Choose **Connect** or use `acid --host ts:studio -s review`, replacing `studio` with the device name. Pairing is directional. **Only approve a client you trust with full shell access.**

## Troubleshooting

- **No Tailscale or systemd user session** — the binary can be installed independently. Once signed in, run `~/.local/bin/acid-server machines enable`. Without systemd, run `~/.local/bin/acid-server tailnet` in the foreground. A user service runs while the systemd user manager is active.
- **No server appears** — check `tailscale status` and `systemctl --user status multi-term-tailnet.service` on the host. Use `journalctl --user -u multi-term-tailnet.service` for listener errors. The desktop checks online Linux peers, excludes tagged and other users’ devices, and only offers pairing to servers that answer the Acid handshake.
- **Expired installation link** — copy a fresh command. Keep the source machine online and sharing until the download finishes.
- **No network access to GitHub** — copy the correct archive and `SHA256SUMS` from a trusted release. Verify the archive in a clean directory with `sha256sum --ignore-missing -c SHA256SUMS`, then extract with `tar -xzf acid-server-linux-x86_64.tar.gz` (use `aarch64` for ARM64) and run `sh install.sh`.
- **Protocol mismatch** — update both machines. Existing session processes keep their old executable. Finish work in those sessions before ending them and opening new ones.
- **LAN without Tailscale** — the [optional SSH transport](sessions.md#separate-server-and-ssh) remains available.

## Update or remove

Rerun the install command to update. The listener restarts and connected windows reconnect. Existing session processes and pairing records remain. To remove a client while keeping the service enabled, use `acid-server machines revoke ts:DEVICE`. To stop sharing, run

```sh
~/.local/bin/acid-server machines disable
```

For a server-only uninstall, disable the listener first. Remove the generated systemd unit only if Acid created it. Keep the desktop executable if one is installed.

```sh
unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/multi-term-tailnet.service"
if grep -qs '^# Managed by multi-term machines enable$' "$unit"; then
    rm -- "$unit"
    systemctl --user daemon-reload
fi
if [ "$(readlink "$HOME/.local/bin/acid")" = acid-server ]; then
    rm -- "$HOME/.local/bin/acid"
fi
if [ "$(readlink "$HOME/.local/bin/multi-term")" = multi-term-server ]; then
    rm -- "$HOME/.local/bin/multi-term"
fi
if [ "$(readlink "$HOME/.local/bin/multi-term-server")" = acid-server ]; then
    rm -- "$HOME/.local/bin/multi-term-server"
fi
rm -f -- "$HOME/.local/bin/acid-server"
```

This preserves configuration, licenses, worktrees and private state. See [security and data storage](../SECURITY.md) before transferring a machine to another owner.
