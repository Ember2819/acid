PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
CARGO_TARGET_DIR ?= target
export CARGO_TARGET_DIR BINDIR DATADIR DESTDIR

.PHONY: all build test test-wayland test-files test-shell test-terminal test-platform test-install install install-files uninstall
.PHONY: test-tailnet server install-server install-server-files uninstall-server
.PHONY: package-servers package-release install-server-bundles test-server-install

all: build

build:
	bin/build

server:
	bin/build -p acid-backend --bin acid-server

package-release:
	bin/package-servers --desktop

package-servers:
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
	bin/test-tailnet "$(CARGO_TARGET_DIR)/release/acid"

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
	@if [ "$$(readlink -- "$${DESTDIR}$${BINDIR}/acid")" = acid-server ]; then \
	    $(RM) -- "$${DESTDIR}$${BINDIR}/acid"; \
	fi
	@if [ "$$(readlink -- "$${DESTDIR}$${BINDIR}/multi-term")" = multi-term-server ]; then \
	    $(RM) -- "$${DESTDIR}$${BINDIR}/multi-term"; \
	fi
	@if [ "$$(readlink -- "$${DESTDIR}$${BINDIR}/multi-term-server")" = acid-server ]; then \
	    $(RM) -- "$${DESTDIR}$${BINDIR}/multi-term-server"; \
	fi
	$(RM) -- "$${DESTDIR}$${BINDIR}/acid-server"

uninstall: uninstall-server
	@: "$${BINDIR:?}" "$${DATADIR:?}"
	@if [ "$$(readlink -- "$${DESTDIR}$${BINDIR}/multi-term")" = acid ]; then \
	    $(RM) -- "$${DESTDIR}$${BINDIR}/multi-term"; \
	fi
	$(RM) -- "$${DESTDIR}$${BINDIR}/acid" \
	         "$${DESTDIR}$${DATADIR}/multi-term/shell-integration/multi-term.bash" \
	         "$${DESTDIR}$${DATADIR}/multi-term/shell-integration/multi-term.zsh" \
	         "$${DESTDIR}$${DATADIR}/acid/shell-integration/acid.bash" \
	         "$${DESTDIR}$${DATADIR}/acid/shell-integration/acid.zsh" \
	         "$${DESTDIR}$${DATADIR}/applications/acid.desktop" \
	         "$${DESTDIR}$${DATADIR}/icons/hicolor/scalable/apps/acid.svg"
