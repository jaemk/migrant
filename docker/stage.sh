#!/bin/bash
# Put the Linux musl binaries of a CLI release where the Dockerfile expects them.
#   bash docker/stage.sh <directory with the release's .tar.gz files>
# Binaries for one platform are enough to build the image for that platform.
set -euo pipefail

dist="$(cd "${1:?usage: stage.sh <dir>}" && pwd)"
cd "$(dirname "$0")"

staged=0
for pair in amd64:x86_64 arm64:aarch64; do
    platform="${pair%%:*}"
    target="${pair##*:}-unknown-linux-musl"
    rm -rf "./$platform"
    for archive in "$dist"/migrant-cli-v*-"$target".tar.gz; do
        [ -e "$archive" ] || continue
        mkdir "./$platform"
        # A second archive, from another release, fails at `mkdir`.
        tar -xzf "$archive" -C "./$platform" --strip-components=1 \
            "$(basename "$archive" .tar.gz)/migrant"
        echo "$platform: $(basename "$archive")"
        staged=1
    done
done
[ "$staged" = 1 ] || { echo "no migrant-cli-v*-unknown-linux-musl.tar.gz in $dist" >&2; exit 1; }
