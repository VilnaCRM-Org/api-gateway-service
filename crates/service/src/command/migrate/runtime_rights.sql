-- The rights of the login that serves traffic (docs/operations.md, "Database roles"), on what the login of the migration
-- owns. It takes every right away and gives the listed ones, so a repeat ends in the same state.
DO $rights$
DECLARE
    runtime_role CONSTANT text := current_setting('service.runtime_role');
    entry record;
BEGIN
    IF runtime_role = current_user THEN
        RAISE EXCEPTION 'the role % owns the tables, so it cannot be the runtime role', runtime_role;
    END IF;
    FOR entry IN
        SELECT
            CASE c.relkind WHEN 'S' THEN 'SEQUENCE' ELSE 'TABLE' END AS kind,
            c.oid::regclass AS name,
            CASE
                WHEN c.relkind = 'S' THEN 'USAGE, SELECT'
                WHEN c.relname = '_sqlx_migrations' THEN 'SELECT'
                -- The audit log only grows, and its chain has one row (ADR 0019).
                WHEN c.relname = 'iam_security_audit_events' THEN 'SELECT, INSERT'
                WHEN c.relname = 'iam_security_audit_chain_head' THEN 'SELECT, UPDATE'
                ELSE 'SELECT, INSERT, UPDATE, DELETE'
            END AS rights
        FROM pg_class c
        JOIN pg_namespace n ON n.oid = c.relnamespace
        JOIN pg_roles r ON r.oid = c.relowner
        WHERE n.nspname = current_schema() AND r.rolname = current_user AND c.relkind IN ('r', 'p', 'S')
    LOOP
        EXECUTE format('REVOKE ALL ON %s %s FROM %I', entry.kind, entry.name, runtime_role);
        EXECUTE format('GRANT %s ON %s %s TO %I', entry.rights, entry.kind, entry.name, runtime_role);
    END LOOP;
END
$rights$;
