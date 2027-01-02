# Changelog

## [1.0.0]
The first stable release. The latest one before it was 0.14.0, and this is an overview of what is new
  since. The entries of the release candidates and of 0.15.0, which was not published, have the details.

[Upgrading to 1.0](https://jaemk.github.io/migrant/guide/upgrading.html) has what to change when coming
  from 0.x or from a release candidate.

### Added
- `status`, `tui`, `check`, and `repair`
- Repeatable migrations, which run again when their SQL changes
- `--dry-run` for `apply` and `redo`, and `--format json` for scripts
- `--step N` for `apply` and `redo`
- A `-- migrant:no-transaction` directive for SQL that can't run in a transaction
- Binaries for Linux and macOS on aarch64 and for Windows, and a Docker image for arm64

### Changed
- A migration and its record are applied in one transaction
- Runs on postgres and mysql take a lock, so that concurrent ones take turns
- `apply` applies every pending migration
- A run fails before it applies anything when an applied migration has changed or is missing, or a
  pending one is out of order
- Update `migrant_lib` to 1.0.0. See the migrant_lib changelog
- Update the dependencies that the release binaries and the Docker image are built with. There are no
  other changes since 1.0.0-rc.15

## [1.0.0-rc.15]
### Added
- A hint for `sslrootcert` or `ssl-ca` in `database_params`, which names `ssl_cert_file`

### Changed
- Update `migrant_lib` to 1.0.0-rc.15. See the migrant_lib changelog

### Fixed
- An `ssl_cert_file` with several certificates works with postgres, and a postgres migration can
  `set role`. See the migrant_lib changelog
- `apply --dry-run --sql` ends a last statement that is followed by a comment ending in `;`, and resets
  the role after a postgres migration with a `set role`
- `tui` runs nothing when the migrations have changed since it asked, e.g. when another process applied
  one. It could revert a migration other than the one it named

## [1.0.0-rc.14]
### Changed
- Update `migrant_lib` to 1.0.0-rc.14. See the migrant_lib changelog
- `repair` accepts `yes` as well as `y`

### Fixed
- `shell` keeps a password that is the `password` parameter of a postgres `database_url` out of the
  arguments of `psql`, where other users of the machine can see it
- `apply --dry-run --sql` goes back to the configured mysql database after a migration with a `use`, as
  a run does, and starts a transaction with `start transaction` on mysql, since `begin` starts a block
  in MariaDB's `ORACLE` mode
- `apply` with `--force` or `--fake` on sqlite keeps the record of another run that applied the same
  migration in the meantime. It failed with a unique constraint error

## [1.0.0-rc.13]
### Added
- `init` asks for the SQLite file, or the URL of the server, in place of opening the template in the
  editor. A blank URL still opens it
- A command named as in other tools, e.g. `up`, `migrate`, `rollback`, or `create`, is an error that
  names the one that does it
- A hint for a database server that can't be reached, or is still starting
- `cargo binstall migrant` installs the binary of the GitHub release
- `shell` opens `mariadb` when there is no `mysqlsh` or `mysql`
- Hints for a `database_url` of a postgres connection pooler, or with a parameter of another client,
  e.g. Prisma's `schema`, and for a mysql cluster that prohibits the lock

### Changed
- Update `migrant_lib` to 1.0.0-rc.13. See the migrant_lib changelog
- `init` looks for an existing `Migrant.toml` before it asks anything, asks again for an answer that
  isn't valid, and asks for another directory when the current one is declined
- `apply` prints `Nothing to apply` or `Nothing to revert` when there was nothing to run
- `redo` prints the list once, after both halves
- `check` says how many migrations it found no problems in, or that there are none
- The error for a `--config` that is a directory says so
- `--help` groups the options that bypass a check, and the global ones
- `self completions --path` creates the directory of the file
- `tui` asks before `d` reverts a migration, starts at the next one to apply, wraps long lines of SQL,
  and has `g`/`G` and Home/End to select the first and last
- `new CreateUsers` suggests `create-users`

### Fixed
- `init --quiet` prints only errors
- Ctrl-c in `shell` goes to the client, e.g. to cancel a query. It also ended migrant, which left the
  client without the terminal
- Ctrl-c and `docker stop` end a container that runs `migrant`. They did nothing, so stopping it took
  until it was killed
- `shell` gives `mysqlsh` the password. It asked for it, since it ignores `MYSQL_PWD`
- `shell` works with MariaDB's client, installed as `mysql` or `mariadb`, when there is an `ssl-mode` or
  `ssl_cert_file`. It got an option that only MySQL's has
- `shell` has `psql` verify with the system's root certificates for `sslmode=verify-full`, as migrant
  does. It looked for a file in the home directory
- `--no-sync` works on a Percona XtraDB Cluster, which prohibits `GET_LOCK`. Creating the migrations
  table took a lock anyway
- Connecting to a hosted postgres. See the migrant_lib changelog
- `tui` quits after a run during which `q`, Esc, or ctrl-c was pressed. It ignored them
- The hint for a missing database feature installs this version. Without a `--version`, cargo installs
  0.x
- `self update` in a binary built without it has that hint too

## [1.0.0-rc.12]
### Added
- `redo --step N` reverts the latest N migrations and applies them again
- `redo --dry-run` prints what it would revert and apply
- `--format json` for `check` and `repair`

### Changed
- Update `migrant_lib` to 1.0.0-rc.12. See the migrant_lib changelog
- Update the dependencies that the release binaries and the Docker image are built with. Earlier ones
  were built with versions of `ctutils`, `h2`, `libz-sys`, `serde_json`, `url`, and
  `webpki-root-certs` that have RustSec advisories

## [1.0.0-rc.11]
### Changed
- Update `migrant_lib` to 1.0.0-rc.11. See the migrant_lib changelog
- `apply` fails at a migration with an unknown `-- migrant:` directive, e.g. the misspelled
  `-- migrant:no-transactions`, before running its SQL. It was ignored. `check` reports it, and `redo`
  reverts nothing for one in an `up.sql` or `down.sql` that it would run
- An error from creating or reading a file or directory of the migrations names it

### Fixed
- `shell` works with `mysqlsh` when the `database_url` or `database_params` have a parameter that it
  doesn't know, e.g. `tcp_connect_timeout_ms`
- `shell` connects both mysql clients through the `socket` parameter
- Find `up.sql` and `down.sql` with the extension in uppercase, which were ignored

## [1.0.0-rc.10]
### Changed
- Update `migrant_lib` to 1.0.0-rc.10. See the migrant_lib changelog

### Fixed
- `apply` waiting for another run's lock no longer fails when the server or the role limits how long a
  statement takes, e.g. postgres' `statement_timeout` and `lock_timeout`, mysql's `max_execution_time`,
  and mariadb's `max_statement_time`
- Run migrations on mariadb with `sql_mode = ORACLE`
- Accept a `database_url` like `sqlite:///C:/app.db` on Windows

## [1.0.0-rc.9]
### Added
- Hints for a user that the database rejects, and for one that can't create tables on postgres 15
  and later
- The error of a mysql migration has the number of the statement that failed, with a hint about the
  ones before it. There is a hint for `delimiter` lines too
- `--config` can follow the command, e.g. `migrant apply -c prod.toml`
- `-y` for `init --no-confirm`

### Changed
- Update `migrant_lib` to 1.0.0-rc.9. See the migrant_lib changelog
- `shell` exits with the status of the client. It was 0 also when the client failed
- `init --location` creates the directory
- A `.env` file with a line that can't be read is a warning. The line and those after it were ignored
  silently
- `setup` prints the database's own error when it can't connect, followed by a hint
- `repair` fails for a name that several migrations in need of a repair have, listing their tags. It
  repaired all of them

### Fixed
- A mysql migration with several statements fails when any of them does. Only an error in the first
  one was noticed. After another one `apply` recorded the migration, and the statements that followed
  it had not run. The release candidates and 0.x with `migrant_lib` 0.34 are affected, so compare the
  schema with the migrations that were applied
- With mysql's `autocommit` off, in the server's configuration or by an earlier migration of the run, a
  `-- migrant:no-transaction` migration and its record were lost, as was the record of `apply --fake`,
  while `apply` succeeded
- A `-- migrant:no-transaction` migration that leaves a transaction of its own open fails on sqlite and
  postgres, and is committed on mysql. `apply` succeeded, and the migration and its record were lost
- A closed stdout, as in `migrant apply | head`, no longer ends the command with a panic. It stopped
  `apply` before the remaining migrations
- A migration that changes the `search_path` on postgres, as the output of `pg_dump` does, or the
  database on mysql is recorded instead of failing
- `apply` and `redo` say that they are waiting for another run's lock
- The hints for statements that can't run in a transaction no longer suggest a directive that the file
  already has. There is one for the `psql` commands in the output of `pg_dump`
- `redo` reverts nothing when an `up.sql` that it would apply is blank. It failed after reverting
- `redo --format json` prints its document when it can't connect, or when it reverts nothing because
  it could not finish. It printed nothing to stdout
- `shell` connects the classic `mysql` client to an IPv6 host
- A postgres connection parameter with a space in it, e.g. `options=-c search_path=app`, reached the
  server, and `psql` in `shell`, with a `+` instead
- Connect to IPv6 hosts, and accept a `database_url` with an uppercase scheme

## [1.0.0-rc.8]
### Added
- `repair` accepts applied migrations that have changed and forgets ones that were deleted, by
  updating the migrations table without running any SQL
- `new --edit` opens the new `up.sql` in the editor
- `apply --dry-run --sql` prints the SQL that the run would execute, as a script
- Hints for a database that doesn't exist, and for SQL that can't run in a transaction

### Changed
- Update `migrant_lib` to 1.0.0-rc.8. See the migrant_lib changelog
- `new` doesn't connect to the database, or print the list of migrations
- `edit` opens the editor without waiting for ENTER
- The template that `init --type sqlite` writes has `database_path = "app.db"` instead of an empty
  path, which had to be edited first
- `which-config` doesn't read the file, so it works for one that is invalid
- `connect-string` only percent-encodes what a URL reserves. It encoded `.`, `-`, `_`, and `~` too
- `self update` only offers a prerelease to a binary that is one
- `apply` fails at a migration whose `up.sql` is blank. It recorded it with a warning, and writing the
  SQL afterwards was a checksum mismatch. A comment is enough if there is nothing to run, or pass
  `--allow-empty-up`
- `redo` fails before reverting anything when it could not finish, e.g. because another applied
  migration has changed
- Update `self_update` to 1.4 and with it `zip` to 9, for the security advisories against `zip`
  before 9.0.5

### Fixed
- `redo` applies the migration it reverted. It applied the first pending one, so with an earlier
  migration pending it reverted one and applied another, and with the latest migration applied out
  of order it failed after reverting it
- `redo --rerun-repeatable` re-runs the repeatable migrations, as does `redo` one that changed. They
  only ran with `--all`
- `self update` works in the release binaries. It downloaded the release and failed with `Archive
  extension 'tar' not supported`. Binaries through 1.0.0-rc.7 have to be replaced by hand

## [1.0.0-rc.7]
### Added
- `status`, `list`, and `tui` show applied migrations that are not in the migrations directory,
  marked `[!]`, and annotate ones applied out of order. `status --format json` has `missing` and
  `out_of_order`, per row and as counts
- `list`, `status`, `apply`, and `redo` warn when the migrations directory doesn't exist
- `new` warns when another migration has the same name
- `apply --allow-empty-down` and `redo --allow-empty-down` revert a migration whose `down.sql` is
  missing or blank by only removing its record
- What the library logs is printed to stderr: a created or upgraded migrations table, rewritten
  legacy tags, waiting for a locked sqlite database, and unexpected `.sql` files in a migration
  directory. It was dropped
- `-q`/`--quiet` prints only errors and the output a command is for. `-v`/`--verbose` adds debug
  messages, and `-vv` the database drivers'
- TLS connections to mysql, with the mysql clients' `ssl-mode` values and `ssl_cert_file`. The
  `mysql-rustls` build feature is an alternative to `mysql` that uses rustls
- `shell` passes `ssl_cert_file` on to `psql` and the mysql clients, and `ssl-mode` to the latter
- `status --format json` has a `schema_version`, now 1. Adding a field doesn't change it
- `init --url <URL>` writes a `database_url` instead of a template. `--url env:VAR` needs `--type`
- `edit` uses `$VISUAL` before `$EDITOR`, and either can have arguments, e.g. `code --wait`
- `check [DIR]` checks the migration files without a database: names, missing or blank files, and the
  rules for repeatable migrations
- `apply --format json` and `redo --format json` print what the run did, including one that failed
- `apply` warns when an `up.sql` is blank
- `tui` shows the state and SQL of the selected migration, and `t` applies through it, or reverts
  what was applied after it
- Release binaries for aarch64 Linux (gnu and musl), and a `SHA256SUMS` file on each GitHub release
- The Docker image is also built for arm64
- The error for a database this binary was built without says which features it has and how to
  install one with the missing feature

### Changed
- Update `migrant_lib` to 1.0.0-rc.7. See the migrant_lib changelog
- The Docker image's entrypoint is `migrant`, so `docker run jaemk/migrant migrant apply` is now
  `docker run jaemk/migrant apply`. It runs as user 10001 instead of root, in `/project`
- Postgres and mysql connections use TLS when the server offers it, without verifying the
  certificate, unless `sslmode` or `ssl-mode` says otherwise. They never did
- A relative `ssl_cert_file` resolves against the directory of `Migrant.toml`
- An unknown key in `Migrant.toml` is an error, as is a key for a different database. It was ignored,
  so a misspelled setting had no effect
- `database_password` is optional. `shell` then leaves `PGPASSWORD` and `MYSQL_PWD` as they are
- `status --check` exits with status 3 when the database is not up to date. 2 is also what invalid
  arguments exit with
- `apply` and `redo` exit with status 4 when a migration failed and `--force` continued past it. They
  exited with 0
- `--force=skip-failures` requires `--allow-out-of-order`, since it applies later migrations ahead of
  the failed one and the next run then needs that flag
- `apply` and `redo` print each migration's tag as `Applying: <tag>  ✓` (or `Reverting`,
  `Re-applying`), instead of the path of its file. A failure that `--force` continues past is
  printed to stderr
