-- The canonical manifest record of each service as `iam.policy.state.v1` last published it. A
-- manifest embeds the catalogue epoch of the activation that wrote it, while the global epoch moves
-- with every activation of any service, so the manifest the topic holds for a service is not the one
-- the current epoch would build. The next versioned transaction takes away exactly what is stored
-- here, and the head digest stays the digest of the records on the topic. A service whose manifest
-- was tombstoned has no row.
CREATE TABLE iam_catalogue_published (
    service TEXT PRIMARY KEY,
    published_state TEXT NOT NULL
);

-- Services whose newest manifest row is still in the outbox keep it; older rows were pruned after
-- they were published, and a service without a row is read at the current epoch.
INSERT INTO iam_catalogue_published (service, published_state)
SELECT split_part(newest.record_key, '/', 2), newest.payload
FROM (
    SELECT DISTINCT ON (record_key) record_key, payload
    FROM iam_outbox
    WHERE kind = 'state' AND record_key LIKE 'catalog/%/manifest'
    ORDER BY record_key, position DESC
) AS newest
WHERE newest.payload IS NOT NULL;
