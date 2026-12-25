#!/bin/sh
# Create the two logins of the gateway and the rights they get before the first migration (Story 16.8,
# docs/operations.md, "Database roles"). Run it once as the administrator of the database, on the read-write server.
#
# Usage: OWNER_PASSWORD=... RUNTIME_PASSWORD=... roles.sh   (psql reads PGHOST, PGUSER and the other PG variables)
# The default privileges make every table of a later migration usable at once, because the PreSync Jobs `iam-migrate`
# and `iam-bootstrap` follow each other without a pause for a manual grant. runtime-grants.sql then takes back what the
# runtime login must not have on the audit tables.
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
ALTER DEFAULT PRIVILEGES FOR ROLE iam_owner IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO iam_runtime;
ALTER DEFAULT PRIVILEGES FOR ROLE iam_owner IN SCHEMA public
    GRANT USAGE, SELECT ON SEQUENCES TO iam_runtime;
SQL