- In `tui`, `a` (apply all) and `D` (revert all) show what they would run and wait for `y`. A run
  gives up after waiting 5 seconds for another one's lock. It froze the interface until then
- `setup` says when it is done. It printed nothing
- Postgres connections show as `migrant` in `pg_stat_activity`, unless the connection parameters set
  an `application_name`
- A failed postgres migration is reported with the server's message, detail, hint, context, and the
  line of the SQL it failed at. It was only `db error`. A failed connection is reported with its
  cause
- `init` is an error when the directory already has a `Migrant.toml`. It was overwritten
- `migrant` and `migrant self` without a command print the help and exit with status 2. They printed
  a line pointing at `--help` and exited with 0
- Removed `self bash-completions`. Use `self completions bash`, with `--path` to write a file
- `edit <tag>` opens the migration with exactly that tag or name, if there is one. It asked which to
  open when other tags contain it
- `apply --to` with an unknown tag lists the tags that contain it, instead of calling it invalid. An
  invalid tag is reported as ``TagError: `<tag>`: <reason>``
- `apply --down` and `redo` fail at a migration whose `down.sql` is missing or blank. They removed
  its record and left its changes in place, so the next `apply` failed. A `down.sql` holding a
  comment is enough to say there is nothing to undo
- Only directories directly in the migrations directory are migrations. They were found at any
  depth; a `.sql` file nested deeper is now an error
