# make                  build
# make install          install to ~/.local (no root needed)
# sudo make install PREFIX=/usr/local
#
# DESTDIR is supported for packaging.

PREFIX ?= $(HOME)/.local
BIN := target/release/homing

.PHONY: build install uninstall test lint desktop

build:
	cargo build --release --locked

test:
	cargo test --locked

lint:
	cargo fmt --check
	cargo clippy --all-targets --locked -- -D warnings

desktop:
	cargo build --locked
	tests/desktop.sh target/debug/homing

install:
	@test -x $(BIN) || $(MAKE) build
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/homing
	install -Dm644 assets/homing.desktop $(DESTDIR)$(PREFIX)/share/applications/homing.desktop
	install -Dm644 assets/homing.svg $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/homing.svg
	install -Dm644 doc/homing.1 $(DESTDIR)$(PREFIX)/share/man/man1/homing.1

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/homing
	rm -f $(DESTDIR)$(PREFIX)/share/applications/homing.desktop
	rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/homing.svg
	rm -f $(DESTDIR)$(PREFIX)/share/man/man1/homing.1
