# Database Shell

shell subcommand opening an interactive REPL to the configured database.

## SHELL-1

`migrant shell` opens the backend's interactive client connected to the configured
database: `sqlite3`, `psql`, or for mysql the MySQL Shell (`mysqlsh`) when it is on
`$PATH` and the classic `mysql` client otherwise. Server-database passwords are passed
via environment (`PGPASSWORD`/`MYSQL_PWD`), never in argv.

## SHELL-2

It exits with the client's status, or 1 if a signal ended the client. Coverage:
`shell_exits_with_the_status_of_the_client`.

## SHELL-3

The mysql clients don't get the connection parameters of the `database_url` or `database_params`,
which are the driver's, and `mysqlsh` fails on one that it doesn't know. The ssl mode and
certificate are passed as arguments, and `socket` as `--socket` with the host `localhost`, the only
one for which the clients use a socket. Coverage:
`mysql_shells_get_the_socket_and_no_driver_parameters`.

Coverage: unit tests in `src/commands.rs` (all backends, both mysql clients,
percent-decoded mysql client args, in-memory sqlite error).