- `status --check` also fails for an applied migration that is not in the migrations
  directory, which makes `apply` fail. It reported such a database as up to date
- A migration whose only change is its line endings (`\r\n` or `\n`) or a leading byte-order mark
  is no longer a checksum mismatch. See the upgrading guide for migrations an earlier release
  candidate applied from such files
- Projects sharing a mysql server, or a postgres database with different `migrations_table`s,
  don't wait for each other's runs. A run on mysql, or on postgres with a custom
  `migrations_table`, does not wait for one from an earlier release candidate
- On sqlite and postgres, a migration with its own `commit` or `rollback` fails and is not
  recorded. Remove it, or add a `-- migrant:no-transaction` comment line
- A migration that fails at commit (e.g. a deferred constraint) is reported with its tag, and
  `--force` applies to it
- `apply` upgrades a migrations table created by 0.x through 1.0.0-rc.2, so `setup` is no longer
  needed first. Commands that only read name the fix instead of failing with a driver error
- A `migrations_table` naming a table migrant didn't create is an error. `setup` added its columns
  to it, and on sqlite dropped the table's other columns
- On sqlite, `--lock-timeout SECS` bounds the wait for another connection's lock on the database

### Fixed
- The error for an invalid `Migrant.toml` no longer quotes the line, which could hold the password
- An empty `MIGRANT_CONFIG` is ignored. It was an error
- `init` and `edit` fail when they prompt and stdin is closed. Choosing a migration to edit looped
  forever, and the other prompts took it as a yes
