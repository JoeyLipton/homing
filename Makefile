# make                  build
# make install          install to ~/.local (no root needed)
# sudo make install PREFIX=/usr/local
#
# DESTDIR is supported for packaging.

PREFIX ?= $(HOME)/.local
BIN := target/release/homing
SOURCES := $(shell find src assets -type f) Cargo.toml Cargo.lock build.rs

.PHONY: build install uninstall test lint desktop

build:
	cargo build --release --locked

# Rebuilt whenever a source file is newer, so `make install` never installs
# a stale binary (and `sudo make install` after `make` doesn't rebuild).
$(BIN): $(SOURCES)
	cargo build --release --locked
	@touch $(BIN)

test:
	cargo test --locked

lint:
	cargo fmt --check
	cargo clippy --all-targets --locked -- -D warnings

desktop:
	cargo build --locked
	tests/desktop.sh target/debug/homing

install: $(BIN)
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/homing
	install -Dm644 assets/homing.desktop $(DESTDIR)$(PREFIX)/share/applications/homing.desktop
	install -Dm644 assets/homing.svg $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/homing.svg
	install -Dm644 doc/homing.1 $(DESTDIR)$(PREFIX)/share/man/man1/homing.1
	@# Says so if a Homing from an older build is still running.
	@if [ -z "$(DESTDIR)" ]; then $(PREFIX)/bin/homing status >/dev/null || true; fi

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/homing
	rm -f $(DESTDIR)$(PREFIX)/share/applications/homing.desktop
	rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/homing.svg
	rm -f $(DESTDIR)$(PREFIX)/share/man/man1/homing.1
