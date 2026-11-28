-- A fenced outcome was published first, so the older schema keeps it as published.
UPDATE iam_change_receipts
SET propagation_status = 'published'
WHERE propagation_status IN ('propagated_complete', 'propagated_bounded');

ALTER TABLE iam_change_receipts
    DROP CONSTRAINT iam_change_receipts_propagation_pods_range_check,
    DROP CONSTRAINT iam_change_receipts_propagation_pods_check,
    DROP CONSTRAINT iam_change_receipts_propagation_status_check,
    DROP COLUMN propagation_pods_timed_out,
    DROP COLUMN propagation_pods_acknowledged,
    ADD CONSTRAINT iam_change_receipts_propagation_status_check
        CHECK (propagation_status IN ('published', 'committed_pending_propagation'));