- `init --default-from-env` without `--type` writes `migration_location` in `env:VAR` form too
- `shell` finds `mysqlsh.exe` on Windows
- `new` run twice with one name in the same second no longer empties the first migration's files
- A `.sql` file directly in the migrations directory is reported by its path, not as an invalid
  tag `migrations`
- Concurrent `apply` runs on one sqlite file apply each migration once. All but one could fail
  with `table ... already exists` or `database is locked`
- A sqlite `database_path` in a missing directory works with `apply`. `status`, `list`, `new`, and
  `apply --dry-run` read a missing database file as nothing applied without creating it
- A migration file holding only whitespace applies on mysql. It failed with `Query was empty`
- `apply` and `redo` work on MariaDB, where they failed with `could not acquire mysql advisory
  lock`
- A migration file starting with a UTF-8 byte-order mark applies on postgres, and a directive on
  its first line is recognized

## [1.0.0-rc.6]
### Added
- `apply --all` runs every remaining migration in the chosen direction, so `apply --down --all`
  reverts every applied migration. It conflicts with `--step`
- `postgres-rustls` feature: postgres TLS through rustls instead of the platform library
- `apply --to TAG` applies through TAG, or with `--down` reverts back to it. TAG may omit the
  timestamp
- `apply --dry-run` prints the migrations a run would apply or revert
- `status --check` exits with status 2 when a migration is pending or changed since applied
- `--config <path>` and `MIGRANT_CONFIG` select the settings file instead of searching upward.
  `init` rejects `--config`; use `init --location`
