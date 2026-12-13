#!/bin/bash
# Start a TLS postgres container for `tests/pg_tls.rs`: a throwaway CA and a
# server certificate valid for `localhost` only (not `127.0.0.1`).
#
# Usage: tls-postgres.sh <container-name> <host-port> <cert-dir>
# The CA certificate is written to <cert-dir>/ca.crt.
set -euo pipefail

NAME="$1"
PORT="$2"
DIR="$3"
mkdir -p "$DIR"

openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=migrant-test-ca" \
    -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -keyout "$DIR/ca.key" -out "$DIR/ca.crt" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
    -keyout "$DIR/server.key" -out "$DIR/server.csr" 2>/dev/null
printf '%s\n' \
    "subjectAltName=DNS:localhost" \
    "basicConstraints=CA:FALSE" \
    "keyUsage=critical,digitalSignature,keyEncipherment" \
    "extendedKeyUsage=serverAuth" > "$DIR/server.ext"
openssl x509 -req -in "$DIR/server.csr" -CA "$DIR/ca.crt" -CAkey "$DIR/ca.key" \
    -CAcreateserial -days 2 -extfile "$DIR/server.ext" -out "$DIR/server.crt" 2>/dev/null
# readable by the container, which copies it and restricts it for postgres
chmod 644 "$DIR/server.key"

docker run -d --rm --name "$NAME" \
    -e POSTGRES_USER=migrant \
    -e POSTGRES_PASSWORD=pass \
    -e POSTGRES_DB=migrant_test \
    -p "$PORT:5432" \
    -v "$DIR:/certs:ro" \
    --entrypoint sh \
    postgres:16-alpine \
    -c 'cp /certs/server.crt /certs/server.key /tmp/ \
        && chown postgres /tmp/server.crt /tmp/server.key \
        && chmod 600 /tmp/server.key \
        && exec docker-entrypoint.sh postgres -c ssl=on \
            -c ssl_cert_file=/tmp/server.crt -c ssl_key_file=/tmp/server.key' >/dev/null

echo "waiting for tls postgres..."
# over tcp: the init server is socket-only, so a socket check passes too early
until docker exec "$NAME" pg_isready -h 127.0.0.1 -U migrant >/dev/null 2>&1; do sleep 1; done
