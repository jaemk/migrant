# Database backends

migrant supports SQLite, PostgreSQL, and MySQL. Each is behind a cargo feature so
you only build the drivers you need.

| Database | CLI feature | Library feature | Driver |
|----------|-------------|-----------------|--------|
| SQLite | `sqlite` | `sqlite` | rusqlite |
| PostgreSQL | `postgres`, `postgres-rustls` | `postgres`, `postgres-native-tls`, `postgres-rustls` | postgres |
| MySQL | `mysql` | `mysql` | mysql |

The library also has `all` to enable `sqlite`, `postgres-native-tls`, and
`mysql`, and `bundled-sqlite` to enable
`sqlite` with the SQLite C library compiled in. No backend is enabled by
default; invoking an operation whose feature is disabled returns
`Error::FeatureRequired` rather than panicking.

## SQLite

File-backed or in-memory. The `sqlite` CLI feature bundles SQLite; the library's
`sqlite` feature links the system SQLite, and `bundled-sqlite` builds it in
instead. DDL is transactional, so migrations roll back cleanly on failure.

Only one rusqlite version can link SQLite in a build, so an application that
also uses rusqlite must use the same major version as `migrant_lib` (re-exported
as `migrant_lib::rusqlite`).

An in-memory database (`:memory:`) lives entirely in one connection. migrant
keeps that connection alive for the life of the `Config` and its clones, so
migrations and later queries see the same database. See
[Using migrant_lib](library.md).

## PostgreSQL

DDL is transactional except for a handful of statements that cannot run in a
transaction block (`CREATE INDEX CONCURRENTLY`, `ALTER TYPE ... ADD VALUE`,
`VACUUM`, and similar). Opt those migrations out with the
`-- migrant:no-transaction` directive; see [Transactions](transactions.md).

The library's `postgres` feature has no TLS. Add a TLS backend with
`postgres-native-tls` (OpenSSL, Secure Transport, or SChannel) or
`postgres-rustls` (rustls with the system roots). With both enabled, rustls is
used. The CLI's `postgres` feature includes `postgres-native-tls`, and its
`postgres-rustls` feature switches to rustls.

`sslmode` (in `database_params`) follows libpq. The chain is verified against
`ssl_cert_file` when set, otherwise the system roots:

| `sslmode` | TLS | verifies |
|-----------|-----|----------|
| absent | no | as `verify-full` when `ssl_cert_file` is set |
| `disable` | no | - |
| `prefer` | if the server offers it | nothing |
| `require` | yes | nothing, or the chain when `ssl_cert_file` is set |
| `verify-ca` | yes | the chain |
| `verify-full` | yes | the chain and the hostname |

Any other `sslmode` is an `Error::Config`. A TLS `sslmode` without a TLS backend
is `Error::FeatureRequired`.

## MySQL / MariaDB

DDL commits implicitly, one statement at a time. A transaction cannot roll back
DDL, so transaction wrapping only makes pure-DML migrations atomic. This is a
property of the database; the `-- migrant:no-transaction` directive and
`no_transaction()` do not change it. Plan MySQL DDL migrations so a partial
application is safe to retry.

## Static builds

The CLI's `vendored-openssl` feature statically links OpenSSL for portable
(musl) builds. Release binaries are built with all three database backends and
the `update` feature (the musl target also enables `vendored-openssl`).
