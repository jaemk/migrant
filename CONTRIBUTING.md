# Contributing

Thanks for contributing!


## Getting Started

- [Install rust](https://www.rust-lang.org/en-US/install.html)
- `cargo build`

The `sqlite` feature bundles sqlite, so no system libraries are needed for it.
The `postgres` and `mysql` features need the OpenSSL headers (`libssl-dev`) at build time on linux.


## Making Changes

- After making changes, be sure to run the tests (see below)!
- Add an entry to the CHANGELOG


## Running Tests

```bash
cargo test --features sqlite,integration_tests
```

The CLI integration tests copy the repo's `Migrant.toml` (sqlite) and `migrations/` directory
into a tempdir and run there, so each run starts from an empty database and nothing is written
to your working tree. There is no dev database to set up or reset.

`db/migrant.db` is only created if you run `migrant` against the repo yourself, and is
gitignored. It is a scratch playground: delete it any time, and `migrant setup` recreates it.
Nothing in the test suite reads it, so a stale one cannot break a run.

Library tests live in `migrant_lib/` (see its CONTRIBUTING for postgres/mysql setup).
`make test` runs them, and the CLI tests in `tests/server_dbs.rs`, against throwaway docker
databases.

After changing the guide or a command's options, check its links, and the options that it names:

```bash
make docs-check
```

The minimum supported Rust version is `rust-version` in the manifests, which CI builds with.
Changing it also means changing the `msrv` job in `.github/workflows/ci.yml`.

The versions in `[workspace.dependencies]` are the lowest ones that build. The `minimal-versions` job
resolves them with `cargo +nightly update -Z direct-minimal-versions`: raise a version there when it
fails.


## Submitting Changes

Pull Requests should be made against main.
GitHub Actions will run the test suite on all PRs.
Remember to update the changelog!


## Releasing

- Run `cargo update` and `cargo audit` first: the release binaries and the Docker image are built with
  the versions in `Cargo.lock`. The `audit` workflow checks them every week
- `lib-v<version>` tags publish `migrant_macros` and then `migrant_lib` to crates.io. The two
  share a version: bump `migrant_macros/Cargo.toml` and the exact `migrant_macros` pin in
  `migrant_lib/Cargo.toml` with `migrant_lib`'s version
- `cli-v<version>` tags publish `migrant` to crates.io and attach release binaries to a GitHub release
- Tags must match the corresponding `Cargo.toml` version; tag `lib-v*` first when both change
- The README, `migrant_lib/src/lib.rs` (then run its `readme.sh`), `docs/landing/index.html`,
  `docker/Dockerfile`, and `install.md`, `library.md`, `recipes.md`, and `upgrading.md` in `docs/src/`
  name the release candidate to install. Update them with the version, which `docs/check.py` checks,
  and for 1.0.0 remove the `--version` options and the notes about 0.x
- The notes of the GitHub release are the entries of both changelogs for the version. Print them with
  `python3 .github/release_notes.py <version>`
