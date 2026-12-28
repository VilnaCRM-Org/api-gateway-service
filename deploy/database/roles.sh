#!/bin/sh
# Create the two logins of the gateway for a database that no platform prepares (Story 16.8, docs/operations.md,
# "Database roles"). Run it once as the administrator of the database, on the read-write server.
#
# Usage: OWNER_PASSWORD=... RUNTIME_PASSWORD=... roles.sh   (psql reads PGHOST, PGUSER and the other PG variables)
# The runtime login gets no right on a table here: `service migrate` gives them (DATABASE_RUNTIME_ROLE).
set -eu
: "${OWNER_PASSWORD:?}" "${RUNTIME_PASSWORD:?}"

psql --no-psqlrc --set ON_ERROR_STOP=1 --username "${POSTGRES_USER:-${PGUSER:-postgres}}" --dbname "${POSTGRES_DB:-${PGDATABASE:-gateway}}" <<'SQL'
\getenv owner_password OWNER_PASSWORD
\getenv runtime_password RUNTIME_PASSWORD
CREATE ROLE iam_owner LOGIN PASSWORD :'owner_password';
CREATE ROLE iam_runtime LOGIN PASSWORD :'runtime_password';
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE, CREATE ON SCHEMA public TO iam_owner;
GRANT USAGE ON SCHEMA public TO iam_runtime;
SQL
