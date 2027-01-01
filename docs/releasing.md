# Release Acid

Keep both Cargo package versions, the lockfile and the [changelog](../CHANGELOG.md) in sync. Note changes to the remote protocol. Run the [contributor checks](../CONTRIBUTING.md) on the release commit.

## Build locally

Use x86-64 GNU/Linux, stable Rust, the [Linux build libraries](../.github/workflows/ci.yml), GNU tar, binutils, Python 3.11+ and Zig. The [release workflow](../.github/workflows/release.yml) pins the tool versions.

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
make package-release
make test-server-install
(cd target/dist && sha256sum -c SHA256SUMS)
```

The desktop uses Zig’s glibc 2.39 link stubs and the same static x86-64 server as the standalone package. Use `make package-servers` to build only the two portable servers. Check the ARM64 executable with QEMU. Test the full archive with `MT_TEST_BUNDLES="$PWD/target/dist" make test-tailnet` where user namespaces are available.

## Publish

Push an annotated `vX.Y.Z` tag and run **Prepare Linux release** for that tag. The workflow tests the installers and creates a draft. To prepare a draft from verified local files, use

```sh
gh release create "$tag" --verify-tag --draft --title "Acid $tag" \
  target/dist/install-{desktop,server}.sh target/dist/acid-*-linux-*.tar.gz target/dist/SHA256SUMS
```

Check the repository visibility, release notes and asset digests. Publish the draft, then test a download in a temporary home directory. Use a new patch version for subsequent fixes. To share matching server archives locally, use `make install-server-bundles` and [Machines](server.md).
