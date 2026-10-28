# Common tasks for the desktop app -- a SEPARATE cargo workspace from
# the thirteen services (see apps/Cargo.toml for why). Targets here
# never touch the root workspace's 290 tests.
#
# `make` runs with this file's directory as cwd, so plain `cargo ...`
# below already means "this workspace" with no --manifest-path.
#
# build/window/serve/probe delegate to scripts/owl-app.sh rather than
# reimplementing it: that script already does the persona handling and
# the stale-binary check (see its header for why `cargo run` isn't used
# directly).

SCRIPTS := ../scripts/owl-app.sh
PERSONA ?= amaya

.PHONY: help build window serve probe dev-window dev-serve dev-probe test test-all clippy fmt check clean

help:
	@echo "make build              compile all three in release, once, for an instant start"
	@echo "make window             open the window           (PERSONA=$(PERSONA))"
	@echo "make serve              router only, no window    (PERSONA=$(PERSONA))"
	@echo "make probe              probe under both          (PERSONA=$(PERSONA)) [ARGS='-- echo hi']"
	@echo "make dev-window         the window, 'cargo run' debug  -- skips the release binary"
	@echo "make dev-serve          the router,  'cargo run' debug -- skips the release binary"
	@echo "make dev-probe          the probe,   'cargo run' debug -- skips the release binary"
	@echo "make test               fast path: the 82 tests, no Tauri system libraries needed"
	@echo "make test-all           cd apps && cargo test, as AGENTS.md's pre-commit ritual runs it"
	@echo "make clippy             cargo clippy --all-targets -- -D warnings"
	@echo "make fmt                cargo fmt --all"
	@echo "make check              cargo check --workspace"
	@echo "make clean              cargo clean"
	@echo ""
	@echo "personas with a sandbox: admin, amaya, bruno, sentinel"
	@echo "two at once: run two of these in two terminals, e.g."
	@echo "  make dev-window PERSONA=amaya   &   make dev-window PERSONA=bruno"

build:
	$(SCRIPTS) build

window:
	$(SCRIPTS) window $(PERSONA)

serve:
	$(SCRIPTS) serve $(PERSONA)

probe:
	$(SCRIPTS) $(PERSONA) $(ARGS)

# Once `make build` exists, `window`/`serve`/`probe` above always prefer
# that release binary unless its sources are stale (see owl-app.sh's
# `prefer_built`). These bypass it unconditionally: a debug build is
# slower to start cold but faster to rebuild after each edit, which is
# the trade you want while iterating rather than right before a demo.
dev-window:
	cargo run --quiet -p owl-app-shell -- $(PERSONA)

dev-serve:
	cargo run --quiet -p owl-app-router --bin owl-app-serve -- $(PERSONA)

dev-probe:
	cargo run --quiet -p owl-app-probe -- $(PERSONA) $(ARGS)

# owl-app-shell pulls in Tauri, which needs the system libraries listed
# in AGENTS.md. Naming the other three crates skips it, and still runs
# every one of the 82 tests -- they all live in owl-app-core, -router
# and -probe.
test:
	cargo test -p owl-app-core -p owl-app-router -p owl-app-probe

test-all:
	cargo test

clippy:
	cargo clippy --all-targets -- -D warnings

fmt:
	cargo fmt --all

check:
	cargo check --workspace

clean:
	cargo clean
