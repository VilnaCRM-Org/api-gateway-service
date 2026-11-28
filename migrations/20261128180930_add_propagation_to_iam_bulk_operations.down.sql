ALTER TABLE iam_bulk_operations
    DROP CONSTRAINT iam_bulk_operations_propagation_check,
    DROP COLUMN propagation_pods_timed_out,
    DROP COLUMN propagation_pods_acknowledged,
    DROP COLUMN propagation_status;
