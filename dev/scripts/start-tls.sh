#!/bin/sh
# Starts Postgres with TLS on. The certificates are copied out of the read-only mount because
# Postgres requires its private key to belong to the postgres user with mode 0600.
set -eu

dest=/var/lib/postgresql/certs
mkdir -p "$dest"
cp /certs-src/server.crt /certs-src/server.key /certs-src/ca.crt "$dest/"
chown -R postgres:postgres "$dest"
chmod 600 "$dest/server.key"

exec docker-entrypoint.sh postgres \
  -c ssl=on \
  -c ssl_cert_file="$dest/server.crt" \
  -c ssl_key_file="$dest/server.key" \
  -c ssl_ca_file="$dest/ca.crt" \
  -c hba_file=/etc/postgresql/pg_hba.conf
