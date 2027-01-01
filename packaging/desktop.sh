#!/bin/sh
# Offline installer for the extracted desktop archive.
set -eu
cd -- "$(dirname -- "$0")"
prefix=${PREFIX:-"$HOME/.local"}
case "$prefix" in
    /*) ;;
    *) echo "Use an absolute path for PREFIX." >&2; exit 2 ;;
esac
# Fail before replacing a working installation on an incompatible system.
./target/release/acid --version
CARGO_TARGET_DIR=target BINDIR="$prefix/bin" DATADIR="$prefix/share" sh bin/install-files
echo "Run \"$prefix/bin/acid\" to get started, or \"$prefix/bin/acid doctor\" to check your setup."