- `Migrant.toml` accepts `database_url` (e.g. `database_url = "env:DATABASE_URL"`) in place of
  `database_type` and the connection keys
- `Migrant.toml` accepts `migrations_table` to record applied migrations in a table other than
  `__migrant_migrations`
- `apply --lock-timeout SECS` and `redo --lock-timeout SECS` fail instead of waiting longer
  than SECS for another run's advisory lock
- `self completions <bash|zsh|fish|elvish|powershell> [--path PATH]` prints or writes shell
  completions. `self bash-completions` is hidden but still works

### Changed
- Update `migrant_lib` to 1.0.0-rc.6. See the migrant_lib changelog
- `apply` creates a missing `__migrant_migrations` table, so a fresh database needs no `setup`
  first. `status`, `list`, `tui`, and `apply --down` read a database without the table as
  nothing applied instead of erroring
- `status --format json` rows carry `pending` (the next `apply` runs it) instead of `stale`,
  plus `drifted`, `applied_at` (unix seconds), `checksum`, and `recorded_checksum`. The summary
  `pending` count includes repeatable re-runs, and the `stale` count is replaced by `drifted`.
  The text summary drops `, N stale` and adds `, N changed since applied` when non-zero
- `status`, `list`, and `tui` annotate an applied migration whose SQL changed
  `(changed since applied)`
