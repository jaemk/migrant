#!/bin/bash
# Start a TLS postgres container for `tests/pg_tls.rs`, with the certificates
# from `tls-certs.sh`. The `plain_only` user can only connect without TLS.
#
# Usage: tls-postgres.sh <container-name> <host-port> <cert-dir>
set -euo pipefail

NAME="$1"
PORT="$2"
DIR="$3"

printf '%s\n' \
    "local all all trust" \
    "hostssl all plain_only all reject" \
    "host all all all scram-sha-256" > "$DIR/pg_hba.conf"
printf '%s\n' \
    "create role plain_only login password 'pass';" \
    "grant create on schema public to plain_only;" > "$DIR/init.sql"

docker run -d --rm --name "$NAME" \
    --tmpfs /pgdata \
    -e PGDATA=/pgdata \
    -e POSTGRES_USER=migrant \
    -e POSTGRES_PASSWORD=pass \
    -e POSTGRES_DB=migrant_test \
    -p "$PORT:5432" \
    -v "$DIR:/certs:ro" \
    --entrypoint sh \
    postgres:18-alpine \
    -c 'cp /certs/server.crt /certs/server.key /certs/pg_hba.conf /tmp/ \
        && chown postgres /tmp/server.crt /tmp/server.key /tmp/pg_hba.conf \
        && chmod 600 /tmp/server.key \
        && cp /certs/init.sql /docker-entrypoint-initdb.d/ \
        && chmod 644 /docker-entrypoint-initdb.d/init.sql \
        && exec docker-entrypoint.sh postgres -c ssl=on -c hba_file=/tmp/pg_hba.conf \
            -c ssl_cert_file=/tmp/server.crt -c ssl_key_file=/tmp/server.key' >/dev/null

echo "waiting for tls postgres..."
# over tcp: the init server is socket-only, so a socket check passes too early
until docker exec "$NAME" pg_isready -h 127.0.0.1 -U migrant >/dev/null 2>&1; do sleep 1; done
