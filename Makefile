PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
CARGO_TARGET_DIR ?= target
export CARGO_TARGET_DIR BINDIR DATADIR DESTDIR

.PHONY: all build test test-wayland test-files test-shell test-terminal test-platform test-install install install-files uninstall
.PHONY: test-tailnet server install-server install-server-files uninstall-server
.PHONY: package-servers install-server-bundles test-server-install

all: build

build:
	bin/build

server:
	bin/build -p multi-term-backend --bin multi-term-server

package-servers:
	bin/build-servers
	bin/package-servers

install-server-bundles:
	bin/install-server-bundles

test-server-install:
	sh tests/server-install.sh

install-server: server

install-server install-server-files:
	@bin/install-files --server

test:
	bin/test

test-wayland:
	bin/test --wayland

test-tailnet: build
	bin/test-tailnet "$(CARGO_TARGET_DIR)/release/multi-term"

test-files:
	bin/test --files

test-shell:
	bin/test --shell

test-terminal:
	bin/test --terminal

test-platform:
	bin/test --platform

test-install:
	bin/test --install

install: build

# Distributions can stage an existing release without invoking Cargo.
install install-files:
	@bin/install-files

uninstall-server:
	@: "$${BINDIR:?}"
	@if [ "$$(readlink -- "$${DESTDIR}$${BINDIR}/multi-term")" = multi-term-server ]; then \
	    $(RM) -- "$${DESTDIR}$${BINDIR}/multi-term"; \
	fi
	$(RM) -- "$${DESTDIR}$${BINDIR}/multi-term-server"

uninstall: uninstall-server
	@: "$${BINDIR:?}" "$${DATADIR:?}"
	$(RM) -- "$${DESTDIR}$${BINDIR}/multi-term" \
	         "$${DESTDIR}$${DATADIR}/multi-term/shell-integration/multi-term.bash" \
	         "$${DESTDIR}$${DATADIR}/multi-term/shell-integration/multi-term.zsh" \
	         "$${DESTDIR}$${DATADIR}/applications/multi-term.desktop" \
	         "$${DESTDIR}$${DATADIR}/icons/hicolor/scalable/apps/multi-term.svg"