- A failed unknown-tag, ordering, or checksum check prints a `hint:` line naming the CLI flag
  that opts out, instead of the library method name in the error message
- An invalid tag is reported as ``TagError: invalid tag `<tag>`: <reason>``
- `init`, `list`, `edit`, and `shell` are implemented in the binary instead of `migrant_lib`.
  `edit` reports a non-zero editor exit as an error

### Fixed
- Postgres: `setup` creates the migrations table when a `__migrant_migrations` table exists only
  in another schema
- Postgres: `sslmode` follows libpq. `require` no longer verifies the certificate unless
  `ssl_cert_file` is set, and `verify-ca`/`verify-full` connect instead of failing to parse

## [1.0.0-rc.5]
### Changed
- An unparseable `Migrant.toml` is reported as a config error naming the file
- Update bundled SQLite (`rusqlite` 0.44); minimum supported Rust version is 1.89
- Update `migrant_lib` to 1.0.0-rc.5; `chrono` is no longer a dependency. See the migrant_lib
  changelog
- `apply --step N` runs as a single run under one advisory lock (`Migrator::step`), instead of
  N separate runs. With `--force=skip-failures`, a skipped migration counts toward `N` and the
  run continues with the next one
- A failed migration is reported as ``MigrationFailed: `<tag>` (<Direction>): <error>``,
  naming the migration, instead of `MigrationError: Migration was unsuccessful...`

## [1.0.0-rc.4]
### Fixed
- Applied tags recorded by versions before 1.0.0-rc.3 are matched to their migrations again.
  Those versions truncated a timestamped tag's name at its first `_`, recording the directory
  `20260505000000_s3_storage` as `20260505000000_s3`; rc.3 compares the full directory name, so
  `apply` failed with `MigrationNotFound` and `list` showed such migrations as unapplied. An
  applied tag now matches an available migration if it is equal to it or to its legacy-truncated
  form (same timestamp, name cut at the first `_`). `list`, `status`, `apply`, `redo`, and the
  unknown-tag check all use this matching, so nothing is re-applied or reported unknown
- `migrant setup` rewrites legacy-truncated applied tags to the full tag of the migration they
  belong to, and logs each rewrite. A truncated tag that could belong to more than one migration
  (same timestamp and name prefix) is not rewritten, and is still reported as an unknown applied
  tag

## [1.0.0-rc.3]
### Added
- An up run verifies that each already-applied migration still matches its recorded checksum
  and aborts with `ChecksumMismatch` if one changed since it was applied. `apply` and `redo`
  accept `--allow-checksum-mismatch` (library: `Migrator::allow_checksum_mismatch`) to apply
  despite the drift. Programmatic migrations and rows with a null recorded checksum are not
  checked
- Repeatable migrations: a migration whose up-SQL carries the `-- migrant:repeatable` directive
  re-runs whenever its checksum changes, instead of applying exactly once. They run after all
  pending versioned migrations, keep a single bookkeeping row updated in place, and are never
  reverted by `apply --down` or `redo`. `new --repeatable <tag>` creates one (an `up.sql` seeded
  with the directive, and no `down.sql`)
