#!/bin/sh
# Test users, created before the data so the default privileges cover every table loaded after.
# A shell script, not SQL, so the passwords come from the container environment instead of
# being written in a file.
set -eu

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<EOSQL
CREATE ROLE dblit_ro LOGIN PASSWORD '$DBLIT_RO_PASSWORD';
CREATE ROLE dblit_rw LOGIN PASSWORD '$DBLIT_RW_PASSWORD';
GRANT CONNECT ON DATABASE $POSTGRES_DB TO dblit_ro, dblit_rw;
GRANT USAGE ON SCHEMA public TO dblit_ro, dblit_rw;
-- The recommended setup: reads only.
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO dblit_ro;
-- A user that can write, to check the app's warning and that the read-only session still holds.
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO dblit_rw;
EOSQL
