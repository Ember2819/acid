PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
CARGO_TARGET_DIR ?= target
export CARGO_TARGET_DIR BINDIR DATADIR DESTDIR

.PHONY: all build test test-wayland test-files test-shell test-terminal test-platform test-install install install-files uninstall

all: build

build:
	bin/build

test:
	bin/test

test-wayland:
	bin/test --wayland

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

uninstall:
	@: "$${BINDIR:?}" "$${DATADIR:?}"
	$(RM) -- "$${DESTDIR}$${BINDIR}/multi-term" \
	         "$${DESTDIR}$${DATADIR}/multi-term/shell-integration/multi-term.bash" \
	         "$${DESTDIR}$${DATADIR}/multi-term/shell-integration/multi-term.zsh" \
	         "$${DESTDIR}$${DATADIR}/applications/multi-term.desktop" \
	         "$${DESTDIR}$${DATADIR}/icons/hicolor/scalable/apps/multi-term.svg"
