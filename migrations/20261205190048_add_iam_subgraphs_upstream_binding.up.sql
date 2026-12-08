-- The binding of a subgraph registration to a gateway upstream (ADR 0034, Story 8.3, FR-26): the
-- upstream that serves the subgraph and the absolute path at which it serves it, so that the
-- gateway can call the subgraph directly. An unbound registration holds neither; every existing
-- registration is unbound.
ALTER TABLE iam_subgraphs
    ADD COLUMN upstream_id UUID,
    ADD COLUMN path TEXT,
    ADD CONSTRAINT iam_subgraphs_upstream_id_fkey
        FOREIGN KEY (upstream_id) REFERENCES iam_upstreams (id),
    ADD CONSTRAINT iam_subgraphs_binding_check CHECK ((upstream_id IS NULL) = (path IS NULL)),
    ADD CONSTRAINT iam_subgraphs_path_check CHECK (
        octet_length(path) <= 2048 AND path ~ '^/[^?#[:space:][:cntrl:]]*$'
    );