- `apply` and `redo` accept `--rerun-repeatable` to re-run every repeatable migration even if
  its SQL has not changed, since editing the file is otherwise the only trigger
- `redo` prints a note naming the applied repeatable migrations it will not revert, since it
  targets the most recent versioned migration instead
- `status` reports whether each migration is repeatable and whether it is stale (due to re-run),
  with a `stale` summary count. Text output annotates repeatable rows and marks stale ones `[~]`;
  the JSON rows gain `repeatable` and `stale` fields
- `apply` accepts `--step N` to apply exactly N migrations, in either direction
- `apply` and `redo` accept `--allow-unknown-tags` to permit a run when the database has an
  applied tag not present in the defined migration set, and `--allow-out-of-order` to permit
  applying migrations out of their defined order. Both are off by default: an unknown applied
  tag or an out-of-order pending migration now aborts the run with an error

### Changed
- `apply` applies all pending migrations by default, instead of just the next one. Use
  `--step 1`, or `--down` (which remains single-step by default), to move one migration at a
  time
- A migration directory no longer needs a `down.sql`. A migration with no down file is a no-op
  in the down direction: reverting it removes its bookkeeping row without running SQL
- The `__migrant_migrations` bookkeeping table is now multi-column (`id`, `tag`, `checksum`,
  `applied_at`, `is_repeatable`) instead of a single `tag` column. Each applied migration now
  records a sha256 checksum of its up-SQL (null for programmatic migrations), an applied-at
  timestamp, and whether it is repeatable, and applied order is tracked by `id` rather than
  inferred from file/tag order. `redo` and `apply --down` now target the most-recently-applied
  migration by this recorded order.

  `migrant setup` upgrades a table created by an earlier version (0.x through 1.0.0-rc.2) in
  place, so no manual SQL is needed: postgres adds the missing columns in a transaction under
  an exclusive table lock, mysql adds them under the migration advisory lock, and sqlite
  rebuilds the table, since it cannot add a primary key with `alter table`. Existing rows get
  `id`s in the order they were inserted, a null `checksum` (so no drift check), and
  `is_repeatable` false; rows with a null `tag` are dropped and `tag` becomes `not null`.
  Concurrent `setup` runs are safe: the columns are re-checked once the lock is held.

  Run `migrant setup` once after upgrading, before `apply`. `apply`, `status`, and the other
  commands do not upgrade the table, and fail on the missing columns until `setup` has run.

### Fixed
- Timestamped tags may contain `_` in the name part (`[0-9]{14}_[a-z0-9_-]+`), as 0.x accepted;
  rc.2 applied such migrations from disk and then rejected their tag when read back from the
  database. Migration directories with invalid names now error during discovery

### Removed
- `apply --all`. Applying all pending migrations is now the default; use `--step N` if you
  need to control how many migrations move

## [1.0.0-rc.2]
### Added
- `migrant status` reports every managed migration's applied/pending state with summary counts,
  as pretty text (`--format text`, the default) or JSON (`--format json`) for scripting
- `apply` and `redo` accept `--no-sync` to disable the cross-process advisory lock, for when
  migration runs are serialized by an external mechanism. On `redo` it applies to both the down
  and up runs

### Changed
- Update `migrant_lib` to 1.0.0-rc.2: owned-`self` builder chains for the settings builders and
  `Migrator`, `#[non_exhaustive]` `DbKind`/`ForceMode`, and `MigrationStatus` field accessors.
  See the migrant_lib changelog. These are source-compatible for existing chained call sites

### Removed
- `migrant_lib`'s deprecated `d-sqlite`/`d-postgres`/`d-mysql`/`d-all` feature aliases. Use
  `sqlite`/`postgres`/`mysql`/`all`

## [1.0.0-rc.1]
### Added
- `--force` takes an optional mode: bare `--force` (or `--force=accept-failures`) records a
  failed migration as applied and continues; `--force=skip-failures` continues without
  recording it, so the next run retries it
