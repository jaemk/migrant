# Database backends

migrant supports SQLite, PostgreSQL, and MySQL. Each is behind a cargo feature so
you only build the drivers you need.

| Database | CLI feature | Library feature | Driver |
|----------|-------------|-----------------|--------|
| SQLite | `sqlite` | `sqlite` | rusqlite |
| PostgreSQL | `postgres`, `postgres-rustls` | `postgres`, `postgres-native-tls`, `postgres-rustls` | postgres |
| MySQL | `mysql`, `mysql-rustls` | `mysql`, `mysql-native-tls`, `mysql-rustls` | mysql |

The library also has `all` to enable `sqlite`, `postgres-native-tls`, and
`mysql-native-tls`, and `bundled-sqlite` to enable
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

`sslmode` (in `database_params`) follows libpq, including the default. The chain is verified against
`ssl_cert_file` when set, otherwise the system roots:

| `sslmode` | TLS | verifies |
|-----------|-----|----------|
| absent | if the server offers it | nothing, or as `verify-full` when `ssl_cert_file` is set |
| `disable` | no | - |
| `prefer` | if the server offers it | nothing |
| `require` | yes | nothing, or the chain when `ssl_cert_file` is set |
| `verify-ca` | yes | the chain |
| `verify-full` | yes | the chain and the hostname |

With an absent `sslmode` or `prefer`, a connection is made without TLS when the
handshake fails or `pg_hba.conf` rejects the user over TLS.

Any other `sslmode` is an `Error::Config`. Without a TLS backend, an absent
`sslmode` connects without TLS, and one that asks for TLS is
`Error::FeatureRequired`.

Connections have the `application_name` `migrant`, which `pg_stat_activity` shows,
unless `database_params` or the `database_url` sets another. `connect_timeout`, in
seconds, is another parameter the driver takes; there is none by default.

## MySQL / MariaDB

DDL commits implicitly, one statement at a time. A transaction cannot roll back
DDL, so transaction wrapping only makes pure-DML migrations atomic. This is a
property of the database; the `-- migrant:no-transaction` directive and
`no_transaction()` do not change it. Plan MySQL DDL migrations so a partial
application is safe to retry.

The library's `mysql` feature has no TLS. Add a TLS backend with
`mysql-native-tls` (OpenSSL, Secure Transport, or SChannel) or `mysql-rustls`.
The CLI's `mysql` feature includes `mysql-native-tls`, and its `mysql-rustls`
feature is an alternative to `mysql`. The driver builds with one backend at most,
so a build with both fails. That includes an application whose own `mysql`
dependency enables the other one.

`ssl-mode` (in `database_params` or a `database_url`) takes the values of the
MySQL clients, in any case:

| `ssl-mode` | TLS | verifies |
|------------|-----|----------|
| absent | if the server offers it | nothing, or as `VERIFY_IDENTITY` when `ssl_cert_file` is set |
| `DISABLED` | no | - |
| `PREFERRED` | if the server offers it | nothing |
| `REQUIRED` | yes | nothing, or the chain when `ssl_cert_file` is set |
| `VERIFY_CA` | yes | the chain |
| `VERIFY_IDENTITY` | yes | the chain and the hostname |

The chain is verified against `ssl_cert_file` and the backend's own roots: the
system's, or the Mozilla roots that are built into `mysql-rustls`. The driver
can't trust `ssl_cert_file` alone, so prefer `VERIFY_IDENTITY` to `VERIFY_CA`,
which accepts any certificate from a public CA.

A client certificate is set with the driver's parameters: `pkcs12_path` and
`pkcs12_pass` with `mysql-native-tls`, or `cert_chain_path` and `priv_key_path`
with `mysql-rustls`. `tcp_connect_timeout_ms` bounds the wait for a connection.

## Static builds

The CLI's `vendored-openssl` feature statically links OpenSSL for portable
(musl) builds. Release binaries are built with all three database backends and
the `update` feature (the musl target also enables `vendored-openssl`).
