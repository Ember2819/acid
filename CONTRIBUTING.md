# Contributing to Acid

For a bug, include a short reproduction and your Acid version. For a feature, explain the workflow it improves. Please follow the [code of conduct](CODE_OF_CONDUCT.md) and [report security problems privately](SECURITY.md).

## Run locally

On macOS, see the [Mac build and smoke test](docs/macos.md#build-locally). On Linux, use stable Rust and the [desktop dependencies](.github/workflows/ci.yml). An ephemeral session keeps the development build separate from your regular workspace.

```sh
cargo run --locked -p acid -- --ephemeral -t 3 -o
make test
```

The default suite exercises core terminal, layout, agent, configuration and install paths. CI runs the complete Rust suite. For a focused desktop test, use the [private Sway harness](tests/wayland/harness.py) with offline agents.

```sh
bin/test-wayland target/debug/acid -k dispatch_across_clis
bin/test-control target/debug/acid -k panes_open
```

## Find the code

| Area | Start here |
| --- | --- |
| Desktop and keyboard | [Views](src/view) · [Actions](src/commands.rs) · [Design](docs/design.md) |
| Desktop automation | [CLI](src/cli.rs) · [Window controls](src/view/remote.rs) |
| Session host | [Backend](docs/backend.md) · [Agent mail](crates/backend/src/agents/mail.rs) |
| Distribution | [Installers](packaging) · [Release guide](docs/releasing.md) |
| [Website](website) | [Landing page](website/index.html) · [Documentation](docs) · [Build the site](#website-and-docs) |

Keep graphics dependencies in the desktop. For a change to serialized messages or nested types, update the [protocol version](crates/backend/src/remote.rs) and check recovery of old sessions. Document vendored changes in the corresponding vendor README.

## Website and docs

Edit guides in [docs](docs). Register new guides in `GROUPS` in [bin/build-site](bin/build-site). From the repository root, build the same static site that GitHub Pages publishes.

```sh
python3 -m venv target/docs-env
target/docs-env/bin/pip install -r bin/requirements-docs.txt
target/docs-env/bin/python bin/build-site
```

Open `target/site/index.html` in a browser. The build checks links between guides, heading anchors, screenshots and source paths. Generated files stay under `target/`.

## Before opening a pull request

```sh
cargo fmt --check -p acid -p acid-backend
cargo clippy --workspace --all-targets --locked -- -D warnings
bin/test --full
```

Use `bin/test --wayland` for desktop regression coverage, `bin/test --shell` for shell integration and `make test-tailnet` for networking. Describe what changed and how you checked it. Remove credentials, personal paths, prompts and terminal output from screenshots and logs.
