PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
CARGO_TARGET_DIR ?= target
export CARGO_TARGET_DIR

.PHONY: all build test test-wayland test-files test-shell test-terminal test-platform install uninstall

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

# Replace the executable atomically so running sessions keep their own image.
install: build
	@set -eu; \
	copy_file() { \
		destination="$$2"; \
		mkdir -p -- "$$(dirname "$$destination")"; \
		tmp=$$(mktemp "$$destination.XXXXXX"); \
		trap 'rm -f -- "$$tmp"' EXIT; \
		install -m "$$3" "$$1" "$$tmp"; \
		mv -fT -- "$$tmp" "$$destination"; \
		trap - EXIT; \
	}; \
	copy_file "$(CARGO_TARGET_DIR)/release/multi-term" "$(DESTDIR)$(BINDIR)/multi-term" 755; \
	copy_file assets/icon.svg "$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/multi-term.svg" 644; \
	copy_file share/multi-term.desktop "$(DESTDIR)$(DATADIR)/applications/multi-term.desktop" 644; \
	for ext in bash zsh; do \
		copy_file "share/shell-integration/multi-term.$$ext" "$(DESTDIR)$(DATADIR)/multi-term/shell-integration/multi-term.$$ext" 644; \
	done; \
	printf '%s\n' "Installed $(DESTDIR)$(BINDIR)/multi-term"

uninstall:
	$(RM) "$(DESTDIR)$(BINDIR)/multi-term" \
	      "$(DESTDIR)$(DATADIR)/multi-term/shell-integration/multi-term.bash" \
	      "$(DESTDIR)$(DATADIR)/multi-term/shell-integration/multi-term.zsh" \
	      "$(DESTDIR)$(DATADIR)/applications/multi-term.desktop" \
	      "$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/multi-term.svg"
