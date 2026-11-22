#!/bin/sh
# Test users. A shell script, not SQL, so the passwords come from the container environment
# instead of being written in a file.
set -eu

mysql -uroot -p"$MYSQL_ROOT_PASSWORD" <<EOSQL
CREATE USER 'dblit_ro'@'%' IDENTIFIED BY '$DBLIT_RO_PASSWORD';
CREATE USER 'dblit_rw'@'%' IDENTIFIED BY '$DBLIT_RW_PASSWORD';
-- The recommended setup: reads only.
GRANT SELECT ON $MYSQL_DATABASE.* TO 'dblit_ro'@'%';
-- A user that can write, to check the app's warning and that the read-only session still holds.
GRANT SELECT, INSERT, UPDATE, DELETE ON $MYSQL_DATABASE.* TO 'dblit_rw'@'%';
EOSQL
