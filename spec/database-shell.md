# Database Shell

shell subcommand opening an interactive REPL to the configured database.

## SHELL-1

`migrant shell` opens the backend's interactive client connected to the configured
database: `sqlite3`, `psql`, or for mysql the first one on `$PATH` of the MySQL Shell (`mysqlsh`),
`mysql`, and `mariadb`. The password of a server database is never in argv, also when it is the
`password` parameter of a postgres `database_url`. It is in the environment
(`PGPASSWORD`/`MYSQL_PWD`), or for `mysqlsh`, which ignores `MYSQL_PWD`, in an option file that is a
pipe (`--defaults-extra-file=/dev/fd/N`). On Windows `mysqlsh` asks for it. Coverage:
`postgres_shell_keeps_password_out_of_argv`, `shell_gives_mysqlsh_the_password`,
`an_option_file_has_any_password`.

## SHELL-2

It exits with the client's status, or 1 if a signal ended the client. Coverage:
`shell_exits_with_the_status_of_the_client`.

## SHELL-3

The mysql clients don't get the connection parameters of the `database_url` or `database_params`,
which are the driver's, and `mysqlsh` fails on one that it doesn't know. The ssl mode and
certificate are passed as arguments, and `socket` as `--socket` with the host `localhost`, the only
one for which the clients use a socket. Coverage:
`mysql_shells_get_the_socket_and_no_driver_parameters`.

## SHELL-4

`psql` verifies as migrant does. It gets `ssl_cert_file` as `PGSSLROOTCERT`, with `verify-full` when no
`sslmode` is set. Without the file, `sslmode=verify-full` sets `PGSSLROOTCERT=system`, since psql's own
default is a file in the home directory. Coverage: `shell_connects_with_the_configured_tls`.

## SHELL-5

MariaDB's client, a `mysql` whose `--version` names MariaDB or a `mariadb`, gets its own TLS options,
since it fails on `--ssl-mode`. It verifies the server with `--ssl-verify-server-cert` and the
certificate when `ssl_cert_file` is set or the mode is `VERIFY_CA` or `VERIFY_IDENTITY`, has no TLS with
`DISABLED`, and otherwise uses TLS if the server offers it. That is less than `REQUIRED`, so there is a
warning for it. Coverage: `shell_finds_the_mariadb_client`, `shell_connects_with_the_configured_tls`.

## SHELL-6

On unix the client replaces migrant's process, so that signals go to it alone. The ctrl-c that cancels
a query would end a migrant that waits for the client, and the client would lose the terminal to the
calling shell. An error names the client that isn't on `$PATH`. Coverage: `shell_becomes_the_client`.

Coverage: unit tests in `src/commands.rs` (all backends, both mysql clients,
percent-decoded mysql client args, in-memory sqlite error).