- `migrant shell` falls back to the classic `mysql` client when `mysqlsh` is not on `PATH`
- `database_port` in `Migrant.toml` accepts a TOML integer or a string

### Changed
- Update `migrant_lib` to 1.0.0-rc.1
- `apply` and `redo` no longer treat an already-up-to-date database as an error; a run with
  nothing to apply now succeeds
- Running any subcommand other than `init` without a `Migrant.toml` now errors with a
  pointer to `migrant init`, instead of starting the interactive config-creation flow
- `apply`/`redo` no longer need a manual reload before running: the migrator re-reads
  applied state itself (see migrant_lib changelog)

## [0.15.0]
### Added
- `migrant tui` subcommand: interactive terminal UI for viewing and applying migrations
- GitHub Actions CI and release workflows. Releases are triggered by tags:
  `lib-v*` publishes `migrant_lib`, `cli-v*` publishes `migrant` and builds release binaries
- `vendored-openssl` feature for static (musl) builds
- `Migrator::synchronized` (default on): serialize migration runs across processes with a
  database advisory lock (postgres `pg_advisory_lock`, mysql `GET_LOCK`); no-op on sqlite.
  A server connection is recovered in place on error rather than dropped, so the lock is held
  for the whole run, including a `force`d run continuing past a failed migration
- `EmbeddedMigration::no_transaction` / `FileMigration::no_transaction` and
  `Migratable::use_transaction(direction)` to opt a migration out of transaction
  wrapping, resolved per direction
- `-- migrant:no-transaction` SQL directive to opt a single direction out from
  the migration file itself (works for `migrant` CLI file migrations); a
  directive in the SQL takes precedence over the builder flag

### Changed
- Update `migrant_lib` to 0.35
- Each migration's SQL and its `__migrant_migrations` bookkeeping row are now applied in a
  single transaction by default, so a failed migration leaves no partial state or record.
  Migration SQL should no longer include its own `begin`/`commit`
- Port CLI from clap 2 to clap 4, preserving the existing interface
- `self update` now resolves `cli-v*` release tags
- Replace `dotenv` with `dotenvy`, `error-chain` with plain error types
- Update to edition 2021

### Removed
- Travis CI

----

## [0.12.0]
### Added

### Changed
- Update `migrant_lib`

### Removed

----

## [0.11.4]
### Added
- Integration tests

### Changed
- Crate / program description

### Removed

----

## [0.11.3]
### Added

### Changed
- Update migrant_lib - improves invalid tag error messages

### Removed

----

## [0.11.2]
### Added

### Changed
- Update `migrant_lib`

### Removed

----

## [0.11.1]
### Added

### Changed
- Update `migrant_lib`

### Removed

----

## [0.11.0]
### Added
- MySQL support!

### Changed
- Update database feature flags to be more consistent
    - `postgres, sqlite, mysql`
- Update crate keywords

### Removed

----

## [0.10.4]
### Added

### Changed
- Update deps (migrant_lib postgres default port fix)

### Removed

----

## [0.10.3]
### Added

### Changed
- For the `bash-completions` subcommand, write the success message to stderr so the
  stdout of the command can be redirected to a file
- Update deps
- Cleanup
- Update cargo excluded items

### Removed

----

## [0.10.2]
### Added

### Changed
- Update deps
- Update readme

### Removed

----

## [0.10.1]
### Added

### Changed
- Fix 0.10.0 changelog entry
- Update config file name in README and `help`

### Removed

----

## [0.10.0]
### Added

### Changed
- Config file renamed from `.migrant.toml` to `Migrant.toml`
    - In sqlite configs, `database_name` parameter is now `database_path` and can be either an absolute
      or relative (to the config file dir) path.
    - Config file must be renamed (and `database_name` changed to `database_path`) or re-initialized.

### Removed

----

## [0.9.11]
### Added

### Changed
- Update dependencies

### Removed

