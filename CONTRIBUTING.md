# Contributing to Multi Term

A small reproduction, documentation fix or test is a good first contribution. For a larger change, describe the workflow in an issue so other contributors can check assumptions before implementation. Please follow the [code of conduct](CODE_OF_CONDUCT.md) and use the [private reporting process](SECURITY.md) for security problems.

## Start a development session

Use Linux with current stable Rust, a C toolchain, pkg-config and Make. The desktop uses Vulkan, XKB, fontconfig and Wayland or X11. The [CI workflow](.github/workflows/ci.yml) lists the Ubuntu packages. A headless backend build requires no display.

```sh
git switch -c my-change
make build
target/release/multi-term --ephemeral -t 3 -o
```

Use a unique session name with `-s` when testing detach and resume. A pre-existing session can still be using the previous executable.

## Where to work

| Area | Starting point |
| --- | --- |
| Desktop actions and key bindings | [commands](src/commands.rs), [bindings](src/bindings.rs) |
| Drawing, menus, team controls | [views](src/view) |
| PTYs, session lifecycle, recovery | [backend session](crates/backend/src/session.rs) |
| Agent messages and task runner | [mail](crates/backend/src/agents/mail.rs), [workflow](crates/backend/src/agents/workflow.rs) |
| Attach, reconnect, trust and transport | [backend design](docs/backend.md) |
| Shell integration and shipped agent skill | [share](share) |
| Portable server packages | [release guide](docs/releasing.md) |

Keep desktop dependencies out of the backend. Changes to serialized messages, including nested types, require updating the protocol version in [remote.rs](crates/backend/src/remote.rs). Check session recovery against older saved files. For changes to vendored code, record the upstream revision, local reason and regression test in the corresponding vendor README.

## Check your change

```sh
cargo fmt --check -p multi-term -p multi-term-backend
cargo clippy --workspace --all-targets --locked -- -D warnings
bin/test
bin/test --install
```

Choose the additional checks that cover the change.

- **Desktop** — run `bin/test --wayland` for the keyboard, pointer and IME suites. Use `bin/test --files` for file drops. The [test harness](tests/wayland/harness.py) creates a private Sway desktop with isolated home and state directories. Agent fixtures run offline. To narrow a case, try `bin/test-wayland target/release/multi-term -k agents_dependencies`.
- **Tailnet** — run `make test-tailnet` with iproute2, unprivileged user namespaces and the desktop test dependencies. To test **Copy install command** from the clipboard through installation, build the packages first and run `MT_TEST_BUNDLES="$PWD/target/dist" make test-tailnet`. This check uses curl, GCC, pkg-config and wayland-scanner. The fixture uses a private network namespace and simulated Tailscale identities.
- **Terminal, shell or platform** — use `bin/test --terminal`, `bin/test --shell` or `bin/test --platform` respectively. See `bin/test-endurance --help` for long-running checks.
- **Server releases** — use `make package-servers` and `make test-server-install`. These exercise the actual archives under a temporary home directory.

## Open a pull request

Explain the issue, the change and how you tested it. Include a regression test for a bug when possible. For UI changes, include a screenshot with sample data. Keep unrelated formatting and generated builds out of the diff. Call out changes that affect trust, installation, upgrade paths or data retained by the app.
