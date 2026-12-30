#!/bin/bash
# Write a throwaway CA (ca.crt) and a server certificate valid for `localhost`
# only, not `127.0.0.1` (server.crt, server.key), for the TLS test servers.
# bundle.crt is for the clients: another CA, then this one.
#
# Usage: tls-certs.sh <cert-dir>
set -euo pipefail

DIR="$1"
mkdir -p "$DIR"

make_ca() { # <name>
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=migrant-test-$1" \
        -addext "basicConstraints=critical,CA:TRUE" \
        -addext "keyUsage=critical,keyCertSign,cRLSign" \
        -keyout "$DIR/$1.key" -out "$DIR/$1.crt" 2>/dev/null
}
make_ca ca
make_ca other-ca
cat "$DIR/other-ca.crt" "$DIR/ca.crt" > "$DIR/bundle.crt"

openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
    -keyout "$DIR/server.key" -out "$DIR/server.csr" 2>/dev/null
printf '%s\n' \
    "subjectAltName=DNS:localhost" \
    "basicConstraints=CA:FALSE" \
    "keyUsage=critical,digitalSignature,keyEncipherment" \
    "extendedKeyUsage=serverAuth" > "$DIR/server.ext"
openssl x509 -req -in "$DIR/server.csr" -CA "$DIR/ca.crt" -CAkey "$DIR/ca.key" \
    -CAcreateserial -days 2 -extfile "$DIR/server.ext" -out "$DIR/server.crt" 2>/dev/null
# readable by the containers, which copy it and restrict it for the server
chmod 644 "$DIR/server.key"
