-- The trusted documents (ADR 0034, Epic 7): the GraphQL operations that administrators register so
-- that a client sends only their hash. The hash is the lower-case hexadecimal sha256 of the
-- document, so a hash always names exactly one document; a second save of the same hash and
-- document changes nothing.
CREATE TABLE iam_trusted_documents (
    hash TEXT NOT NULL,
    client_name TEXT NOT NULL,
    document TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT iam_trusted_documents_pkey PRIMARY KEY (hash),
    CONSTRAINT iam_trusted_documents_hash_check CHECK (
        hash ~ '^[0-9a-f]{64}$' AND hash = encode(sha256(convert_to(document, 'UTF8')), 'hex')
    ),
    CONSTRAINT iam_trusted_documents_client_name_check CHECK (
        char_length(client_name) BETWEEN 1 AND 64 AND client_name ~ '^[a-z0-9-]+$'
    ),
    CONSTRAINT iam_trusted_documents_document_check CHECK (octet_length(document) <= 65536),
    CONSTRAINT iam_trusted_documents_created_by_check CHECK (
        created_by ~ '^(user|service|system):.+$'
    )
);
