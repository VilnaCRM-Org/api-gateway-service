-- The canonical OpenAPI document manifest of each service as `iam.policy.state.v1` last published
-- it (ADR 0033). The next versioned transaction reads the document this manifest names, rebuilds its
-- chunks and takes away exactly what the topic holds, so the head digest stays the digest of the
-- records on the topic even for a document that was active before the documents were published. A
-- service whose manifest was tombstoned, or never published, has no row.
CREATE TABLE iam_openapi_published (
    service TEXT PRIMARY KEY,
    published_state TEXT NOT NULL
);
