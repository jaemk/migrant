# Install

1.0 is a release candidate, and these pages describe it. `cargo install migrant`
without a `--version`, and the `jaemk/migrant:latest` image, are still 0.x.

The `migrant` CLI builds without any database features by default, so pick at
least one of `postgres` / `sqlite` / `mysql`. The `update` feature enables
`migrant self update`, and `vendored-openssl` statically links OpenSSL for
portable (musl) builds.

## Binary releases

Pre-built binaries for Linux (gnu and musl) and macOS, each for x86_64 and
aarch64, and for Windows are attached to each
[GitHub release](https://github.com/jaemk/migrant/releases), with their sha256
checksums in `SHA256SUMS`. The musl binaries are static.
Release binaries are built with all three database backends and the `update`
feature, so they can self-update:

```sh
migrant self update
```

## cargo

```sh
# with postgres
cargo install migrant --version 1.0.0-rc.12 --features postgres

# with bundled sqlite
cargo install migrant --version 1.0.0-rc.12 --features sqlite

# everything, including self-update
cargo install migrant --version 1.0.0-rc.12 --features 'postgres sqlite mysql update'
```

Note that a `cargo install` without the `update` feature cannot self-update. On
Linux the `postgres` and `mysql` features need the OpenSSL headers (`libssl-dev`)
unless `vendored-openssl` is enabled too. `postgres-rustls` and `mysql-rustls`, in
place of them, use rustls instead of OpenSSL. The `sqlite` feature bundles SQLite.

## Docker

An image for amd64 and arm64 is published as `jaemk/migrant`, with a tag per
version. Its entrypoint is `migrant`, and it runs in `/project`, so mount the
directory with your `Migrant.toml` there:

```sh
docker run --rm -v "$PWD:/project" jaemk/migrant:1.0.0-rc.12 status
```

It runs as user 10001, which can read a mounted project but usually not write to
it. For `new`, or a SQLite database in the project, run it as yourself with
`--user "$(id -u):$(id -g)"`. Add `-e DATABASE_URL` for each variable that the
settings file refers to. See [Deploy](recipes.md#deploy) for an image with your
migrations in it.

## As a library

Add `migrant_lib` to your project and enable a backend feature. See
[Using migrant_lib](library.md).

```toml
[dependencies]
migrant_lib = { version = "1.0.0-rc.12", features = ["postgres-native-tls"] }
```

Next: the [Quickstart](quickstart.md).
