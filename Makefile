.PHONY: help docs docs-build docs-check test

help:
	@echo "targets:"
	@echo "  docs       build the docs site and serve it locally with live reload"
	@echo "  docs-build build the docs site to docs/book"
	@echo "  docs-check build it, and check its links, options, and versions"
	@echo "  test       run the library and cli tests that use throwaway docker databases"

# Serve the mdBook docs (docs/) locally with live reload, opening a browser.
# Same tool the Pages workflow uses; install with `cargo install mdbook` (or grab
# a release from https://github.com/rust-lang/mdBook/releases).
docs:
	@command -v mdbook >/dev/null || { echo "error: mdbook not found; install with 'cargo install mdbook'"; exit 1; }
	mdbook serve docs --open

# Build the static site to docs/book (what CI deploys to Pages).
docs-build:
	@command -v mdbook >/dev/null || { echo "error: mdbook not found; install with 'cargo install mdbook'"; exit 1; }
	mdbook build docs

# What the `guide` job of ci.yml runs.
docs-check: docs-build
	cargo build -p migrant
	python3 docs/check.py docs/book target/debug/migrant

# Run the migrant_lib suite, and the CLI's server database tests, against
# throwaway docker postgres/mysql.
test:
	bash migrant_lib/test.sh
