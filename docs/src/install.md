# Install

1.0 is a release candidate, and these pages describe it. `cargo install migrant`
without a `--version`, and the `jaemk/migrant:latest` image, are still 0.x.

## Binary releases

Each [GitHub release](https://github.com/jaemk/migrant/releases) has binaries for Linux
and macOS, for x86_64 and aarch64, and for Windows, built with every database and
`migrant self update`. For Linux take the `musl` one, which is static. e.g.

```sh
curl -LO https://github.com/jaemk/migrant/releases/download/cli-v1.0.0-rc.13/migrant-cli-v1.0.0-rc.13-x86_64-unknown-linux-musl.tar.gz
tar xzf migrant-cli-v1.0.0-rc.13-x86_64-unknown-linux-musl.tar.gz
install migrant-cli-v1.0.0-rc.13-x86_64-unknown-linux-musl/migrant ~/.local/bin/
```

On an Apple silicon Mac it is `aarch64-apple-darwin` in place of
`x86_64-unknown-linux-musl`. `SHA256SUMS` in the release has the checksums. After that,
`migrant self update` replaces the binary with the latest release.

## cargo

No database is enabled by default, so name at least one:

```sh
# with bundled sqlite
cargo install migrant --version 1.0.0-rc.13 --features sqlite

# with postgres
cargo install migrant --version 1.0.0-rc.13 --features postgres

# everything, including self-update
cargo install migrant --version 1.0.0-rc.13 --features 'postgres sqlite mysql update'
```

`cargo binstall migrant@1.0.0-rc.13` downloads the release binary instead of building it.

| feature | |
| --- | --- |
| `sqlite` | SQLite, bundled |
| `postgres`, `mysql` | PostgreSQL, and MySQL or MariaDB. They need the OpenSSL headers on Linux (`libssl-dev`), unless `vendored-openssl` is enabled too, which builds OpenSSL and links it statically |
| `postgres-rustls`, `mysql-rustls` | in place of those two, with rustls for TLS |
| `update` | `migrant self update` |

## Docker

An image for amd64 and arm64 is published as `jaemk/migrant`, with a tag per
version. Its entrypoint is `migrant`, and it runs in `/project`, so mount the
directory with your `Migrant.toml` there:

```sh
docker run --rm -v "$PWD:/project" jaemk/migrant:1.0.0-rc.13 status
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
migrant_lib = { version = "1.0.0-rc.13", features = ["postgres-native-tls"] }
```

## Shell completions

`migrant self completions <bash|zsh|fish|elvish|powershell>` prints a completion script,
e.g. for bash:

```sh
migrant self completions bash --path ~/.local/share/bash-completion/completions/migrant
```

Next: the [Quickstart](quickstart.md).
