-- no-transaction
-- Dropped concurrently, outside a transaction, so the writes of the outbox never wait (NFR-5).
DROP INDEX CONCURRENTLY iam_outbox_published_at_idx;
