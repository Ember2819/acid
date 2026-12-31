# Release checklist

A server release ships with the desktop source at the same Git tag. Update both Cargo package versions together, refresh the lockfile, and add migration or protocol notes to [the changelog](../CHANGELOG.md). Check the [contributor tests](../CONTRIBUTING.md) before tagging a reviewed commit.

## Build locally

Use stable Rust, GNU tar, binutils, Python 3.11 or newer and Zig on Linux. The build script uses Zig for SQLite and Rust’s bundled musl linker. The initial release used Rust 1.100.0 and Zig 0.17.1. Keep the CI and release toolchains aligned.

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
make package-servers
make test-server-install
MT_TEST_BUNDLES="$PWD/target/dist" make test-tailnet
(cd target/dist && sha256sum -c SHA256SUMS)
```

Inspect both archives for the executable, offline installer and notices. Test each binary on its target architecture or under emulation. The release workflow runs the native installer and starts the ARM64 executable under QEMU. The packager remaps Cargo and checkout paths in Rust diagnostics and rejects binaries that still contain those local paths. Review the generated files for other machine-specific details.

## Publish

Create an annotated `vX.Y.Z` tag on the release commit and push it. Run **Prepare server release** from the default branch with that tag. The workflow verifies both package versions, builds and tests both archives, and creates a draft with a separate job that has release permissions. For a manual draft, use the verified local outputs instead.

```sh
gh release create "$tag" --verify-tag --draft --title "Multi Term $tag" \
  target/dist/install-server.sh target/dist/multi-term-server-linux-*.tar.gz target/dist/SHA256SUMS
```

Check repository visibility, review release notes and compare the draft assets to the tag. Publish the draft, then exercise the one-command install from a clean user account. Keep published versions immutable. Make a new patch release for fixes.

To offer a matching build over Tailscale from this computer, run `make install-server-bundles` with the verified files in `target/dist`. Test **Machines → Copy install command**. See [server setup](server.md).
