# Self Update

self update subcommand pulling the latest release binary from GitHub.

## SELFUP-1

`migrant self update` replaces the running binary with the latest GitHub release. Requires
the `update` cargo feature.

## SELFUP-2

Version comparison handles backported releases: an older-versioned release published later
does not replace a newer installed binary.

## SELFUP-3

A prerelease is only offered to a binary that is a prerelease itself.

## SELFUP-4

The binary is extracted from the release archives as DISTRI-2 publishes them: a `.tar.gz`, or a
`.zip` on Windows, holding a `migrant-cli-v<version>-<target>/` directory.

Coverage: `tests` in `src/update.rs`, which updates from a local server in both formats.
