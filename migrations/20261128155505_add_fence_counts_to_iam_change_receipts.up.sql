-- A write in propagated mode waits for Sync-Fence (Story 13.4): the receipt keeps how the fence
-- ended and how many gateway pods acknowledged or timed out, so a replay returns the same answer.
ALTER TABLE iam_change_receipts
    DROP CONSTRAINT iam_change_receipts_propagation_status_check,
    ADD COLUMN propagation_pods_acknowledged INTEGER,
    ADD COLUMN propagation_pods_timed_out INTEGER,
    ADD CONSTRAINT iam_change_receipts_propagation_status_check
        CHECK (propagation_status IN (
            'published',
            'committed_pending_propagation',
            'propagated_complete',
            'propagated_bounded'
        )),
    ADD CONSTRAINT iam_change_receipts_propagation_pods_check
        CHECK (
            (propagation_status IN ('propagated_complete', 'propagated_bounded'))
            = (propagation_pods_acknowledged IS NOT NULL AND propagation_pods_timed_out IS NOT NULL)
        ),
    ADD CONSTRAINT iam_change_receipts_propagation_pods_range_check
        CHECK (propagation_pods_acknowledged >= 0 AND propagation_pods_timed_out >= 0);
