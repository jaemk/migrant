#!/bin/bash
# Start a TLS mysql container for `tests/mysql_tls.rs`, with the certificates
# from `tls-certs.sh`.
#
# Usage: tls-mysql.sh <container-name> <host-port> <cert-dir>
set -euo pipefail

NAME="$1"
PORT="$2"
DIR="$3"

docker run -d --rm --name "$NAME" \
    --tmpfs /var/lib/mysql \
    -e MYSQL_ROOT_PASSWORD=rootpass \
    -e MYSQL_DATABASE=migrant_test \
    -p "$PORT:3306" \
    -v "$DIR:/certs:ro" \
    --entrypoint sh \
    mysql:9 \
    -c 'mkdir /tls && cp /certs/ca.crt /certs/server.crt /certs/server.key /tls/ \
        && chown -R mysql /tls && chmod 600 /tls/server.key \
        && exec docker-entrypoint.sh mysqld --ssl-ca=/tls/ca.crt \
            --ssl-cert=/tls/server.crt --ssl-key=/tls/server.key' >/dev/null

echo "waiting for tls mysql..."
# over tcp: the init server is socket-only, so a socket check passes too early
until docker exec "$NAME" mysqladmin ping --protocol=tcp -h127.0.0.1 -prootpass >/dev/null 2>&1; do sleep 1; done
