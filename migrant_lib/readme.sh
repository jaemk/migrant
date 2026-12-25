#!/bin/bash
# Generate the README of the library from the crate documentation in src/lib.rs
set -euo pipefail
cd "$(dirname "$0")"

cargo readme --no-indent-headings > README.md
