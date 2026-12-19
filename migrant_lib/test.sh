#!/bin/bash
# Run the migrant_lib test suite against throwaway docker databases.
#
# Sqlite tests are self-contained (bundled, temp files / in-memory).
# Postgres and mysql tests are gated on POSTGRES_TEST_CONN_STR /
# MYSQL_TEST_CONN_STR; this script provides both via docker, and runs the mysql
# tests against MariaDB too.
set -e

cd "$(dirname "$0")"

PG_CONTAINER=migrant-test-pg
PG_TLS_CONTAINER=migrant-test-pg-tls
MYSQL_TLS_CONTAINER=migrant-test-mysql-tls
MYSQL_CONTAINER=migrant-test-mysql
MARIADB_CONTAINER=migrant-test-mariadb
PG_PORT="${PG_PORT:-15432}"
PG_TLS_PORT="${PG_TLS_PORT:-15433}"
MYSQL_PORT="${MYSQL_PORT:-13306}"
MARIADB_PORT="${MARIADB_PORT:-13307}"
MYSQL_TLS_PORT="${MYSQL_TLS_PORT:-13308}"
TLS_DIR="$(mktemp -d)"
MARIADB_LOG="$(mktemp)"

cleanup() {
    docker stop -t 1 "$PG_CONTAINER" "$PG_TLS_CONTAINER" "$MYSQL_CONTAINER" \
        "$MYSQL_TLS_CONTAINER" "$MARIADB_CONTAINER" \
        >/dev/null 2>&1 || true
    rm -rf "$TLS_DIR" "$MARIADB_LOG"
}
trap cleanup EXIT

# The data directories are in memory, which starts and syncs faster.
docker run -d --rm --name "$PG_CONTAINER" \
    --tmpfs /var/lib/postgresql/data \
    -e POSTGRES_USER=migrant \
    -e POSTGRES_PASSWORD=pass \
    -e POSTGRES_DB=migrant_test \
    -p "$PG_PORT:5432" \
    postgres:16-alpine >/dev/null

docker run -d --rm --name "$MYSQL_CONTAINER" \
    --tmpfs /var/lib/mysql \
    -e MYSQL_ROOT_PASSWORD=rootpass \
    -e MYSQL_DATABASE=migrant_test \
    -e MYSQL_USER=migrant \
    -e MYSQL_PASSWORD=pass \
    -p "$MYSQL_PORT:3306" \
    mysql:8 >/dev/null

docker run -d --rm --name "$MARIADB_CONTAINER" \
    --tmpfs /var/lib/mysql \
    -e MARIADB_ROOT_PASSWORD=rootpass \
    -e MARIADB_DATABASE=migrant_test \
    -e MARIADB_USER=migrant \
    -e MARIADB_PASSWORD=pass \
    -p "$MARIADB_PORT:3306" \
    mariadb:11 >/dev/null

bash tls-certs.sh "$TLS_DIR"
bash tls-postgres.sh "$PG_TLS_CONTAINER" "$PG_TLS_PORT" "$TLS_DIR" &
pg_tls_start=$!
bash tls-mysql.sh "$MYSQL_TLS_CONTAINER" "$MYSQL_TLS_PORT" "$TLS_DIR" &
mysql_tls_start=$!

# These need no database, so they run and build while the servers start.
set -x
cargo test
cargo test --features all,tokio,embed --no-run
set +x

echo "waiting for postgres..."
until docker exec "$PG_CONTAINER" pg_isready -U migrant >/dev/null 2>&1; do sleep 1; done
# ping over tcp: the mysql and mariadb images' temporary init server is
# socket-only, so a plain (socket) ping succeeds before the real server is
# accepting tcp connections
echo "waiting for mysql..."
until docker exec "$MYSQL_CONTAINER" mysqladmin ping --protocol=tcp -h127.0.0.1 -prootpass >/dev/null 2>&1; do sleep 1; done
echo "waiting for mariadb..."
until docker exec "$MARIADB_CONTAINER" mariadb-admin ping --protocol=tcp -h127.0.0.1 -prootpass >/dev/null 2>&1; do sleep 1; done

wait "$pg_tls_start"
wait "$mysql_tls_start"

export TLS_TEST_CA="$TLS_DIR/ca.crt"
export POSTGRES_TLS_TEST_CONN_STR="postgres://migrant:pass@localhost:$PG_TLS_PORT/migrant_test"
export MYSQL_TLS_TEST_CONN_STR="mysql://root:rootpass@localhost:$MYSQL_TLS_PORT/migrant_test"

set -x
# MariaDB has a server of its own, so its tests run alongside the others.
MYSQL_TEST_CONN_STR="mysql://migrant:pass@localhost:$MARIADB_PORT/migrant_test" \
    cargo test --features all,tokio,embed --lib --test server_dbs mysql -- --nocapture \
    >"$MARIADB_LOG" 2>&1 &
mariadb_tests=$!
POSTGRES_TEST_CONN_STR="postgres://migrant:pass@localhost:$PG_PORT/migrant_test" \
MYSQL_TEST_CONN_STR="mysql://migrant:pass@localhost:$MYSQL_PORT/migrant_test" \
    cargo test --features all,tokio,embed -- --nocapture
mariadb_status=0
wait "$mariadb_tests" || mariadb_status=$?
cat "$MARIADB_LOG"
[ "$mariadb_status" = 0 ]
POSTGRES_TEST_CONN_STR="postgres://migrant:pass@localhost:$PG_PORT/migrant_test" \
MYSQL_TEST_CONN_STR="mysql://migrant:pass@localhost:$MYSQL_PORT/migrant_test" \
    cargo test --features sqlite,postgres-rustls,mysql-rustls \
    --test pg_tls --test mysql_tls --test server_dbs -- --nocapture
cargo test --features postgres,mysql --test pg_tls --test mysql_tls
set +x

echo ""
echo "** Tests complete! **"
