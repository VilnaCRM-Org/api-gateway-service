-- The rights that the runtime login must not keep (docs/operations.md, "Database roles"). Run it as `iam_owner` after the
-- first migration; a repeat changes nothing.
REVOKE UPDATE, DELETE ON iam_security_audit_events FROM iam_runtime;
REVOKE INSERT, DELETE ON iam_security_audit_chain_head FROM iam_runtime;
REVOKE INSERT, UPDATE, DELETE ON _sqlx_migrations FROM iam_runtime;
