-- The last fenced chunk of a revoke-type bulk operation keeps how Sync-Fence ended and how many
-- gateway pods acknowledged or timed out (Story 13.8); the columns stay null for an operation
-- whose chunks are never fenced.
ALTER TABLE iam_bulk_operations
    ADD COLUMN propagation_status TEXT,
    ADD COLUMN propagation_pods_acknowledged INTEGER,
    ADD COLUMN propagation_pods_timed_out INTEGER,
    ADD CONSTRAINT iam_bulk_operations_propagation_check CHECK (
        (propagation_status IS NULL AND propagation_pods_acknowledged IS NULL AND propagation_pods_timed_out IS NULL)
        OR (
            propagation_status IN ('complete', 'bounded')
            AND propagation_pods_acknowledged >= 0
            AND propagation_pods_timed_out >= 0
            AND (propagation_status = 'complete') = (propagation_pods_timed_out = 0)
        )
    );
