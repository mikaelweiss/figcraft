# The five commands every repository has, plus a dev target per app. `cargo xtask`
# (xtask/src/main.rs) does the repository-wide work.

.PHONY: setup dev dev-desktop dev-server dev-cli dev-web check test release

SHELL := bash

# What `make check` compares against.
BASE ?= origin/main

setup:
	@command -v cargo >/dev/null || { echo "Install Rust first: https://rustup.rs"; exit 1; }
	@cargo fmt --version >/dev/null 2>&1 || { echo "Install rustfmt first: rustup component add rustfmt"; exit 1; }
	@cargo clippy --version >/dev/null 2>&1 || { echo "Install clippy first: rustup component add clippy"; exit 1; }
	cargo fetch --locked

dev: dev-desktop

dev-desktop:
	cargo run -p figcraft -- $(ARGS)

# The collaboration server (docs/server.md).
dev-server:
	cargo run -p figcraft-server -- $(ARGS)

# The headless CLI: make dev-cli ARGS="info file.figcraft"
dev-cli:
	cargo run -p figcraft-cli -- $(ARGS)

# Builds the browser version and serves it at http://127.0.0.1:8767 (apps/figcraft-web/Trunk.toml).
# Deployable builds go through packaging/web/package.sh.
dev-web:
	@command -v trunk >/dev/null || { echo "Install trunk first: cargo install trunk --locked"; exit 1; }
	@! command -v rustup >/dev/null || rustup target list --installed | grep -qx wasm32-unknown-unknown || { echo "Add the WebAssembly target first: rustup target add wasm32-unknown-unknown"; exit 1; }
	cd apps/figcraft-web && trunk serve

# Format, then lint and test only the crates changed since $(BASE), committed or not. A change to
# the workspace's own configuration or lockfile lints and tests every crate. The browser build, the
# plugin workspace and the other repository-wide xtask checks run only when the files they read
# changed. Always fast; CI and `make test` run everything. `cargo xtask parity` rewrites
# docs/parity-checklist.md; commit it.
check:
	cargo fmt --all -- --check
	@set -e; \
	base=$$(git merge-base $(BASE) HEAD 2>/dev/null) || { echo "Can't find $(BASE). Run 'git fetch origin', then try again."; exit 1; }; \
	changed=$$( { git diff --name-only --no-renames "$$base"; git ls-files --others --exclude-standard; } | sort -u); \
	has() { printf '%s\n' "$$changed" | grep -Eq "$$1"; }; \
	wasm_target() { \
	  ! command -v rustup >/dev/null || rustup target list --installed | grep -qx wasm32-unknown-unknown || { echo "Add the WebAssembly target first: rustup target add wasm32-unknown-unknown"; exit 1; }; \
	}; \
	workspace=; \
	if has '^(Cargo\.(toml|lock)|clippy\.toml|\.cargo/.*)$$'; then workspace=1; fi; \
	crates=; \
	if [ -n "$$workspace" ]; then \
	  crates=" --workspace"; \
	else \
	  for dir in $$(printf '%s\n' "$$changed" | sed -En 's#^((crates|apps)/[^/]+|xtask)/.*#\1#p' | sort -u); do \
	    if [ -f "$$dir/Cargo.toml" ]; then \
	      crates="$$crates -p $$(sed -n 's/^name *= *"\(.*\)"/\1/p' "$$dir/Cargo.toml" | head -n 1)"; \
	    fi; \
	  done; \
	fi; \
	if [ -n "$$crates" ]; then \
	  echo "$$ cargo clippy$$crates --all-targets -- -D warnings"; \
	  cargo clippy $$crates --all-targets -- -D warnings; \
	  echo "$$ cargo test$$crates"; \
	  cargo test $$crates; \
	else \
	  echo "No Rust crate changed since $(BASE)."; \
	fi; \
	if [ -n "$$workspace" ] || has '^(crates|apps/figcraft-web)/'; then wasm_target; cargo xtask wasm-crates; fi; \
	if has '^(plugins/|clippy\.toml$$|rustfmt\.toml$$|\.cargo/)'; then wasm_target; cargo xtask plugins; fi; \
	if has '(^|/)Cargo\.toml$$'; then cargo xtask layers; fi; \
	if has '^(assets/|docs/brand/|docs/images/|ATTRIBUTION\.md$$)'; then cargo xtask assets; fi; \
	if has '^crates/engine/src/(catalog\.rs|cmd/)'; then cargo xtask parity; fi; \
	if has '^(ROADMAP\.md|docs/[^/]+\.md)$$'; then cargo xtask docs; fi

# The workspace tests, then the plugin SDK and example tests (plugins/ is a workspace of its own).
test:
	cargo xtask test
	CARGO_TARGET_DIR="$${CARGO_TARGET_DIR:-$(CURDIR)/target}" cargo test --manifest-path plugins/Cargo.toml --workspace --locked

# Tags main as v$(VERSION) for .github/workflows/aspen-release.yml, which builds and publishes the
# unsigned Aspen release. VERSION is the workspace version plus -aspen.<n>.
release:
	@test -n "$(VERSION)" || { echo "Say which version: make $@ VERSION=0.21.0-aspen.1"; exit 1; }
	@set -e; \
	version='$(VERSION)'; \
	tag="v$$version"; \
	n='(0|[1-9][0-9]*)'; \
	[[ "$$version" =~ ^($$n\.$$n\.$$n)-aspen\.$$n$$ ]] || { echo "The version must look like 0.21.0-aspen.1"; exit 1; }; \
	workspace=$$(awk '/^\[/ { pkg = ($$0 == "[workspace.package]"); next } pkg && $$1 == "version" { gsub(/[" ]/, "", $$3); print $$3; exit }' Cargo.toml); \
	[ "$${BASH_REMATCH[1]}" = "$$workspace" ] || { echo "Cargo.toml is at $$workspace, so the version must start with $$workspace-aspen."; exit 1; }; \
	[ "$$(git rev-parse --abbrev-ref HEAD)" = main ] || { echo "Switch to main first: git switch main"; exit 1; }; \
	[ -z "$$(git status --porcelain)" ] || { echo "Commit or stash your changes first."; exit 1; }; \
	git fetch --quiet origin main; \
	[ "$$(git rev-parse HEAD)" = "$$(git rev-parse origin/main)" ] || { echo "Your main differs from origin/main. Pull or push first."; exit 1; }; \
	remote=0; git ls-remote --exit-code --tags origin "refs/tags/$$tag" >/dev/null || remote=$$?; \
	[ "$$remote" = 0 ] || [ "$$remote" = 2 ] || { echo "Can't reach origin to check for $$tag. Try again."; exit 1; }; \
	if [ "$$remote" = 0 ] || git rev-parse --quiet --verify "refs/tags/$$tag" >/dev/null; then \
	  echo "$$tag already exists. Use the next number."; exit 1; \
	fi; \
	git tag -a "$$tag" -m "FigCraft $$tag"; \
	git push origin "$$tag" || { git tag -d "$$tag" >/dev/null; echo "Couldn't push $$tag, so it was not created. Fix the problem above, then run make $@ again."; exit 1; }; \
	echo "Pushed $$tag. The Aspen release workflow now builds and publishes it."
