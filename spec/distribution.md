# Distribution

Docker image, cross-platform release binaries, and vendored-openssl static builds.

## DISTRI-1

A pre-built docker image for amd64 and arm64 is published as `jaemk/migrant:latest` (built from
`docker/Dockerfile`, with the musl binaries of DISTRI-2). Its entrypoint is `migrant`, with `--help`
as the default argument. It runs as user 10001 in `/project`.

## DISTRI-2

Release binaries are built for Linux (gnu and musl, x86_64 and aarch64), macOS (x86_64 and
aarch64), and Windows (x86_64) via CI workflows. The GitHub release has their sha256 checksums in
`SHA256SUMS`. Its notes are the entries of both changelogs for the version, which
`.github/release_notes.py` writes.

## DISTRI-3

The `vendored-openssl` cargo feature statically links OpenSSL for portable builds.

## DISTRI-4

The release binaries and the image are built with the versions in `Cargo.lock`. The `audit` workflow
checks them against the RustSec advisories every week, and when they change.

## DISTRI-5

`docs/check.py` checks the built guide: the links between its pages, and to it from the landing page,
the READMEs, and the sources, the options in `cli.md` against `--help`, and that the commands and
manifests to copy name the current version. The `guide` job of `ci.yml` runs it.

## DISTRI-6

As the first process of a container, `migrant` ends on SIGINT and SIGTERM with the status 130 or 143.
The kernel ignores a signal that such a process has no handler for, so without one ctrl-c does nothing
and `docker stop` waits before it kills the process. As any other process it leaves the signals alone. The
`docker-check` job of `release.yml` stops a container that waits for an answer.

Coverage: exercised by CI build workflows, not by repo tests. A pull request that changes the
release workflow, `docker/`, or `Cargo.lock` builds and runs the binaries and the image without
publishing them.
