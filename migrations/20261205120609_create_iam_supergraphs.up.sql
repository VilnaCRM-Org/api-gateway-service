-- The supergraphs IAM composed from the registered subgraphs (ADR 0034), each identified by the
-- sha256 of its SDL. At most one row is active: the supergraph that the policy state publishes. A
-- change that writes a new active supergraph deactivates the previous one in its own transaction,
-- so a change that rolls back leaves the previous active row as it was.
CREATE TABLE iam_supergraphs (
    id BIGINT GENERATED ALWAYS AS IDENTITY,
    content_hash BYTEA NOT NULL,
    sdl TEXT NOT NULL,
    policy_version BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    active BOOLEAN NOT NULL,
    CONSTRAINT iam_supergraphs_pkey PRIMARY KEY (id),
    CONSTRAINT iam_supergraphs_content_hash_key UNIQUE (content_hash),
    CONSTRAINT iam_supergraphs_content_hash_check CHECK (
        content_hash = sha256(convert_to(sdl, 'UTF8'))
    ),
    CONSTRAINT iam_supergraphs_sdl_check CHECK (octet_length(sdl) <= 8388608),
    CONSTRAINT iam_supergraphs_policy_version_check CHECK (policy_version >= 0)
);

CREATE UNIQUE INDEX iam_supergraphs_active_key ON iam_supergraphs (active) WHERE active;
